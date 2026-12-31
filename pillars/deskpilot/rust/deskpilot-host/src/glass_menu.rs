//! Pure-Rust Optical Liquid Glass Context Menu (`show_glass_context_menu`).
//!
//! Drop-in synchronous replacement for Win32 `TrackPopupMenuEx(TPM_RETURNCMD)`:
//! - True `deskpilot-glass` live-screen Snell refraction + soft outer drop shadow (`shadow_pad`)
//! - Respects global sharp (`corner_radius_cfg == 0`) vs rounded (`12px` / `7px`) geometry
//! - Luminance-adaptive typography (`luma >= 0.56` deep charcoal vs `< 0.56` crisp white + shadow)
//! - Single-level cascading submenu with automatic monitor work-area edge flipping
//! - Full mouse + keyboard (`Up` / `Down` / `Left` / `Right` / `Enter` / `Esc`) navigation
//! - Safe modal message loop (preserves `WM_QUIT`, zero HWND / DComp resource leaks)

use std::cell::RefCell;
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::time::{Duration, Instant};

use deskpilot_glass::{
    OverlayBitmapLayer, OverlayLine, OverlayPrimitive, OverlayRichText, OverlayRoundedRect,
    OverlayTextAlign, OverlayTriangle,
};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint, ValidateRect,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_DOWN, VK_ESCAPE, VK_LBUTTON,
    VK_LEFT, VK_RBUTTON, VK_RETURN, VK_RIGHT, VK_UP,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW,
    HWND_TOPMOST, KillTimer, LoadCursorW, MSG, PostQuitMessage, RegisterClassExW, SW_SHOW,
    SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SetForegroundWindow, SetTimer, SetWindowPos, ShowWindow,
    TranslateMessage, WM_ACTIVATE, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_RBUTTONDOWN, WM_RBUTTONUP,
    WM_TIMER, WNDCLASSEXW, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};

use crate::desktop::to_wide_z;
use crate::glass::{
    DESKTOP_TEXT_SHADOW, GlassSkin, NativeGlassLib, capture_popup_backdrop,
    push_desktop_glass_text, render_popup_glass_plate_with_live,
    resolve_concentric_inner_radius_px, resolve_unified_outer_radius_px,
};

const WA_INACTIVE: usize = 0;
const MA_NOACTIVATE: isize = 3;
const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_MBUTTONDOWN: u32 = 0x0207;
const WM_NCLBUTTONDOWN: u32 = 0x00A1;
const WM_NCRBUTTONDOWN: u32 = 0x00A4;
const IDC_ARROW_PTR: *const u16 = 32512 as *const u16;
const TIMER_OUTSIDE_GUARD: usize = 0x7611;

const LIVE_BACKDROP_PAD: i32 = 22;
const BASE_SHADOW_PAD: f32 = 12.0;
const BASE_PAD_X: f32 = 6.0;
const BASE_PAD_Y: f32 = 6.0;
const BASE_ROW_H: f32 = 32.0;
const BASE_SEP_H: f32 = 9.0;
const BASE_CHECK_SLOT_W: f32 = 18.0;
const BASE_MIN_CARD_W: f32 = 176.0;
const BASE_MAX_CARD_W: f32 = 260.0;
const BASE_EDGE_MARGIN: f32 = 6.0;
const BASE_SUBMENU_GAP: f32 = 4.0;

/// Declarative item model for [`show_glass_context_menu`].
#[allow(dead_code)]
#[derive(Clone, Debug)]
pub enum GlassMenuItem {
    Action {
        id: u32,
        label: String,
        shortcut: Option<String>,
        checked: bool,
        danger: bool,
        enabled: bool,
    },
    Submenu {
        label: String,
        items: Vec<GlassMenuItem>,
    },
    Separator,
}

#[allow(dead_code)]
impl GlassMenuItem {
    pub fn action(id: u32, label: impl Into<String>) -> Self {
        Self::Action {
            id,
            label: label.into(),
            shortcut: None,
            checked: false,
            danger: false,
            enabled: true,
        }
    }

    pub fn action_checked(id: u32, label: impl Into<String>, checked: bool) -> Self {
        Self::Action {
            id,
            label: label.into(),
            shortcut: None,
            checked,
            danger: false,
            enabled: true,
        }
    }

    pub fn action_shortcut(
        id: u32,
        label: impl Into<String>,
        shortcut: impl Into<String>,
    ) -> Self {
        Self::Action {
            id,
            label: label.into(),
            shortcut: Some(shortcut.into()),
            checked: false,
            danger: false,
            enabled: true,
        }
    }

    pub fn action_danger(
        id: u32,
        label: impl Into<String>,
        shortcut: Option<&str>,
    ) -> Self {
        Self::Action {
            id,
            label: label.into(),
            shortcut: shortcut.map(str::to_string),
            checked: false,
            danger: true,
            enabled: true,
        }
    }

    pub fn submenu(label: impl Into<String>, items: Vec<GlassMenuItem>) -> Self {
        Self::Submenu {
            label: label.into(),
            items,
        }
    }

    pub fn separator() -> Self {
        Self::Separator
    }

    pub fn with_enabled(mut self, enabled: bool) -> Self {
        if let Self::Action {
            enabled: ref mut flag,
            ..
        } = self
        {
            *flag = enabled;
        }
        self
    }

    #[inline]
    fn is_interactive(&self) -> bool {
        match self {
            Self::Action { enabled, .. } => *enabled,
            Self::Submenu { items, .. } => !items.is_empty(),
            Self::Separator => false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RectI {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

impl RectI {
    #[inline]
    fn from_xywh(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self {
            left: x,
            top: y,
            right: x + w,
            bottom: y + h,
        }
    }

    #[inline]
    fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }
}

#[derive(Clone, Copy, Debug)]
struct MenuRowLayout {
    index: usize,
    top: f32,
    bottom: f32,
    is_separator: bool,
    interactive: bool,
}

#[derive(Clone, Debug)]
struct MenuLayout {
    card_w: i32,
    card_h: i32,
    pad_x: f32,
    pad_y: f32,
    check_slot_w: f32,
    dpi: f32,
    rows: Vec<MenuRowLayout>,
}

impl MenuLayout {
    fn hit_test_inside_card(&self, card_x: f32, card_y: f32) -> bool {
        card_x >= 0.0
            && card_x < self.card_w as f32
            && card_y >= 0.0
            && card_y < self.card_h as f32
    }

    fn hit_test_interactive(&self, card_x: f32, card_y: f32) -> Option<usize> {
        if !self.hit_test_inside_card(card_x, card_y) {
            return None;
        }
        for row in &self.rows {
            if card_y >= row.top && card_y < row.bottom {
                return if !row.is_separator && row.interactive {
                    Some(row.index)
                } else {
                    None
                };
            }
        }
        None
    }

    fn row_top(&self, index: usize) -> Option<f32> {
        self.rows
            .iter()
            .find(|r| r.index == index)
            .map(|r| r.top)
    }
}

/// Resolves `(outer_radius, hover_radius)` in physical pixels from `corner_radius_cfg`, DPI,
/// and menu card dimensions using the unified outer + concentric inner radius helpers.
/// `corner_radius_cfg <= 0` enforces razor-sharp 90° right angles `(0.0, 0.0)`.
fn resolve_menu_radii(corner_radius_cfg: i32, dpi: f32, card_w: f32, card_h: f32) -> (f32, f32) {
    let safe_dpi = if dpi.is_finite() && dpi > 0.1 { dpi } else { 1.0 };
    let outer_r = resolve_unified_outer_radius_px(corner_radius_cfg, safe_dpi, card_w, card_h);
    let pad_x = (BASE_PAD_X * safe_dpi).round();
    let item_w = (card_w - pad_x * 2.0).max(1.0);
    let item_h = ((BASE_ROW_H * safe_dpi).round() - 2.0).max(1.0);
    let hover_r = resolve_concentric_inner_radius_px(outer_r, 4.0 * safe_dpi, item_w, item_h);
    (outer_r, hover_r)
}

/// Fast CJK-aware text advance estimate (px) so layout calculation is deterministic and pure CPU.
fn estimate_text_width(text: &str, font_size: f32) -> f32 {
    let mut w = 0.0f32;
    for ch in text.chars() {
        let factor = if (ch as u32) >= 0x2E80 {
            1.02
        } else if matches!(ch, ' ' | '.' | ',' | ':' | ';' | '|' | 'i' | 'l' | 'I' | '1' | '!' | '\'')
        {
            0.42
        } else if ch.is_ascii_uppercase() || matches!(ch, 'W' | 'M' | '@' | '%') {
            0.70
        } else {
            0.58
        };
        w += font_size * factor;
    }
    w
}

/// Computes compact menu card dimensions and per-row geometry for `items` at `dpi`.
fn compute_menu_layout(items: &[GlassMenuItem], dpi: f32) -> MenuLayout {
    let safe_dpi = if dpi.is_finite() && dpi > 0.1 {
        dpi.clamp(0.75, 3.0)
    } else {
        1.0
    };
    let pad_x = (BASE_PAD_X * safe_dpi).round();
    let pad_y = (BASE_PAD_Y * safe_dpi).round();
    let row_h = (BASE_ROW_H * safe_dpi).round();
    let sep_h = (BASE_SEP_H * safe_dpi).round();
    let check_slot_w = (BASE_CHECK_SLOT_W * safe_dpi).round();
    let label_font = 13.0 * safe_dpi;
    let shortcut_font = 11.0 * safe_dpi;

    let mut max_w = BASE_MIN_CARD_W * safe_dpi;
    let mut y = pad_y;
    let mut rows = Vec::with_capacity(items.len());

    for (index, item) in items.iter().enumerate() {
        match item {
            GlassMenuItem::Separator => {
                rows.push(MenuRowLayout {
                    index,
                    top: y,
                    bottom: y + sep_h,
                    is_separator: true,
                    interactive: false,
                });
                y += sep_h;
            }
            GlassMenuItem::Action {
                label, shortcut, ..
            } => {
                let label_w = estimate_text_width(label, label_font);
                let right_w = match shortcut.as_deref() {
                    Some(sc) if !sc.is_empty() => {
                        16.0 * safe_dpi + estimate_text_width(sc, shortcut_font)
                    }
                    _ => 0.0,
                };
                let needed = pad_x * 2.0 + check_slot_w + 18.0 * safe_dpi + label_w + right_w;
                if needed > max_w {
                    max_w = needed;
                }
                rows.push(MenuRowLayout {
                    index,
                    top: y,
                    bottom: y + row_h,
                    is_separator: false,
                    interactive: item.is_interactive(),
                });
                y += row_h;
            }
            GlassMenuItem::Submenu { label, .. } => {
                let label_w = estimate_text_width(label, label_font);
                let needed =
                    pad_x * 2.0 + check_slot_w + 18.0 * safe_dpi + label_w + 20.0 * safe_dpi;
                if needed > max_w {
                    max_w = needed;
                }
                rows.push(MenuRowLayout {
                    index,
                    top: y,
                    bottom: y + row_h,
                    is_separator: false,
                    interactive: item.is_interactive(),
                });
                y += row_h;
            }
        }
    }

    let min_w = BASE_MIN_CARD_W * safe_dpi;
    let max_cap_w = BASE_MAX_CARD_W * safe_dpi;
    let card_w = max_w.clamp(min_w, max_cap_w).round() as i32;
    let card_h = (y + pad_y).max(row_h + pad_y * 2.0).round() as i32;

    MenuLayout {
        card_w,
        card_h,
        pad_x,
        pad_y,
        check_slot_w,
        dpi: safe_dpi,
        rows,
    }
}

/// Places the primary menu card near `(anchor_x, anchor_y)`, flipping left/up when near monitor
/// work-area edges so the menu never overflows outside the visible screen.
fn compute_main_menu_pos(
    anchor_x: i32,
    anchor_y: i32,
    card_w: i32,
    card_h: i32,
    work: RectI,
    dpi: f32,
) -> (i32, i32) {
    let margin = (BASE_EDGE_MARGIN * dpi.max(1.0)).round() as i32;
    let min_x = work.left + margin;
    let max_x = (work.right - margin - card_w).max(min_x);
    let min_y = work.top + margin;
    let max_y = (work.bottom - margin - card_h).max(min_y);

    let mut x = anchor_x;
    if x + card_w > work.right - margin {
        x = anchor_x - card_w;
    }
    let mut y = anchor_y;
    if y + card_h > work.bottom - margin {
        y = anchor_y - card_h;
    }

    (x.clamp(min_x, max_x), y.clamp(min_y, max_y))
}

/// Places a cascading submenu adjacent to `parent_card` (default right, flipping left when
/// horizontal room is insufficient) and aligned vertically to `row_top_screen`.
fn compute_submenu_pos(
    parent_card: RectI,
    row_top_screen: i32,
    sub_w: i32,
    sub_h: i32,
    pad_y: i32,
    work: RectI,
    dpi: f32,
) -> (i32, i32) {
    let margin = (BASE_EDGE_MARGIN * dpi.max(1.0)).round() as i32;
    let gap = (BASE_SUBMENU_GAP * dpi.max(1.0)).round() as i32;
    let min_x = work.left + margin;
    let max_x = (work.right - margin - sub_w).max(min_x);
    let min_y = work.top + margin;
    let max_y = (work.bottom - margin - sub_h).max(min_y);

    let right_x = parent_card.right + gap;
    let left_x = parent_card.left - gap - sub_w;
    let x = if right_x + sub_w <= work.right - margin {
        right_x
    } else if left_x >= work.left + margin {
        left_x
    } else {
        // Pick whichever side has more room inside the monitor work area.
        let space_right = (work.right - margin) - parent_card.right;
        let space_left = parent_card.left - (work.left + margin);
        if space_left > space_right {
            left_x.clamp(min_x, max_x)
        } else {
            right_x.clamp(min_x, max_x)
        }
    };

    let y = (row_top_screen - pad_y).clamp(min_y, max_y);
    (x, y)
}

/// Advances keyboard selection by `delta` (`+1` down / `-1` up), skipping separators and disabled
/// items with smooth wrap-around.
fn next_navigable_index(items: &[GlassMenuItem], current: Option<usize>, delta: i32) -> Option<usize> {
    let len = items.len();
    if len == 0 || delta == 0 {
        return None;
    }
    let step = if delta > 0 { 1isize } else { -1isize };
    let mut idx = match current {
        Some(c) if c < len => c as isize,
        _ => {
            if step > 0 {
                -1
            } else {
                len as isize
            }
        }
    };
    for _ in 0..len {
        idx = (idx + step).rem_euclid(len as isize);
        if items[idx as usize].is_interactive() {
            return Some(idx as usize);
        }
    }
    None
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MenuPalette {
    is_light_bg: bool,
    text_primary: u32,
    text_secondary: u32,
    text_disabled: u32,
    text_danger: u32,
    text_danger_hover: u32,
    text_shadow: u32,
    check_color: u32,
    arrow_color: u32,
    hover_fill: u32,
    hover_border: u32,
    hover_danger_fill: u32,
    hover_danger_border: u32,
    parent_active_fill: u32,
    parent_active_border: u32,
    separator_color: u32,
    card_border_color: u32,
    card_inner_highlight: u32,
}

/// Returns the locked macOS/VisionOS high-readability dark frosted slate palette.
/// Always pairs deep-slate frosted glass with crisp off-white typography so busy desktop icons
/// or pure-white windows never wash out menu contrast.
fn menu_palette_for_luma(_luma: f32) -> MenuPalette {
    MenuPalette {
        is_light_bg: false,
        text_primary: 0xFFF8_FAFC,
        text_secondary: 0xB8CB_D5E1,
        text_disabled: 0x7094_A3B8,
        text_danger: 0xFFFC_A5A5,
        text_danger_hover: 0xFFFE_CACA,
        text_shadow: DESKTOP_TEXT_SHADOW,
        check_color: 0xFFF8_FAFC,
        arrow_color: 0xDCE2_E8F0,
        hover_fill: 0x30FF_FFFF,
        hover_border: 0x45FF_FFFF,
        hover_danger_fill: 0x42EF_4444,
        hover_danger_border: 0x68F8_7171,
        parent_active_fill: 0x24FF_FFFF,
        parent_active_border: 0x38FF_FFFF,
        separator_color: 0x2AFF_FFFF,
        card_border_color: 0x38FF_FFFF,
        card_inner_highlight: 0x38FF_FFFF,
    }
}

/// Blends a high-readability deep-slate frosted scrim `(14, 19, 30)` at `0.72` into valid
/// premultiplied PBGRA pixels inside the menu card contour, isolating text from cluttered
/// desktop icons while preserving subtle surrounding color bleed and soft drop shadow.
fn apply_menu_frosted_slate_backdrop(
    plate_pbgra: &mut [u8],
    win_w: i32,
    win_h: i32,
    shadow_pad: i32,
    card_w: i32,
    card_h: i32,
    outer_radius: f32,
) {
    if win_w <= 0 || win_h <= 0 || card_w <= 0 || card_h <= 0 {
        return;
    }
    let expected = (win_w as usize)
        .saturating_mul(win_h as usize)
        .saturating_mul(4);
    if plate_pbgra.len() < expected {
        return;
    }
    let ox = shadow_pad as f32;
    let oy = shadow_pad as f32;
    let cw = card_w as f32;
    let ch = card_h as f32;
    let r = outer_radius.clamp(0.0, cw.min(ch) * 0.5);
    let cx = ox + cw * 0.5;
    let cy = oy + ch * 0.5;
    let hx = cw * 0.5 - r;
    let hy = ch * 0.5 - r;
    let stride = (win_w as usize) * 4;
    let y0 = shadow_pad.clamp(0, win_h) as usize;
    let y1 = (shadow_pad + card_h).clamp(0, win_h) as usize;
    let x0 = shadow_pad.clamp(0, win_w) as usize;
    let x1 = (shadow_pad + card_w).clamp(0, win_w) as usize;

    for y in y0..y1 {
        let dy = ((y as f32 + 0.5) - cy).abs() - hy;
        let row = &mut plate_pbgra[y * stride..(y + 1) * stride];
        for x in x0..x1 {
            let dx = ((x as f32 + 0.5) - cx).abs() - hx;
            let sdf = dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - r;
            if sdf >= 0.5 {
                continue;
            }
            let px = &mut row[x * 4..x * 4 + 4];
            let a = px[3];
            if a == 0 {
                continue;
            }
            let cov = (0.5 - sdf).clamp(0.0, 1.0);
            let mix = 0.72 * cov;
            let inv = 1.0 - mix;
            let af = a as f32 / 255.0;
            let max_c = a as f32;
            // Premultiplied PBGRA order: B=30, G=19, R=14
            px[0] = (px[0] as f32 * inv + 30.0 * mix * af).clamp(0.0, max_c) as u8;
            px[1] = (px[1] as f32 * inv + 19.0 * mix * af).clamp(0.0, max_c) as u8;
            px[2] = (px[2] as f32 * inv + 14.0 * mix * af).clamp(0.0, max_c) as u8;
        }
    }
}

fn query_monitor_work_and_dpi(anchor_x: i32, anchor_y: i32) -> (RectI, f32) {
    unsafe {
        let pt = POINT {
            x: anchor_x,
            y: anchor_y,
        };
        let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTOPRIMARY);
        let mut work = RectI {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        if !hmon.is_null() {
            let mut mi: MONITORINFO = core::mem::zeroed();
            mi.cbSize = core::mem::size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(hmon, &mut mi) != 0 {
                work = RectI {
                    left: mi.rcWork.left,
                    top: mi.rcWork.top,
                    right: mi.rcWork.right,
                    bottom: mi.rcWork.bottom,
                };
            }
            let mut dx = 96u32;
            let mut dy = 96u32;
            if GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) == 0 && dx >= 72 {
                let dpi = (dx as f32 / 96.0).clamp(1.0, 2.5);
                return (work, dpi);
            }
        }
        (work, 1.0)
    }
}

fn register_glass_menu_class() -> Vec<u16> {
    let cls = to_wide_z("DeskPilot.RustHost.GlassMenu");
    unsafe {
        let hinst = GetModuleHandleW(null());
        let wc = WNDCLASSEXW {
            cbSize: core::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(glass_menu_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: null_mut(),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW_PTR),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: cls.as_ptr(),
            hIconSm: null_mut(),
        };
        RegisterClassExW(&wc);
    }
    cls
}

struct MenuPane {
    hwnd: HWND,
    dcomp_host: *mut c_void,
    glass: Arc<NativeGlassLib>,
    items: Vec<GlassMenuItem>,
    layout: MenuLayout,
    card_rect: RectI,
    win_w: i32,
    win_h: i32,
    shadow_pad: i32,
    outer_radius: f32,
    hover_radius: f32,
    backdrop_buf: Vec<u8>,
    palette: MenuPalette,
    hovered: Option<usize>,
    pressed_idx: Option<usize>,
    tracking_mouse: bool,
}

impl MenuPane {
    #[allow(clippy::too_many_arguments)]
    fn create(
        cls: &[u16],
        glass: &Arc<NativeGlassLib>,
        skin: GlassSkin,
        corner_radius_cfg: i32,
        card_x: i32,
        card_y: i32,
        items: Vec<GlassMenuItem>,
        layout: MenuLayout,
        is_submenu: bool,
    ) -> Option<Self> {
        let dpi = layout.dpi;
        let (outer_radius, hover_radius) = resolve_menu_radii(
            corner_radius_cfg,
            dpi,
            layout.card_w as f32,
            layout.card_h as f32,
        );
        let shadow_pad = (BASE_SHADOW_PAD * dpi).round().clamp(10.0, 20.0) as i32;
        let win_x = card_x - shadow_pad;
        let win_y = card_y - shadow_pad;
        let win_w = layout.card_w + shadow_pad * 2;
        let win_h = layout.card_h + shadow_pad * 2;

        // Capture live foreground pixels BEFORE creating/showing the popup so refraction samples
        // the real desktop or active window underneath without self-capture.
        let live_backdrop = capture_popup_backdrop(
            win_x - LIVE_BACKDROP_PAD,
            win_y - LIVE_BACKDROP_PAD,
            (win_w + LIVE_BACKDROP_PAD * 2).max(1) as u32,
            (win_h + LIVE_BACKDROP_PAD * 2).max(1) as u32,
        );

        let mut backdrop_buf = render_popup_glass_plate_with_live(
            skin,
            win_x,
            win_y,
            win_w as u32,
            win_h as u32,
            outer_radius,
            shadow_pad as u32,
            live_backdrop.as_ref(),
        )?;
        apply_menu_frosted_slate_backdrop(
            &mut backdrop_buf,
            win_w,
            win_h,
            shadow_pad,
            layout.card_w,
            layout.card_h,
            outer_radius,
        );
        let palette = menu_palette_for_luma(0.0);

        let mut ex_style = WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_TOPMOST;
        if is_submenu {
            ex_style |= WS_EX_NOACTIVATE;
        }

        let hwnd = unsafe {
            let hinst = GetModuleHandleW(null());
            CreateWindowExW(
                ex_style,
                cls.as_ptr(),
                cls.as_ptr(),
                WS_POPUP,
                win_x,
                win_y,
                win_w,
                win_h,
                null_mut(),
                null_mut(),
                hinst,
                null(),
            )
        };
        if hwnd.is_null() {
            return None;
        }

        let dcomp_host = glass.create_dcomp_host(hwnd);
        if dcomp_host.is_null() {
            unsafe {
                DestroyWindow(hwnd);
            }
            return None;
        }

        unsafe {
            SetWindowPos(hwnd, HWND_TOPMOST, win_x, win_y, win_w, win_h, SWP_NOACTIVATE);
        }

        let card_rect = RectI::from_xywh(card_x, card_y, layout.card_w, layout.card_h);
        let pane = Self {
            hwnd,
            dcomp_host,
            glass: Arc::clone(glass),
            items,
            layout,
            card_rect,
            win_w,
            win_h,
            shadow_pad,
            outer_radius,
            hover_radius,
            backdrop_buf,
            palette,
            hovered: None,
            pressed_idx: None,
            tracking_mouse: false,
        };
        pane.render_and_present(None);
        Some(pane)
    }

    fn hit_test_client(&self, lx: f32, ly: f32) -> (bool, Option<usize>) {
        let cx = lx - self.shadow_pad as f32;
        let cy = ly - self.shadow_pad as f32;
        let inside = self.layout.hit_test_inside_card(cx, cy);
        let hit = if inside {
            self.layout.hit_test_interactive(cx, cy)
        } else {
            None
        };
        (inside, hit)
    }

    fn render_and_present(&self, open_submenu_row: Option<usize>) {
        if self.hwnd.is_null() || self.dcomp_host.is_null() {
            return;
        }
        let dpi = self.layout.dpi;
        let ox = self.shadow_pad as f32;
        let oy = self.shadow_pad as f32;
        let cw = self.layout.card_w as f32;
        let ch = self.layout.card_h as f32;
        let pad_x = self.layout.pad_x;
        let check_w = self.layout.check_slot_w;
        let pal = self.palette;

        let mut prims: Vec<OverlayPrimitive<'_>> = Vec::with_capacity(self.items.len() * 4 + 8);

        // 1. Pre-rendered optical Liquid Glass plate + soft outer drop shadow
        prims.push(OverlayPrimitive::Bitmap(OverlayBitmapLayer {
            pbgra: &self.backdrop_buf,
            src_w: self.win_w as u32,
            src_h: self.win_h as u32,
            src_rect: None,
            dst_left: 0.0,
            dst_top: 0.0,
            dst_right: self.win_w as f32,
            dst_bottom: self.win_h as f32,
            opacity: 1.0,
        }));

        // 2. Crisp dark outer perimeter rim + subtle inner glass bevel + 1px top highlight crest
        prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
            left: ox,
            top: oy,
            right: ox + cw,
            bottom: oy + ch,
            radius: self.outer_radius,
            fill_argb: 0,
            border_argb: 0x8804_0812,
            border_width: 1.0,
        }));
        prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
            left: ox + 0.75,
            top: oy + 0.75,
            right: ox + cw - 0.75,
            bottom: oy + ch - 0.75,
            radius: (self.outer_radius - 0.75).max(0.0),
            fill_argb: 0,
            border_argb: pal.card_border_color,
            border_width: 0.9,
        }));
        let top_inset = if self.outer_radius > 0.5 {
            self.outer_radius * 0.72
        } else {
            1.5
        };
        if cw > top_inset * 2.0 + 4.0 {
            prims.push(OverlayPrimitive::Line(OverlayLine {
                x1: ox + top_inset,
                y1: oy + 1.25,
                x2: ox + cw - top_inset,
                y2: oy + 1.25,
                color_argb: pal.card_inner_highlight,
                stroke_width: 1.0,
            }));
        }

        // 3. Menu rows
        let label_font = 13.0 * dpi;
        let shortcut_font = 11.0 * dpi;

        for row in &self.layout.rows {
            let item = &self.items[row.index];
            let rt = oy + row.top;
            let rb = oy + row.bottom;
            let r_cy = (rt + rb) * 0.5;

            match item {
                GlassMenuItem::Separator => {
                    let inset = 10.0 * dpi;
                    prims.push(OverlayPrimitive::Line(OverlayLine {
                        x1: ox + inset,
                        y1: r_cy.round() + 0.5,
                        x2: ox + cw - inset,
                        y2: r_cy.round() + 0.5,
                        color_argb: pal.separator_color,
                        stroke_width: 1.0,
                    }));
                }
                GlassMenuItem::Action {
                    label,
                    shortcut,
                    checked,
                    danger,
                    enabled,
                    ..
                } => {
                    let is_hovered = *enabled && self.hovered == Some(row.index);
                    let row_l = ox + pad_x;
                    let row_r = ox + cw - pad_x;

                    if is_hovered {
                        let (fill, border) = if *danger {
                            (pal.hover_danger_fill, pal.hover_danger_border)
                        } else {
                            (pal.hover_fill, pal.hover_border)
                        };
                        prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                            left: row_l,
                            top: rt + 1.0,
                            right: row_r,
                            bottom: rb - 1.0,
                            radius: self.hover_radius,
                            fill_argb: fill,
                            border_argb: border,
                            border_width: 1.0,
                        }));
                    }

                    let ink = if !*enabled {
                        pal.text_disabled
                    } else if *danger {
                        if is_hovered {
                            pal.text_danger_hover
                        } else {
                            pal.text_danger
                        }
                    } else {
                        pal.text_primary
                    };

                    // Left 18 * dpi checkmark slot (crisp 2-stroke vector checkmark)
                    if *checked {
                        let chk_cx = row_l + 4.0 * dpi + check_w * 0.5;
                        let chk_color = if !*enabled {
                            pal.text_disabled
                        } else if *danger {
                            if is_hovered {
                                pal.text_danger_hover
                            } else {
                                pal.text_danger
                            }
                        } else {
                            pal.check_color
                        };
                        let stroke = (1.65 * dpi).max(1.3);
                        prims.push(OverlayPrimitive::Line(OverlayLine {
                            x1: chk_cx - 3.6 * dpi,
                            y1: r_cy + 0.1 * dpi,
                            x2: chk_cx - 1.0 * dpi,
                            y2: r_cy + 2.8 * dpi,
                            color_argb: chk_color,
                            stroke_width: stroke,
                        }));
                        prims.push(OverlayPrimitive::Line(OverlayLine {
                            x1: chk_cx - 1.2 * dpi,
                            y1: r_cy + 2.7 * dpi,
                            x2: chk_cx + 3.8 * dpi,
                            y2: r_cy - 2.9 * dpi,
                            color_argb: chk_color,
                            stroke_width: stroke,
                        }));
                    }

                    let text_l = row_l + 4.0 * dpi + check_w + 2.0 * dpi;
                    let right_pad = 10.0 * dpi;
                    let shortcut_w = match shortcut.as_deref() {
                        Some(sc) if !sc.is_empty() => {
                            (estimate_text_width(sc, shortcut_font) + 12.0 * dpi).min(cw * 0.42)
                        }
                        _ => 0.0,
                    };
                    let text_r = (row_r - right_pad - shortcut_w).max(text_l + 24.0 * dpi);

                    let label_prim = OverlayRichText {
                        text: label.clone(),
                        left: text_l,
                        top: rt,
                        right: text_r,
                        bottom: rb,
                        font_size: label_font,
                        bold: false,
                        color_argb: ink,
                        align: OverlayTextAlign::Leading,
                        valign_top: false,
                        wrap: false,
                        ellipsis: true,
                    };
                    push_desktop_glass_text(&mut prims, label_prim, dpi);

                    if let Some(sc) = shortcut.as_deref().filter(|s| !s.is_empty()) {
                        let sc_color = if !*enabled {
                            pal.text_disabled
                        } else if *danger {
                            let base = if is_hovered {
                                pal.text_danger_hover
                            } else {
                                pal.text_danger
                            };
                            (base & 0x00FF_FFFF) | 0xC800_0000
                        } else {
                            pal.text_secondary
                        };
                        let sc_prim = OverlayRichText {
                            text: sc.to_string(),
                            left: text_r + 4.0 * dpi,
                            top: rt,
                            right: row_r - right_pad,
                            bottom: rb,
                            font_size: shortcut_font,
                            bold: false,
                            color_argb: sc_color,
                            align: OverlayTextAlign::Trailing,
                            valign_top: false,
                            wrap: false,
                            ellipsis: false,
                        };
                        push_desktop_glass_text(&mut prims, sc_prim, dpi);
                    }
                }
                GlassMenuItem::Submenu { label, items } => {
                    let enabled = !items.is_empty();
                    let is_hovered = enabled && self.hovered == Some(row.index);
                    let is_open_parent = enabled && open_submenu_row == Some(row.index);
                    let row_l = ox + pad_x;
                    let row_r = ox + cw - pad_x;

                    if is_hovered || is_open_parent {
                        let (fill, border) = if is_hovered {
                            (pal.hover_fill, pal.hover_border)
                        } else {
                            (pal.parent_active_fill, pal.parent_active_border)
                        };
                        prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                            left: row_l,
                            top: rt + 1.0,
                            right: row_r,
                            bottom: rb - 1.0,
                            radius: self.hover_radius,
                            fill_argb: fill,
                            border_argb: border,
                            border_width: 1.0,
                        }));
                    }

                    let text_l = row_l + 4.0 * dpi + check_w + 2.0 * dpi;
                    let text_r = (row_r - 22.0 * dpi).max(text_l + 24.0 * dpi);
                    let ink = if enabled {
                        pal.text_primary
                    } else {
                        pal.text_disabled
                    };
                    let label_prim = OverlayRichText {
                        text: label.clone(),
                        left: text_l,
                        top: rt,
                        right: text_r,
                        bottom: rb,
                        font_size: label_font,
                        bold: false,
                        color_argb: ink,
                        align: OverlayTextAlign::Leading,
                        valign_top: false,
                        wrap: false,
                        ellipsis: true,
                    };
                    push_desktop_glass_text(&mut prims, label_prim, dpi);

                    // Pure vector right-pointing chevron triangle (zero Emoji)
                    let tri_w = 4.6 * dpi;
                    let tri_half_h = 3.6 * dpi;
                    let tri_x_right = row_r - 8.5 * dpi;
                    let tri_x_left = tri_x_right - tri_w;
                    prims.push(OverlayPrimitive::Triangle(OverlayTriangle {
                        x0: tri_x_left,
                        y0: r_cy - tri_half_h,
                        x1: tri_x_right,
                        y1: r_cy,
                        x2: tri_x_left,
                        y2: r_cy + tri_half_h,
                        fill_argb: if enabled {
                            pal.arrow_color
                        } else {
                            pal.text_disabled
                        },
                    }));
                }
            }
        }

        // Pass `0.0` DComp visual clip radius so the soft outer drop shadow inside `shadow_pad`
        // is never clipped by the DirectComposition rectangle clip.
        let _ = self
            .glass
            .dcomp_present_primitives(self.dcomp_host, self.win_w, self.win_h, 0.0, &prims);
    }

    fn ensure_track_mouse(&mut self) {
        if self.tracking_mouse || self.hwnd.is_null() {
            return;
        }
        let mut tme = TRACKMOUSEEVENT {
            cbSize: core::mem::size_of::<TRACKMOUSEEVENT>() as u32,
            dwFlags: TME_LEAVE,
            hwndTrack: self.hwnd,
            dwHoverTime: 0,
        };
        if unsafe { TrackMouseEvent(&mut tme) } != 0 {
            self.tracking_mouse = true;
        }
    }
}

impl Drop for MenuPane {
    fn drop(&mut self) {
        self.backdrop_buf.clear();
        self.backdrop_buf.shrink_to_fit();
        if !self.dcomp_host.is_null() {
            self.glass.destroy_dcomp_host(self.dcomp_host);
            self.dcomp_host = null_mut();
        }
        if !self.hwnd.is_null() {
            unsafe {
                DestroyWindow(self.hwnd);
            }
            self.hwnd = null_mut();
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ActivePane {
    Main,
    Submenu,
}

struct MenuSession {
    cls: Vec<u16>,
    main: MenuPane,
    submenu: Option<MenuPane>,
    open_submenu_idx: Option<usize>,
    active_pane: ActivePane,
    skin: GlassSkin,
    corner_radius_cfg: i32,
    work_area: RectI,
    dpi: f32,
    selected_id: Option<u32>,
    closed: bool,
    opened_at: Instant,
    initial_buttons_released: bool,
}

impl MenuSession {
    fn is_own_hwnd(&self, hwnd: HWND) -> bool {
        if hwnd.is_null() {
            return false;
        }
        hwnd == self.main.hwnd
            || self
                .submenu
                .as_ref()
                .is_some_and(|sub| sub.hwnd == hwnd)
    }

    fn close_cancel(&mut self) {
        self.selected_id = None;
        self.closed = true;
    }

    fn select_and_close(&mut self, id: u32) {
        self.selected_id = Some(id);
        self.closed = true;
    }

    fn close_submenu(&mut self) {
        if self.submenu.is_some() || self.open_submenu_idx.is_some() {
            self.submenu = None;
            self.open_submenu_idx = None;
            self.active_pane = ActivePane::Main;
            self.main.render_and_present(None);
        }
    }

    fn open_submenu_for(&mut self, parent_idx: usize, focus_first: bool) {
        let Some(GlassMenuItem::Submenu { items, .. }) = self.main.items.get(parent_idx) else {
            self.close_submenu();
            return;
        };
        if items.is_empty() {
            self.close_submenu();
            return;
        }
        if self.open_submenu_idx == Some(parent_idx) && self.submenu.is_some() {
            if focus_first {
                if let Some(sub) = self.submenu.as_mut() {
                    if sub.hovered.is_none() {
                        sub.hovered = next_navigable_index(&sub.items, None, 1);
                        sub.render_and_present(None);
                    }
                }
                self.active_pane = ActivePane::Submenu;
            }
            return;
        }

        // Destroy any previously open submenu before capturing the new submenu's live backdrop.
        self.submenu = None;
        self.open_submenu_idx = None;

        let sub_items = items.clone();
        let sub_layout = compute_menu_layout(&sub_items, self.dpi);
        let row_top_local = self.main.layout.row_top(parent_idx).unwrap_or(0.0);
        let row_top_screen = self.main.card_rect.top + row_top_local.round() as i32;
        let (sub_x, sub_y) = compute_submenu_pos(
            self.main.card_rect,
            row_top_screen,
            sub_layout.card_w,
            sub_layout.card_h,
            sub_layout.pad_y.round() as i32,
            self.work_area,
            self.dpi,
        );

        let glass = Arc::clone(&self.main.glass);
        if let Some(mut pane) = MenuPane::create(
            &self.cls,
            &glass,
            self.skin,
            self.corner_radius_cfg,
            sub_x,
            sub_y,
            sub_items,
            sub_layout,
            true,
        ) {
            if focus_first {
                pane.hovered = next_navigable_index(&pane.items, None, 1);
                pane.render_and_present(None);
            }
            let sub_hwnd = pane.hwnd;
            self.submenu = Some(pane);
            self.open_submenu_idx = Some(parent_idx);
            self.active_pane = if focus_first {
                ActivePane::Submenu
            } else {
                ActivePane::Main
            };
            self.main.render_and_present(self.open_submenu_idx);
            unsafe {
                ShowWindow(sub_hwnd, SW_SHOWNOACTIVATE);
            }
        }
    }

    fn handle_mouse_move(&mut self, hwnd: HWND, lx: f32, ly: f32) {
        if hwnd == self.main.hwnd {
            self.main.ensure_track_mouse();
            let (inside, hit) = self.main.hit_test_client(lx, ly);
            let prev_hovered = self.main.hovered;
            if inside {
                self.active_pane = ActivePane::Main;
                self.main.hovered = hit;
                if let Some(idx) = hit {
                    if matches!(self.main.items.get(idx), Some(GlassMenuItem::Submenu { .. })) {
                        if self.open_submenu_idx != Some(idx) {
                            self.open_submenu_for(idx, false);
                            return;
                        }
                    } else if self.open_submenu_idx.is_some() {
                        self.close_submenu();
                        return;
                    }
                } else if self.open_submenu_idx.is_some() {
                    // Hovering a separator or disabled row in main menu closes any open submenu.
                    self.close_submenu();
                    return;
                }
            } else if self.open_submenu_idx.is_some() {
                // Keep parent row visually anchored while pointer transitions through shadow pad.
                self.main.hovered = self.open_submenu_idx;
            } else {
                self.main.hovered = None;
            }

            if self.main.hovered != prev_hovered {
                self.main.render_and_present(self.open_submenu_idx);
            }
        } else if let Some(sub) = self.submenu.as_mut() {
            if hwnd == sub.hwnd {
                sub.ensure_track_mouse();
                let (inside, hit) = sub.hit_test_client(lx, ly);
                let prev = sub.hovered;
                sub.hovered = if inside { hit } else { None };
                if inside {
                    self.active_pane = ActivePane::Submenu;
                }
                if sub.hovered != prev {
                    sub.render_and_present(None);
                }
                // Keep the parent submenu item softly highlighted (not full hover) while pointer
                // is inside the child submenu so visual focus stays on the active submenu row.
                if self.main.hovered.is_some() {
                    self.main.hovered = None;
                    self.main.render_and_present(self.open_submenu_idx);
                }
            }
        }
    }

    fn handle_mouse_leave(&mut self, hwnd: HWND) {
        if hwnd == self.main.hwnd {
            self.main.tracking_mouse = false;
            if self.main.hovered.is_some() {
                self.main.hovered = None;
                self.main.render_and_present(self.open_submenu_idx);
            }
        } else if let Some(sub) = self.submenu.as_mut() {
            if hwnd == sub.hwnd {
                sub.tracking_mouse = false;
                if sub.hovered.is_some() {
                    sub.hovered = None;
                    sub.render_and_present(None);
                }
            }
        }
    }

    fn handle_lbutton_down(&mut self, hwnd: HWND, lx: f32, ly: f32) {
        if hwnd == self.main.hwnd {
            let (inside, hit) = self.main.hit_test_client(lx, ly);
            if !inside {
                self.close_cancel();
                return;
            }
            self.main.pressed_idx = hit;
            if let Some(idx) = hit {
                if matches!(self.main.items.get(idx), Some(GlassMenuItem::Submenu { .. })) {
                    self.open_submenu_for(idx, false);
                }
            }
        } else if let Some(sub) = self.submenu.as_mut() {
            if hwnd == sub.hwnd {
                let (inside, hit) = sub.hit_test_client(lx, ly);
                if !inside {
                    self.close_cancel();
                    return;
                }
                sub.pressed_idx = hit;
            }
        }
    }

    fn handle_lbutton_up(&mut self, hwnd: HWND, lx: f32, ly: f32) {
        if hwnd == self.main.hwnd {
            let pressed = self.main.pressed_idx.take();
            let (inside, hit) = self.main.hit_test_client(lx, ly);
            if !inside {
                self.close_cancel();
                return;
            }
            let target = hit.filter(|idx| pressed.is_none() || pressed == Some(*idx));
            if let Some(idx) = target {
                match self.main.items.get(idx) {
                    Some(GlassMenuItem::Action {
                        id, enabled: true, ..
                    }) => {
                        self.select_and_close(*id);
                    }
                    Some(GlassMenuItem::Submenu { .. }) => {
                        self.open_submenu_for(idx, true);
                    }
                    _ => {}
                }
            }
        } else if let Some(sub) = self.submenu.as_mut() {
            if hwnd == sub.hwnd {
                let pressed = sub.pressed_idx.take();
                let (inside, hit) = sub.hit_test_client(lx, ly);
                if !inside {
                    self.close_cancel();
                    return;
                }
                let target = hit.filter(|idx| pressed.is_none() || pressed == Some(*idx));
                let action_id = target.and_then(|idx| match sub.items.get(idx) {
                    Some(GlassMenuItem::Action { id, enabled: true, .. }) => Some(*id),
                    _ => None,
                });
                if let Some(id) = action_id {
                    self.select_and_close(id);
                }
            }
        }
    }

    fn handle_rbutton_down_or_up(&mut self, hwnd: HWND, lx: f32, ly: f32) {
        let inside = if hwnd == self.main.hwnd {
            self.main.hit_test_client(lx, ly).0
        } else if let Some(sub) = self.submenu.as_ref() {
            hwnd == sub.hwnd && sub.hit_test_client(lx, ly).0
        } else {
            false
        };
        if !inside {
            self.close_cancel();
        }
    }

    fn handle_keydown(&mut self, vk: u16) {
        match vk {
            VK_ESCAPE => {
                self.close_cancel();
            }
            VK_UP => {
                if self.active_pane == ActivePane::Submenu {
                    if let Some(sub) = self.submenu.as_mut() {
                        sub.hovered = next_navigable_index(&sub.items, sub.hovered, -1);
                        sub.render_and_present(None);
                    }
                } else {
                    let next = next_navigable_index(&self.main.items, self.main.hovered, -1);
                    self.main.hovered = next;
                    if self.open_submenu_idx != next {
                        self.close_submenu();
                    }
                    self.main.render_and_present(self.open_submenu_idx);
                }
            }
            VK_DOWN => {
                if self.active_pane == ActivePane::Submenu {
                    if let Some(sub) = self.submenu.as_mut() {
                        sub.hovered = next_navigable_index(&sub.items, sub.hovered, 1);
                        sub.render_and_present(None);
                    }
                } else {
                    let next = next_navigable_index(&self.main.items, self.main.hovered, 1);
                    self.main.hovered = next;
                    if self.open_submenu_idx != next {
                        self.close_submenu();
                    }
                    self.main.render_and_present(self.open_submenu_idx);
                }
            }
            VK_RIGHT => {
                if self.active_pane == ActivePane::Main {
                    if let Some(idx) = self.main.hovered {
                        if matches!(self.main.items.get(idx), Some(GlassMenuItem::Submenu { .. })) {
                            self.open_submenu_for(idx, true);
                        }
                    }
                }
            }
            VK_LEFT => {
                if self.active_pane == ActivePane::Submenu {
                    let parent_idx = self.open_submenu_idx;
                    self.main.hovered = parent_idx;
                    self.close_submenu();
                }
            }
            VK_RETURN => {
                if self.active_pane == ActivePane::Submenu {
                    if let Some(sub) = self.submenu.as_ref() {
                        if let Some(idx) = sub.hovered {
                            if let Some(GlassMenuItem::Action {
                                id, enabled: true, ..
                            }) = sub.items.get(idx)
                            {
                                self.select_and_close(*id);
                            }
                        }
                    }
                } else if let Some(idx) = self.main.hovered {
                    match self.main.items.get(idx) {
                        Some(GlassMenuItem::Action {
                            id, enabled: true, ..
                        }) => {
                            self.select_and_close(*id);
                        }
                        Some(GlassMenuItem::Submenu { .. }) => {
                            self.open_submenu_for(idx, true);
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }

    fn check_outside_click_guard(&mut self) {
        let l_down = unsafe { GetAsyncKeyState(VK_LBUTTON as i32) } < 0;
        let r_down = unsafe { GetAsyncKeyState(VK_RBUTTON as i32) } < 0;
        if !self.initial_buttons_released {
            if !l_down && !r_down {
                self.initial_buttons_released = true;
            }
            return;
        }
        if self.opened_at.elapsed() < Duration::from_millis(80) {
            return;
        }
        if l_down || r_down {
            let mut pt = POINT { x: 0, y: 0 };
            if unsafe { GetCursorPos(&mut pt) } != 0 {
                let in_main = self.main.card_rect.contains(pt.x, pt.y);
                let in_sub = self
                    .submenu
                    .as_ref()
                    .is_some_and(|sub| sub.card_rect.contains(pt.x, pt.y));
                if !in_main && !in_sub {
                    self.close_cancel();
                }
            }
        }
    }
}

thread_local! {
    static ACTIVE_MENU: RefCell<Option<MenuSession>> = const { RefCell::new(None) };
}

unsafe extern "system" fn glass_menu_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            unsafe {
                ValidateRect(hwnd, null());
            }
            0
        }
        WM_MOUSEACTIVATE => {
            let is_sub = ACTIVE_MENU.with(|cell| {
                cell.try_borrow()
                    .ok()
                    .is_some_and(|g| g.as_ref().is_some_and(|s| s.submenu.as_ref().is_some_and(|sub| sub.hwnd == hwnd)))
            });
            if is_sub {
                MA_NOACTIVATE
            } else {
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
        }
        WM_ACTIVATE => {
            if (wparam & 0xFFFF) == WA_INACTIVE {
                let other = lparam as HWND;
                ACTIVE_MENU.with(|cell| {
                    if let Ok(mut guard) = cell.try_borrow_mut() {
                        if let Some(session) = guard.as_mut() {
                            if hwnd == session.main.hwnd && !session.is_own_hwnd(other) {
                                session.close_cancel();
                            }
                        }
                    }
                });
            }
            0
        }
        WM_MOUSEMOVE => {
            let lx = (lparam & 0xFFFF) as i16 as f32;
            let ly = ((lparam >> 16) & 0xFFFF) as i16 as f32;
            ACTIVE_MENU.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(session) = guard.as_mut() {
                        session.handle_mouse_move(hwnd, lx, ly);
                    }
                }
            });
            0
        }
        WM_MOUSELEAVE => {
            ACTIVE_MENU.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(session) = guard.as_mut() {
                        session.handle_mouse_leave(hwnd);
                    }
                }
            });
            0
        }
        WM_LBUTTONDOWN => {
            let lx = (lparam & 0xFFFF) as i16 as f32;
            let ly = ((lparam >> 16) & 0xFFFF) as i16 as f32;
            ACTIVE_MENU.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(session) = guard.as_mut() {
                        session.handle_lbutton_down(hwnd, lx, ly);
                    }
                }
            });
            0
        }
        WM_LBUTTONUP => {
            let lx = (lparam & 0xFFFF) as i16 as f32;
            let ly = ((lparam >> 16) & 0xFFFF) as i16 as f32;
            ACTIVE_MENU.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(session) = guard.as_mut() {
                        session.handle_lbutton_up(hwnd, lx, ly);
                    }
                }
            });
            0
        }
        WM_RBUTTONDOWN | WM_RBUTTONUP => {
            let lx = (lparam & 0xFFFF) as i16 as f32;
            let ly = ((lparam >> 16) & 0xFFFF) as i16 as f32;
            ACTIVE_MENU.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(session) = guard.as_mut() {
                        session.handle_rbutton_down_or_up(hwnd, lx, ly);
                    }
                }
            });
            0
        }
        WM_KEYDOWN => {
            let vk = wparam as u16;
            ACTIVE_MENU.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(session) = guard.as_mut() {
                        session.handle_keydown(vk);
                    }
                }
            });
            0
        }
        WM_TIMER => {
            if wparam == TIMER_OUTSIDE_GUARD {
                ACTIVE_MENU.with(|cell| {
                    if let Ok(mut guard) = cell.try_borrow_mut() {
                        if let Some(session) = guard.as_mut() {
                            session.check_outside_click_guard();
                        }
                    }
                });
            }
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// Shows a synchronous modal optical Liquid Glass context menu anchored at screen `(anchor_x, anchor_y)`.
///
/// Returns `Some(id)` when the user clicks or presses `Enter` on an enabled [`GlassMenuItem::Action`],
/// or `None` when dismissed via `Esc`, outside click, or loss of foreground activation.
#[allow(dead_code)]
pub fn show_glass_context_menu(
    glass: &Arc<NativeGlassLib>,
    skin: u32,
    corner_radius_cfg: i32,
    anchor_x: i32,
    anchor_y: i32,
    items: &[GlassMenuItem],
) -> Option<u32> {
    if items.is_empty() {
        return None;
    }

    // Re-entrancy guard: never nest two modal glass context menus on the same thread.
    let already_open = ACTIVE_MENU.with(|cell| {
        cell.try_borrow()
            .map(|g| g.is_some())
            .unwrap_or(true)
    });
    if already_open {
        return None;
    }

    let (work_area, dpi) = query_monitor_work_and_dpi(anchor_x, anchor_y);
    let skin_enum = GlassSkin::from_code(skin as i32);
    let main_items = items.to_vec();
    let main_layout = compute_menu_layout(&main_items, dpi);
    let (card_x, card_y) = compute_main_menu_pos(
        anchor_x,
        anchor_y,
        main_layout.card_w,
        main_layout.card_h,
        work_area,
        dpi,
    );

    let cls = register_glass_menu_class();
    let main_pane = MenuPane::create(
        &cls,
        glass,
        skin_enum,
        corner_radius_cfg,
        card_x,
        card_y,
        main_items,
        main_layout,
        false,
    )?;

    let main_hwnd = main_pane.hwnd;
    let initial_buttons_released = unsafe {
        GetAsyncKeyState(VK_LBUTTON as i32) >= 0 && GetAsyncKeyState(VK_RBUTTON as i32) >= 0
    };

    ACTIVE_MENU.with(|cell| {
        if let Ok(mut guard) = cell.try_borrow_mut() {
            *guard = Some(MenuSession {
                cls,
                main: main_pane,
                submenu: None,
                open_submenu_idx: None,
                active_pane: ActivePane::Main,
                skin: skin_enum,
                corner_radius_cfg,
                work_area,
                dpi,
                selected_id: None,
                closed: false,
                opened_at: Instant::now(),
                initial_buttons_released,
            });
        }
    });

    unsafe {
        ShowWindow(main_hwnd, SW_SHOW);
        SetForegroundWindow(main_hwnd);
        // Guard timer catches outside clicks even if Windows foreground lock prevented activation.
        SetTimer(main_hwnd, TIMER_OUTSIDE_GUARD, 40, None);
    }

    let mut quit_wparam: Option<WPARAM> = None;
    let mut msg: MSG = unsafe { core::mem::zeroed() };

    loop {
        let is_closed = ACTIVE_MENU.with(|cell| {
            cell.try_borrow()
                .ok()
                .is_none_or(|g| g.as_ref().is_none_or(|s| s.closed))
        });
        if is_closed {
            break;
        }

        let ret = unsafe { GetMessageW(&mut msg, null_mut(), 0, 0) };
        if ret <= 0 {
            if ret == 0 {
                quit_wparam = Some(msg.wParam);
            }
            break;
        }

        // Clicking or scrolling on any other window owned by this thread dismisses the menu
        // immediately without leaking the dismiss click to underlying overlays.
        let is_outside_click = matches!(
            msg.message,
            WM_LBUTTONDOWN
                | WM_RBUTTONDOWN
                | WM_MBUTTONDOWN
                | WM_NCLBUTTONDOWN
                | WM_NCRBUTTONDOWN
                | WM_MOUSEWHEEL
        ) && ACTIVE_MENU.with(|cell| {
            cell.try_borrow()
                .ok()
                .is_some_and(|g| g.as_ref().is_some_and(|s| !s.is_own_hwnd(msg.hwnd)))
        });
        if is_outside_click {
            ACTIVE_MENU.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(session) = guard.as_mut() {
                        session.close_cancel();
                    }
                }
            });
            break;
        }

        unsafe {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    // Guaranteed teardown: kill timer, destroy submenu & main DComp hosts + HWNDs.
    unsafe {
        KillTimer(main_hwnd, TIMER_OUTSIDE_GUARD);
    }
    let selected = ACTIVE_MENU.with(|cell| {
        let taken = cell.try_borrow_mut().ok().and_then(|mut g| g.take());
        let id = taken.as_ref().and_then(|s| s.selected_id);
        if let Some(mut session) = taken {
            session.submenu = None;
            drop(session);
        }
        id
    });

    // Preserve WM_QUIT for the outer application event loop.
    if let Some(code) = quit_wparam {
        unsafe {
            PostQuitMessage(code as i32);
        }
    }

    selected
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_layout_sizes_and_hit_testing_skip_separators_and_disabled() {
        let items = vec![
            GlassMenuItem::action_checked(1, "打开", true),
            GlassMenuItem::action_shortcut(2, "重命名", "F2"),
            GlassMenuItem::separator(),
            GlassMenuItem::submenu("移动到分区", vec![GlassMenuItem::action(10, "常用工具")]),
            GlassMenuItem::action(3, "不可用项").with_enabled(false),
            GlassMenuItem::action_danger(4, "删除", Some("Del")),
        ];

        let layout = compute_menu_layout(&items, 1.0);
        assert!(
            (176..=260).contains(&layout.card_w),
            "card_w={} out of [176, 260]",
            layout.card_w
        );
        // 5 standard rows (32px) + 1 separator (9px) + top/bottom pad (6*2 = 12px) = 181px
        assert_eq!(layout.card_h, 181);

        // Row 0: [6, 38) -> interactive
        assert_eq!(layout.hit_test_interactive(40.0, 20.0), Some(0));
        // Row 1: [38, 70) -> interactive
        assert_eq!(layout.hit_test_interactive(40.0, 54.0), Some(1));
        // Row 2: [70, 79) -> separator, must return None
        assert_eq!(layout.hit_test_interactive(40.0, 74.0), None);
        // Row 3: [79, 111) -> submenu, interactive
        assert_eq!(layout.hit_test_interactive(40.0, 95.0), Some(3));
        // Row 4: [111, 143) -> disabled action, must return None
        assert_eq!(layout.hit_test_interactive(40.0, 127.0), None);
        // Row 5: [143, 175) -> danger action, interactive
        assert_eq!(layout.hit_test_interactive(40.0, 159.0), Some(5));
        // Outside card bounds
        assert_eq!(layout.hit_test_interactive(-1.0, 20.0), None);
        assert_eq!(
            layout.hit_test_interactive(layout.card_w as f32 + 1.0, 20.0),
            None
        );

        // Very long label clamps cleanly at 260 * dpi
        let long_items = vec![GlassMenuItem::action_shortcut(
            99,
            "这是一个非常非常非常非常长的菜单项标签测试文本",
            "Ctrl+Shift+Alt+X",
        )];
        let long_layout = compute_menu_layout(&long_items, 1.5);
        assert_eq!(long_layout.card_w, (260.0 * 1.5f32).round() as i32);
    }

    #[test]
    fn main_menu_and_submenu_positions_flip_at_monitor_edges() {
        let work = RectI {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };

        // Main menu in comfortable center stays anchored at cursor
        assert_eq!(
            compute_main_menu_pos(400, 300, 200, 180, work, 1.0),
            (400, 300)
        );
        // Near right edge -> flips left
        assert_eq!(
            compute_main_menu_pos(1850, 300, 200, 180, work, 1.0),
            (1650, 300)
        );
        // Near bottom edge -> flips up
        assert_eq!(
            compute_main_menu_pos(400, 960, 200, 180, work, 1.0),
            (400, 780)
        );
        // Near bottom-right corner -> flips both left & up
        assert_eq!(
            compute_main_menu_pos(1880, 1000, 200, 180, work, 1.0),
            (1680, 820)
        );

        // Submenu opens to the right when space allows
        let parent_mid = RectI::from_xywh(400, 300, 200, 180);
        let (sx_r, sy_r) = compute_submenu_pos(parent_mid, 360, 180, 120, 6, work, 1.0);
        assert_eq!(sx_r, 604); // parent.right (600) + gap (4)
        assert_eq!(sy_r, 354); // row_top (360) - pad_y (6)

        // Submenu flips to the left when right side would overflow screen
        let parent_right = RectI::from_xywh(1700, 300, 200, 180);
        let (sx_l, sy_l) = compute_submenu_pos(parent_right, 360, 180, 120, 6, work, 1.0);
        assert_eq!(sx_l, 1516); // parent.left (1700) - gap (4) - sub_w (180)
        assert_eq!(sy_l, 354);

        // Submenu near bottom shifts up cleanly inside work area
        let (_, sy_b) = compute_submenu_pos(parent_mid, 980, 180, 160, 6, work, 1.0);
        assert_eq!(sy_b, 1040 - 6 - 160);
    }

    #[test]
    fn corner_radii_respect_sharp_zero_and_rounded_modes() {
        assert_eq!(resolve_menu_radii(0, 1.0, 200.0, 181.0), (0.0, 0.0));
        assert_eq!(resolve_menu_radii(0, 1.5, 300.0, 270.0), (0.0, 0.0));
        assert_eq!(resolve_menu_radii(-4, 1.25, 250.0, 220.0), (0.0, 0.0));

        let (outer_1x, hover_1x) = resolve_menu_radii(16, 1.0, 200.0, 181.0);
        assert!((outer_1x - 16.0).abs() < 1e-4);
        assert!((hover_1x - 12.0).abs() < 1e-4);

        let (outer_15x, hover_15x) = resolve_menu_radii(12, 1.5, 300.0, 270.0);
        assert!((outer_15x - 18.0).abs() < 1e-4);
        assert!((hover_15x - 12.0).abs() < 1e-4);

        // Large outer radius clamps concentric inner hover pill cleanly to half item height
        let (outer_hi, hover_hi) = resolve_menu_radii(28, 1.0, 200.0, 181.0);
        assert!((outer_hi - 28.0).abs() < 1e-4);
        assert!((hover_hi - 15.0).abs() < 1e-4);
    }

    #[test]
    fn adaptive_palette_and_keyboard_navigation_work() {
        let dark = menu_palette_for_luma(0.28);
        assert!(!dark.is_light_bg);
        assert_eq!(dark.text_primary, 0xFFF8_FAFC);
        assert_eq!(dark.text_secondary, 0xB8CB_D5E1);
        assert_eq!(dark.text_danger, 0xFFFC_A5A5);
        assert_eq!(dark.text_danger_hover, 0xFFFE_CACA);
        assert_eq!(dark.hover_fill, 0x30FF_FFFF);
        assert_eq!(dark.hover_border, 0x45FF_FFFF);
        assert_eq!(dark.hover_danger_fill, 0x42EF_4444);
        assert_eq!(dark.text_shadow, DESKTOP_TEXT_SHADOW);

        // High-luma backdrop still locks to high-readability dark frosted palette
        let light = menu_palette_for_luma(0.86);
        assert!(!light.is_light_bg);
        assert_eq!(light.text_primary, 0xFFF8_FAFC);
        assert_eq!(light.text_danger, 0xFFFC_A5A5);
        assert_eq!(light.text_shadow, DESKTOP_TEXT_SHADOW);

        let items = vec![
            GlassMenuItem::action(1, "A"),
            GlassMenuItem::separator(),
            GlassMenuItem::action(2, "Disabled").with_enabled(false),
            GlassMenuItem::action(3, "B"),
        ];
        assert_eq!(next_navigable_index(&items, None, 1), Some(0));
        assert_eq!(next_navigable_index(&items, Some(0), 1), Some(3));
        assert_eq!(next_navigable_index(&items, Some(3), 1), Some(0));
        assert_eq!(next_navigable_index(&items, Some(0), -1), Some(3));
        assert_eq!(next_navigable_index(&items, None, -1), Some(3));
    }
}
