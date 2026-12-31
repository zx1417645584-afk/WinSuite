//! High-fidelity Windows Shell / Stock / EXE 32-bit premultiplied-BGRA icon extraction
//! and smooth bilinear sprite compositor shared by Tray, Floating Dock, and TopSystemBar.
//! Zero flat colored placeholder circles; zero GDI/HICON handle leaks.

use std::collections::HashMap;
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use std::sync::{Mutex, OnceLock};

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetDIBits, GetObjectW, HBITMAP, ReleaseDC,
    SelectObject,
};
use windows_sys::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::SystemInformation::{GetSystemDirectoryW, GetWindowsDirectoryW};
use windows_sys::Win32::UI::Shell::{
    ExtractIconExW, FO_DELETE, FOF_ALLOWUNDO, FOF_NOERRORUI, FOF_SILENT, SHEmptyRecycleBinW,
    SHFILEINFOW, SHFILEOPSTRUCTW, SHFileOperationW, SHGFI_ICON, SHGFI_LARGEICON, SHGSI_ICON,
    SHGSI_LARGEICON, SHGetFileInfoW, SHGetStockIconInfo, SHQUERYRBINFO, SHQueryRecycleBinW,
    SHSTOCKICONINFO,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DI_NORMAL, DestroyIcon, DrawIconEx, GetIconInfo, GetSystemMetrics, HICON, ICONINFO,
    IDI_APPLICATION, IMAGE_ICON, LR_DEFAULTCOLOR, LoadIconW, LoadImageW, SM_CXSMICON, SM_CYSMICON,
};

use crate::desktop::to_wide_z;
use crate::ipc;

/// RAII thread-level COM initializer safe for both UI (STA) and worker (uninitialized / MTA) threads.
/// Only invokes `CoUninitialize` when this guard itself initialized COM (`S_OK` or `S_FALSE`).
pub struct ComGuard {
    should_uninit: bool,
}

impl ComGuard {
    pub fn init_sta() -> Self {
        let hr = unsafe { CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED as u32) };
        // S_OK (0) or S_FALSE (1) means COM was initialized by us and must be balanced.
        // RPC_E_CHANGED_MODE (0x80010106) means thread is already MTA; do NOT call CoUninitialize.
        Self {
            should_uninit: hr == 0 || hr == 1,
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            unsafe { CoUninitialize() };
        }
    }
}

/// Resolves the Windows system directory (e.g. `C:\Windows\System32`) dynamically without hardcoded drive letters.
pub fn system32_dir() -> PathBuf {
    let mut buf = [0u16; 260];
    let len = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
    if len > 0 && len < buf.len() {
        return PathBuf::from(String::from_utf16_lossy(&buf[..len]));
    }
    if let Ok(sr) = std::env::var("SystemRoot") {
        return PathBuf::from(sr).join("System32");
    }
    PathBuf::from("System32")
}

/// Resolves the Windows root directory (e.g. `C:\Windows`) dynamically without hardcoded drive letters.
pub fn windows_dir() -> PathBuf {
    let mut buf = [0u16; 260];
    let len = unsafe { GetWindowsDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
    if len > 0 && len < buf.len() {
        return PathBuf::from(String::from_utf16_lossy(&buf[..len]));
    }
    if let Ok(sr) = std::env::var("SystemRoot") {
        return PathBuf::from(sr);
    }
    PathBuf::from("Windows")
}

/// Moves one or more files/folders safely to the Windows Recycle Bin (`FO_DELETE | FOF_ALLOWUNDO`).
pub fn send_files_to_recycle_bin(paths: &[String]) -> bool {
    let mut wide_list: Vec<u16> = Vec::new();
    let mut count = 0usize;
    for p in paths {
        let clean = p.trim().trim_matches('"');
        if clean.is_empty() {
            continue;
        }
        wide_list.extend(clean.encode_utf16());
        wide_list.push(0);
        count += 1;
    }
    if count == 0 {
        return false;
    }
    wide_list.push(0); // double null-terminated as required by SHFILEOPSTRUCTW

    let _com = ComGuard::init_sta();
    let mut op: SHFILEOPSTRUCTW = unsafe { core::mem::zeroed() };
    op.wFunc = FO_DELETE;
    op.pFrom = wide_list.as_ptr();
    op.fFlags = (FOF_ALLOWUNDO | FOF_SILENT | FOF_NOERRORUI) as u16;
    let rc = unsafe { SHFileOperationW(&mut op) };
    rc == 0 && op.fAnyOperationsAborted == 0
}

/// Empties the Windows Recycle Bin with standard confirmation dialog.
pub fn empty_recycle_bin(owner_hwnd: HWND) -> bool {
    let _com = ComGuard::init_sta();
    let hr = unsafe { SHEmptyRecycleBinW(owner_hwnd, null(), 0) };
    hr == 0
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortcutDetails {
    pub target: String,
    pub arguments: String,
    pub working_dir: String,
    pub show_cmd: u16,
}

fn icon_sprite_cache() -> &'static Mutex<HashMap<(String, i32), SpritePbgra>> {
    static CACHE: OnceLock<Mutex<HashMap<(String, i32), SpritePbgra>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

const ICON_CACHE_MAX_ENTRIES: usize = 128;

fn cache_get_sprite(key: &(String, i32)) -> Option<SpritePbgra> {
    icon_sprite_cache().lock().ok()?.get(key).cloned()
}

fn cache_put_sprite(key: (String, i32), sp: &SpritePbgra) {
    if let Ok(mut map) = icon_sprite_cache().lock() {
        if map.len() >= ICON_CACHE_MAX_ENTRIES {
            map.clear();
        }
        map.insert(key, sp.clone());
    }
}

// Windows SHSTOCKICONID constants (matching TopSystemBarWindow.cs & IconService.cs)
const SIID_DOCASSOC: i32 = 1;
const SIID_APPLICATION: i32 = 2;
const SIID_FOLDER: i32 = 3;
const SIID_WORLD: i32 = 17;
const SIID_RECYCLER: i32 = 31;
const SIID_RECYCLERFULL: i32 = 32;
const SIID_DESKTOP: i32 = 34;
const SIID_LOCK: i32 = 47;
const SIID_STACK: i32 = 55;
const SIID_IMAGEFILES: i32 = 72;
const SIID_DESKTOPPC: i32 = 94;
const SIID_SETTINGS: i32 = 106;
const SIID_USERS: i32 = 123;

#[derive(Clone)]
pub struct SpritePbgra {
    pub w: i32,
    pub h: i32,
    pub pbgra: Vec<u8>,
}

/// Loads the real DeskPilot brand icon from our own embedded PE resource (ID 1) first,
/// falling back to sibling `DeskPilot.exe` if needed. Returns `(hicon, should_destroy)`.
pub fn load_tray_brand_hicon() -> (HICON, bool) {
    unsafe {
        let hmod = GetModuleHandleW(null());
        if !hmod.is_null() {
            let cx = GetSystemMetrics(SM_CXSMICON).max(16);
            let cy = GetSystemMetrics(SM_CYSMICON).max(16);
            let h = LoadImageW(hmod, 1 as *const u16, IMAGE_ICON, cx, cy, LR_DEFAULTCOLOR) as HICON;
            if !h.is_null() {
                return (h, true);
            }
        }
    }
    if let Some(exe) = ipc::find_console_exe() {
        let w = to_wide_z(&exe.to_string_lossy());
        let mut small: HICON = null_mut();
        let mut large: HICON = null_mut();
        let count = unsafe { ExtractIconExW(w.as_ptr(), 0, &mut large, &mut small, 1) };
        if count > 0 {
            if !small.is_null() {
                if !large.is_null() {
                    unsafe { DestroyIcon(large) };
                }
                return (small, true);
            }
            if !large.is_null() {
                return (large, true);
            }
        }
    }
    (unsafe { LoadIconW(null_mut(), IDI_APPLICATION) }, false)
}

/// Queries live Windows Recycle Bin state (empty vs full).
pub fn is_recycle_bin_full() -> bool {
    let mut info: SHQUERYRBINFO = unsafe { core::mem::zeroed() };
    info.cbSize = core::mem::size_of::<SHQUERYRBINFO>() as u32;
    let hr = unsafe { SHQueryRecycleBinW(null(), &mut info) };
    hr == 0 && info.i64NumItems > 0
}

/// Converts any Win32 `HICON` (32-bit alpha, legacy 24-bit+mask, or monochrome) into a crisp
/// top-down 32-bit premultiplied-BGRA sprite via dual-background `DrawIconEx` alpha recovery.
pub fn extract_hicon_to_sprite(hicon: HICON) -> Option<SpritePbgra> {
    if hicon.is_null() {
        return None;
    }
    unsafe {
        let mut target_w = 48i32;
        let mut target_h = 48i32;
        let mut ii: ICONINFO = core::mem::zeroed();
        if GetIconInfo(hicon, &mut ii) != 0 {
            if !ii.hbmColor.is_null() {
                let mut bm: BITMAP = core::mem::zeroed();
                if GetObjectW(
                    ii.hbmColor,
                    core::mem::size_of::<BITMAP>() as i32,
                    &mut bm as *mut BITMAP as *mut _,
                ) > 0
                    && bm.bmWidth > 0
                    && bm.bmHeight > 0
                {
                    target_w = bm.bmWidth.clamp(16, 128);
                    target_h = bm.bmHeight.clamp(16, 128);
                }
                DeleteObject(ii.hbmColor);
            }
            if !ii.hbmMask.is_null() {
                DeleteObject(ii.hbmMask);
            }
        }

        let screen_dc = GetDC(null_mut());
        if screen_dc.is_null() {
            return None;
        }
        let mem_dc = CreateCompatibleDC(screen_dc);
        ReleaseDC(null_mut(), screen_dc);
        if mem_dc.is_null() {
            return None;
        }

        let mut bi: BITMAPINFO = core::mem::zeroed();
        bi.bmiHeader.biSize = core::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bi.bmiHeader.biWidth = target_w;
        bi.bmiHeader.biHeight = -target_h; // top-down
        bi.bmiHeader.biPlanes = 1;
        bi.bmiHeader.biBitCount = 32;
        bi.bmiHeader.biCompression = BI_RGB;

        let mut bits: *mut core::ffi::c_void = null_mut();
        let hbm = CreateDIBSection(mem_dc, &bi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        if hbm.is_null() || bits.is_null() {
            if !hbm.is_null() {
                DeleteObject(hbm as _);
            }
            DeleteDC(mem_dc);
            return None;
        }

        let byte_len = (target_w as usize) * (target_h as usize) * 4;
        let old_bm = SelectObject(mem_dc, hbm as _);

        // Pass 1: Draw onto zeroed (black) DIB
        core::ptr::write_bytes(bits as *mut u8, 0, byte_len);
        let ok1 = DrawIconEx(mem_dc, 0, 0, hicon, target_w, target_h, 0, null_mut(), DI_NORMAL) != 0;
        let mut px_black = if ok1 {
            core::slice::from_raw_parts(bits as *const u8, byte_len).to_vec()
        } else {
            Vec::new()
        };

        let result = if !px_black.is_empty() {
            let has_alpha = px_black.chunks_exact(4).any(|c| c[3] != 0);
            if has_alpha {
                for c in px_black.chunks_exact_mut(4) {
                    let a = c[3];
                    c[0] = c[0].min(a);
                    c[1] = c[1].min(a);
                    c[2] = c[2].min(a);
                }
            } else {
                // Pass 2: Legacy/monochrome icon with 0 alpha -> recover exact alpha against white DIB
                core::ptr::write_bytes(bits as *mut u8, 0xFF, byte_len);
                let ok2 =
                    DrawIconEx(mem_dc, 0, 0, hicon, target_w, target_h, 0, null_mut(), DI_NORMAL) != 0;
                if ok2 {
                    let px_white = core::slice::from_raw_parts(bits as *const u8, byte_len);
                    for (b, w) in px_black.chunks_exact_mut(4).zip(px_white.chunks_exact(4)) {
                        let diff_b = w[0].saturating_sub(b[0]) as u16;
                        let diff_g = w[1].saturating_sub(b[1]) as u16;
                        let diff_r = w[2].saturating_sub(b[2]) as u16;
                        let avg_inv = (diff_b + diff_g + diff_r + 1) / 3;
                        let a = 255u8.saturating_sub(avg_inv.min(255) as u8);
                        b[0] = b[0].min(a);
                        b[1] = b[1].min(a);
                        b[2] = b[2].min(a);
                        b[3] = a;
                    }
                }
            }

            if px_black.chunks_exact(4).any(|c| c[3] > 16) {
                Some(SpritePbgra {
                    w: target_w,
                    h: target_h,
                    pbgra: px_black,
                })
            } else {
                None
            }
        } else {
            None
        };

        SelectObject(mem_dc, old_bm);
        DeleteObject(hbm as _);
        DeleteDC(mem_dc);
        result
    }
}

pub fn extract_stock_icon_sprite(siid: i32) -> Option<SpritePbgra> {
    let mut sii: SHSTOCKICONINFO = unsafe { core::mem::zeroed() };
    sii.cbSize = core::mem::size_of::<SHSTOCKICONINFO>() as u32;
    let hr = unsafe { SHGetStockIconInfo(siid, SHGSI_ICON | SHGSI_LARGEICON, &mut sii) };
    if hr != 0 || sii.hIcon.is_null() {
        return None;
    }
    let sp = extract_hicon_to_sprite(sii.hIcon);
    unsafe { DestroyIcon(sii.hIcon) };
    sp
}

pub fn extract_exe_icon_sprite(path: &str, icon_index: i32) -> Option<SpritePbgra> {
    let w = to_wide_z(path);
    let mut large: HICON = null_mut();
    let count = unsafe { ExtractIconExW(w.as_ptr(), icon_index, &mut large, null_mut(), 1) };
    if count == 0 || large.is_null() {
        return None;
    }
    let sp = extract_hicon_to_sprite(large);
    unsafe { DestroyIcon(large) };
    sp
}

/// Normalizes excessive transparent padding around legacy `.exe`/`.lnk` shell icons so all
/// desktop icons share a uniform perceived visual footprint (~88% fill with 6% uniform margin).
fn normalize_sprite_alpha_bbox(w: u32, h: u32, bgra: Vec<u8>) -> Vec<u8> {
    let expected_len = (w as usize).saturating_mul(h as usize).saturating_mul(4);
    if w < 4 || h < 4 || bgra.len() != expected_len {
        return bgra;
    }

    let mut min_x = w;
    let mut min_y = h;
    let mut max_x = 0u32;
    let mut max_y = 0u32;
    let mut found = false;

    for y in 0..h {
        let row_off = (y as usize) * (w as usize) * 4;
        for x in 0..w {
            let a = bgra[row_off + (x as usize) * 4 + 3];
            if a >= 16 {
                if x < min_x {
                    min_x = x;
                }
                if y < min_y {
                    min_y = y;
                }
                if x > max_x {
                    max_x = x;
                }
                if y > max_y {
                    max_y = y;
                }
                found = true;
            }
        }
    }

    if !found {
        return bgra;
    }

    let bbox_w = max_x - min_x + 1;
    let bbox_h = max_y - min_y + 1;
    if bbox_w == 0 || bbox_h == 0 {
        return bgra;
    }

    let max_ratio = (bbox_w as f32 / w as f32).max(bbox_h as f32 / h as f32);
    if !(max_ratio > 0.12 && max_ratio < 0.78) {
        return bgra;
    }

    let target_w = w as f32 * 0.88;
    let target_h = h as f32 * 0.88;
    let scale = (target_w / bbox_w as f32).min(target_h / bbox_h as f32);
    let dst_w = (bbox_w as f32 * scale).max(1.0);
    let dst_h = (bbox_h as f32 * scale).max(1.0);
    let dst_x0 = (w as f32 - dst_w) * 0.5;
    let dst_y0 = (h as f32 - dst_h) * 0.5;

    let mut out = vec![0u8; expected_len];
    let min_xf = min_x as f32;
    let max_xf = max_x as f32;
    let min_yf = min_y as f32;
    let max_yf = max_y as f32;
    let bbox_wf = bbox_w as f32;
    let bbox_hf = bbox_h as f32;

    for dy in 0..h {
        let v = (dy as f32 + 0.5 - dst_y0) / dst_h;
        if !(0.0..=1.0).contains(&v) {
            continue;
        }
        let src_y = (min_yf + v * bbox_hf - 0.5).clamp(min_yf, max_yf);
        let y0 = src_y.floor() as u32;
        let y1 = (y0 + 1).min(max_y);
        let fy = (src_y - y0 as f32).clamp(0.0, 1.0);
        let iy = 1.0 - fy;

        for dx in 0..w {
            let u = (dx as f32 + 0.5 - dst_x0) / dst_w;
            if !(0.0..=1.0).contains(&u) {
                continue;
            }
            let src_x = (min_xf + u * bbox_wf - 0.5).clamp(min_xf, max_xf);
            let x0 = src_x.floor() as u32;
            let x1 = (x0 + 1).min(max_x);
            let fx = (src_x - x0 as f32).clamp(0.0, 1.0);
            let ix = 1.0 - fx;

            let o00 = ((y0 as usize) * (w as usize) + (x0 as usize)) * 4;
            let o10 = ((y0 as usize) * (w as usize) + (x1 as usize)) * 4;
            let o01 = ((y1 as usize) * (w as usize) + (x0 as usize)) * 4;
            let o11 = ((y1 as usize) * (w as usize) + (x1 as usize)) * 4;

            let w00 = ix * iy;
            let w10 = fx * iy;
            let w01 = ix * fy;
            let w11 = fx * fy;

            let a = (bgra[o00 + 3] as f32 * w00
                + bgra[o10 + 3] as f32 * w10
                + bgra[o01 + 3] as f32 * w01
                + bgra[o11 + 3] as f32 * w11)
                .round()
                .clamp(0.0, 255.0) as u8;
            if a == 0 {
                continue;
            }
            let af = a as f32;
            let b = (bgra[o00] as f32 * w00
                + bgra[o10] as f32 * w10
                + bgra[o01] as f32 * w01
                + bgra[o11] as f32 * w11)
                .round()
                .clamp(0.0, af) as u8;
            let g = (bgra[o00 + 1] as f32 * w00
                + bgra[o10 + 1] as f32 * w10
                + bgra[o01 + 1] as f32 * w01
                + bgra[o11 + 1] as f32 * w11)
                .round()
                .clamp(0.0, af) as u8;
            let r = (bgra[o00 + 2] as f32 * w00
                + bgra[o10 + 2] as f32 * w10
                + bgra[o01 + 2] as f32 * w01
                + bgra[o11 + 2] as f32 * w11)
                .round()
                .clamp(0.0, af) as u8;

            let doff = ((dy as usize) * (w as usize) + (dx as usize)) * 4;
            out[doff] = b;
            out[doff + 1] = g;
            out[doff + 2] = r;
            out[doff + 3] = a;
        }
    }

    out
}

/// Converts a 32-bit `HBITMAP` (from `IShellItemImageFactory`) into top-down premultiplied BGRA.
fn extract_hbitmap_to_sprite(hbm: HBITMAP) -> Option<SpritePbgra> {
    if hbm.is_null() {
        return None;
    }
    unsafe {
        let mut bm: BITMAP = core::mem::zeroed();
        if GetObjectW(
            hbm as _,
            core::mem::size_of::<BITMAP>() as i32,
            &mut bm as *mut BITMAP as *mut _,
        ) <= 0
            || bm.bmWidth <= 0
            || bm.bmHeight <= 0
        {
            return None;
        }
        let w = bm.bmWidth.clamp(16, 256);
        let h = bm.bmHeight.clamp(16, 256);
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
            buf.as_mut_ptr() as *mut _,
            &mut bi,
            DIB_RGB_COLORS,
        );
        ReleaseDC(null_mut(), screen_dc);
        if lines == 0 {
            return None;
        }

        let has_alpha = buf.chunks_exact(4).any(|c| c[3] != 0);
        if has_alpha {
            // Ensure premultiplied BGRA invariant (c <= a). Note: IShellItemImageFactory returns
            // straight ARGB/BGRA or premultiplied BGRA depending on shell handler; premultiply if needed.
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
            // Opaque fallback when shell returned 32bpp without alpha
            let any_rgb = buf.chunks_exact(4).any(|c| c[0] != 0 || c[1] != 0 || c[2] != 0);
            if !any_rgb {
                return None;
            }
            for c in buf.chunks_exact_mut(4) {
                c[3] = 255;
            }
        }
        if buf.chunks_exact(4).any(|c| c[3] > 16) {
            let normalized = normalize_sprite_alpha_bbox(w as u32, h as u32, buf);
            Some(SpritePbgra { w, h, pbgra: normalized })
        } else {
            None
        }
    }
}

/// Extracts crisp 48-128px shell icon/thumbnail via COM `IShellItemImageFactory` (supports
/// file paths, `.lnk`, folders, and `shell:::{CLSID}` virtual shell targets).
pub fn extract_shell_item_image_sprite(parsing_name: &str, size_px: i32) -> Option<SpritePbgra> {
    use windows::Win32::Foundation::SIZE;
    use windows::Win32::Graphics::Gdi::DeleteObject as WinDeleteObject;
    use windows::Win32::UI::Shell::{
        IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_BIGGERSIZEOK, SIIGBF_ICONONLY,
    };
    use windows::core::PCWSTR;

    let clean = parsing_name.trim().trim_matches('"');
    if clean.is_empty() {
        return None;
    }
    let _com = ComGuard::init_sta();
    let sz = size_px.clamp(32, 128);
    let wide = to_wide_z(clean);
    unsafe {
        let factory: IShellItemImageFactory =
            SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None).ok()?;
        let hbm = factory
            .GetImage(SIZE { cx: sz, cy: sz }, SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK)
            .ok()?;
        let sp = extract_hbitmap_to_sprite(hbm.0 as HBITMAP);
        let _ = WinDeleteObject(hbm.into());
        sp
    }
}

pub fn extract_file_icon_sprite(path: &str) -> Option<SpritePbgra> {
    extract_file_icon_sprite_sized(path, 64)
}

/// High-DPI aware file/shortcut/folder icon extractor (48–128px via `IShellItemImageFactory`
/// with automatic `SHGetFileInfoW` fallback and bounded cache).
pub fn extract_file_icon_sprite_sized(path: &str, size_px: i32) -> Option<SpritePbgra> {
    let clean = path.trim().trim_matches('"');
    if clean.is_empty() {
        return None;
    }
    let sz = size_px.clamp(32, 128);
    let cache_key = (clean.to_ascii_lowercase(), sz);
    if let Some(hit) = cache_get_sprite(&cache_key) {
        return Some(hit);
    }

    let _com = ComGuard::init_sta();
    if let Some(sp) = extract_shell_item_image_sprite(clean, sz) {
        cache_put_sprite(cache_key, &sp);
        return Some(sp);
    }

    let w = to_wide_z(clean);
    let mut sfi: SHFILEINFOW = unsafe { core::mem::zeroed() };
    let ok = unsafe {
        SHGetFileInfoW(
            w.as_ptr(),
            0,
            &mut sfi,
            core::mem::size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON,
        )
    };
    if ok == 0 || sfi.hIcon.is_null() {
        return None;
    }
    let sp = extract_hicon_to_sprite(sfi.hIcon);
    unsafe { DestroyIcon(sfi.hIcon) };
    if let Some(ref s) = sp {
        cache_put_sprite(cache_key, s);
    }
    sp
}

#[inline]
fn over_premul_f32(dst: &mut (f32, f32, f32, f32), sr: f32, sg: f32, sb: f32, sa: f32) {
    if sa <= 0.0 {
        return;
    }
    let inv = 1.0 - sa;
    dst.0 = sr * sa + dst.0 * inv;
    dst.1 = sg * sa + dst.1 * inv;
    dst.2 = sb * sa + dst.2 * inv;
    dst.3 = sa + dst.3 * inv;
}

#[inline]
fn sdf_drop_shadow_alpha(d_shadow: f32, blur_px: f32, max_opacity: f32) -> f32 {
    if d_shadow <= 0.0 {
        max_opacity
    } else {
        let t = d_shadow / blur_px.max(0.5);
        if t > 3.5 {
            0.0
        } else {
            max_opacity * (-t * t * 0.85).exp()
        }
    }
}

/// Anti-aliased borderless 3×3 white Launchpad glyph matching WPF `BuildLaunchpadGridIcon` 1:1
/// (72% viewport inside slot, pure white rounded squares, subtle contact shadow, zero dark box).
fn make_launchpad_grid_sprite(size: i32) -> SpritePbgra {
    let s = size.max(32);
    let mut px = vec![0u8; (s * s * 4) as usize];
    let scale = s as f32 / 48.0;
    // Exact 1:1 WPF `BuildLaunchpadGridIcon` geometry: 96×96 canvas inside 0.72×slot Viewbox
    let u = (s as f32) * 0.72 / 96.0;
    let orig = (s as f32 - 96.0 * u) * 0.5;
    let half_cell = 11.0 * u;
    let rad = 6.0 * u;
    let sh_dy = 1.3 * scale;
    let sh_blur = 2.2 * scale;

    let mut centers = [(0.0f32, 0.0f32); 9];
    for row in 0..3 {
        for col in 0..3 {
            centers[row * 3 + col] = (
                orig + (17.0 + col as f32 * 31.0) * u,
                orig + (17.0 + row as f32 * 31.0) * u,
            );
        }
    }

    for y in 0..s {
        for x in 0..s {
            let fx = x as f32 + 0.5;
            let fy = y as f32 + 0.5;
            let mut d_fg = f32::MAX;
            let mut d_sh = f32::MAX;
            for &(cx, cy) in &centers {
                let df = rounded_box_sdf(fx - cx, fy - cy, half_cell, half_cell, rad);
                if df < d_fg {
                    d_fg = df;
                }
                let ds = rounded_box_sdf(fx - cx, (fy - sh_dy) - cy, half_cell, half_cell, rad);
                if ds < d_sh {
                    d_sh = ds;
                }
            }

            let mut acc = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
            let sh_a = sdf_drop_shadow_alpha(d_sh, sh_blur, 0.30);
            if sh_a > 0.002 {
                over_premul_f32(&mut acc, 12.0, 18.0, 30.0, sh_a);
            }

            let fg_cov = (0.55 - d_fg).clamp(0.0, 1.0);
            if fg_cov > 0.0 {
                over_premul_f32(&mut acc, 255.0, 255.0, 255.0, fg_cov * 0.99);
            }

            let off = ((y * s + x) * 4) as usize;
            let au = (acc.3 * 255.0).round().clamp(0.0, 255.0) as u8;
            px[off] = acc.2.round().clamp(0.0, au as f32) as u8;
            px[off + 1] = acc.1.round().clamp(0.0, au as f32) as u8;
            px[off + 2] = acc.0.round().clamp(0.0, au as f32) as u8;
            px[off + 3] = au;
        }
    }
    SpritePbgra { w: s, h: s, pbgra: px }
}

/// Anti-aliased borderless dual-pill-slider Control Center glyph matching WPF `BuildControlCenterToggleIcon` 1:1
/// (76% viewport inside slot, translucent white pill tracks, slate circular knobs, subtle contact shadow).
fn make_control_center_sprite(size: i32) -> SpritePbgra {
    let s = size.max(32);
    let mut px = vec![0u8; (s * s * 4) as usize];
    let scale = s as f32 / 48.0;
    // Exact 1:1 WPF `BuildControlCenterToggleIcon` geometry: 96×96 canvas inside 0.76×slot Viewbox
    let u = (s as f32) * 0.76 / 96.0;
    let orig = (s as f32 - 96.0 * u) * 0.5;
    let cx = orig + 48.0 * u;
    let track_half_w = 39.0 * u;
    let track_half_h = 14.0 * u;
    let top_cy = orig + 28.0 * u;
    let bot_cy = orig + 68.0 * u;
    let k1_cx = orig + 23.0 * u;
    let k2_cx = orig + 73.0 * u;
    let knob_r = 10.0 * u;
    let sh_dy = 1.3 * scale;
    let sh_blur = 2.2 * scale;
    let track_alpha = 228.0 / 255.0;

    for y in 0..s {
        for x in 0..s {
            let fx = x as f32 + 0.5;
            let fy = y as f32 + 0.5;

            let d_t1_sh = rounded_box_sdf(fx - cx, (fy - sh_dy) - top_cy, track_half_w, track_half_h, track_half_h);
            let d_t2_sh = rounded_box_sdf(fx - cx, (fy - sh_dy) - bot_cy, track_half_w, track_half_h, track_half_h);
            let d_sh = d_t1_sh.min(d_t2_sh);

            let mut acc = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
            let sh_a = sdf_drop_shadow_alpha(d_sh, sh_blur, 0.30);
            if sh_a > 0.002 {
                over_premul_f32(&mut acc, 12.0, 18.0, 30.0, sh_a);
            }

            // Track 1 (top, knob left) & Track 2 (bottom, knob right): clean translucent white pills
            let d_t1 = rounded_box_sdf(fx - cx, fy - top_cy, track_half_w, track_half_h, track_half_h);
            let d_t2 = rounded_box_sdf(fx - cx, fy - bot_cy, track_half_w, track_half_h, track_half_h);
            let track_cov = (0.55 - d_t1.min(d_t2)).clamp(0.0, 1.0);
            if track_cov > 0.0 {
                over_premul_f32(&mut acc, 255.0, 255.0, 255.0, track_cov * track_alpha);
            }

            // Circular knobs: dark slate RGB(42, 48, 60) matching WPF exactly
            let d_k1 = ((fx - k1_cx).powi(2) + (fy - top_cy).powi(2)).sqrt() - knob_r;
            let d_k2 = ((fx - k2_cx).powi(2) + (fy - bot_cy).powi(2)).sqrt() - knob_r;
            let knob_cov = (0.55 - d_k1.min(d_k2)).clamp(0.0, 1.0);
            if knob_cov > 0.0 {
                over_premul_f32(&mut acc, 42.0, 48.0, 60.0, knob_cov);
            }

            let off = ((y * s + x) * 4) as usize;
            let au = (acc.3 * 255.0).round().clamp(0.0, 255.0) as u8;
            px[off] = acc.2.round().clamp(0.0, au as f32) as u8;
            px[off + 1] = acc.1.round().clamp(0.0, au as f32) as u8;
            px[off + 2] = acc.0.round().clamp(0.0, au as f32) as u8;
            px[off + 3] = au;
        }
    }
    SpritePbgra { w: s, h: s, pbgra: px }
}

fn rounded_box_sdf(px: f32, py: f32, half_w: f32, half_h: f32, rad: f32) -> f32 {
    let r = rad.min(half_w).min(half_h);
    let qx = px.abs() - (half_w - r);
    let qy = py.abs() - (half_h - r);
    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - r
}

/// Anti-aliased 48x48 vector Power button sprite matching `DockBarWindow.Visuals.cs` `BuildPowerVectorIcon`.
fn make_power_button_sprite(size: i32) -> SpritePbgra {
    let s = size.max(32);
    let mut px = vec![0u8; (s * s * 4) as usize];
    let cx = s as f32 * 0.5;
    let cy = s as f32 * 0.5;
    let disc_r = s as f32 * 0.43;
    let ring_r = s as f32 * 0.255;
    let stroke_half = (s as f32 * 0.044).max(1.6);

    for y in 0..s {
        for x in 0..s {
            let dx = x as f32 + 0.5 - cx;
            let dy = y as f32 + 0.5 - cy;
            let dist = (dx * dx + dy * dy).sqrt();

            // Dark slate glass disc with subtle outer border
            let disc_cov = (disc_r - dist + 0.7).clamp(0.0, 1.0);
            let mut r = 0.0f32;
            let mut g = 0.0f32;
            let mut b = 0.0f32;
            let mut a = 0.0f32;
            if disc_cov > 0.0 {
                let rim = (1.0 - ((disc_r - dist).abs() / 1.4).clamp(0.0, 1.0)) * 0.35;
                let grad = (1.0 - (y as f32 / s as f32)) * 18.0;
                r = 26.0 + grad + rim * 120.0;
                g = 34.0 + grad + rim * 130.0;
                b = 48.0 + grad + rim * 150.0;
                a = disc_cov * 0.88;
            }

            // Power ring arc (open at top ±36 deg)
            let ang = dx.atan2(-dy).abs(); // 0 at top
            let arc_dist = if ang >= 0.62 {
                (dist - ring_r).abs()
            } else {
                let gx = ring_r * 0.62f32.sin();
                let gy = -ring_r * 0.62f32.cos();
                ((dx.abs() - gx).powi(2) + (dy - gy).powi(2)).sqrt()
            };

            // Vertical power stem at top center (dx == 0, dy in [-ring_r*1.12 .. -ring_r*0.18])
            let stem_y0 = -ring_r * 1.12;
            let stem_y1 = -ring_r * 0.14;
            let stem_dy = dy - dy.clamp(stem_y0, stem_y1);
            let stem_dist = (dx * dx + stem_dy * stem_dy).sqrt();

            let glyph_dist = arc_dist.min(stem_dist);
            let glyph_cov = (stroke_half - glyph_dist + 0.6).clamp(0.0, 1.0);
            if glyph_cov > 0.0 {
                // Coral-white luminous power stroke
                let gr = 248.0f32;
                let gg = 244.0f32;
                let gb = 246.0f32;
                let out_a = glyph_cov + a * (1.0 - glyph_cov);
                if out_a > 1e-4 {
                    r = (gr * glyph_cov + r * a * (1.0 - glyph_cov)) / out_a;
                    g = (gg * glyph_cov + g * a * (1.0 - glyph_cov)) / out_a;
                    b = (gb * glyph_cov + b * a * (1.0 - glyph_cov)) / out_a;
                    a = out_a;
                }
            }

            let off = ((y * s + x) * 4) as usize;
            let au = (a * 255.0).round().clamp(0.0, 255.0) as u8;
            px[off] = (b * a).round().clamp(0.0, au as f32) as u8;
            px[off + 1] = (g * a).round().clamp(0.0, au as f32) as u8;
            px[off + 2] = (r * a).round().clamp(0.0, au as f32) as u8;
            px[off + 3] = au;
        }
    }
    SpritePbgra { w: s, h: s, pbgra: px }
}

/// Resolves a `.lnk` Windows shortcut's target path, arguments, working directory, and show command
/// via COM `IShellLinkW` with automatic thread-level COM initialization.
pub fn resolve_shortcut_details(lnk_path: &str) -> Option<ShortcutDetails> {
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, IPersistFile, STGM_READ};
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
    use windows::core::{Interface, PCWSTR};

    let clean = lnk_path.trim().trim_matches('"');
    if clean.is_empty() {
        return None;
    }
    let _com = ComGuard::init_sta();
    let wide = to_wide_z(clean);
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let pf: IPersistFile = link.cast().ok()?;
        pf.Load(PCWSTR(wide.as_ptr()), STGM_READ).ok()?;

        let mut buf = [0u16; 1024];
        if link
            .GetPath(&mut buf, core::ptr::null_mut(), 0)
            .is_err()
        {
            return None;
        }
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let target = String::from_utf16_lossy(&buf[..end]).trim().to_string();
        if target.is_empty() {
            return None;
        }

        let mut arg_buf = [0u16; 1024];
        let arguments = if link.GetArguments(&mut arg_buf).is_ok() {
            let a_end = arg_buf.iter().position(|&c| c == 0).unwrap_or(arg_buf.len());
            String::from_utf16_lossy(&arg_buf[..a_end]).trim().to_string()
        } else {
            String::new()
        };

        let mut dir_buf = [0u16; 1024];
        let working_dir = if link.GetWorkingDirectory(&mut dir_buf).is_ok() {
            let d_end = dir_buf.iter().position(|&c| c == 0).unwrap_or(dir_buf.len());
            String::from_utf16_lossy(&dir_buf[..d_end]).trim().to_string()
        } else {
            String::new()
        };

        let show_cmd = link
            .GetShowCmd()
            .ok()
            .map(|c| c.0.clamp(0, u16::MAX as i32) as u16)
            .filter(|&c| c != 0)
            .unwrap_or(1);

        Some(ShortcutDetails {
            target,
            arguments,
            working_dir,
            show_cmd,
        })
    }
}

/// Resolves a `.lnk` Windows shortcut's target path via COM `IShellLinkW`, if available.
pub fn resolve_shortcut_target(lnk_path: &str) -> Option<String> {
    resolve_shortcut_details(lnk_path).map(|d| d.target)
}

/// Extracts real Windows Shell / Stock / EXE icon for every built-in `sys` target.
pub fn extract_sys_target_sprite(target: &str) -> SpritePbgra {
    extract_sys_target_sprite_sized(target, 64)
}

/// High-DPI aware extractor for built-in `sys` targets (zero hardcoded `C:\Windows\` paths!).
pub fn extract_sys_target_sprite_sized(target: &str, size_px: i32) -> SpritePbgra {
    let _com = ComGuard::init_sta();
    let sz = size_px.clamp(32, 128);
    let sys32 = system32_dir();
    let windir = windows_dir();
    let key = target.trim().to_ascii_lowercase();

    let sp = match key.as_str() {
        "thispc" => extract_shell_item_image_sprite(
            "shell:::{20D04FE0-3AEA-1069-A2D8-08002B30309D}",
            sz,
        )
        .or_else(|| extract_stock_icon_sprite(SIID_DESKTOPPC)),
        "user" => extract_shell_item_image_sprite(
            "shell:::{59031a47-3f72-44a7-89c5-5595fe6b30ee}",
            sz,
        )
        .or_else(|| extract_stock_icon_sprite(SIID_USERS))
        .or_else(|| extract_stock_icon_sprite(SIID_FOLDER)),
        "recycle" => {
            let siid = if is_recycle_bin_full() {
                SIID_RECYCLERFULL
            } else {
                SIID_RECYCLER
            };
            extract_shell_item_image_sprite(
                "shell:::{645FF040-5081-101B-9F08-00AA002F954E}",
                sz,
            )
            .or_else(|| extract_stock_icon_sprite(siid))
        }
        "control" => {
            let p = sys32.join("control.exe").to_string_lossy().into_owned();
            extract_shell_item_image_sprite(
                "shell:::{5399E694-6CE5-4D6C-8FCE-1D8870FDCBA0}",
                sz,
            )
            .or_else(|| extract_exe_icon_sprite(&p, 0))
            .or_else(|| extract_stock_icon_sprite(SIID_SETTINGS))
        }
        "network" => extract_shell_item_image_sprite(
            "shell:::{F02C1A0D-BE21-4350-88B0-7367FC96EF3C}",
            sz,
        )
        .or_else(|| extract_stock_icon_sprite(SIID_WORLD)),
        "settings" => extract_stock_icon_sprite(SIID_SETTINGS),
        "control_center" => Some(make_control_center_sprite(sz)),
        "deskpilot" | "console" => ipc::find_console_exe()
            .and_then(|p| {
                let s = p.to_string_lossy().into_owned();
                extract_shell_item_image_sprite(&s, sz).or_else(|| extract_exe_icon_sprite(&s, 0))
            })
            .or_else(|| extract_stock_icon_sprite(SIID_APPLICATION)),
        "taskmgr" => {
            let p = sys32.join("Taskmgr.exe").to_string_lossy().into_owned();
            extract_shell_item_image_sprite(&p, sz)
                .or_else(|| extract_exe_icon_sprite(&p, 0))
                .or_else(|| extract_stock_icon_sprite(SIID_APPLICATION))
        }
        "screenshot" => {
            let p = sys32.join("SnippingTool.exe").to_string_lossy().into_owned();
            extract_shell_item_image_sprite(&p, sz)
                .or_else(|| extract_exe_icon_sprite(&p, 0))
                .or_else(|| extract_stock_icon_sprite(SIID_IMAGEFILES))
        }
        "start" => {
            let p = windir.join("explorer.exe").to_string_lossy().into_owned();
            extract_shell_item_image_sprite(&p, sz)
                .or_else(|| extract_exe_icon_sprite(&p, 0))
                .or_else(|| extract_stock_icon_sprite(SIID_APPLICATION))
        }
        "launchpad" => Some(make_launchpad_grid_sprite(sz)),
        "taskview" => extract_stock_icon_sprite(SIID_STACK),
        "showdesktop" | "toggleicons" => extract_stock_icon_sprite(SIID_DESKTOP)
            .or_else(|| extract_stock_icon_sprite(SIID_DESKTOPPC)),
        "clipboard" => extract_stock_icon_sprite(SIID_DOCASSOC),
        "lock" => extract_stock_icon_sprite(SIID_LOCK),
        "power" => Some(make_power_button_sprite(sz)),
        _ => extract_stock_icon_sprite(SIID_APPLICATION),
    };
    sp.or_else(|| extract_stock_icon_sprite(SIID_APPLICATION))
        .unwrap_or_else(|| SpritePbgra {
            w: 32,
            h: 32,
            pbgra: vec![0u8; 32 * 32 * 4],
        })
}

pub fn blend_premul_over(dst: &mut [u8], sb: u8, sg: u8, sr: u8, sa: u8) {
    if sa == 0 {
        return;
    }
    let inv = 255u16 - sa as u16;
    dst[0] = (sb as u16 + (dst[0] as u16 * inv + 127) / 255).min(255) as u8;
    dst[1] = (sg as u16 + (dst[1] as u16 * inv + 127) / 255).min(255) as u8;
    dst[2] = (sr as u16 + (dst[2] as u16 * inv + 127) / 255).min(255) as u8;
    dst[3] = (sa as u16 + (dst[3] as u16 * inv + 127) / 255).min(255) as u8;
}

/// Zero-allocation crisp 4-tap bilinear premultiplied-BGRA sprite blit from raw slice.
#[allow(clippy::too_many_arguments)]
pub fn blit_pbgra_bilinear(
    canvas: &mut [u8],
    cw: i32,
    ch: i32,
    src_pbgra: &[u8],
    sw: i32,
    sh: i32,
    dst_x: i32,
    dst_y: i32,
    dst_w: i32,
    dst_h: i32,
    flip_y: bool,
    opacity: f32,
) {
    if dst_w <= 0
        || dst_h <= 0
        || sw <= 0
        || sh <= 0
        || opacity <= 0.005
        || src_pbgra.len() < (sw as usize) * (sh as usize) * 4
    {
        return;
    }
    let x0 = dst_x.max(0);
    let y0 = dst_y.max(0);
    let x1 = (dst_x + dst_w).min(cw);
    let y1 = (dst_y + dst_h).min(ch);
    let sw_max = (sw - 1) as f32;
    let sh_max = (sh - 1) as f32;

    for y in y0..y1 {
        let v_norm = ((y - dst_y) as f32 + 0.5) / (dst_h as f32);
        let row_fade = if flip_y {
            (1.0 - v_norm).max(0.0).powf(1.5) * opacity
        } else {
            opacity
        };
        let sy_f = (if flip_y { 1.0 - v_norm } else { v_norm } * sh_max).clamp(0.0, sh_max);
        let sy0 = sy_f.floor() as i32;
        let sy1 = (sy0 + 1).min(sh - 1);
        let fy = sy_f - (sy0 as f32);
        let iy = 1.0 - fy;

        for x in x0..x1 {
            let u_norm = ((x - dst_x) as f32 + 0.5) / (dst_w as f32);
            let sx_f = (u_norm * sw_max).clamp(0.0, sw_max);
            let sx0 = sx_f.floor() as i32;
            let sx1 = (sx0 + 1).min(sw - 1);
            let fx = sx_f - (sx0 as f32);
            let ix = 1.0 - fx;

            let o00 = ((sy0 * sw + sx0) * 4) as usize;
            let o10 = ((sy0 * sw + sx1) * 4) as usize;
            let o01 = ((sy1 * sw + sx0) * 4) as usize;
            let o11 = ((sy1 * sw + sx1) * 4) as usize;

            let w00 = ix * iy;
            let w10 = fx * iy;
            let w01 = ix * fy;
            let w11 = fx * fy;

            let a = (src_pbgra[o00 + 3] as f32 * w00
                + src_pbgra[o10 + 3] as f32 * w10
                + src_pbgra[o01 + 3] as f32 * w01
                + src_pbgra[o11 + 3] as f32 * w11)
                * row_fade;
            let sa = a.round().clamp(0.0, 255.0) as u8;
            if sa == 0 {
                continue;
            }
            let b = (src_pbgra[o00] as f32 * w00
                + src_pbgra[o10] as f32 * w10
                + src_pbgra[o01] as f32 * w01
                + src_pbgra[o11] as f32 * w11)
                * row_fade;
            let g = (src_pbgra[o00 + 1] as f32 * w00
                + src_pbgra[o10 + 1] as f32 * w10
                + src_pbgra[o01 + 1] as f32 * w01
                + src_pbgra[o11 + 1] as f32 * w11)
                * row_fade;
            let r = (src_pbgra[o00 + 2] as f32 * w00
                + src_pbgra[o10 + 2] as f32 * w10
                + src_pbgra[o01 + 2] as f32 * w01
                + src_pbgra[o11 + 2] as f32 * w11)
                * row_fade;
            let doff = ((y * cw + x) * 4) as usize;
            blend_premul_over(
                &mut canvas[doff..doff + 4],
                b.round().clamp(0.0, 255.0) as u8,
                g.round().clamp(0.0, 255.0) as u8,
                r.round().clamp(0.0, 255.0) as u8,
                sa,
            );
        }
    }
}

/// Crisp 4-tap bilinear premultiplied-BGRA sprite blit (supports vertical mirror reflection fade).
#[allow(clippy::too_many_arguments)]
pub fn blit_sprite_bilinear(
    canvas: &mut [u8],
    cw: i32,
    ch: i32,
    sp: &SpritePbgra,
    dst_x: i32,
    dst_y: i32,
    dst_w: i32,
    dst_h: i32,
    flip_y: bool,
    opacity: f32,
) {
    blit_pbgra_bilinear(
        canvas, cw, ch, &sp.pbgra, sp.w, sp.h, dst_x, dst_y, dst_w, dst_h, flip_y, opacity,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixel_at(sp: &SpritePbgra, x: i32, y: i32) -> [u8; 4] {
        let off = ((y * sp.w + x) * 4) as usize;
        [sp.pbgra[off], sp.pbgra[off + 1], sp.pbgra[off + 2], sp.pbgra[off + 3]]
    }

    #[test]
    fn launchpad_sprite_is_borderless_white_grid_with_valid_premul_alpha() {
        let sp = make_launchpad_grid_sprite(64);
        assert_eq!((sp.w, sp.h), (64, 64));
        // Outer corners and margin must be transparent / borderless (no dark box backing)
        assert_eq!(pixel_at(&sp, 2, 2)[3], 0);
        assert_eq!(pixel_at(&sp, 61, 61)[3], 0);
        assert!(pixel_at(&sp, 6, 32)[3] < 16, "margin should have no box backing");
        // Center cell (row 1, col 1) must be crisp pure white
        let center = pixel_at(&sp, 32, 32);
        assert!(center[0] >= 245 && center[1] >= 245 && center[2] >= 245 && center[3] >= 245, "got {center:?}");
        // Strict premultiplied-BGRA invariant across every pixel
        for c in sp.pbgra.chunks_exact(4) {
            assert!(c[0] <= c[3] && c[1] <= c[3] && c[2] <= c[3], "non-premul pixel {c:?}");
        }
    }

    #[test]
    fn control_center_sprite_is_borderless_dual_pill_with_slate_knobs() {
        let sp = make_control_center_sprite(64);
        assert_eq!((sp.w, sp.h), (64, 64));
        // Outer corners and center gap between tracks have no opaque dark square box
        assert_eq!(pixel_at(&sp, 2, 2)[3], 0);
        assert_eq!(pixel_at(&sp, 61, 61)[3], 0);
        assert!(pixel_at(&sp, 32, 32)[3] < 64, "center gap should stay airy, got {:?}", pixel_at(&sp, 32, 32));
        // Top track right half and bottom track left half are translucent neutral white
        let top_track = pixel_at(&sp, 42, 22);
        assert!(
            top_track[3] >= 210
                && (top_track[0] as i16 - top_track[2] as i16).abs() <= 4
                && (top_track[1] as i16 - top_track[2] as i16).abs() <= 4,
            "top track {top_track:?}"
        );
        let bot_track = pixel_at(&sp, 22, 42);
        assert!(
            bot_track[3] >= 210
                && (bot_track[0] as i16 - bot_track[2] as i16).abs() <= 4
                && (bot_track[1] as i16 - bot_track[2] as i16).abs() <= 4,
            "bot track {bot_track:?}"
        );
        // Top-left knob and bottom-right knob are dark slate
        let top_knob = pixel_at(&sp, 19, 22);
        let bot_knob = pixel_at(&sp, 45, 42);
        assert!(top_knob[3] >= 245 && top_knob[2] < 70 && top_knob[0] < 90, "top knob {top_knob:?}");
        assert!(bot_knob[3] >= 245 && bot_knob[2] < 70 && bot_knob[0] < 90, "bot knob {bot_knob:?}");
        for c in sp.pbgra.chunks_exact(4) {
            assert!(c[0] <= c[3] && c[1] <= c[3] && c[2] <= c[3], "non-premul pixel {c:?}");
        }
    }

    #[test]
    fn normalize_sprite_alpha_bbox_expands_padded_icon_to_88_percent_and_preserves_premul() {
        let w = 64u32;
        let h = 64u32;
        let mut bgra = vec![0u8; (w * h * 4) as usize];
        // 24x24 opaque square centered inside 64x64 canvas (max_ratio = 24/64 = 0.375 < 0.78)
        for y in 20..44 {
            for x in 20..44 {
                let off = ((y * w + x) * 4) as usize;
                bgra[off] = 200;
                bgra[off + 1] = 140;
                bgra[off + 2] = 80;
                bgra[off + 3] = 255;
            }
        }
        let norm = normalize_sprite_alpha_bbox(w, h, bgra);
        assert_eq!(norm.len(), (w * h * 4) as usize);

        let (mut min_x, mut min_y, mut max_x, mut max_y) = (w, h, 0u32, 0u32);
        for y in 0..h {
            for x in 0..w {
                let off = ((y * w + x) * 4) as usize;
                let c = &norm[off..off + 4];
                assert!(c[0] <= c[3] && c[1] <= c[3] && c[2] <= c[3], "non-premul pixel {c:?}");
                if c[3] >= 16 {
                    min_x = min_x.min(x);
                    min_y = min_y.min(y);
                    max_x = max_x.max(x);
                    max_y = max_y.max(y);
                }
            }
        }
        let bw = max_x - min_x + 1;
        let bh = max_y - min_y + 1;
        let ratio_x = bw as f32 / w as f32;
        let ratio_y = bh as f32 / h as f32;
        assert!(
            (0.84..=0.92).contains(&ratio_x) && (0.84..=0.92).contains(&ratio_y),
            "expected ~88% fill after normalization, got bw={bw} ({ratio_x:.3}), bh={bh} ({ratio_y:.3})"
        );
        // Uniform ~6% safety margin around edges (corners remain transparent)
        assert_eq!(norm[3], 0);
        assert_eq!(norm[((h - 1) * w * 4 + (w - 1) * 4 + 3) as usize], 0);
    }

    #[test]
    fn normalize_sprite_alpha_bbox_keeps_already_filled_icon_unchanged() {
        let w = 64u32;
        let h = 64u32;
        let mut bgra = vec![0u8; (w * h * 4) as usize];
        // 54x54 opaque square inside 64x64 canvas (max_ratio = 54/64 = 0.84375 >= 0.78)
        for y in 5..59 {
            for x in 5..59 {
                let off = ((y * w + x) * 4) as usize;
                bgra[off] = 90;
                bgra[off + 1] = 180;
                bgra[off + 2] = 240;
                bgra[off + 3] = 255;
            }
        }
        let expected = bgra.clone();
        let norm = normalize_sprite_alpha_bbox(w, h, bgra);
        assert_eq!(norm, expected, "already-filled icon (>=78%) must remain byte-for-byte untouched");
    }
}
