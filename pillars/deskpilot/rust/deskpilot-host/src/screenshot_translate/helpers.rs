//! Screen capture, BGRA cropping, clipboard, hit-testing & config persistence helpers.

use super::*;

pub(super) fn capture_virtual_screen_bgra() -> Option<(i32, i32, i32, i32, Vec<u8>)> {
    unsafe {
        let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN).clamp(64, 7680);
        let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN).clamp(64, 4320);

        let screen_dc = GetDC(null_mut());
        if screen_dc.is_null() {
            return None;
        }
        let mem_dc = CreateCompatibleDC(screen_dc);
        if mem_dc.is_null() {
            ReleaseDC(null_mut(), screen_dc);
            return None;
        }
        let mut bmi: BITMAPINFO = core::mem::zeroed();
        bmi.bmiHeader.biSize = core::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = vw;
        bmi.bmiHeader.biHeight = -vh;
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB;

        let mut bits: *mut c_void = null_mut();
        let hbmp = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        let mut out = None;
        if !hbmp.is_null() {
            if !bits.is_null() {
                let old = SelectObject(mem_dc, hbmp as _);
                if BitBlt(mem_dc, 0, 0, vw, vh, screen_dc, vx, vy, SRCCOPY) != 0 {
                    let len = (vw as usize) * (vh as usize) * 4;
                    let mut vec = vec![0u8; len];
                    core::ptr::copy_nonoverlapping(bits as *const u8, vec.as_mut_ptr(), len);
                    for px in vec.chunks_exact_mut(4) {
                        px[3] = 255;
                    }
                    out = Some((vx, vy, vw, vh, vec));
                }
                SelectObject(mem_dc, old);
            }
            DeleteObject(hbmp as _);
        }
        DeleteDC(mem_dc);
        ReleaseDC(null_mut(), screen_dc);
        out
    }
}

pub(super) fn make_dimmed_copy(raw: &[u8]) -> Vec<u8> {
    let mut dim = vec![0u8; raw.len()];
    for (dst, src) in dim.chunks_exact_mut(4).zip(raw.chunks_exact(4)) {
        dst[0] = ((src[0] as u16 * 136) >> 8) as u8;
        dst[1] = ((src[1] as u16 * 136) >> 8) as u8;
        dst[2] = ((src[2] as u16 * 136) >> 8) as u8;
        dst[3] = 255;
    }
    dim
}

pub fn crop_bgra(
    src: &[u8],
    sw: i32,
    sh: i32,
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
) -> Option<(i32, i32, Vec<u8>)> {
    let lx = x0.min(x1).clamp(0, sw);
    let rx = x0.max(x1).clamp(0, sw);
    let ty = y0.min(y1).clamp(0, sh);
    let by = y0.max(y1).clamp(0, sh);
    let cw = rx - lx;
    let ch = by - ty;
    if cw < 12 || ch < 12 {
        return None;
    }
    let mut out = vec![0u8; (cw as usize) * (ch as usize) * 4];
    let src_stride = sw as usize * 4;
    let dst_stride = cw as usize * 4;
    for row in 0..ch as usize {
        let s_off = (ty as usize + row) * src_stride + lx as usize * 4;
        let d_off = row * dst_stride;
        out[d_off..d_off + dst_stride].copy_from_slice(&src[s_off..s_off + dst_stride]);
    }
    Some((cw, ch, out))
}

pub(super) fn copy_text_to_clipboard(text: &str) -> bool {
    if text.is_empty() {
        return false;
    }
    let wide = to_wide_z(text);
    let bytes = wide.len() * 2;
    unsafe {
        if OpenClipboard(null_mut()) == 0 {
            return false;
        }
        EmptyClipboard();
        let hmem = GlobalAlloc(GMEM_MOVEABLE, bytes);
        if hmem.is_null() {
            CloseClipboard();
            return false;
        }
        let ptr = GlobalLock(hmem) as *mut u16;
        if ptr.is_null() {
            GlobalFree(hmem);
            CloseClipboard();
            return false;
        }
        core::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
        GlobalUnlock(hmem);
        let ok = !SetClipboardData(CF_UNICODETEXT, hmem).is_null();
        if !ok {
            GlobalFree(hmem);
        }
        CloseClipboard();
        ok
    }
}

pub(super) fn get_monitor_work_area_for_point(pt: POINT) -> (i32, i32, i32, i32) {
    unsafe {
        let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        if !hmon.is_null() {
            let mut mi: MONITORINFO = core::mem::zeroed();
            mi.cbSize = core::mem::size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(hmon, &mut mi) != 0 {
                return (mi.rcWork.left, mi.rcWork.top, mi.rcWork.right, mi.rcWork.bottom);
            }
        }
    }
    let m = crate::config::probe_desktop_metrics();
    (m.work_left, m.work_top, m.work_left + m.work_w, m.work_top + m.work_h)
}

/// Clamps `(x, y)` for a window of size `(w, h)` cleanly inside `(work_left, work_top, work_right, work_bottom)`
/// without overflowing on negative-coordinate secondary monitors.
pub fn clamp_rect_to_work_area(
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    work_left: i32,
    work_top: i32,
    work_right: i32,
    work_bottom: i32,
) -> (i32, i32) {
    let max_x = work_right.saturating_sub(w.max(0)).max(work_left);
    let max_y = work_bottom.saturating_sub(h.max(0)).max(work_top);
    (x.clamp(work_left, max_x), y.clamp(work_top, max_y))
}

#[inline]
pub(super) fn rect_contains_pt(rc: (f32, f32, f32, f32), x: f32, y: f32) -> bool {
    x >= rc.0 && x <= rc.2 && y >= rc.1 && y <= rc.3
}

/// Pinned-mode `WM_NCHITTEST`: returns `HTCLIENT (1)` inside the card, toolbar, compare panel,
/// drawer, or open dropdown menu, and `HTTRANSPARENT (-1)` in transparent padding/margins so
/// users can click right through to underlying apps.
pub fn pinned_hit_test(
    lx: f32,
    ly: f32,
    sel_rect: (f32, f32, f32, f32),
    toolbar_rect: (f32, f32, f32, f32),
    compare_rect: Option<(f32, f32, f32, f32)>,
    drawer_rect: Option<(f32, f32, f32, f32)>,
    menu_rect: Option<(f32, f32, f32, f32)>,
) -> isize {
    let sel_padded = (sel_rect.0 - 2.0, sel_rect.1 - 2.0, sel_rect.2 + 2.0, sel_rect.3 + 2.0);
    if rect_contains_pt(sel_padded, lx, ly)
        || rect_contains_pt(toolbar_rect, lx, ly)
        || compare_rect.is_some_and(|r| rect_contains_pt(r, lx, ly))
        || drawer_rect.is_some_and(|r| rect_contains_pt(r, lx, ly))
        || menu_rect.is_some_and(|r| rect_contains_pt(r, lx, ly))
    {
        HTCLIENT as isize
    } else {
        HTTRANSPARENT as isize
    }
}

pub fn format_bilingual_text(original: &str, translated: &str) -> String {
    let orig = original.trim();
    let trans = translated.trim();
    match (orig.is_empty(), trans.is_empty()) {
        (false, false) => format!("原文：\n{}\n\n译文：\n{}", orig, trans),
        (true, false) => trans.to_string(),
        (false, true) => orig.to_string(),
        (true, true) => String::new(),
    }
}

fn find_json_section_object<'a>(json: &'a str, section: &str) -> Option<&'a str> {
    let bytes = json.as_bytes();
    let mut i = if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) { 3 } else { 0 };
    let mut depth = 0i32;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'"' {
            let s_start = i + 1;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    i += 2;
                    continue;
                }
                if bytes[i] == b'"' {
                    break;
                }
                i += 1;
            }
            if i >= bytes.len() {
                return None;
            }
            let s_end = i;
            i += 1;
            if depth == 1 && &json[s_start..s_end] == section {
                while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                if i < bytes.len() && bytes[i] == b':' {
                    i += 1;
                    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                        i += 1;
                    }
                    if i < bytes.len() && bytes[i] == b'{' {
                        let obj_start = i;
                        let mut d = 0i32;
                        let mut in_str = false;
                        while i < bytes.len() {
                            let c = bytes[i];
                            if in_str {
                                if c == b'\\' {
                                    i += 2;
                                    continue;
                                }
                                if c == b'"' {
                                    in_str = false;
                                }
                            } else {
                                match c {
                                    b'"' => in_str = true,
                                    b'{' => d += 1,
                                    b'}' => {
                                        d -= 1;
                                        if d == 0 {
                                            return Some(&json[obj_start..=i]);
                                        }
                                    }
                                    _ => {}
                                }
                            }
                            i += 1;
                        }
                    }
                }
            }
            continue;
        }
        match b {
            b'{' => depth += 1,
            b'}' => depth -= 1,
            _ => {}
        }
        i += 1;
    }
    None
}

fn find_json_field_string_span(obj: &str, key: &str) -> Option<(usize, usize)> {
    let bytes = obj.as_bytes();
    let mut i = 0usize;
    let mut depth = 0i32;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'"' {
            let s_start = i + 1;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    i += 2;
                    continue;
                }
                if bytes[i] == b'"' {
                    break;
                }
                i += 1;
            }
            if i >= bytes.len() {
                return None;
            }
            let s_end = i;
            i += 1;
            if depth == 1 && &obj[s_start..s_end] == key {
                while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                if i < bytes.len() && bytes[i] == b':' {
                    i += 1;
                    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                        i += 1;
                    }
                    if i < bytes.len() && bytes[i] == b'"' {
                        let val_start = i;
                        i += 1;
                        while i < bytes.len() {
                            if bytes[i] == b'\\' {
                                i += 2;
                                continue;
                            }
                            if bytes[i] == b'"' {
                                return Some((val_start, i + 1));
                            }
                            i += 1;
                        }
                    }
                }
            }
            continue;
        }
        match b {
            b'{' => depth += 1,
            b'}' => depth -= 1,
            _ => {}
        }
        i += 1;
    }
    None
}

/// Losslessly updates or inserts `Translate.TargetLang` in `config.json` without touching
/// any other section, key, or DPAPI-protected credential.
pub fn update_translate_target_lang_in_config_json(json: &str, target_lang: &str) -> Option<String> {
    let clean = target_lang.trim();
    if clean.is_empty() {
        return None;
    }
    let escaped: String = clean
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    if escaped.is_empty() {
        return None;
    }
    let quoted = format!("\"{}\"", escaped);
    if let Some(sec) = find_json_section_object(json, "Translate") {
        let sec_off = (sec.as_ptr() as usize) - (json.as_ptr() as usize);
        if let Some((vs, ve)) = find_json_field_string_span(sec, "TargetLang") {
            let mut out = String::with_capacity(json.len() + quoted.len());
            out.push_str(&json[..sec_off + vs]);
            out.push_str(&quoted);
            out.push_str(&json[sec_off + ve..]);
            return Some(out);
        }
        let close_pos = sec_off + sec.len() - 1;
        let has_inner = !sec[1..sec.len() - 1].trim().is_empty();
        let mut out = String::with_capacity(json.len() + quoted.len() + 24);
        out.push_str(&json[..close_pos]);
        if has_inner {
            out.push_str(", ");
        }
        out.push_str("\"TargetLang\": ");
        out.push_str(&quoted);
        out.push_str(&json[close_pos..]);
        return Some(out);
    }
    let close_brace = json.trim_end().rfind('}')?;
    let mut out = String::with_capacity(json.len() + quoted.len() + 48);
    out.push_str(&json[..close_brace]);
    if !json[..close_brace].trim_end().ends_with('{') {
        out.push(',');
    }
    out.push_str(&format!("\n  \"Translate\": {{ \"TargetLang\": {} }}\n", quoted));
    out.push_str(&json[close_brace..]);
    Some(out)
}

pub(super) fn persist_translate_target_lang(target_lang: &str) {
    let clean = target_lang.trim();
    if clean.is_empty() {
        return;
    }
    TR_CFG_CACHE.with(|c| {
        if let Ok(mut guard) = c.try_borrow_mut() {
            guard.1.target_lang = clean.to_string();
        }
    });
    if let Some(cfg_path) = default_config_path() {
        if let Ok(raw) = fs::read_to_string(&cfg_path) {
            if let Some(updated) = update_translate_target_lang_in_config_json(&raw, clean) {
                let _ = fs::write(&cfg_path, updated);
            }
        }
    }
}
