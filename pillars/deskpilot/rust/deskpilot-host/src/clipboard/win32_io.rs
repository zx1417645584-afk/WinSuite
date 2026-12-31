//! Win32 clipboard text/CF_HDROP/DIB readers, writers & Ctrl+V paste-back.

use super::*;

pub fn read_system_clipboard_text() -> Option<String> {
    unsafe {
        if OpenClipboard(null_mut()) == 0 {
            return None;
        }
        let h = GetClipboardData(CF_UNICODETEXT);
        let result = if !h.is_null() {
            let ptr = GlobalLock(h) as *const u16;
            if !ptr.is_null() {
                let mut len = 0usize;
                while len < 131_072 && *ptr.add(len) != 0 {
                    len += 1;
                }
                let slice = core::slice::from_raw_parts(ptr, len);
                let s = String::from_utf16_lossy(slice);
                GlobalUnlock(h);
                Some(s)
            } else {
                None
            }
        } else {
            None
        };
        CloseClipboard();
        result
    }
}

pub(super) fn read_system_clipboard_files() -> Option<Vec<String>> {
    unsafe {
        if OpenClipboard(null_mut()) == 0 {
            return None;
        }
        let h = GetClipboardData(CF_HDROP);
        let mut paths = Vec::new();
        if !h.is_null() {
            let hdrop = h as HDROP;
            let count = DragQueryFileW(hdrop, u32::MAX, null_mut(), 0).min(64);
            for i in 0..count {
                let len = DragQueryFileW(hdrop, i, null_mut(), 0);
                if len > 0 && len < 4096 {
                    let mut buf = vec![0u16; len as usize + 1];
                    let got = DragQueryFileW(hdrop, i, buf.as_mut_ptr(), buf.len() as u32);
                    if got > 0 {
                        paths.push(String::from_utf16_lossy(&buf[..got as usize]));
                    }
                }
            }
        }
        CloseClipboard();
        if paths.is_empty() { None } else { Some(paths) }
    }
}

fn extract_masked_u8(pixel: u32, mask: u32) -> u8 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let max_val = mask >> shift;
    if max_val == 0 {
        return 0;
    }
    let v = (pixel & mask) >> shift;
    if max_val == 255 {
        v as u8
    } else {
        ((v as u64 * 255 + (max_val as u64 / 2)) / max_val as u64).min(255) as u8
    }
}

struct ParsedDibHeader {
    w: usize,
    h: usize,
    bottom_up: bool,
    bpp: u16,
    compression: u32,
    pixel_offset: usize,
    stride: usize,
    total: usize,
    r_mask: u32,
    g_mask: u32,
    b_mask: u32,
}

fn parse_dib_header(dib_bytes: &[u8]) -> Option<ParsedDibHeader> {
    if dib_bytes.len() < 40 {
        return None;
    }
    let hdr_sz = u32::from_le_bytes(dib_bytes[0..4].try_into().ok()?) as usize;
    let w = i32::from_le_bytes(dib_bytes[4..8].try_into().ok()?);
    let h_signed = i32::from_le_bytes(dib_bytes[8..12].try_into().ok()?);
    let hh = h_signed.abs();
    let bpp = u16::from_le_bytes(dib_bytes[14..16].try_into().ok()?);
    let compression = u32::from_le_bytes(dib_bytes[16..20].try_into().ok()?);
    let clr_used = u32::from_le_bytes(dib_bytes[32..36].try_into().ok()?) as usize;

    if hdr_sz < 40 || hdr_sz > dib_bytes.len() {
        return None;
    }
    if !(1..=4096).contains(&w) || !(1..=4096).contains(&hh) {
        return None;
    }

    let (pixel_offset, r_mask, g_mask, b_mask) = match compression {
        BI_RGB => {
            if bpp != 24 && bpp != 32 {
                return None;
            }
            let off = hdr_sz.checked_add(clr_used.saturating_mul(4))?;
            (off, 0x00FF_0000u32, 0x0000_FF00u32, 0x0000_00FFu32)
        }
        BI_BITFIELDS => {
            if bpp != 32 {
                return None;
            }
            // For BITMAPINFOHEADER (hdr_sz == 40), 3 DWORD RGB masks follow at bytes 40..52.
            // For BITMAPV2/V3/V4/V5 headers (hdr_sz >= 52), RGB masks live inside header at bytes 40..52.
            if dib_bytes.len() < 52 {
                return None;
            }
            let rm = u32::from_le_bytes(dib_bytes[40..44].try_into().ok()?);
            let gm = u32::from_le_bytes(dib_bytes[44..48].try_into().ok()?);
            let bm = u32::from_le_bytes(dib_bytes[48..52].try_into().ok()?);
            let off = if hdr_sz == 40 {
                52
            } else {
                hdr_sz.checked_add(clr_used.saturating_mul(4))?
            };
            (off, rm, gm, bm)
        }
        _ => return None,
    };

    let stride = (((w as usize) * (bpp as usize) + 31) / 32) * 4;
    let pix_bytes = stride.checked_mul(hh as usize)?;
    if pix_bytes == 0 || pix_bytes > 48 * 1024 * 1024 {
        return None;
    }
    let total = pixel_offset.checked_add(pix_bytes)?;
    if total > dib_bytes.len() {
        return None;
    }
    Some(ParsedDibHeader {
        w: w as usize,
        h: hh as usize,
        bottom_up: h_signed > 0,
        bpp,
        compression,
        pixel_offset,
        stride,
        total,
        r_mask,
        g_mask,
        b_mask,
    })
}

/// Downscales an oversized `CF_DIB`/`CF_DIBV5` into a standard 24-bpp `BI_RGB` bottom-up `CF_DIB`
/// whose total byte size is strictly `<= max_dib_bytes` so a single 4K screenshot cannot bypass
/// `max_image_memory_bytes` while remaining natively pasteable across all Windows apps.
pub(super) fn downscale_dib_to_budget(dib_bytes: &[u8], max_dib_bytes: usize) -> Option<Vec<u8>> {
    let hdr = parse_dib_header(dib_bytes)?;
    if hdr.total <= max_dib_bytes {
        return Some(dib_bytes[..hdr.total].to_vec());
    }
    if max_dib_bytes < 44 {
        return None;
    }
    let max_pix = max_dib_bytes - 40;
    let mut nw = hdr.w;
    let mut nh = hdr.h;
    let row_bytes_24 = |w: usize| (w * 3 + 3) & !3;
    if row_bytes_24(nw).saturating_mul(nh) > max_pix {
        let scale = ((max_pix as f64) / ((hdr.w as f64) * (hdr.h as f64) * 3.0)).sqrt();
        nw = ((hdr.w as f64 * scale).floor() as usize).clamp(1, hdr.w);
        nh = ((hdr.h as f64 * scale).floor() as usize).clamp(1, hdr.h);
        while row_bytes_24(nw).saturating_mul(nh) > max_pix && (nw > 1 || nh > 1) {
            if nw >= nh && nw > 1 {
                nw -= 1;
            } else if nh > 1 {
                nh -= 1;
            } else {
                break;
            }
        }
    }
    let out_stride = row_bytes_24(nw);
    let out_pix_bytes = out_stride.checked_mul(nh)?;
    let out_total = 40usize.checked_add(out_pix_bytes)?;
    if out_total > max_dib_bytes {
        return None;
    }

    let mut out = vec![0u8; out_total];
    out[0..4].copy_from_slice(&40u32.to_le_bytes()); // biSize
    out[4..8].copy_from_slice(&(nw as i32).to_le_bytes()); // biWidth
    out[8..12].copy_from_slice(&(nh as i32).to_le_bytes()); // biHeight (>0 = bottom-up CF_DIB)
    out[12..14].copy_from_slice(&1u16.to_le_bytes()); // biPlanes
    out[14..16].copy_from_slice(&24u16.to_le_bytes()); // biBitCount
    out[16..20].copy_from_slice(&BI_RGB.to_le_bytes()); // biCompression
    out[20..24].copy_from_slice(&(out_pix_bytes as u32).to_le_bytes()); // biSizeImage

    let pixels = &dib_bytes[hdr.pixel_offset..hdr.total];
    let bytes_pp = (hdr.bpp / 8) as usize;
    for out_row in 0..nh {
        let ty = (nh - 1) - out_row;
        let sy = (ty * hdr.h) / nh;
        let src_row = if hdr.bottom_up { (hdr.h - 1) - sy } else { sy };
        let dst_row_off = 40 + out_row * out_stride;
        for tx in 0..nw {
            let sx = (tx * hdr.w) / nw;
            let so = src_row * hdr.stride + sx * bytes_pp;
            let doff = dst_row_off + tx * 3;
            if hdr.compression == BI_BITFIELDS && so + 3 < pixels.len() {
                let px = u32::from_le_bytes([
                    pixels[so],
                    pixels[so + 1],
                    pixels[so + 2],
                    pixels[so + 3],
                ]);
                out[doff] = extract_masked_u8(px, hdr.b_mask);
                out[doff + 1] = extract_masked_u8(px, hdr.g_mask);
                out[doff + 2] = extract_masked_u8(px, hdr.r_mask);
            } else if so + 2 < pixels.len() {
                out[doff] = pixels[so];
                out[doff + 1] = pixels[so + 1];
                out[doff + 2] = pixels[so + 2];
            }
        }
    }
    Some(out)
}

/// Decodes a Windows `CF_DIB` or `CF_DIBV5` byte slice (`BI_RGB` 24/32-bpp OR `BI_BITFIELDS` 32-bpp,
/// including Windows Snipping Tool `Win+Shift+S` screenshots) into `(w, h, tw, th, thumb_pbgra, raw_dib)`,
/// bounding `thumb_pbgra.len() + raw_dib.len() <= max_total_bytes` without transiently cloning oversized DIBs.
pub(super) fn decode_dib_to_thumb_bounded(
    dib_bytes: &[u8],
    max_total_bytes: usize,
) -> Option<(i32, i32, u32, u32, Vec<u8>, Vec<u8>)> {
    let hdr = parse_dib_header(dib_bytes)?;
    let pixels = &dib_bytes[hdr.pixel_offset..hdr.total];
    let tw = 48usize;
    let th = 36usize;
    let mut thumb = vec![0u8; tw * th * 4];
    let bytes_pp = (hdr.bpp / 8) as usize;

    for ty in 0..th {
        let sy = (ty * hdr.h) / th;
        let src_row = if hdr.bottom_up { (hdr.h - 1) - sy } else { sy };
        for tx in 0..tw {
            let sx = (tx * hdr.w) / tw;
            let so = src_row * hdr.stride + sx * bytes_pp;
            let doff = (ty * tw + tx) * 4;
            if hdr.compression == BI_BITFIELDS && so + 3 < pixels.len() {
                let px = u32::from_le_bytes([
                    pixels[so],
                    pixels[so + 1],
                    pixels[so + 2],
                    pixels[so + 3],
                ]);
                thumb[doff] = extract_masked_u8(px, hdr.b_mask);
                thumb[doff + 1] = extract_masked_u8(px, hdr.g_mask);
                thumb[doff + 2] = extract_masked_u8(px, hdr.r_mask);
                thumb[doff + 3] = 255;
            } else if so + 2 < pixels.len() {
                thumb[doff] = pixels[so];
                thumb[doff + 1] = pixels[so + 1];
                thumb[doff + 2] = pixels[so + 2];
                thumb[doff + 3] = 255;
            }
        }
    }

    let max_dib_bytes = max_total_bytes.saturating_sub(thumb.len());
    let raw_dib = if hdr.total <= max_dib_bytes {
        dib_bytes[..hdr.total].to_vec()
    } else {
        downscale_dib_to_budget(dib_bytes, max_dib_bytes)?
    };
    Some((hdr.w as i32, hdr.h as i32, tw as u32, th as u32, thumb, raw_dib))
}

/// Decodes a Windows `CF_DIB` or `CF_DIBV5` byte slice (`BI_RGB` 24/32-bpp OR `BI_BITFIELDS` 32-bpp,
/// including Windows Snipping Tool `Win+Shift+S` screenshots) into `(w, h, tw, th, thumb_pbgra, raw_dib)`.
#[allow(dead_code)]
pub fn decode_dib_to_thumb(dib_bytes: &[u8]) -> Option<(i32, i32, u32, u32, Vec<u8>, Vec<u8>)> {
    decode_dib_to_thumb_bounded(dib_bytes, usize::MAX)
}

pub(super) fn read_system_clipboard_dib(
    max_total_bytes: usize,
) -> Option<(i32, i32, u32, u32, Vec<u8>, Vec<u8>)> {
    unsafe {
        if OpenClipboard(null_mut()) == 0 {
            return None;
        }
        let mut out = None;
        for fmt in [CF_DIB, CF_DIBV5] {
            let h = GetClipboardData(fmt);
            if h.is_null() {
                continue;
            }
            let sz = GlobalSize(h);
            if sz < 40 || sz > 64 * 1024 * 1024 {
                continue;
            }
            let ptr = GlobalLock(h) as *const u8;
            if !ptr.is_null() {
                let slice = core::slice::from_raw_parts(ptr, sz);
                out = decode_dib_to_thumb_bounded(slice, max_total_bytes);
                GlobalUnlock(h);
            }
            if out.is_some() {
                break;
            }
        }
        CloseClipboard();
        out
    }
}

/// Builds a genuine Win32 `CF_HDROP` global buffer:
/// 20-byte `DROPFILES` header (`pFiles = 20`, `pt = (0,0)`, `fNC = 0`, `fWide = 1`)
/// followed by UTF-16LE NUL-terminated paths and a final terminating NUL (`\0\0`).
pub fn build_cf_hdrop_bytes(paths: &[String]) -> Option<Vec<u8>> {
    let valid: Vec<&str> = paths
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    if valid.is_empty() {
        return None;
    }
    let mut out = Vec::with_capacity(20 + valid.iter().map(|s| (s.len() + 1) * 2).sum::<usize>() + 2);
    // DROPFILES struct (20 bytes, little-endian)
    out.extend_from_slice(&20u32.to_le_bytes()); // pFiles
    out.extend_from_slice(&0i32.to_le_bytes()); // pt.x
    out.extend_from_slice(&0i32.to_le_bytes()); // pt.y
    out.extend_from_slice(&0u32.to_le_bytes()); // fNC
    out.extend_from_slice(&1u32.to_le_bytes()); // fWide = TRUE (UTF-16LE)
    for p in valid {
        for u in p.encode_utf16() {
            out.extend_from_slice(&u.to_le_bytes());
        }
        out.extend_from_slice(&0u16.to_le_bytes());
    }
    out.extend_from_slice(&0u16.to_le_bytes()); // double NUL terminator
    Some(out)
}

unsafe fn set_clipboard_hglobal(fmt: u32, bytes: &[u8]) -> bool {
    let hmem = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes.len()) };
    if hmem.is_null() {
        return false;
    }
    let ptr = unsafe { GlobalLock(hmem) as *mut u8 };
    if ptr.is_null() {
        unsafe { GlobalFree(hmem) };
        return false;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
        GlobalUnlock(hmem);
        if SetClipboardData(fmt, hmem).is_null() {
            GlobalFree(hmem);
            return false;
        }
    }
    true
}

pub fn write_system_clipboard_files(paths: &[String]) -> bool {
    let Some(hdrop_bytes) = build_cf_hdrop_bytes(paths) else {
        return false;
    };
    let joined_text = paths
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\r\n");
    let wide = to_wide_z(&joined_text);
    let text_bytes: Vec<u8> = wide.iter().flat_map(|u| u.to_le_bytes()).collect();

    unsafe {
        if OpenClipboard(null_mut()) == 0 {
            return false;
        }
        EmptyClipboard();
        let ok = set_clipboard_hglobal(CF_HDROP, &hdrop_bytes);
        if ok && !text_bytes.is_empty() {
            let _ = set_clipboard_hglobal(CF_UNICODETEXT, &text_bytes);
        }
        CloseClipboard();
        ok
    }
}

pub fn write_system_clipboard_text(text: &str) -> bool {
    let wide = to_wide_z(text);
    let bytes: Vec<u8> = wide.iter().flat_map(|u| u.to_le_bytes()).collect();
    unsafe {
        if OpenClipboard(null_mut()) == 0 {
            return false;
        }
        EmptyClipboard();
        let ok = set_clipboard_hglobal(CF_UNICODETEXT, &bytes);
        CloseClipboard();
        ok
    }
}

pub(super) fn write_system_clipboard_dib(dib: &[u8]) -> bool {
    if dib.len() < 40 {
        return false;
    }
    let hdr_sz = u32::from_le_bytes([dib[0], dib[1], dib[2], dib[3]]);
    let fmt = if hdr_sz >= 124 { CF_DIBV5 } else { CF_DIB };
    unsafe {
        if OpenClipboard(null_mut()) == 0 {
            return false;
        }
        EmptyClipboard();
        let ok = set_clipboard_hglobal(fmt, dib);
        CloseClipboard();
        ok
    }
}

pub(super) fn send_ctrl_v() {
    let inputs = [
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT { wVk: VK_CONTROL, wScan: 0, dwFlags: 0, time: 0, dwExtraInfo: 0 },
            },
        },
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT { wVk: VK_V, wScan: 0, dwFlags: 0, time: 0, dwExtraInfo: 0 },
            },
        },
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT { wVk: VK_V, wScan: 0, dwFlags: KEYEVENTF_KEYUP, time: 0, dwExtraInfo: 0 },
            },
        },
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT { wVk: VK_CONTROL, wScan: 0, dwFlags: KEYEVENTF_KEYUP, time: 0, dwExtraInfo: 0 },
            },
        },
    ];
    unsafe {
        SendInput(inputs.len() as u32, inputs.as_ptr(), core::mem::size_of::<INPUT>() as i32);
    }
}
