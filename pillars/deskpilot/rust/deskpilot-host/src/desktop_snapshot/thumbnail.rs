use std::collections::HashMap;
use std::ffi::c_void;
use std::fs;
use std::path::Path;
use std::ptr::null_mut;
use std::sync::{Mutex, OnceLock};

use crate::desktop::to_wide_z;

use super::normalize_ext;

// ============================================================================
// High-Resolution Desktop Icon & Real Shell Image Thumbnail Extraction
// ============================================================================

/// Computes crisp desktop icon/thumbnail extraction size for a given DPI scale (`64..=96px`).
pub fn preferred_desktop_icon_extract_px(dpi_x: f32) -> i32 {
    let safe_dpi = if dpi_x.is_finite() && dpi_x > 0.1 {
        dpi_x
    } else {
        1.0
    };
    (64.0 * safe_dpi).round().clamp(64.0, 96.0) as i32
}

/// Computes crisp desktop icon/thumbnail extraction size from the live system DPI (`64..=96px`).
pub fn system_desktop_icon_extract_px() -> i32 {
    let dpi_raw = unsafe { windows_sys::Win32::UI::HiDpi::GetDpiForSystem() };
    let dpi_x = if dpi_raw >= 96 {
        (dpi_raw as f32) / 96.0
    } else {
        1.0
    };
    preferred_desktop_icon_extract_px(dpi_x)
}

/// Returns `true` if `ext` (with or without leading `.`) is an image format eligible for
/// real Windows Shell thumbnail extraction.
pub fn is_thumbnail_image_ext(ext: &str) -> bool {
    matches!(
        normalize_ext(ext).as_str(),
        "png"
            | "jpg"
            | "jpeg"
            | "webp"
            | "bmp"
            | "gif"
            | "jfif"
            | "tif"
            | "tiff"
            | "heic"
            | "avif"
            | "ico"
    )
}

/// Returns `true` if `path` has a supported image extension for real Shell thumbnail preview.
pub fn is_thumbnail_image_path(path: &str) -> bool {
    let clean = path.trim().trim_matches('"');
    let Some(ext) = Path::new(clean).extension().and_then(|s| s.to_str()) else {
        return false;
    };
    is_thumbnail_image_ext(ext)
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ThumbnailCacheKey {
    norm_path: String,
    size_px: i32,
    modified_ns: u128,
    file_len: u64,
}

const THUMBNAIL_CACHE_MAX_ENTRIES: usize = 128;

fn thumbnail_sprite_cache() -> &'static Mutex<HashMap<ThumbnailCacheKey, crate::icons::SpritePbgra>>
{
    static CACHE: OnceLock<Mutex<HashMap<ThumbnailCacheKey, crate::icons::SpritePbgra>>> =
        OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Clears cached desktop image thumbnails so overwritten/updated images immediately reload.
pub fn invalidate_thumbnail_cache() {
    if let Ok(mut map) = thumbnail_sprite_cache().lock() {
        map.clear();
    }
}

fn file_mtime_and_len(path: &Path) -> Option<(u128, u64)> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let modified_ns = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    Some((modified_ns, meta.len()))
}

fn extract_hbitmap_to_pbgra_raw(
    hbm: windows_sys::Win32::Graphics::Gdi::HBITMAP,
) -> Option<(i32, i32, Vec<u8>)> {
    use windows_sys::Win32::Graphics::Gdi::{
        BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, GetDC, GetDIBits,
        GetObjectW, ReleaseDC,
    };

    if hbm.is_null() {
        return None;
    }
    unsafe {
        let mut bm: BITMAP = core::mem::zeroed();
        if GetObjectW(
            hbm,
            core::mem::size_of::<BITMAP>() as i32,
            &mut bm as *mut BITMAP as *mut c_void,
        ) <= 0
            || bm.bmWidth <= 0
            || bm.bmHeight <= 0
            || bm.bmWidth > 2048
            || bm.bmHeight > 2048
        {
            return None;
        }
        let w = bm.bmWidth;
        let h = bm.bmHeight;
        let screen_dc = GetDC(null_mut());
        if screen_dc.is_null() {
            return None;
        }
        let mut bi: BITMAPINFO = core::mem::zeroed();
        bi.bmiHeader.biSize = core::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bi.bmiHeader.biWidth = w;
        bi.bmiHeader.biHeight = -h; // top-down
        bi.bmiHeader.biPlanes = 1;
        bi.bmiHeader.biBitCount = 32;
        bi.bmiHeader.biCompression = BI_RGB;

        let mut buf = vec![0u8; (w as usize) * (h as usize) * 4];
        let lines = GetDIBits(
            screen_dc,
            hbm,
            0,
            h as u32,
            buf.as_mut_ptr() as *mut c_void,
            &mut bi,
            DIB_RGB_COLORS,
        );
        ReleaseDC(null_mut(), screen_dc);
        if lines == 0 {
            return None;
        }

        let has_alpha = buf.chunks_exact(4).any(|c| c[3] != 0);
        if has_alpha {
            let already_premul = buf
                .chunks_exact(4)
                .all(|c| c[0] <= c[3] && c[1] <= c[3] && c[2] <= c[3]);
            if !already_premul {
                for c in buf.chunks_exact_mut(4) {
                    let a = c[3] as u16;
                    c[0] = ((c[0] as u16 * a + 127) / 255) as u8;
                    c[1] = ((c[1] as u16 * a + 127) / 255) as u8;
                    c[2] = ((c[2] as u16 * a + 127) / 255) as u8;
                }
            }
        } else {
            let any_rgb = buf.chunks_exact(4).any(|c| c[0] != 0 || c[1] != 0 || c[2] != 0);
            if !any_rgb {
                return None;
            }
            for c in buf.chunks_exact_mut(4) {
                c[3] = 255;
            }
        }

        if buf.chunks_exact(4).any(|c| c[3] > 16) {
            Some((w, h, buf))
        } else {
            None
        }
    }
}

#[inline]
fn sample_pbgra_bilinear(src: &[u8], sw: i32, sh: i32, sx: f32, sy: f32) -> [f32; 4] {
    let cx = sx.clamp(0.0, (sw - 1) as f32);
    let cy = sy.clamp(0.0, (sh - 1) as f32);
    let x0 = cx.floor() as i32;
    let y0 = cy.floor() as i32;
    let x1 = (x0 + 1).min(sw - 1);
    let y1 = (y0 + 1).min(sh - 1);
    let fx = cx - x0 as f32;
    let fy = cy - y0 as f32;
    let w00 = (1.0 - fx) * (1.0 - fy);
    let w10 = fx * (1.0 - fy);
    let w01 = (1.0 - fx) * fy;
    let w11 = fx * fy;

    let idx = |x: i32, y: i32| ((y * sw + x) * 4) as usize;
    let i00 = idx(x0, y0);
    let i10 = idx(x1, y0);
    let i01 = idx(x0, y1);
    let i11 = idx(x1, y1);

    let mut out = [0.0f32; 4];
    for ch in 0..4 {
        out[ch] = src[i00 + ch] as f32 * w00
            + src[i10 + ch] as f32 * w10
            + src[i01 + ch] as f32 * w01
            + src[i11 + ch] as f32 * w11;
    }
    out
}

#[inline]
fn sample_pbgra_area(
    src: &[u8],
    sw: i32,
    sh: i32,
    x_start: f32,
    y_start: f32,
    x_end: f32,
    y_end: f32,
) -> [f32; 4] {
    let sx0 = (x_start.floor() as i32).clamp(0, sw - 1);
    let sy0 = (y_start.floor() as i32).clamp(0, sh - 1);
    let sx1 = ((x_end.ceil() as i32) - 1).clamp(sx0, sw - 1);
    let sy1 = ((y_end.ceil() as i32) - 1).clamp(sy0, sh - 1);
    let mut sum = [0.0f32; 4];
    let mut weight = 0.0f32;
    for y in sy0..=sy1 {
        let wy = ((y as f32 + 1.0).min(y_end) - (y as f32).max(y_start)).max(0.0);
        if wy <= 0.0 {
            continue;
        }
        for x in sx0..=sx1 {
            let wx = ((x as f32 + 1.0).min(x_end) - (x as f32).max(x_start)).max(0.0);
            let w = wx * wy;
            if w <= 0.0 {
                continue;
            }
            let off = ((y * sw + x) * 4) as usize;
            sum[0] += src[off] as f32 * w;
            sum[1] += src[off + 1] as f32 * w;
            sum[2] += src[off + 2] as f32 * w;
            sum[3] += src[off + 3] as f32 * w;
            weight += w;
        }
    }
    if weight > 1e-6 {
        [
            sum[0] / weight,
            sum[1] / weight,
            sum[2] / weight,
            sum[3] / weight,
        ]
    } else {
        sample_pbgra_bilinear(src, sw, sh, (x_start + x_end) * 0.5 - 0.5, (y_start + y_end) * 0.5 - 0.5)
    }
}

/// Scales a raw premultiplied-BGRA thumbnail proportionally ("contain") into a crisp square
/// `target_px × target_px` sprite centered inside the slot with a soft anti-aliased rounded-corner mask.
pub fn scale_and_round_thumbnail_pbgra(
    src_pbgra: &[u8],
    src_w: i32,
    src_h: i32,
    target_px: i32,
) -> Option<crate::icons::SpritePbgra> {
    if src_w <= 0 || src_h <= 0 || target_px < 16 {
        return None;
    }
    let expected = (src_w as usize).checked_mul(src_h as usize)?.checked_mul(4)?;
    if src_pbgra.len() < expected {
        return None;
    }

    let sz = target_px.clamp(16, 128);
    let max_inner = (sz as f32 - 2.0).max(14.0);
    let scale = (max_inner / src_w as f32).min(max_inner / src_h as f32);
    let fit_w = (src_w as f32 * scale).clamp(1.0, max_inner);
    let fit_h = (src_h as f32 * scale).clamp(1.0, max_inner);
    let off_x = (sz as f32 - fit_w) * 0.5;
    let off_y = (sz as f32 - fit_h) * 0.5;
    let half_w = fit_w * 0.5;
    let half_h = fit_h * 0.5;
    let cx = sz as f32 * 0.5;
    let cy = sz as f32 * 0.5;
    let radius = (fit_w.min(fit_h) * 0.16)
        .clamp(4.0, 12.0)
        .min(half_w * 0.9)
        .min(half_h * 0.9);
    let use_area = scale < 0.75;
    let inv_scale_x = src_w as f32 / fit_w;
    let inv_scale_y = src_h as f32 / fit_h;

    let mut dst = vec![0u8; (sz as usize) * (sz as usize) * 4];
    for dy in 0..sz {
        let py = dy as f32 + 0.5;
        let qy = (py - cy).abs() - (half_h - radius);
        for dx in 0..sz {
            let px = dx as f32 + 0.5;
            let qx = (px - cx).abs() - (half_w - radius);
            let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
            let inside = qx.max(qy).min(0.0);
            let sdf = outside + inside - radius;
            let mask = (0.5 - sdf).clamp(0.0, 1.0);
            if mask <= 0.0 {
                continue;
            }

            let sampled = if use_area {
                let xs0 = ((dx as f32) - off_x).max(0.0) * inv_scale_x;
                let xs1 = ((dx as f32 + 1.0) - off_x).min(fit_w) * inv_scale_x;
                let ys0 = ((dy as f32) - off_y).max(0.0) * inv_scale_y;
                let ys1 = ((dy as f32 + 1.0) - off_y).min(fit_h) * inv_scale_y;
                sample_pbgra_area(src_pbgra, src_w, src_h, xs0, ys0, xs1.max(xs0 + 1e-3), ys1.max(ys0 + 1e-3))
            } else {
                let sx = (px - off_x) * inv_scale_x - 0.5;
                let sy = (py - off_y) * inv_scale_y - 0.5;
                sample_pbgra_bilinear(src_pbgra, src_w, src_h, sx, sy)
            };

            let a = (sampled[3] * mask).round().clamp(0.0, 255.0) as u8;
            let b = (sampled[0] * mask).round().clamp(0.0, a as f32) as u8;
            let g = (sampled[1] * mask).round().clamp(0.0, a as f32) as u8;
            let r = (sampled[2] * mask).round().clamp(0.0, a as f32) as u8;
            let off = ((dy * sz + dx) * 4) as usize;
            dst[off] = b;
            dst[off + 1] = g;
            dst[off + 2] = r;
            dst[off + 3] = a;
        }
    }

    Some(crate::icons::SpritePbgra {
        w: sz,
        h: sz,
        pbgra: dst,
    })
}

/// Extracts a real Windows Shell HD thumbnail for supported desktop image files via
/// `IShellItemImageFactory::GetImage(SIIGBF_THUMBNAILONLY | SIIGBF_BIGGERSIZEOK)`,
/// cached by `(path, size_px, mtime, file_len)`. Returns `None` on non-image files or failure
/// so callers gracefully fall back to standard shell icon extraction.
pub fn extract_image_thumbnail_sprite_sized(
    path: &str,
    size_px: i32,
) -> Option<crate::icons::SpritePbgra> {
    use windows::Win32::Foundation::SIZE;
    use windows::Win32::Graphics::Gdi::DeleteObject as WinDeleteObject;
    use windows::Win32::UI::Shell::{
        IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_BIGGERSIZEOK,
        SIIGBF_THUMBNAILONLY,
    };
    use windows::core::PCWSTR;
    use windows_sys::Win32::Graphics::Gdi::HBITMAP;

    let clean = path.trim().trim_matches('"');
    if clean.is_empty() || !is_thumbnail_image_path(clean) {
        return None;
    }
    let (modified_ns, file_len) = file_mtime_and_len(Path::new(clean))?;
    let sz = size_px.clamp(64, 96);
    let cache_key = ThumbnailCacheKey {
        norm_path: clean.replace('/', "\\").to_lowercase(),
        size_px: sz,
        modified_ns,
        file_len,
    };
    if let Some(hit) = thumbnail_sprite_cache()
        .lock()
        .ok()
        .and_then(|map| map.get(&cache_key).cloned())
    {
        return Some(hit);
    }

    let _com = crate::icons::ComGuard::init_sta();
    let wide = to_wide_z(clean);
    let raw = unsafe {
        let factory: IShellItemImageFactory =
            SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None).ok()?;
        let hbm = factory
            .GetImage(
                SIZE { cx: sz, cy: sz },
                SIIGBF_THUMBNAILONLY | SIIGBF_BIGGERSIZEOK,
            )
            .ok()?;
        let extracted = extract_hbitmap_to_pbgra_raw(hbm.0 as HBITMAP);
        let _ = WinDeleteObject(hbm.into());
        extracted
    }?;

    let sprite = scale_and_round_thumbnail_pbgra(&raw.2, raw.0, raw.1, sz)?;
    if let Ok(mut map) = thumbnail_sprite_cache().lock() {
        if map.len() >= THUMBNAIL_CACHE_MAX_ENTRIES {
            map.clear();
        }
        map.insert(cache_key, sprite.clone());
    }
    Some(sprite)
}

/// Unified high-res desktop item sprite extractor (`64..=96px`):
/// prefers real Shell image thumbnails for image extensions, gracefully falling back to
/// `icons::extract_file_icon_sprite_sized` (`IShellItemImageFactory(SIIGBF_ICONONLY)` -> `SHGetFileInfoW`).
pub fn extract_desktop_item_sprite_sized(
    path: &str,
    size_px: i32,
) -> Option<crate::icons::SpritePbgra> {
    let sz = size_px.clamp(64, 96);
    if is_thumbnail_image_path(path) {
        if let Some(thumb) = extract_image_thumbnail_sprite_sized(path, sz) {
            return Some(thumb);
        }
    }
    crate::icons::extract_file_icon_sprite_sized(path, sz)
}
