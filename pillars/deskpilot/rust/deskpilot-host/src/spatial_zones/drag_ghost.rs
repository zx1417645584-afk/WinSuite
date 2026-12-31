//! Floating Liquid-Glass Drag Ghost preview window for Bento icon tear-off, move, and merge.

use std::cell::RefCell;
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::Arc;

use deskpilot_glass::{
    OverlayBitmapLayer, OverlayLine, OverlayPrimitive, OverlayRichText, OverlayRoundedRect,
    OverlayTextAlign,
};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::ValidateRect;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, HTTRANSPARENT, HWND_TOPMOST, RegisterClassExW,
    SW_HIDE, SWP_NOACTIVATE, SWP_NOSIZE, SWP_SHOWWINDOW, SetWindowPos, ShowWindow, WM_ERASEBKGND,
    WM_NCHITTEST, WM_PAINT, WNDCLASSEXW, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

use crate::desktop::to_wide_z;
use crate::glass::NativeGlassLib;
use crate::icons::SpritePbgra;

use super::types::{MA_NOACTIVATE, WM_MOUSEACTIVATE};

/// Live semantic action mode displayed by the Floating Liquid-Glass Drag Ghost.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DragGhostMode {
    TearOffSingle,
    MoveSingle,
    MergeIntoNewBox,
    AbsorbIntoBox(String),
}

struct DragGhostState {
    hwnd: HWND,
    dcomp_host: *mut c_void,
    glass: Option<Arc<NativeGlassLib>>,
    visible: bool,
    last_mode: Option<DragGhostMode>,
    last_label: String,
    last_dpi_bits: u32,
    last_accent: (u8, u8, u8),
    last_win_size: (i32, i32),
}

impl DragGhostState {
    const fn new() -> Self {
        Self {
            hwnd: null_mut(), dcomp_host: null_mut(), glass: None, visible: false,
            last_mode: None, last_label: String::new(), last_dpi_bits: 0,
            last_accent: (0x38, 0xBD, 0xF8), last_win_size: (0, 0),
        }
    }
}

thread_local! {
    static DRAG_GHOST: RefCell<DragGhostState> = const { RefCell::new(DragGhostState::new()) };
}

/// Truncates a label safely on UTF-8 character boundaries with an ellipsis (`…`).
pub fn truncate_ghost_text(raw: &str, max_chars: usize) -> String {
    let trimmed = raw.trim();
    if max_chars == 0 { return String::new(); }
    if trimmed.chars().count() <= max_chars { return trimmed.to_string(); }
    let mut out: String = trimmed.chars().take(max_chars.saturating_sub(1).max(1)).collect();
    out.push('…');
    out
}

/// Formats the bottom status capsule text for the floating drag ghost.
pub fn format_drag_ghost_pill(mode: &DragGhostMode) -> String {
    match mode {
        DragGhostMode::TearOffSingle => "✦ 独立为 1×1 晶块".to_string(),
        DragGhostMode::MoveSingle => "✦ 移动到此格".to_string(),
        DragGhostMode::MergeIntoNewBox => "⊕ 松手合并为自由盒".to_string(),
        DragGhostMode::AbsorbIntoBox(name) => {
            let trimmed = name.trim();
            let short = if trimmed.is_empty() { "分区".to_string() } else { truncate_ghost_text(trimmed, 6) };
            format!("↘ 归入「{short}」")
        }
    }
}

fn mode_specular_argb(mode: &DragGhostMode) -> u32 {
    match mode {
        DragGhostMode::TearOffSingle | DragGhostMode::MoveSingle => 0x52FF_FFFF,
        DragGhostMode::MergeIntoNewBox => 0x666E_E7B7,
        DragGhostMode::AbsorbIntoBox(_) => 0x6693_C5FD,
    }
}

fn compute_ghost_geometry(sx: i32, sy: i32, dpi: f32) -> (i32, i32, i32, i32, i32, i32, i32) {
    let d = if dpi > 0.1 { dpi } else { 1.0 };
    let card_w = (136.0 * d).round().max(112.0) as i32;
    let card_h = (92.0 * d).round().max(76.0) as i32;
    let pad = (6.0 * d).round().max(4.0) as i32;
    let (win_w, win_h) = (card_w + pad * 2, card_h + pad * 2);
    let top = sy - win_h - (10.0 * d).round() as i32;
    let win_y = if top >= 0 { top } else { sy + (24.0 * d).round() as i32 };
    (sx - win_w / 2, win_y, win_w, win_h, card_w, card_h, pad)
}

unsafe extern "system" fn drag_ghost_wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => 1,
        WM_PAINT => { unsafe { ValidateRect(hwnd, null()) }; 0 }
        WM_MOUSEACTIVATE => MA_NOACTIVATE,
        WM_NCHITTEST => HTTRANSPARENT as LRESULT,
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

/// Registers the shared `NativeGlassLib` handle used by the floating drag ghost window.
pub(crate) fn set_glass(glass: Option<Arc<NativeGlassLib>>) {
    DRAG_GHOST.with(|cell| { if let Ok(mut st) = cell.try_borrow_mut() { st.glass = glass; } });
}

/// Ultra-fast 120Hz cursor-tracking path: moves the popup via a single `SetWindowPos`
/// when `(mode, label, dpi)` is unchanged, skipping all DComp primitive rendering.
pub(crate) fn fast_track_if_unchanged(screen_x: i32, screen_y: i32, dpi: f32, label: &str, mode: &DragGhostMode) -> bool {
    let d = if dpi > 0.1 { dpi } else { 1.0 };
    DRAG_GHOST.with(|cell| {
        let Ok(st) = cell.try_borrow() else { return false };
        if !st.visible || st.hwnd.is_null() || st.dcomp_host.is_null()
            || st.last_dpi_bits != d.to_bits() || st.last_label != label || st.last_mode.as_ref() != Some(mode)
        {
            return false;
        }
        let (win_x, win_y, _, _, _, _, _) = compute_ghost_geometry(screen_x, screen_y, d);
        unsafe { SetWindowPos(st.hwnd, HWND_TOPMOST, win_x, win_y, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW); }
        true
    })
}

fn ensure_ghost_window(st: &mut DragGhostState, glass: &NativeGlassLib, x: i32, y: i32, w: i32, h: i32) -> bool {
    if !st.hwnd.is_null() {
        return true;
    }
    unsafe {
        let hinst = GetModuleHandleW(null());
        let cls = to_wide_z("DeskPilot.RustHost.DragGhost");
        let wc = WNDCLASSEXW {
            cbSize: core::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0, lpfnWndProc: Some(drag_ghost_wnd_proc), cbClsExtra: 0, cbWndExtra: 0,
            hInstance: hinst, hIcon: null_mut(), hCursor: null_mut(), hbrBackground: null_mut(),
            lpszMenuName: null(), lpszClassName: cls.as_ptr(), hIconSm: null_mut(),
        };
        RegisterClassExW(&wc);
        let ex = WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_TRANSPARENT;
        let hwnd = CreateWindowExW(ex, cls.as_ptr(), cls.as_ptr(), WS_POPUP, x, y, w, h, null_mut(), null_mut(), hinst, null());
        if hwnd.is_null() {
            return false;
        }
        let dcomp_host = glass.create_dcomp_host(hwnd);
        if dcomp_host.is_null() {
            DestroyWindow(hwnd);
            return false;
        }
        st.hwnd = hwnd;
        st.dcomp_host = dcomp_host;
        true
    }
}

/// Shows or updates the topmost click-through Liquid-Glass Drag Ghost near `(screen_x, screen_y)`.
pub fn show_or_update(
    screen_x: i32,
    screen_y: i32,
    dpi: f32,
    label: &str,
    sprite: Option<&SpritePbgra>,
    accent_rgb: (u8, u8, u8),
    mode: &DragGhostMode,
) {
    let d = if dpi > 0.1 { dpi } else { 1.0 };
    let (wx, wy, ww, wh, cw, ch, pad) = compute_ghost_geometry(screen_x, screen_y, d);
    DRAG_GHOST.with(|cell| {
        let Ok(mut st) = cell.try_borrow_mut() else { return };
        let Some(glass) = st.glass.clone() else { return };
        if !ensure_ghost_window(&mut st, &glass, wx, wy, ww, wh) {
            return;
        }
        let need_render = !st.visible || st.last_mode.as_ref() != Some(mode)
            || st.last_label != label || st.last_dpi_bits != d.to_bits()
            || st.last_accent != accent_rgb || st.last_win_size != (ww, wh);
        if need_render {
            render_ghost_primitives(&glass, st.dcomp_host, ww, wh, cw as f32, ch as f32, pad as f32, d, label, sprite, accent_rgb, mode);
            st.last_mode = Some(mode.clone());
            st.last_label.clear();
            st.last_label.push_str(label);
            st.last_dpi_bits = d.to_bits();
            st.last_accent = accent_rgb;
            st.last_win_size = (ww, wh);
            st.visible = true;
            unsafe { SetWindowPos(st.hwnd, HWND_TOPMOST, wx, wy, ww, wh, SWP_NOACTIVATE | SWP_SHOWWINDOW); }
        } else {
            unsafe { SetWindowPos(st.hwnd, HWND_TOPMOST, wx, wy, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW); }
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn rrect(l: f32, t: f32, r: f32, b: f32, rad: f32, fill: u32, border: u32, bw: f32) -> OverlayPrimitive<'static> {
    OverlayPrimitive::RoundedRect(OverlayRoundedRect {
        left: l, top: t, right: r, bottom: b, radius: rad, fill_argb: fill, border_argb: border, border_width: bw,
    })
}

#[allow(clippy::too_many_arguments)]
fn ctext(text: String, l: f32, t: f32, r: f32, b: f32, sz: f32, bold: bool, col: u32, ellipsis: bool) -> OverlayPrimitive<'static> {
    OverlayPrimitive::Text(OverlayRichText {
        text, left: l, top: t, right: r, bottom: b, font_size: sz, bold, color_argb: col,
        align: OverlayTextAlign::Center, valign_top: false, wrap: false, ellipsis,
    })
}

#[allow(clippy::too_many_arguments)]
fn render_ghost_primitives(
    glass: &NativeGlassLib, dcomp_host: *mut c_void, win_w: i32, win_h: i32,
    card_w: f32, card_h: f32, pad: f32, dpi: f32, label: &str,
    sprite: Option<&SpritePbgra>, accent_rgb: (u8, u8, u8), mode: &DragGhostMode,
) {
    let (x0, y0, x1, y1) = (pad, pad, pad + card_w, pad + card_h);
    let r = (16.0 * dpi).clamp(12.0, 24.0);
    let specular_argb = mode_specular_argb(mode);
    let icon_rgb = ((accent_rgb.0 as u32) << 16) | ((accent_rgb.1 as u32) << 8) | (accent_rgb.2 as u32);
    let mut prims: Vec<OverlayPrimitive<'_>> = Vec::with_capacity(12);

    // 1. Soft elevated drop shadow
    prims.push(rrect(x0 - 2.0 * dpi, y0 + 1.5 * dpi, x1 + 2.0 * dpi, y1 + 4.0 * dpi, r + 2.0 * dpi, 0x2E00_0000, 0, 0.0));

    // 2. Lightweight translucent Liquid Glass body + crisp 1.1*dpi frosted-white rim + top specular whisper
    prims.push(rrect(x0, y0, x1, y1, r, 0xB212_1822, 0x54FF_FFFF, 1.1 * dpi));
    prims.push(OverlayPrimitive::Line(OverlayLine {
        x1: x0 + r * 0.85, y1: y0 + 1.8 * dpi, x2: x1 - r * 0.85, y2: y0 + 1.8 * dpi, color_argb: specular_argb, stroke_width: 1.15 * dpi,
    }));

    // 3. Centered clean icon sprite (34*dpi, no backing circle) or minimalist frosted fallback
    let icon_sz = 34.0 * dpi;
    let (icon_l, icon_t) = (x0 + (card_w - icon_sz) * 0.5, y0 + 8.0 * dpi);
    if let Some(sp) = sprite {
        prims.push(OverlayPrimitive::Bitmap(OverlayBitmapLayer {
            pbgra: &sp.pbgra, src_w: sp.w.max(1) as u32, src_h: sp.h.max(1) as u32, src_rect: None,
            dst_left: icon_l, dst_top: icon_t, dst_right: icon_l + icon_sz, dst_bottom: icon_t + icon_sz, opacity: 1.0,
        }));
    } else {
        prims.push(rrect(icon_l + 2.0 * dpi, icon_t + 2.0 * dpi, icon_l + icon_sz - 2.0 * dpi, icon_t + icon_sz - 2.0 * dpi, 8.0 * dpi, icon_rgb | 0x2800_0000, 0x54FF_FFFF, 1.0 * dpi));
        prims.push(ctext("✦".to_string(), icon_l, icon_t, icon_l + icon_sz, icon_t + icon_sz, 16.0 * dpi, true, 0xFAFF_FFFF, false));
    }

    // 4. Truncated 1-line filename (10.5*dpi) + subtle drop shadow
    let short_label = truncate_ghost_text(label, 14);
    let (lbl_l, lbl_r, lbl_t) = (x0 + 8.0 * dpi, x1 - 8.0 * dpi, icon_t + icon_sz + 2.5 * dpi);
    let lbl_b = lbl_t + 15.0 * dpi;
    prims.push(ctext(short_label.clone(), lbl_l, lbl_t + 1.0, lbl_r, lbl_b + 1.0, 10.5 * dpi, false, 0x6C00_0000, true));
    prims.push(ctext(short_label, lbl_l, lbl_t, lbl_r, lbl_b, 10.5 * dpi, false, 0xF8FF_FFFF, true));

    // 5. Sleek translucent bottom status capsule pill (~20*dpi tall)
    let pill_h = 20.0 * dpi;
    let (pill_l, pill_r, pill_t) = (x0 + 7.0 * dpi, x1 - 7.0 * dpi, y1 - pill_h - 6.0 * dpi);
    prims.push(rrect(pill_l, pill_t, pill_r, pill_t + pill_h, pill_h * 0.5, 0x2A00_0000, 0x3CFF_FFFF, 1.0 * dpi));
    prims.push(ctext(format_drag_ghost_pill(mode), pill_l + 4.0 * dpi, pill_t, pill_r - 4.0 * dpi, pill_t + pill_h, 9.2 * dpi, true, 0xF8FF_FFFF, true));

    let _ = glass.dcomp_present_primitives(dcomp_host, win_w, win_h, 0.0, &prims);
}

/// Hides the floating drag ghost window without destroying its DirectComposition resources.
pub fn hide() {
    DRAG_GHOST.with(|cell| {
        let Ok(mut st) = cell.try_borrow_mut() else { return };
        st.last_mode = None;
        if st.visible && !st.hwnd.is_null() {
            unsafe { ShowWindow(st.hwnd, SW_HIDE); }
        }
        st.visible = false;
    });
}

/// Destroys the floating drag ghost window and releases its DirectComposition surface.
pub fn destroy() {
    DRAG_GHOST.with(|cell| {
        let Ok(mut st) = cell.try_borrow_mut() else { return };
        st.visible = false;
        st.last_mode = None;
        st.last_label.clear();
        if !st.dcomp_host.is_null() {
            if let Some(g) = st.glass.as_ref() { g.destroy_dcomp_host(st.dcomp_host); }
            st.dcomp_host = null_mut();
        }
        if !st.hwnd.is_null() {
            unsafe { DestroyWindow(st.hwnd); }
            st.hwnd = null_mut();
        }
        st.glass = None;
    });
}
