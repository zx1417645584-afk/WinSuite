//! Modern Lume Obsidian pure-Rust native Win32 installer & uninstaller UI.
//! Zero .NET / external DLL dependencies; Per-Monitor DPI V2 crisp rendering;
//! analytical SDF anti-aliased rounded cards, gradients, checkboxes, progress bar,
//! embedded DP brand icon, and modern COM IFileOpenDialog folder picker.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::{Arc, Mutex};
use std::thread;

use windows_sys::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BeginPaint, BitBlt, CLEARTYPE_QUALITY, CreateCompatibleDC,
    CreateDIBSection, CreateFontW, CreateSolidBrush, DIB_RGB_COLORS, DT_CENTER, DT_END_ELLIPSIS,
    DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, DT_WORDBREAK, DeleteDC, DeleteObject,
    DrawTextW, EndPaint, FW_BOLD, FW_NORMAL, FW_SEMIBOLD, GdiFlush, HBRUSH, HDC, HFONT,
    InvalidateRect, PAINTSTRUCT, SRCCOPY, SelectObject, SetBkColor, SetBkMode, SetTextColor,
    TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::{GetDpiForSystem, GetDpiForWindow};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetFocus, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CS_DROPSHADOW, CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DI_NORMAL, DefWindowProcW, DestroyIcon,
    DestroyWindow, DispatchMessageW, DrawIconEx, EN_CHANGE, EN_KILLFOCUS, EN_SETFOCUS,
    ES_AUTOHSCROLL, GWLP_USERDATA, GetClientRect, GetMessageW, GetSystemMetrics, GetWindowLongPtrW,
    GetWindowTextLengthW, GetWindowTextW, HICON, HTCAPTION, ICON_BIG, ICON_SMALL, IDC_ARROW,
    IDC_HAND, IMAGE_ICON, LR_DEFAULTCOLOR, LoadCursorW, LoadImageW, MSG, PostMessageW,
    PostQuitMessage, RegisterClassExW, SM_CXSCREEN, SM_CYSCREEN, SW_MINIMIZE, SW_SHOW, SendMessageW,
    SetCursor, SetWindowLongPtrW, SetWindowPos, SetWindowTextW, ShowWindow, TranslateMessage,
    WM_APP, WM_CLOSE, WM_COMMAND, WM_CTLCOLOREDIT, WM_DESTROY, WM_ERASEBKGND, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCLBUTTONDOWN, WM_PAINT, WM_SETCURSOR,
    WM_SETFONT, WM_SETICON, WNDCLASSEXW, WS_CHILD, WS_CLIPCHILDREN, WS_POPUP, WS_TABSTOP,
    WS_VISIBLE,
};

use crate::{
    InstallOptions, InstallResult, PackageSummary, browse_for_folder, default_install_dir,
    has_ready_fixed_d_drive, launch_installed_app, open_folder_in_explorer,
    perform_install_with_progress, perform_uninstall_with_progress, query_drive_free_bytes,
};

const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_SETUP_PROGRESS: u32 = WM_APP + 10;
const WM_SETUP_DONE: u32 = WM_APP + 11;
const WM_SETUP_ERROR: u32 = WM_APP + 12;

const ID_PATH_EDIT: isize = 2001;

const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
const DWMWA_BORDER_COLOR: u32 = 34;
const DWMWCP_ROUND: u32 = 2;

// Palette: Lume Obsidian Dark (matches DeskPilot main UI)
const COL_BG: u32 = 0x111318;
const COL_CARD: u32 = 0x181B22;
const COL_CTRL: u32 = 0x222631;
const COL_CTRL_HOVER: u32 = 0x2B303E;
const COL_FOOTER: u32 = 0x15181F;
const COL_ACCENT: u32 = 0x5B7BEA;
const COL_ACCENT_HI: u32 = 0x7694FF;
const COL_ACCENT_HOVER: u32 = 0x6B8AF5;
const COL_ACCENT_PRESS: u32 = 0x4A69D6;
const COL_GREEN: u32 = 0x4ADE80;
const COL_GREEN_BG: u32 = 0x142D22;
const COL_GREEN_RIM: u32 = 0x265E42;
const COL_DANGER: u32 = 0xDC2626;
const COL_DANGER_HOVER: u32 = 0xEF4444;
const COL_AMBER: u32 = 0xFBBF24;
const COL_FG_PRIMARY: u32 = 0xF5F7FC;
const COL_FG_SECONDARY: u32 = 0xA3AAB8;
const COL_FG_MUTED: u32 = 0x6E7687;

fn to_wide_z(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

fn rgb_to_colorref(rgb: u32) -> COLORREF {
    let r = (rgb >> 16) & 0xFF;
    let g = (rgb >> 8) & 0xFF;
    let b = rgb & 0xFF;
    r | (g << 8) | (b << 16)
}

#[derive(Clone, Copy, Default)]
struct FRect {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl FRect {
    fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }
    fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && px < self.x + self.w && py >= self.y && py < self.y + self.h
    }
    fn to_win_rect(&self) -> RECT {
        RECT {
            left: self.x.round() as i32,
            top: self.y.round() as i32,
            right: (self.x + self.w).round() as i32,
            bottom: (self.y + self.h).round() as i32,
        }
    }
}

struct Canvas<'a> {
    pixels: &'a mut [u32],
    w: i32,
    h: i32,
}

impl<'a> Canvas<'a> {
    fn clear(&mut self, rgb: u32) {
        self.pixels.fill(0xFF00_0000 | (rgb & 0x00FF_FFFF));
    }

    #[inline]
    fn blend_pixel(&mut self, x: i32, y: i32, rgb: u32, alpha: f32) {
        if x < 0 || y < 0 || x >= self.w || y >= self.h || alpha <= 0.002 {
            return;
        }
        let idx = (y as usize) * (self.w as usize) + (x as usize);
        let a = alpha.clamp(0.0, 1.0);
        if a >= 0.998 {
            self.pixels[idx] = 0xFF00_0000 | (rgb & 0x00FF_FFFF);
            return;
        }
        let dst = self.pixels[idx];
        let dr = ((dst >> 16) & 0xFF) as f32;
        let dg = ((dst >> 8) & 0xFF) as f32;
        let db = (dst & 0xFF) as f32;
        let sr = ((rgb >> 16) & 0xFF) as f32;
        let sg = ((rgb >> 8) & 0xFF) as f32;
        let sb = (rgb & 0xFF) as f32;
        let inv = 1.0 - a;
        let r = (sr * a + dr * inv + 0.5) as u32;
        let g = (sg * a + dg * inv + 0.5) as u32;
        let b = (sb * a + db * inv + 0.5) as u32;
        self.pixels[idx] = 0xFF00_0000 | (r << 16) | (g << 8) | b;
    }

    fn lerp_rgb(c0: u32, c1: u32, t: f32) -> u32 {
        let t = t.clamp(0.0, 1.0);
        let r0 = ((c0 >> 16) & 0xFF) as f32;
        let g0 = ((c0 >> 8) & 0xFF) as f32;
        let b0 = (c0 & 0xFF) as f32;
        let r1 = ((c1 >> 16) & 0xFF) as f32;
        let g1 = ((c1 >> 8) & 0xFF) as f32;
        let b1 = (c1 & 0xFF) as f32;
        let r = (r0 + (r1 - r0) * t + 0.5) as u32;
        let g = (g0 + (g1 - g0) * t + 0.5) as u32;
        let b = (b0 + (b1 - b0) * t + 0.5) as u32;
        (r << 16) | (g << 8) | b
    }

    fn draw_radial_glow(&mut self, cx: f32, cy: f32, radius: f32, rgb: u32, max_alpha: f32) {
        let x0 = ((cx - radius).floor() as i32).max(0);
        let y0 = ((cy - radius).floor() as i32).max(0);
        let x1 = ((cx + radius).ceil() as i32).min(self.w - 1);
        let y1 = ((cy + radius).ceil() as i32).min(self.h - 1);
        let inv_r2 = 1.0 / (radius * radius).max(1.0);
        for y in y0..=y1 {
            let dy = y as f32 + 0.5 - cy;
            for x in x0..=x1 {
                let dx = x as f32 + 0.5 - cx;
                let d2 = (dx * dx + dy * dy) * inv_r2;
                if d2 < 1.0 {
                    let f = 1.0 - d2;
                    let a = f * f * max_alpha;
                    self.blend_pixel(x, y, rgb, a);
                }
            }
        }
    }

    fn fill_vline(&mut self, x: i32, y0: i32, y1: i32, rgb: u32, alpha: f32) {
        if x < 0 || x >= self.w {
            return;
        }
        let s = y0.max(0);
        let e = y1.min(self.h);
        for y in s..e {
            self.blend_pixel(x, y, rgb, alpha);
        }
    }

    fn fill_hline(&mut self, y: i32, x0: i32, x1: i32, rgb: u32, alpha: f32) {
        if y < 0 || y >= self.h {
            return;
        }
        let s = x0.max(0);
        let e = x1.min(self.w);
        for x in s..e {
            self.blend_pixel(x, y, rgb, alpha);
        }
    }

    fn fill_rect_solid(&mut self, r: FRect, rgb: u32) {
        let x0 = (r.x.floor() as i32).max(0);
        let y0 = (r.y.floor() as i32).max(0);
        let x1 = ((r.x + r.w).ceil() as i32).min(self.w);
        let y1 = ((r.y + r.h).ceil() as i32).min(self.h);
        let px = 0xFF00_0000 | (rgb & 0x00FF_FFFF);
        for y in y0..y1 {
            let row = (y as usize) * (self.w as usize);
            for x in x0..x1 {
                self.pixels[row + x as usize] = px;
            }
        }
    }

    fn fill_rounded_rect_aa(
        &mut self,
        r: FRect,
        radius: f32,
        fill_top_left: u32,
        fill_bot_right: u32,
        horizontal_grad: bool,
        border_rgb: Option<(u32, f32)>,
        border_w: f32,
    ) {
        if r.w <= 0.5 || r.h <= 0.5 {
            return;
        }
        let rad = radius.min(r.w * 0.5).min(r.h * 0.5).max(0.0);
        let cx = r.x + r.w * 0.5;
        let cy = r.y + r.h * 0.5;
        let bx = (r.w * 0.5 - rad).max(0.0);
        let by = (r.h * 0.5 - rad).max(0.0);

        let x0 = ((r.x - 1.5).floor() as i32).max(0);
        let y0 = ((r.y - 1.5).floor() as i32).max(0);
        let x1 = ((r.x + r.w + 1.5).ceil() as i32).min(self.w - 1);
        let y1 = ((r.y + r.h + 1.5).ceil() as i32).min(self.h - 1);

        let same_col = fill_top_left == fill_bot_right;
        for y in y0..=y1 {
            let py = y as f32 + 0.5;
            let qy = (py - cy).abs() - by;
            let ty = ((py - r.y) / r.h.max(1.0)).clamp(0.0, 1.0);
            for x in x0..=x1 {
                let px = x as f32 + 0.5;
                let qx = (px - cx).abs() - bx;
                let ox = qx.max(0.0);
                let oy = qy.max(0.0);
                let dist = (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - rad;
                let fill_cov = (0.5 - dist).clamp(0.0, 1.0);
                if fill_cov <= 0.002 {
                    continue;
                }
                let col = if same_col {
                    fill_top_left
                } else if horizontal_grad {
                    let tx = ((px - r.x) / r.w.max(1.0)).clamp(0.0, 1.0);
                    Self::lerp_rgb(fill_top_left, fill_bot_right, tx)
                } else {
                    Self::lerp_rgb(fill_top_left, fill_bot_right, ty)
                };
                self.blend_pixel(x, y, col, fill_cov);

                if let Some((b_rgb, b_alpha)) = border_rgb {
                    let inner = dist + border_w;
                    let stroke_cov = (0.5 - dist).clamp(0.0, 1.0) * (inner + 0.5).clamp(0.0, 1.0);
                    if stroke_cov > 0.002 {
                        self.blend_pixel(x, y, b_rgb, stroke_cov * b_alpha);
                    }
                }
            }
        }
    }

    fn draw_segment_aa(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, half_w: f32, rgb: u32) {
        let min_x = (x0.min(x1) - half_w - 1.5).floor() as i32;
        let max_x = (x0.max(x1) + half_w + 1.5).ceil() as i32;
        let min_y = (y0.min(y1) - half_w - 1.5).floor() as i32;
        let max_y = (y0.max(y1) + half_w + 1.5).ceil() as i32;
        let dx = x1 - x0;
        let dy = y1 - y0;
        let len2 = (dx * dx + dy * dy).max(1e-5);
        for y in min_y.max(0)..=max_y.min(self.h - 1) {
            let py = y as f32 + 0.5;
            for x in min_x.max(0)..=max_x.min(self.w - 1) {
                let px = x as f32 + 0.5;
                let t = (((px - x0) * dx + (py - y0) * dy) / len2).clamp(0.0, 1.0);
                let cx = x0 + dx * t;
                let cy = y0 + dy * t;
                let d = ((px - cx) * (px - cx) + (py - cy) * (py - cy)).sqrt();
                let cov = (half_w + 0.5 - d).clamp(0.0, 1.0);
                if cov > 0.002 {
                    self.blend_pixel(x, y, rgb, cov);
                }
            }
        }
    }

    fn draw_checkbox(&mut self, box_rect: FRect, checked: bool, hovered: bool, disabled: bool, sc: f32) {
        let fill = if checked {
            if disabled {
                0x3B4C86
            } else if hovered {
                COL_ACCENT_HOVER
            } else {
                COL_ACCENT
            }
        } else if hovered && !disabled {
            COL_CTRL_HOVER
        } else {
            COL_CTRL
        };
        let border = if checked {
            Some((0x9EB4FF, 0.45))
        } else if hovered && !disabled {
            Some((0xFFFFFF, 0.28))
        } else {
            Some((0xFFFFFF, 0.14))
        };
        self.fill_rounded_rect_aa(box_rect, 5.0 * sc, fill, fill, false, border, 1.0 * sc.max(1.0));

        if checked {
            let x = box_rect.x;
            let y = box_rect.y;
            let w = box_rect.w;
            let h = box_rect.h;
            let p0 = (x + w * 0.25, y + h * 0.52);
            let p1 = (x + w * 0.44, y + h * 0.71);
            let p2 = (x + w * 0.76, y + h * 0.31);
            let hw = 1.05 * sc;
            let col = if disabled { 0xCBD5E1 } else { 0xFFFFFF };
            self.draw_segment_aa(p0.0, p0.1, p1.0, p1.1, hw, col);
            self.draw_segment_aa(p1.0, p1.1, p2.0, p2.1, hw, col);
        }
    }
}

struct FontSet {
    title: HFONT,
    subtitle: HFONT,
    badge: HFONT,
    section: HFONT,
    body: HFONT,
    small: HFONT,
    button: HFONT,
    edit: HFONT,
}

impl FontSet {
    unsafe fn create(dpi: i32) -> Self {
        let make = |pt: f32, weight: i32| -> HFONT {
            let h = -((pt * dpi as f32 / 72.0).round() as i32);
            let face = to_wide_z("Microsoft YaHei UI");
            unsafe {
                CreateFontW(
                    h,
                    0,
                    0,
                    0,
                    weight,
                    0,
                    0,
                    0,
                    1, // DEFAULT_CHARSET
                    0,
                    0,
                    CLEARTYPE_QUALITY as u32,
                    0,
                    face.as_ptr(),
                )
            }
        };
        Self {
            title: make(12.5, FW_BOLD as i32),
            subtitle: make(10.5, FW_NORMAL as i32),
            badge: make(8.5, FW_SEMIBOLD as i32),
            section: make(10.0, FW_SEMIBOLD as i32),
            body: make(9.5, FW_NORMAL as i32),
            small: make(8.5, FW_NORMAL as i32),
            button: make(10.0, FW_SEMIBOLD as i32),
            edit: make(9.5, FW_NORMAL as i32),
        }
    }

    unsafe fn destroy(&mut self) {
        unsafe {
            for f in [
                self.title,
                self.subtitle,
                self.badge,
                self.section,
                self.body,
                self.small,
                self.button,
                self.edit,
            ] {
                if !f.is_null() {
                    DeleteObject(f as _);
                }
            }
        }
    }
}

unsafe fn draw_text(dc: HDC, font: HFONT, text: &str, rect: FRect, rgb: u32, flags: u32) {
    let old = unsafe { SelectObject(dc, font as _) };
    unsafe {
        SetBkMode(dc, TRANSPARENT as i32);
        SetTextColor(dc, rgb_to_colorref(rgb));
    }
    let wide = to_wide_z(text);
    let mut rc = rect.to_win_rect();
    unsafe {
        DrawTextW(
            dc,
            wide.as_ptr(),
            (wide.len() as i32) - 1,
            &mut rc,
            flags | DT_NOPREFIX,
        );
        SelectObject(dc, old);
    }
}

unsafe fn load_embedded_brand_icon(size: i32) -> HICON {
    unsafe {
        let hinst = GetModuleHandleW(null());
        if hinst.is_null() {
            return null_mut();
        }
        LoadImageW(
            hinst,
            1 as *const u16,
            IMAGE_ICON,
            size,
            size,
            LR_DEFAULTCOLOR,
        ) as HICON
    }
}

unsafe fn apply_dwm_dark_chrome(hwnd: HWND) {
    unsafe {
        let dark: u32 = 1;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark as *const u32 as *const _,
            4,
        );
        let corner: u32 = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner as *const u32 as *const _,
            4,
        );
        let border_col: u32 = rgb_to_colorref(0x2B303C);
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            &border_col as *const u32 as *const _,
            4,
        );
    }
}

fn format_size_mb(bytes: u64) -> String {
    let mb = bytes as f64 / (1024.0 * 1024.0);
    if mb >= 100.0 {
        format!("约 {:.0} MB", mb)
    } else if mb >= 10.0 {
        format!("约 {:.1} MB", mb)
    } else {
        format!("约 {:.1} MB", mb.max(0.5))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HitId {
    None,
    TitleDrag,
    MinBtn,
    CloseBtn,
    BrowseBtn,
    Preset(usize),
    CheckDesktop,
    CheckStartMenu,
    CheckAutoStart,
    CheckLaunchNow,
    OpenDirBtn,
    PrimaryBtn,
    SecondaryBtn,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WizardPhase {
    Ready,
    Running,
    Done,
    Failed,
}

struct PresetChip {
    label: String,
    path: PathBuf,
    rect: FRect,
}

struct InstallLayout {
    w: i32,
    h: i32,
    sc: f32,
    header_rect: FRect,
    logo_rect: FRect,
    min_btn: FRect,
    close_btn: FRect,
    hero_card: FRect,
    path_card: FRect,
    edit_frame: FRect,
    edit_inner: FRect,
    browse_btn: FRect,
    presets: Vec<PresetChip>,
    space_rect: FRect,
    chk_desktop_row: FRect,
    chk_desktop_box: FRect,
    chk_start_row: FRect,
    chk_start_box: FRect,
    chk_auto_row: FRect,
    chk_auto_box: FRect,
    chk_launch_row: FRect,
    chk_launch_box: FRect,
    progress_track: FRect,
    progress_pct_rect: FRect,
    status_rect: FRect,
    footer_rect: FRect,
    open_dir_btn: FRect,
    primary_btn: FRect,
}

impl InstallLayout {
    fn compute(dpi: i32, has_d_drive: bool) -> Self {
        let sc = (dpi as f32 / 96.0).max(1.0);
        let s = |v: f32| v * sc;
        let w = s(660.0).round() as i32;
        let h = s(544.0).round() as i32;

        let header_rect = FRect::new(0.0, 0.0, w as f32, s(62.0));
        let logo_rect = FRect::new(s(22.0), s(16.0), s(30.0), s(30.0));
        let close_btn = FRect::new(w as f32 - s(46.0), s(17.0), s(30.0), s(28.0));
        let min_btn = FRect::new(w as f32 - s(82.0), s(17.0), s(30.0), s(28.0));

        let hero_card = FRect::new(s(24.0), s(78.0), w as f32 - s(48.0), s(76.0));
        let path_card = FRect::new(s(24.0), s(168.0), w as f32 - s(48.0), s(146.0));

        let edit_frame = FRect::new(s(40.0), s(206.0), w as f32 - s(178.0), s(36.0));
        let edit_inner = FRect::new(
            edit_frame.x + s(11.0),
            edit_frame.y + s(9.0),
            edit_frame.w - s(22.0),
            s(19.0),
        );
        let browse_btn = FRect::new(edit_frame.x + edit_frame.w + s(10.0), s(206.0), s(88.0), s(36.0));

        let mut presets = Vec::new();
        let mut px = s(104.0);
        let py = s(254.0);
        let ph = s(24.0);
        if has_d_drive {
            let pw = s(92.0);
            presets.push(PresetChip {
                label: r"D:\DeskPilot".into(),
                path: PathBuf::from(r"D:\DeskPilot"),
                rect: FRect::new(px, py, pw, ph),
            });
            px += pw + s(8.0);
        }
        {
            let pw = s(124.0);
            presets.push(PresetChip {
                label: "用户目录 (免管理员)".into(),
                path: default_install_dir(),
                rect: FRect::new(px, py, pw, ph),
            });
            px += pw + s(8.0);
        }
        {
            let pw = s(172.0);
            presets.push(PresetChip {
                label: r"C:\Program Files\DeskPilot".into(),
                path: PathBuf::from(r"C:\Program Files\DeskPilot"),
                rect: FRect::new(px, py, pw, ph),
            });
        }

        let space_rect = FRect::new(s(40.0), s(286.0), w as f32 - s(80.0), s(20.0));

        let col1_x = s(30.0);
        let col2_x = s(336.0);
        let row1_y = s(328.0);
        let row2_y = s(362.0);
        let box_sz = s(18.0);
        let row_h = s(26.0);

        let chk_desktop_row = FRect::new(col1_x, row1_y, s(280.0), row_h);
        let chk_desktop_box = FRect::new(col1_x, row1_y + s(4.0), box_sz, box_sz);
        let chk_start_row = FRect::new(col2_x, row1_y, s(296.0), row_h);
        let chk_start_box = FRect::new(col2_x, row1_y + s(4.0), box_sz, box_sz);
        let chk_auto_row = FRect::new(col1_x, row2_y, s(280.0), row_h);
        let chk_auto_box = FRect::new(col1_x, row2_y + s(4.0), box_sz, box_sz);
        let chk_launch_row = FRect::new(col2_x, row2_y, s(296.0), row_h);
        let chk_launch_box = FRect::new(col2_x, row2_y + s(4.0), box_sz, box_sz);

        let progress_track = FRect::new(s(24.0), s(406.0), w as f32 - s(96.0), s(8.0));
        let progress_pct_rect = FRect::new(w as f32 - s(66.0), s(399.0), s(42.0), s(22.0));
        let status_rect = FRect::new(s(24.0), s(424.0), w as f32 - s(48.0), s(38.0));

        let footer_rect = FRect::new(0.0, h as f32 - s(68.0), w as f32, s(68.0));
        let primary_btn = FRect::new(w as f32 - s(192.0), h as f32 - s(53.0), s(168.0), s(38.0));
        let open_dir_btn = FRect::new(primary_btn.x - s(106.0), h as f32 - s(53.0), s(96.0), s(38.0));

        Self {
            w,
            h,
            sc,
            header_rect,
            logo_rect,
            min_btn,
            close_btn,
            hero_card,
            path_card,
            edit_frame,
            edit_inner,
            browse_btn,
            presets,
            space_rect,
            chk_desktop_row,
            chk_desktop_box,
            chk_start_row,
            chk_start_box,
            chk_auto_row,
            chk_auto_box,
            chk_launch_row,
            chk_launch_box,
            progress_track,
            progress_pct_rect,
            status_rect,
            footer_rect,
            open_dir_btn,
            primary_btn,
        }
    }
}

struct InstallState {
    hwnd: HWND,
    edit_hwnd: HWND,
    edit_brush: HBRUSH,
    brand_icon: HICON,
    fonts: FontSet,
    layout: InstallLayout,

    self_exe: PathBuf,
    archive_bytes: Arc<Vec<u8>>,
    trailer_offset: Option<u64>,
    summary: PackageSummary,
    existing_dir: Option<PathBuf>,

    path_text: String,
    space_hint: String,
    space_low: bool,

    create_desktop: bool,
    create_start_menu: bool,
    autostart: bool,
    launch_now: bool,

    phase: WizardPhase,
    progress_pct: u32,
    status_text: String,
    shared_status: Arc<Mutex<String>>,
    result: Option<InstallResult>,
    exit_code: i32,

    hover: HitId,
    pressed: HitId,
    edit_focused: bool,
    tracking_mouse: bool,
}

impl InstallState {
    fn refresh_space_hint(&mut self) {
        let trimmed = self.path_text.trim().trim_matches('"');
        let need_bytes = self.summary.uncompressed_bytes.max(1024 * 1024);
        let edition_note = if self.summary.includes_wp_engine {
            format!("{}（含动态壁纸渲染引擎与素材）", format_size_mb(need_bytes))
        } else {
            format!("{}（纯净轻量包）", format_size_mb(need_bytes))
        };
        if let Some((root, free_bytes)) = query_drive_free_bytes(Path::new(trimmed)) {
            let free_gb = free_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
            self.space_low = free_bytes < need_bytes.saturating_add(50 * 1024 * 1024);
            self.space_hint = format!(
                "所需空间：{}  ·  目标盘（{}）可用 {:.1} GB",
                edition_note, root, free_gb
            );
        } else {
            self.space_low = false;
            self.space_hint = format!("所需空间：{}", edition_note);
        }
    }

    fn hit_test(&self, x: f32, y: f32) -> HitId {
        let l = &self.layout;
        if l.close_btn.contains(x, y) {
            return HitId::CloseBtn;
        }
        if l.min_btn.contains(x, y) {
            return HitId::MinBtn;
        }
        if l.header_rect.contains(x, y) {
            return HitId::TitleDrag;
        }
        if l.primary_btn.contains(x, y) {
            return HitId::PrimaryBtn;
        }
        if self.phase == WizardPhase::Done && l.open_dir_btn.contains(x, y) {
            return HitId::OpenDirBtn;
        }
        if self.phase != WizardPhase::Running && self.phase != WizardPhase::Done {
            if l.browse_btn.contains(x, y) {
                return HitId::BrowseBtn;
            }
            for (idx, chip) in l.presets.iter().enumerate() {
                if chip.rect.contains(x, y) {
                    return HitId::Preset(idx);
                }
            }
            if l.chk_desktop_row.contains(x, y) {
                return HitId::CheckDesktop;
            }
            if l.chk_start_row.contains(x, y) {
                return HitId::CheckStartMenu;
            }
            if l.chk_auto_row.contains(x, y) {
                return HitId::CheckAutoStart;
            }
        }
        if self.phase != WizardPhase::Running && l.chk_launch_row.contains(x, y) {
            return HitId::CheckLaunchNow;
        }
        HitId::None
    }

    fn read_edit_text(&mut self) {
        if self.edit_hwnd.is_null() {
            return;
        }
        unsafe {
            let len = GetWindowTextLengthW(self.edit_hwnd);
            if len <= 0 {
                self.path_text.clear();
            } else {
                let mut buf = vec![0u16; (len + 1) as usize];
                let got = GetWindowTextW(self.edit_hwnd, buf.as_mut_ptr(), len + 1);
                self.path_text = String::from_utf16_lossy(&buf[..got.max(0) as usize]);
            }
        }
        self.refresh_space_hint();
    }

    fn set_path_text(&mut self, p: &Path) {
        self.path_text = p.to_string_lossy().into_owned();
        if !self.edit_hwnd.is_null() {
            let w = to_wide_z(&self.path_text);
            unsafe {
                SetWindowTextW(self.edit_hwnd, w.as_ptr());
            }
        }
        self.refresh_space_hint();
        self.invalidate();
    }

    fn invalidate(&self) {
        if !self.hwnd.is_null() {
            unsafe {
                InvalidateRect(self.hwnd, null(), 0);
            }
        }
    }

    fn start_install(&mut self) {
        self.read_edit_text();
        let trimmed = self.path_text.trim().trim_matches('"');
        let target_dir = PathBuf::from(trimmed);
        if trimmed.len() < 4 || !target_dir.is_absolute() {
            self.phase = WizardPhase::Failed;
            self.status_text = "请输入有效的本地绝对安装路径（例如 D:\\DeskPilot）。".into();
            self.invalidate();
            return;
        }

        self.phase = WizardPhase::Running;
        self.progress_pct = 2;
        self.status_text = "正在优雅停止运行中的 DeskPilot 进程...".into();
        if !self.edit_hwnd.is_null() {
            unsafe {
                windows_sys::Win32::UI::Input::KeyboardAndMouse::EnableWindow(self.edit_hwnd, 0);
            }
        }
        self.invalidate();

        let hwnd_raw = self.hwnd as usize;
        let self_exe = self.self_exe.clone();
        let archive = Arc::clone(&self.archive_bytes);
        let trailer_off = self.trailer_offset;
        let existing_dir = self.existing_dir.clone();
        let shared_status = Arc::clone(&self.shared_status);
        let opts = InstallOptions {
            install_dir: target_dir,
            create_desktop_shortcut: self.create_desktop,
            create_start_menu: self.create_start_menu,
            autostart: self.autostart,
            launch_now: self.launch_now,
        };

        thread::spawn(move || {
            let status_cb = Arc::clone(&shared_status);
            let res = perform_install_with_progress(
                &self_exe,
                archive,
                trailer_off,
                existing_dir.as_deref(),
                &opts,
                move |pct, msg| {
                    if let Ok(mut g) = status_cb.lock() {
                        *g = msg.to_string();
                    }
                    unsafe {
                        PostMessageW(hwnd_raw as HWND, WM_SETUP_PROGRESS, pct as WPARAM, 0);
                    }
                },
            );
            match res {
                Ok(done) => {
                    let boxed = Box::into_raw(Box::new(done));
                    unsafe {
                        PostMessageW(hwnd_raw as HWND, WM_SETUP_DONE, 0, boxed as LPARAM);
                    }
                }
                Err(err) => {
                    if let Ok(mut g) = shared_status.lock() {
                        *g = err;
                    }
                    unsafe {
                        PostMessageW(hwnd_raw as HWND, WM_SETUP_ERROR, 0, 0);
                    }
                }
            }
        });
    }

    fn paint_into(&self, dc: HDC, pixels: &mut [u32]) {
        let l = &self.layout;
        let sc = l.sc;
        let s = |v: f32| v * sc;

        {
            let mut cv = Canvas {
                pixels,
                w: l.w,
                h: l.h,
            };
            cv.clear(COL_BG);

            // Subtle ambient Lume indigo glow in top-left header region
            cv.draw_radial_glow(s(120.0), s(36.0), s(260.0), COL_ACCENT, 0.14);
            cv.draw_radial_glow(l.w as f32 - s(80.0), s(40.0), s(180.0), 0x38BDF8, 0.06);

            // Outer 1px crisp dark rim (for Win10 + clean framing)
            cv.fill_hline(0, 0, l.w, 0xFFFFFF, 0.10);
            cv.fill_hline(l.h - 1, 0, l.w, 0xFFFFFF, 0.06);
            cv.fill_vline(0, 0, l.h, 0xFFFFFF, 0.08);
            cv.fill_vline(l.w - 1, 0, l.h, 0xFFFFFF, 0.08);

            // Header divider
            cv.fill_hline(l.header_rect.h.round() as i32, 0, l.w, 0xFFFFFF, 0.08);

            // Edition pill & version pill in header
            let ed_rect = FRect::new(s(228.0), s(20.0), if self.summary.includes_wp_engine { s(158.0) } else { s(108.0) }, s(22.0));
            if self.summary.includes_wp_engine {
                cv.fill_rounded_rect_aa(
                    ed_rect,
                    s(11.0),
                    0x1E2744,
                    0x243055,
                    true,
                    Some((COL_ACCENT_HI, 0.45)),
                    s(1.0),
                );
            } else {
                cv.fill_rounded_rect_aa(
                    ed_rect,
                    s(11.0),
                    COL_CTRL,
                    COL_CTRL,
                    false,
                    Some((0xFFFFFF, 0.12)),
                    s(1.0),
                );
            }
            let ver_rect = FRect::new(ed_rect.x + ed_rect.w + s(8.0), s(20.0), s(52.0), s(22.0));
            cv.fill_rounded_rect_aa(
                ver_rect,
                s(11.0),
                0x1B1F2A,
                0x1B1F2A,
                false,
                Some((0xFFFFFF, 0.10)),
                s(1.0),
            );

            // Header window buttons
            let min_bg = if self.hover == HitId::MinBtn {
                COL_CTRL_HOVER
            } else {
                COL_CTRL
            };
            cv.fill_rounded_rect_aa(l.min_btn, s(8.0), min_bg, min_bg, false, Some((0xFFFFFF, 0.08)), s(1.0));

            let close_disabled = self.phase == WizardPhase::Running;
            let close_bg = if close_disabled {
                0x1C1F26
            } else if self.hover == HitId::CloseBtn {
                COL_DANGER
            } else {
                COL_CTRL
            };
            cv.fill_rounded_rect_aa(l.close_btn, s(8.0), close_bg, close_bg, false, Some((0xFFFFFF, 0.08)), s(1.0));

            // Hero card + vertical accent pill
            cv.fill_rounded_rect_aa(
                l.hero_card,
                s(14.0),
                COL_CARD,
                0x151820,
                false,
                Some((0xFFFFFF, 0.09)),
                s(1.0),
            );
            cv.fill_rounded_rect_aa(
                FRect::new(l.hero_card.x + s(14.0), l.hero_card.y + s(16.0), s(3.5), l.hero_card.h - s(32.0)),
                s(2.0),
                COL_ACCENT_HI,
                0x38BDF8,
                false,
                None,
                0.0,
            );

            // Path card
            cv.fill_rounded_rect_aa(
                l.path_card,
                s(14.0),
                COL_CARD,
                COL_CARD,
                false,
                Some((0xFFFFFF, 0.09)),
                s(1.0),
            );

            // Existing upgrade badge pill inside path card
            if self.existing_dir.is_some() {
                let upg_pill = FRect::new(l.path_card.x + s(84.0), l.path_card.y + s(11.0), s(178.0), s(20.0));
                cv.fill_rounded_rect_aa(
                    upg_pill,
                    s(10.0),
                    COL_GREEN_BG,
                    COL_GREEN_BG,
                    false,
                    Some((COL_GREEN_RIM, 0.9)),
                    s(1.0),
                );
            }

            // Edit frame rounded dark pill
            let edit_border = if self.edit_focused {
                Some((COL_ACCENT_HI, 0.85))
            } else {
                Some((0xFFFFFF, 0.14))
            };
            cv.fill_rounded_rect_aa(l.edit_frame, s(9.0), COL_CTRL, COL_CTRL, false, edit_border, s(1.2));

            // Browse button
            let browse_disabled = self.phase == WizardPhase::Running || self.phase == WizardPhase::Done;
            let browse_bg = if browse_disabled {
                0x1D2029
            } else if self.pressed == HitId::BrowseBtn {
                0x323848
            } else if self.hover == HitId::BrowseBtn {
                COL_CTRL_HOVER
            } else {
                COL_CTRL
            };
            cv.fill_rounded_rect_aa(
                l.browse_btn,
                s(9.0),
                browse_bg,
                browse_bg,
                false,
                Some((0xFFFFFF, if browse_disabled { 0.06 } else { 0.14 })),
                s(1.0),
            );

            // Quick path preset chips
            for (idx, chip) in l.presets.iter().enumerate() {
                let active_match = self
                    .path_text
                    .trim()
                    .eq_ignore_ascii_case(&chip.path.to_string_lossy());
                let hov = !browse_disabled && self.hover == HitId::Preset(idx);
                let bg = if active_match {
                    0x202A45
                } else if hov {
                    0x2A303E
                } else {
                    0x1F232D
                };
                let rim = if active_match {
                    Some((COL_ACCENT_HI, 0.55))
                } else if hov {
                    Some((0xFFFFFF, 0.22))
                } else {
                    Some((0xFFFFFF, 0.09))
                };
                cv.fill_rounded_rect_aa(chip.rect, s(12.0), bg, bg, false, rim, s(1.0));
            }

            // 4 checkboxes
            let chk_dis = self.phase == WizardPhase::Running || self.phase == WizardPhase::Done;
            cv.draw_checkbox(l.chk_desktop_box, self.create_desktop, self.hover == HitId::CheckDesktop, chk_dis, sc);
            cv.draw_checkbox(l.chk_start_box, self.create_start_menu, self.hover == HitId::CheckStartMenu, chk_dis, sc);
            cv.draw_checkbox(l.chk_auto_box, self.autostart, self.hover == HitId::CheckAutoStart, chk_dis, sc);
            cv.draw_checkbox(
                l.chk_launch_box,
                self.launch_now,
                self.hover == HitId::CheckLaunchNow,
                self.phase == WizardPhase::Running,
                sc,
            );

            // Progress bar track & gradient fill
            cv.fill_rounded_rect_aa(
                l.progress_track,
                s(4.0),
                COL_CTRL,
                COL_CTRL,
                false,
                Some((0xFFFFFF, 0.07)),
                s(1.0),
            );
            if self.progress_pct > 0 {
                let frac = (self.progress_pct.min(100) as f32) / 100.0;
                let fill_w = (l.progress_track.w * frac).max(s(8.0)).min(l.progress_track.w);
                let fill_r = FRect::new(l.progress_track.x, l.progress_track.y, fill_w, l.progress_track.h);
                let (c0, c1) = if self.phase == WizardPhase::Done {
                    (0x22C55E, COL_GREEN)
                } else if self.phase == WizardPhase::Failed {
                    (COL_DANGER, COL_DANGER_HOVER)
                } else {
                    (COL_ACCENT, 0x7BA2FF)
                };
                cv.fill_rounded_rect_aa(fill_r, s(4.0), c0, c1, true, None, 0.0);
            }

            // Footer panel
            cv.fill_rect_solid(l.footer_rect, COL_FOOTER);
            cv.fill_hline(l.footer_rect.y.round() as i32, 0, l.w, 0xFFFFFF, 0.08);

            // Open directory secondary button (visible on Done)
            if self.phase == WizardPhase::Done {
                let obg = if self.hover == HitId::OpenDirBtn {
                    COL_CTRL_HOVER
                } else {
                    COL_CTRL
                };
                cv.fill_rounded_rect_aa(
                    l.open_dir_btn,
                    s(10.0),
                    obg,
                    obg,
                    false,
                    Some((0xFFFFFF, 0.14)),
                    s(1.0),
                );
            }

            // Primary CTA button
            let (p0, p1, p_rim) = if self.phase == WizardPhase::Running {
                (0x303A5C, 0x303A5C, Some((0xFFFFFF, 0.08)))
            } else if self.phase == WizardPhase::Done {
                if self.hover == HitId::PrimaryBtn {
                    (0x28C76F, 0x4ADE80, Some((0xA7F3D0, 0.45)))
                } else {
                    (0x1FA75A, 0x34D399, Some((0x86EFAC, 0.35)))
                }
            } else if self.pressed == HitId::PrimaryBtn {
                (COL_ACCENT_PRESS, COL_ACCENT, Some((0xB4C6FF, 0.35)))
            } else if self.hover == HitId::PrimaryBtn {
                (COL_ACCENT_HOVER, 0x809CFF, Some((0xC7D4FF, 0.45)))
            } else {
                (COL_ACCENT, COL_ACCENT_HI, Some((0xB4C6FF, 0.35)))
            };
            cv.fill_rounded_rect_aa(l.primary_btn, s(10.0), p0, p1, true, p_rim, s(1.0));
        }

        // Flush before GDI icon & ClearType text rendering
        unsafe {
            GdiFlush();
            if !self.brand_icon.is_null() {
                DrawIconEx(
                    dc,
                    l.logo_rect.x.round() as i32,
                    l.logo_rect.y.round() as i32,
                    self.brand_icon,
                    l.logo_rect.w.round() as i32,
                    l.logo_rect.h.round() as i32,
                    0,
                    null_mut(),
                    DI_NORMAL,
                );
            }

            // Header title & pills
            draw_text(
                dc,
                self.fonts.title,
                "DeskPilot",
                FRect::new(s(62.0), s(16.0), s(94.0), s(30.0)),
                COL_FG_PRIMARY,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE,
            );
            draw_text(
                dc,
                self.fonts.subtitle,
                "· 安装向导",
                FRect::new(s(150.0), s(17.0), s(74.0), s(28.0)),
                COL_FG_SECONDARY,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE,
            );

            let ed_w = if self.summary.includes_wp_engine { s(158.0) } else { s(108.0) };
            let ed_label = if self.summary.includes_wp_engine {
                "完整版 · 含动态壁纸引擎"
            } else {
                "轻量版 · 极速包"
            };
            draw_text(
                dc,
                self.fonts.badge,
                ed_label,
                FRect::new(s(228.0), s(20.0), ed_w, s(22.0)),
                if self.summary.includes_wp_engine { 0xB8CCFF } else { COL_FG_SECONDARY },
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );
            draw_text(
                dc,
                self.fonts.badge,
                concat!("v", env!("CARGO_PKG_VERSION")),
                FRect::new(s(228.0) + ed_w + s(8.0), s(20.0), s(52.0), s(22.0)),
                COL_FG_MUTED,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );

            // Header control glyphs
            draw_text(
                dc,
                self.fonts.body,
                "—",
                l.min_btn,
                COL_FG_SECONDARY,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );
            draw_text(
                dc,
                self.fonts.body,
                "✕",
                l.close_btn,
                if self.hover == HitId::CloseBtn && self.phase != WizardPhase::Running {
                    0xFFFFFF
                } else {
                    COL_FG_SECONDARY
                },
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );

            // Hero card texts
            draw_text(
                dc,
                self.fonts.section,
                "原生桌面分区 · 液态玻璃组件 · 悬浮 Dock · 动态壁纸与创意工坊",
                FRect::new(l.hero_card.x + s(28.0), l.hero_card.y + s(14.0), l.hero_card.w - s(42.0), s(24.0)),
                COL_FG_PRIMARY,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );
            draw_text(
                dc,
                self.fonts.small,
                "纯 Rust 极速单文件内核 · 零捆绑无弹窗 · 升级 100% 保留配置与壁纸库",
                FRect::new(l.hero_card.x + s(28.0), l.hero_card.y + s(40.0), l.hero_card.w - s(42.0), s(22.0)),
                COL_FG_SECONDARY,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );

            // Path card header & upgrade badge
            draw_text(
                dc,
                self.fonts.section,
                "安装目录",
                FRect::new(l.path_card.x + s(16.0), l.path_card.y + s(10.0), s(70.0), s(22.0)),
                COL_FG_SECONDARY,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE,
            );
            if self.existing_dir.is_some() {
                draw_text(
                    dc,
                    self.fonts.badge,
                    "检测到旧版 · 将无损覆盖升级",
                    FRect::new(l.path_card.x + s(84.0), l.path_card.y + s(11.0), s(178.0), s(20.0)),
                    COL_GREEN,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                );
            }

            // Browse button label
            let browse_disabled = self.phase == WizardPhase::Running || self.phase == WizardPhase::Done;
            draw_text(
                dc,
                self.fonts.body,
                "浏览目录",
                l.browse_btn,
                if browse_disabled { COL_FG_MUTED } else { COL_FG_PRIMARY },
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );

            // Quick presets label + chips
            draw_text(
                dc,
                self.fonts.small,
                "常用路径：",
                FRect::new(s(40.0), s(254.0), s(64.0), s(24.0)),
                COL_FG_MUTED,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE,
            );
            for chip in &l.presets {
                let active_match = self
                    .path_text
                    .trim()
                    .eq_ignore_ascii_case(&chip.path.to_string_lossy());
                draw_text(
                    dc,
                    self.fonts.small,
                    &chip.label,
                    chip.rect,
                    if active_match { 0xC7D7FF } else { COL_FG_SECONDARY },
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                );
            }

            // Disk space hint
            draw_text(
                dc,
                self.fonts.small,
                &self.space_hint,
                l.space_rect,
                if self.space_low { COL_AMBER } else { COL_FG_MUTED },
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );

            // Checkbox labels
            let chk_txt_col = if self.phase == WizardPhase::Running || self.phase == WizardPhase::Done {
                COL_FG_MUTED
            } else {
                COL_FG_PRIMARY
            };
            let draw_chk_label = |row: FRect, label: &str, col: u32| {
                draw_text(
                    dc,
                    self.fonts.body,
                    label,
                    FRect::new(row.x + s(26.0), row.y, row.w - s(26.0), row.h),
                    col,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE,
                );
            };
            draw_chk_label(l.chk_desktop_row, "创建桌面快捷方式", chk_txt_col);
            draw_chk_label(l.chk_start_row, "添加到开始菜单与卸载列表", chk_txt_col);
            draw_chk_label(l.chk_auto_row, "开机自动静默启动到托盘", chk_txt_col);
            draw_chk_label(
                l.chk_launch_row,
                "安装完成后立即启动 DeskPilot",
                if self.phase == WizardPhase::Running {
                    COL_FG_MUTED
                } else {
                    COL_FG_PRIMARY
                },
            );

            // Percentage readout
            let pct_str = format!("{}%", self.progress_pct.min(100));
            draw_text(
                dc,
                self.fonts.small,
                &pct_str,
                l.progress_pct_rect,
                if self.phase == WizardPhase::Done {
                    COL_GREEN
                } else if self.phase == WizardPhase::Running {
                    0xB8CCFF
                } else {
                    COL_FG_MUTED
                },
                DT_RIGHT | DT_VCENTER | DT_SINGLELINE,
            );

            // Status message
            let status_col = match self.phase {
                WizardPhase::Done => COL_GREEN,
                WizardPhase::Failed => 0xF87171,
                WizardPhase::Running => COL_FG_PRIMARY,
                WizardPhase::Ready => {
                    if self.existing_dir.is_some() {
                        COL_GREEN
                    } else {
                        COL_FG_SECONDARY
                    }
                }
            };
            draw_text(
                dc,
                self.fonts.small,
                &self.status_text,
                l.status_rect,
                status_col,
                DT_LEFT | DT_WORDBREAK,
            );

            // Footer caption
            draw_text(
                dc,
                self.fonts.small,
                "纯净单文件 · 零捆绑 · 退出 100% 还原系统状态",
                FRect::new(s(24.0), l.footer_rect.y, s(320.0), l.footer_rect.h),
                COL_FG_MUTED,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE,
            );

            if self.phase == WizardPhase::Done {
                draw_text(
                    dc,
                    self.fonts.body,
                    "打开目录",
                    l.open_dir_btn,
                    COL_FG_PRIMARY,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                );
            }

            let primary_label = match self.phase {
                WizardPhase::Running => "正在极速安装...",
                WizardPhase::Done => {
                    if self.launch_now {
                        "立即启动并完成"
                    } else {
                        "完成"
                    }
                }
                WizardPhase::Failed => "重新尝试安装",
                WizardPhase::Ready => {
                    if self.existing_dir.is_some() {
                        "立即无损升级"
                    } else {
                        "立即安装 DeskPilot"
                    }
                }
            };
            draw_text(
                dc,
                self.fonts.button,
                primary_label,
                l.primary_btn,
                if self.phase == WizardPhase::Running {
                    COL_FG_SECONDARY
                } else {
                    0xFFFFFF
                },
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );
        }
    }
}

unsafe extern "system" fn install_wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut InstallState };
    if ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    let st = unsafe { &mut *ptr };

    match msg {
        WM_ERASEBKGND => 1,
        WM_CTLCOLOREDIT => {
            let hdc = wparam as HDC;
            unsafe {
                SetTextColor(hdc, rgb_to_colorref(COL_FG_PRIMARY));
                SetBkColor(hdc, rgb_to_colorref(COL_CTRL));
            }
            st.edit_brush as LRESULT
        }
        WM_COMMAND => {
            let id = (wparam & 0xFFFF) as isize;
            let code = ((wparam >> 16) & 0xFFFF) as u32;
            if id == ID_PATH_EDIT {
                if code == EN_CHANGE {
                    st.read_edit_text();
                    st.invalidate();
                } else if code == EN_SETFOCUS {
                    st.edit_focused = true;
                    st.invalidate();
                } else if code == EN_KILLFOCUS {
                    st.edit_focused = false;
                    st.invalidate();
                }
            }
            0
        }
        WM_MOUSEMOVE => {
            let x = (lparam as i16) as f32;
            let y = ((lparam >> 16) as i16) as f32;
            if !st.tracking_mouse {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: core::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                unsafe {
                    TrackMouseEvent(&mut tme);
                }
                st.tracking_mouse = true;
            }
            let next = st.hit_test(x, y);
            if next != st.hover {
                st.hover = next;
                st.invalidate();
            }
            0
        }
        WM_MOUSELEAVE => {
            st.tracking_mouse = false;
            if st.hover != HitId::None || st.pressed != HitId::None {
                st.hover = HitId::None;
                st.pressed = HitId::None;
                st.invalidate();
            }
            0
        }
        WM_SETCURSOR => {
            let clickable = !matches!(st.hover, HitId::None | HitId::TitleDrag);
            unsafe {
                SetCursor(LoadCursorW(null_mut(), if clickable { IDC_HAND } else { IDC_ARROW }));
            }
            1
        }
        WM_LBUTTONDOWN => {
            let x = (lparam as i16) as f32;
            let y = ((lparam >> 16) as i16) as f32;
            let hit = st.hit_test(x, y);
            if hit == HitId::TitleDrag {
                unsafe {
                    ReleaseCapture();
                    SendMessageW(hwnd, WM_NCLBUTTONDOWN, HTCAPTION as WPARAM, 0);
                }
                return 0;
            }
            if hit != HitId::None {
                unsafe {
                    SetFocus(hwnd);
                }
            }
            st.pressed = hit;
            st.invalidate();
            0
        }
        WM_LBUTTONUP => {
            let x = (lparam as i16) as f32;
            let y = ((lparam >> 16) as i16) as f32;
            let hit = st.hit_test(x, y);
            let was = st.pressed;
            st.pressed = HitId::None;
            if hit == was {
                match hit {
                    HitId::MinBtn => unsafe {
                        ShowWindow(hwnd, SW_MINIMIZE);
                    },
                    HitId::CloseBtn => {
                        if st.phase != WizardPhase::Running {
                            unsafe {
                                DestroyWindow(hwnd);
                            }
                        }
                    }
                    HitId::BrowseBtn => {
                        st.read_edit_text();
                        if let Some(picked) = browse_for_folder(hwnd, Path::new(st.path_text.trim())) {
                            st.set_path_text(&picked);
                        }
                    }
                    HitId::Preset(idx) => {
                        if let Some(chip) = st.layout.presets.get(idx) {
                            let p = chip.path.clone();
                            st.set_path_text(&p);
                        }
                    }
                    HitId::CheckDesktop => {
                        st.create_desktop = !st.create_desktop;
                    }
                    HitId::CheckStartMenu => {
                        st.create_start_menu = !st.create_start_menu;
                    }
                    HitId::CheckAutoStart => {
                        st.autostart = !st.autostart;
                    }
                    HitId::CheckLaunchNow => {
                        st.launch_now = !st.launch_now;
                    }
                    HitId::OpenDirBtn => {
                        if let Some(ref res) = st.result {
                            open_folder_in_explorer(&res.install_dir);
                        }
                    }
                    HitId::PrimaryBtn => match st.phase {
                        WizardPhase::Ready | WizardPhase::Failed => st.start_install(),
                        WizardPhase::Done => {
                            if st.launch_now {
                                if let Some(ref res) = st.result {
                                    launch_installed_app(&res.install_dir);
                                }
                            }
                            unsafe {
                                DestroyWindow(hwnd);
                            }
                        }
                        WizardPhase::Running => {}
                    },
                    _ => {}
                }
            }
            st.invalidate();
            0
        }
        WM_SETUP_PROGRESS => {
            st.progress_pct = (wparam as u32).min(99);
            if let Ok(g) = st.shared_status.lock() {
                st.status_text = g.clone();
            }
            st.invalidate();
            0
        }
        WM_SETUP_DONE => {
            let done = unsafe { Box::from_raw(lparam as *mut InstallResult) };
            st.phase = WizardPhase::Done;
            st.progress_pct = 100;
            st.status_text = format!(
                "安装完成！已写入 {} 个文件到 {}，所有配置均已安全保留。",
                done.extracted_count,
                done.install_dir.display()
            );
            st.result = Some(*done);
            st.exit_code = 0;
            st.invalidate();
            0
        }
        WM_SETUP_ERROR => {
            st.phase = WizardPhase::Failed;
            if let Ok(g) = st.shared_status.lock() {
                st.status_text = format!("安装失败：{}", *g);
            }
            if !st.edit_hwnd.is_null() {
                unsafe {
                    windows_sys::Win32::UI::Input::KeyboardAndMouse::EnableWindow(st.edit_hwnd, 1);
                }
            }
            st.exit_code = 5;
            st.invalidate();
            0
        }
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = unsafe { core::mem::zeroed() };
            let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
            let mut rc: RECT = unsafe { core::mem::zeroed() };
            unsafe {
                GetClientRect(hwnd, &mut rc);
            }
            let w = (rc.right - rc.left).max(1);
            let h = (rc.bottom - rc.top).max(1);
            if let Some((mem_dc, bmp, bits)) = unsafe { create_dib_surface(hdc, w, h) } {
                let pixels = unsafe { core::slice::from_raw_parts_mut(bits, (w * h) as usize) };
                st.paint_into(mem_dc, pixels);
                unsafe {
                    BitBlt(hdc, 0, 0, w, h, mem_dc, 0, 0, SRCCOPY);
                    DeleteObject(bmp as _);
                    DeleteDC(mem_dc);
                }
            }
            unsafe {
                EndPaint(hwnd, &ps);
            }
            0
        }
        WM_CLOSE => {
            if st.phase != WizardPhase::Running {
                unsafe {
                    DestroyWindow(hwnd);
                }
            }
            0
        }
        WM_DESTROY => {
            unsafe {
                PostQuitMessage(0);
            }
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

unsafe fn create_dib_surface(ref_dc: HDC, w: i32, h: i32) -> Option<(HDC, *mut core::ffi::c_void, *mut u32)> {
    unsafe {
        let mem_dc = CreateCompatibleDC(ref_dc);
        if mem_dc.is_null() {
            return None;
        }
        let mut bmi: BITMAPINFO = core::mem::zeroed();
        bmi.bmiHeader.biSize = core::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = w;
        bmi.bmiHeader.biHeight = -h; // top-down
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB;

        let mut bits: *mut core::ffi::c_void = null_mut();
        let bmp = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        if bmp.is_null() || bits.is_null() {
            DeleteDC(mem_dc);
            return None;
        }
        SelectObject(mem_dc, bmp as _);
        Some((mem_dc, bmp as *mut _, bits as *mut u32))
    }
}

pub fn run_install_wizard(
    self_exe: PathBuf,
    archive_bytes: Arc<Vec<u8>>,
    trailer_offset: Option<u64>,
    summary: PackageSummary,
    initial_dir: PathBuf,
    existing_dir: Option<PathBuf>,
    initial_autostart: bool,
    initial_launch: bool,
) -> i32 {
    unsafe {
        let hinst = GetModuleHandleW(null());
        let class_name = to_wide_z("DeskPilotSetupLumeWnd");
        let wc = WNDCLASSEXW {
            cbSize: core::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW | CS_DROPSHADOW,
            lpfnWndProc: Some(install_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: load_embedded_brand_icon(48),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: class_name.as_ptr(),
            hIconSm: load_embedded_brand_icon(24),
        };
        RegisterClassExW(&wc);

        let sys_dpi = (GetDpiForSystem() as i32).max(96);
        let has_d = has_ready_fixed_d_drive();
        let layout = InstallLayout::compute(sys_dpi, has_d);
        let sx = GetSystemMetrics(SM_CXSCREEN);
        let sy = GetSystemMetrics(SM_CYSCREEN);
        let wx = ((sx - layout.w) / 2).max(0);
        let wy = ((sy - layout.h) / 2).max(0);

        let title = to_wide_z("DeskPilot 安装向导");
        let hwnd = CreateWindowExW(
            0,
            class_name.as_ptr(),
            title.as_ptr(),
            WS_POPUP | WS_CLIPCHILDREN,
            wx,
            wy,
            layout.w,
            layout.h,
            null_mut(),
            null_mut(),
            hinst,
            null(),
        );
        if hwnd.is_null() {
            return 1;
        }

        let win_dpi = (GetDpiForWindow(hwnd) as i32).max(96);
        let layout = InstallLayout::compute(win_dpi, has_d);
        let wx = ((sx - layout.w) / 2).max(0);
        let wy = ((sy - layout.h) / 2).max(0);
        SetWindowPos(hwnd, null_mut(), wx, wy, layout.w, layout.h, 0x0004);
        apply_dwm_dark_chrome(hwnd);

        let big_ic = load_embedded_brand_icon(48);
        let sm_ic = load_embedded_brand_icon(24);
        if !big_ic.is_null() {
            SendMessageW(hwnd, WM_SETICON, ICON_BIG as WPARAM, big_ic as LPARAM);
        }
        if !sm_ic.is_null() {
            SendMessageW(hwnd, WM_SETICON, ICON_SMALL as WPARAM, sm_ic as LPARAM);
        }

        let fonts = FontSet::create(win_dpi);
        let edit_brush = CreateSolidBrush(rgb_to_colorref(COL_CTRL));
        let logo_size = layout.logo_rect.w.round() as i32;
        let brand_icon = load_embedded_brand_icon(logo_size.max(32));

        let edit_cls = to_wide_z("EDIT");
        let init_path_str = initial_dir.to_string_lossy().into_owned();
        let init_path_w = to_wide_z(&init_path_str);
        let edit_hwnd = CreateWindowExW(
            0,
            edit_cls.as_ptr(),
            init_path_w.as_ptr(),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | ES_AUTOHSCROLL as u32,
            layout.edit_inner.x.round() as i32,
            layout.edit_inner.y.round() as i32,
            layout.edit_inner.w.round() as i32,
            layout.edit_inner.h.round() as i32,
            hwnd,
            ID_PATH_EDIT as _,
            hinst,
            null(),
        );
        if !edit_hwnd.is_null() {
            SendMessageW(edit_hwnd, WM_SETFONT, fonts.edit as WPARAM, 1);
        }

        let initial_status = if let Some(ref ex) = existing_dir {
            format!(
                "已检测到本机安装于 {}，将无损覆盖升级并完整保留全部配置与壁纸库。",
                ex.display()
            )
        } else {
            "准备就绪，确认路径后点击「立即安装 DeskPilot」即可一步完成。".into()
        };

        let mut state = Box::new(InstallState {
            hwnd,
            edit_hwnd,
            edit_brush,
            brand_icon,
            fonts,
            layout,
            self_exe,
            archive_bytes,
            trailer_offset,
            summary,
            existing_dir,
            path_text: init_path_str,
            space_hint: String::new(),
            space_low: false,
            create_desktop: true,
            create_start_menu: true,
            autostart: initial_autostart,
            launch_now: initial_launch,
            phase: WizardPhase::Ready,
            progress_pct: 0,
            status_text: initial_status,
            shared_status: Arc::new(Mutex::new(String::new())),
            result: None,
            exit_code: 0,
            hover: HitId::None,
            pressed: HitId::None,
            edit_focused: false,
            tracking_mouse: false,
        });
        state.refresh_space_hint();

        let state_ptr = Box::into_raw(state);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);

        ShowWindow(hwnd, SW_SHOW);
        let mut msg: MSG = core::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let mut state = Box::from_raw(state_ptr);
        let code = state.exit_code;
        state.fonts.destroy();
        if !state.edit_brush.is_null() {
            DeleteObject(state.edit_brush as _);
        }
        if !state.brand_icon.is_null() {
            DestroyIcon(state.brand_icon);
        }
        if !big_ic.is_null() {
            DestroyIcon(big_ic);
        }
        if !sm_ic.is_null() {
            DestroyIcon(sm_ic);
        }
        code
    }
}

// ---------------------------------------------------------------------------
// Matching Lume Obsidian Uninstaller Window
// ---------------------------------------------------------------------------

struct UninstallLayout {
    w: i32,
    h: i32,
    sc: f32,
    header_rect: FRect,
    logo_rect: FRect,
    close_btn: FRect,
    info_card: FRect,
    progress_track: FRect,
    status_rect: FRect,
    footer_rect: FRect,
    cancel_btn: FRect,
    confirm_btn: FRect,
}

impl UninstallLayout {
    fn compute(dpi: i32) -> Self {
        let sc = (dpi as f32 / 96.0).max(1.0);
        let s = |v: f32| v * sc;
        let w = s(540.0).round() as i32;
        let h = s(344.0).round() as i32;
        Self {
            w,
            h,
            sc,
            header_rect: FRect::new(0.0, 0.0, w as f32, s(58.0)),
            logo_rect: FRect::new(s(20.0), s(14.0), s(28.0), s(28.0)),
            close_btn: FRect::new(w as f32 - s(44.0), s(15.0), s(28.0), s(28.0)),
            info_card: FRect::new(s(22.0), s(74.0), w as f32 - s(44.0), s(134.0)),
            progress_track: FRect::new(s(22.0), s(224.0), w as f32 - s(44.0), s(7.0)),
            status_rect: FRect::new(s(22.0), s(240.0), w as f32 - s(44.0), s(26.0)),
            footer_rect: FRect::new(0.0, h as f32 - s(64.0), w as f32, s(64.0)),
            cancel_btn: FRect::new(w as f32 - s(246.0), h as f32 - s(50.0), s(96.0), s(36.0)),
            confirm_btn: FRect::new(w as f32 - s(140.0), h as f32 - s(50.0), s(118.0), s(36.0)),
        }
    }
}

struct UninstallState {
    hwnd: HWND,
    brand_icon: HICON,
    fonts: FontSet,
    layout: UninstallLayout,
    self_exe: PathBuf,
    install_dir: PathBuf,
    phase: WizardPhase,
    progress_pct: u32,
    status_text: String,
    shared_status: Arc<Mutex<String>>,
    hover: HitId,
    pressed: HitId,
    tracking_mouse: bool,
    exit_code: i32,
}

impl UninstallState {
    fn hit_test(&self, x: f32, y: f32) -> HitId {
        let l = &self.layout;
        if l.close_btn.contains(x, y) {
            return HitId::CloseBtn;
        }
        if l.header_rect.contains(x, y) {
            return HitId::TitleDrag;
        }
        if l.confirm_btn.contains(x, y) {
            return HitId::PrimaryBtn;
        }
        if self.phase != WizardPhase::Done && l.cancel_btn.contains(x, y) {
            return HitId::SecondaryBtn;
        }
        HitId::None
    }

    fn invalidate(&self) {
        if !self.hwnd.is_null() {
            unsafe {
                InvalidateRect(self.hwnd, null(), 0);
            }
        }
    }

    fn start_uninstall(&mut self) {
        self.phase = WizardPhase::Running;
        self.progress_pct = 10;
        self.status_text = "正在优雅退出 DeskPilot 并还原任务栏...".into();
        self.invalidate();

        let hwnd_raw = self.hwnd as usize;
        let self_exe = self.self_exe.clone();
        let install_dir = self.install_dir.clone();
        let shared = Arc::clone(&self.shared_status);

        thread::spawn(move || {
            let res = perform_uninstall_with_progress(&self_exe, &install_dir, |pct, msg| {
                if let Ok(mut g) = shared.lock() {
                    *g = msg.to_string();
                }
                unsafe {
                    PostMessageW(hwnd_raw as HWND, WM_SETUP_PROGRESS, pct as WPARAM, 0);
                }
            });
            match res {
                Ok(()) => unsafe {
                    PostMessageW(hwnd_raw as HWND, WM_SETUP_DONE, 0, 0);
                },
                Err(e) => {
                    if let Ok(mut g) = shared.lock() {
                        *g = e;
                    }
                    unsafe {
                        PostMessageW(hwnd_raw as HWND, WM_SETUP_ERROR, 0, 0);
                    }
                }
            }
        });
    }

    fn paint_into(&self, dc: HDC, pixels: &mut [u32]) {
        let l = &self.layout;
        let sc = l.sc;
        let s = |v: f32| v * sc;
        {
            let mut cv = Canvas { pixels, w: l.w, h: l.h };
            cv.clear(COL_BG);
            cv.draw_radial_glow(s(100.0), s(30.0), s(210.0), COL_DANGER, 0.11);
            cv.fill_hline(0, 0, l.w, 0xFFFFFF, 0.10);
            cv.fill_hline(l.h - 1, 0, l.w, 0xFFFFFF, 0.06);
            cv.fill_vline(0, 0, l.h, 0xFFFFFF, 0.08);
            cv.fill_vline(l.w - 1, 0, l.h, 0xFFFFFF, 0.08);
            cv.fill_hline(l.header_rect.h.round() as i32, 0, l.w, 0xFFFFFF, 0.08);

            let close_bg = if self.hover == HitId::CloseBtn && self.phase != WizardPhase::Running {
                COL_DANGER
            } else {
                COL_CTRL
            };
            cv.fill_rounded_rect_aa(l.close_btn, s(8.0), close_bg, close_bg, false, Some((0xFFFFFF, 0.08)), s(1.0));

            cv.fill_rounded_rect_aa(l.info_card, s(14.0), COL_CARD, COL_CARD, false, Some((0xFFFFFF, 0.09)), s(1.0));
            cv.fill_rounded_rect_aa(l.progress_track, s(3.5), COL_CTRL, COL_CTRL, false, Some((0xFFFFFF, 0.07)), s(1.0));
            if self.progress_pct > 0 {
                let fw = (l.progress_track.w * (self.progress_pct.min(100) as f32 / 100.0)).max(s(8.0));
                let (c0, c1) = if self.phase == WizardPhase::Done {
                    (0x22C55E, COL_GREEN)
                } else {
                    (COL_DANGER, 0xF97316)
                };
                cv.fill_rounded_rect_aa(
                    FRect::new(l.progress_track.x, l.progress_track.y, fw, l.progress_track.h),
                    s(3.5),
                    c0,
                    c1,
                    true,
                    None,
                    0.0,
                );
            }

            cv.fill_rect_solid(l.footer_rect, COL_FOOTER);
            cv.fill_hline(l.footer_rect.y.round() as i32, 0, l.w, 0xFFFFFF, 0.08);

            if self.phase != WizardPhase::Done {
                let cbg = if self.hover == HitId::SecondaryBtn && self.phase != WizardPhase::Running {
                    COL_CTRL_HOVER
                } else {
                    COL_CTRL
                };
                cv.fill_rounded_rect_aa(l.cancel_btn, s(9.0), cbg, cbg, false, Some((0xFFFFFF, 0.12)), s(1.0));
            }
            let (b0, b1) = if self.phase == WizardPhase::Done {
                (COL_ACCENT, COL_ACCENT_HI)
            } else if self.phase == WizardPhase::Running {
                (0x47282B, 0x47282B)
            } else if self.hover == HitId::PrimaryBtn {
                (COL_DANGER_HOVER, 0xF87171)
            } else {
                (COL_DANGER, 0xE11D48)
            };
            cv.fill_rounded_rect_aa(l.confirm_btn, s(9.0), b0, b1, true, Some((0xFFFFFF, 0.14)), s(1.0));
        }

        unsafe {
            GdiFlush();
            if !self.brand_icon.is_null() {
                DrawIconEx(
                    dc,
                    l.logo_rect.x.round() as i32,
                    l.logo_rect.y.round() as i32,
                    self.brand_icon,
                    l.logo_rect.w.round() as i32,
                    l.logo_rect.h.round() as i32,
                    0,
                    null_mut(),
                    DI_NORMAL,
                );
            }
            draw_text(
                dc,
                self.fonts.title,
                "DeskPilot · 卸载向导",
                FRect::new(s(58.0), s(14.0), s(280.0), s(30.0)),
                COL_FG_PRIMARY,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE,
            );
            draw_text(dc, self.fonts.body, "✕", l.close_btn, COL_FG_SECONDARY, DT_CENTER | DT_VCENTER | DT_SINGLELINE);

            let dir_line = format!("安装目录：{}", self.install_dir.display());
            draw_text(
                dc,
                self.fonts.section,
                "确定要卸载 DeskPilot 桌面空间与美化管家吗？",
                FRect::new(l.info_card.x + s(16.0), l.info_card.y + s(14.0), l.info_card.w - s(32.0), s(24.0)),
                COL_FG_PRIMARY,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE,
            );
            draw_text(
                dc,
                self.fonts.small,
                &dir_line,
                FRect::new(l.info_card.x + s(16.0), l.info_card.y + s(40.0), l.info_card.w - s(32.0), s(20.0)),
                COL_FG_SECONDARY,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
            );
            draw_text(
                dc,
                self.fonts.small,
                "• 优雅退出进程并 100% 还原原生任务栏与桌面图标状态",
                FRect::new(l.info_card.x + s(16.0), l.info_card.y + s(66.0), l.info_card.w - s(32.0), s(20.0)),
                COL_FG_SECONDARY,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE,
            );
            draw_text(
                dc,
                self.fonts.small,
                "• 移除桌面/开始菜单快捷方式与开机自启，仅清理程序文件",
                FRect::new(l.info_card.x + s(16.0), l.info_card.y + s(86.0), l.info_card.w - s(32.0), s(20.0)),
                COL_FG_SECONDARY,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE,
            );
            draw_text(
                dc,
                self.fonts.small,
                "• 完整保留 data/ 与 %AppData%\\DeskPilot\\ 个人配置与壁纸库",
                FRect::new(l.info_card.x + s(16.0), l.info_card.y + s(106.0), l.info_card.w - s(32.0), s(20.0)),
                COL_GREEN,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE,
            );

            let scol = match self.phase {
                WizardPhase::Done => COL_GREEN,
                WizardPhase::Failed => 0xF87171,
                _ => COL_FG_SECONDARY,
            };
            draw_text(dc, self.fonts.small, &self.status_text, l.status_rect, scol, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);

            if self.phase != WizardPhase::Done {
                draw_text(dc, self.fonts.body, "取消", l.cancel_btn, COL_FG_PRIMARY, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
            }
            let lbl = match self.phase {
                WizardPhase::Running => "正在卸载...",
                WizardPhase::Done => "完成",
                _ => "确认卸载",
            };
            draw_text(dc, self.fonts.button, lbl, l.confirm_btn, 0xFFFFFF, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
        }
    }
}

unsafe extern "system" fn uninstall_wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut UninstallState };
    if ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    let st = unsafe { &mut *ptr };
    match msg {
        WM_ERASEBKGND => 1,
        WM_MOUSEMOVE => {
            let x = (lparam as i16) as f32;
            let y = ((lparam >> 16) as i16) as f32;
            if !st.tracking_mouse {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: core::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                unsafe { TrackMouseEvent(&mut tme); }
                st.tracking_mouse = true;
            }
            let next = st.hit_test(x, y);
            if next != st.hover {
                st.hover = next;
                st.invalidate();
            }
            0
        }
        WM_MOUSELEAVE => {
            st.tracking_mouse = false;
            st.hover = HitId::None;
            st.pressed = HitId::None;
            st.invalidate();
            0
        }
        WM_SETCURSOR => {
            let clickable = !matches!(st.hover, HitId::None | HitId::TitleDrag);
            unsafe { SetCursor(LoadCursorW(null_mut(), if clickable { IDC_HAND } else { IDC_ARROW })); }
            1
        }
        WM_LBUTTONDOWN => {
            let x = (lparam as i16) as f32;
            let y = ((lparam >> 16) as i16) as f32;
            let hit = st.hit_test(x, y);
            if hit == HitId::TitleDrag {
                unsafe {
                    ReleaseCapture();
                    SendMessageW(hwnd, WM_NCLBUTTONDOWN, HTCAPTION as WPARAM, 0);
                }
                return 0;
            }
            st.pressed = hit;
            st.invalidate();
            0
        }
        WM_LBUTTONUP => {
            let x = (lparam as i16) as f32;
            let y = ((lparam >> 16) as i16) as f32;
            let hit = st.hit_test(x, y);
            let was = st.pressed;
            st.pressed = HitId::None;
            if hit == was {
                match hit {
                    HitId::CloseBtn | HitId::SecondaryBtn => {
                        if st.phase != WizardPhase::Running {
                            unsafe { DestroyWindow(hwnd); }
                        }
                    }
                    HitId::PrimaryBtn => match st.phase {
                        WizardPhase::Ready | WizardPhase::Failed => st.start_uninstall(),
                        WizardPhase::Done => unsafe { DestroyWindow(hwnd); },
                        WizardPhase::Running => {}
                    },
                    _ => {}
                }
            }
            st.invalidate();
            0
        }
        WM_SETUP_PROGRESS => {
            st.progress_pct = (wparam as u32).min(99);
            if let Ok(g) = st.shared_status.lock() {
                st.status_text = g.clone();
            }
            st.invalidate();
            0
        }
        WM_SETUP_DONE => {
            st.phase = WizardPhase::Done;
            st.progress_pct = 100;
            st.status_text = "DeskPilot 已安全卸载，任务栏与用户配置已完好保留。".into();
            st.exit_code = 0;
            st.invalidate();
            0
        }
        WM_SETUP_ERROR => {
            st.phase = WizardPhase::Failed;
            if let Ok(g) = st.shared_status.lock() {
                st.status_text = format!("卸载出错：{}", *g);
            }
            st.exit_code = 1;
            st.invalidate();
            0
        }
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = unsafe { core::mem::zeroed() };
            let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
            let mut rc: RECT = unsafe { core::mem::zeroed() };
            unsafe { GetClientRect(hwnd, &mut rc); }
            let w = (rc.right - rc.left).max(1);
            let h = (rc.bottom - rc.top).max(1);
            if let Some((mem_dc, bmp, bits)) = unsafe { create_dib_surface(hdc, w, h) } {
                let pixels = unsafe { core::slice::from_raw_parts_mut(bits, (w * h) as usize) };
                st.paint_into(mem_dc, pixels);
                unsafe {
                    BitBlt(hdc, 0, 0, w, h, mem_dc, 0, 0, SRCCOPY);
                    DeleteObject(bmp as _);
                    DeleteDC(mem_dc);
                }
            }
            unsafe { EndPaint(hwnd, &ps); }
            0
        }
        WM_CLOSE => {
            if st.phase != WizardPhase::Running {
                unsafe { DestroyWindow(hwnd); }
            }
            0
        }
        WM_DESTROY => {
            unsafe { PostQuitMessage(0); }
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

pub fn run_uninstall_wizard(self_exe: PathBuf, install_dir: PathBuf) -> i32 {
    unsafe {
        let hinst = GetModuleHandleW(null());
        let class_name = to_wide_z("DeskPilotUninstallLumeWnd");
        let wc = WNDCLASSEXW {
            cbSize: core::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW | CS_DROPSHADOW,
            lpfnWndProc: Some(uninstall_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: load_embedded_brand_icon(48),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: class_name.as_ptr(),
            hIconSm: load_embedded_brand_icon(24),
        };
        RegisterClassExW(&wc);

        let sys_dpi = (GetDpiForSystem() as i32).max(96);
        let layout = UninstallLayout::compute(sys_dpi);
        let sx = GetSystemMetrics(SM_CXSCREEN);
        let sy = GetSystemMetrics(SM_CYSCREEN);
        let wx = ((sx - layout.w) / 2).max(0);
        let wy = ((sy - layout.h) / 2).max(0);

        let title = to_wide_z("卸载 DeskPilot");
        let hwnd = CreateWindowExW(
            0,
            class_name.as_ptr(),
            title.as_ptr(),
            WS_POPUP,
            wx,
            wy,
            layout.w,
            layout.h,
            null_mut(),
            null_mut(),
            hinst,
            null(),
        );
        if hwnd.is_null() {
            return 1;
        }
        let win_dpi = (GetDpiForWindow(hwnd) as i32).max(96);
        let layout = UninstallLayout::compute(win_dpi);
        SetWindowPos(hwnd, null_mut(), ((sx - layout.w) / 2).max(0), ((sy - layout.h) / 2).max(0), layout.w, layout.h, 0x0004);
        apply_dwm_dark_chrome(hwnd);

        let big_ic = load_embedded_brand_icon(48);
        let sm_ic = load_embedded_brand_icon(24);
        if !big_ic.is_null() {
            SendMessageW(hwnd, WM_SETICON, ICON_BIG as WPARAM, big_ic as LPARAM);
        }
        if !sm_ic.is_null() {
            SendMessageW(hwnd, WM_SETICON, ICON_SMALL as WPARAM, sm_ic as LPARAM);
        }
        let fonts = FontSet::create(win_dpi);
        let brand_icon = load_embedded_brand_icon(layout.logo_rect.w.round().max(28.0) as i32);

        let state = Box::new(UninstallState {
            hwnd,
            brand_icon,
            fonts,
            layout,
            self_exe,
            install_dir,
            phase: WizardPhase::Ready,
            progress_pct: 0,
            status_text: "点击「确认卸载」后将安全清理程序并还原系统状态。".into(),
            shared_status: Arc::new(Mutex::new(String::new())),
            hover: HitId::None,
            pressed: HitId::None,
            tracking_mouse: false,
            exit_code: 0,
        });
        let ptr = Box::into_raw(state);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr as isize);

        ShowWindow(hwnd, SW_SHOW);
        let mut msg: MSG = core::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let mut st = Box::from_raw(ptr);
        let code = st.exit_code;
        st.fonts.destroy();
        if !st.brand_icon.is_null() {
            DestroyIcon(st.brand_icon);
        }
        if !big_ic.is_null() {
            DestroyIcon(big_ic);
        }
        if !sm_ic.is_null() {
            DestroyIcon(sm_ic);
        }
        code
    }
}

/// Headless offscreen renderer used for visual inspection without popping any UI window.
pub fn render_install_preview_bmp(out_bmp_path: &Path, includes_wp: bool, dpi: i32) -> Result<(), String> {
    use std::io::Write;
    unsafe {
        let layout = InstallLayout::compute(dpi.max(96), true);
        let fonts = FontSet::create(dpi.max(96));
        let brand_icon = load_embedded_brand_icon(layout.logo_rect.w.round().max(32.0) as i32);
        let mut st = InstallState {
            hwnd: null_mut(),
            edit_hwnd: null_mut(),
            edit_brush: null_mut(),
            brand_icon,
            fonts,
            layout,
            self_exe: PathBuf::new(),
            archive_bytes: Arc::new(Vec::new()),
            trailer_offset: None,
            summary: PackageSummary {
                file_count: if includes_wp { 420 } else { 88 },
                uncompressed_bytes: if includes_wp { 196 * 1024 * 1024 } else { 42 * 1024 * 1024 },
                includes_wp_engine: includes_wp,
            },
            existing_dir: Some(default_install_dir()),
            path_text: default_install_dir().to_string_lossy().into_owned(),
            space_hint: String::new(),
            space_low: false,
            create_desktop: true,
            create_start_menu: true,
            autostart: true,
            launch_now: true,
            phase: WizardPhase::Ready,
            progress_pct: 36,
            status_text: format!(
                "已检测到本机安装于 {}，将无损覆盖升级并完整保留全部配置与壁纸库。",
                default_install_dir().display()
            ),
            shared_status: Arc::new(Mutex::new(String::new())),
            result: None,
            exit_code: 0,
            hover: HitId::PrimaryBtn,
            pressed: HitId::None,
            edit_focused: true,
            tracking_mouse: false,
        };
        st.refresh_space_hint();

        let screen_dc = windows_sys::Win32::Graphics::Gdi::GetDC(null_mut());
        let (mem_dc, bmp, bits) = create_dib_surface(screen_dc, st.layout.w, st.layout.h)
            .ok_or_else(|| "CreateDIBSection failed".to_string())?;
        let pixels = core::slice::from_raw_parts_mut(bits, (st.layout.w * st.layout.h) as usize);
        st.paint_into(mem_dc, pixels);
        // Simulate the EDIT control text in offscreen preview
        draw_text(
            mem_dc,
            st.fonts.edit,
            &st.path_text,
            st.layout.edit_inner,
            COL_FG_PRIMARY,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS,
        );
        GdiFlush();

        let w = st.layout.w as u32;
        let h = st.layout.h as u32;
        let row_bytes = w * 4;
        let img_bytes = row_bytes * h;
        let file_size = 54 + img_bytes;

        let mut f = std::fs::File::create(out_bmp_path).map_err(|e| e.to_string())?;
        let mut hdr = [0u8; 54];
        hdr[0..2].copy_from_slice(b"BM");
        hdr[2..6].copy_from_slice(&file_size.to_le_bytes());
        hdr[10..14].copy_from_slice(&54u32.to_le_bytes());
        hdr[14..18].copy_from_slice(&40u32.to_le_bytes());
        hdr[18..22].copy_from_slice(&(w as i32).to_le_bytes());
        hdr[22..26].copy_from_slice(&(-(h as i32)).to_le_bytes()); // top-down BMP
        hdr[26..28].copy_from_slice(&1u16.to_le_bytes());
        hdr[28..30].copy_from_slice(&32u16.to_le_bytes());
        hdr[34..38].copy_from_slice(&img_bytes.to_le_bytes());
        f.write_all(&hdr).map_err(|e| e.to_string())?;
        let raw_bytes = core::slice::from_raw_parts(bits as *const u8, img_bytes as usize);
        f.write_all(raw_bytes).map_err(|e| e.to_string())?;

        DeleteObject(bmp as _);
        DeleteDC(mem_dc);
        windows_sys::Win32::Graphics::Gdi::ReleaseDC(null_mut(), screen_dc);
        st.fonts.destroy();
        if !st.brand_icon.is_null() {
            DestroyIcon(st.brand_icon);
        }
        Ok(())
    }
}
