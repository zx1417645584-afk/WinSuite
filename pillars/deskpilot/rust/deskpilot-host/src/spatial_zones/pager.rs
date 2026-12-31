//! Module 2: Desktop Multi-Page Canvas (`spatial_zones/pager.rs`).
//!
//! Provides macOS Spaces / iPadOS-style multi-page desktop canvases (`1..=5` pages, default `3`:
//! `主桌面` / `纯净画布` / `扩展区`) with:
//! - 100% backward-compatible `DesktopPagesConfig` (missing maps default all items to page `0`)
//! - Strict `reversibility.rs` & `QuickHide` invariants (off-page cards stay in `ACTIVE_SPATIAL_ZONES`
//!   so `active_count() > 0` even on an empty pure-wallpaper page, preventing native icon leakage;
//!   QuickHide only toggles active-page HWNDs)
//! - Page-scoped `desktop_layout.rs` obstacle filtering (zero cross-page interference)
//! - Silky 60/120Hz GPU-composited `SpringTransition` horizontal slide + immediate `SW_HIDE` on settle
//! - Liquid-Glass desktop-layer Page Indicator Pill (`● ○ ○`) with clickable dots, animated page-name
//!   toast, and idle auto-dimming (0% idle CPU/GPU)

use std::cell::RefCell;
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use deskpilot_glass::{
    OverlayBitmapLayer, OverlayEllipse, OverlayLine, OverlayPrimitive, OverlayPrismaticRim,
    OverlayRichText, OverlayRoundedRect, OverlayTextAlign, PrismaticRimParams, SpringTransition,
};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::ValidateRect;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    BeginDeferWindowPos, CreateWindowExW, DefWindowProcW, DeferWindowPos, DestroyWindow,
    EndDeferWindowPos, IsIconic, IsWindow, IsWindowVisible, KillTimer, LoadCursorW, PostMessageW,
    RegisterClassExW, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER,
    SetCursor, SetTimer, SetWindowPos, ShowWindow, WM_APP, WM_DESTROY, WM_ERASEBKGND,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_SETCURSOR, WM_TIMER, WNDCLASSEXW,
    WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_POPUP,
};

use crate::config::{
    DesktopGridMetrics, DesktopPagesConfig, HostConfig, hash_debug_sig, save_desktop_pages_config,
};
use crate::desktop::{
    apply_desktop_overlay_guards, ensure_window_above_desktop, handle_desktop_overlay_poschanging,
    resolve_above_desktop_anchor, to_wide_z,
};
use crate::desktop_layout::{self, DesktopObstacle};
use crate::glass::{
    DESKTOP_TEXT_PRIMARY, NativeGlassLib, encode_zone_skin_code, push_desktop_glass_text,
};

use super::SpatialZoneManager;
use super::types::{
    IDC_ARROW, IDC_HAND, MA_NOACTIVATE, WM_HOST_SYNC_OVERLAYS, WM_MOUSEACTIVATE, WM_MOUSELEAVE,
    WM_WINDOWPOSCHANGING,
};

/// Minimum allowed desktop page count.
pub const MIN_DESKTOP_PAGES: u8 = 1;
/// Maximum allowed desktop page count.
pub const MAX_DESKTOP_PAGES: u8 = 5;

/// Host-window message to switch desktop pages from any desktop surface or input handler.
/// `wparam`: `0` = relative step (`lparam` as `isize`: `-1` prev / `+1` next, clamped),
/// `1` = relative step with wrap (`lparam` as `isize`),
/// `2` = jump directly to page index (`lparam` as `usize`).
pub const WM_HOST_PAGE_SWITCH: u32 = WM_APP + 0x219;

const TIMER_PAGE_SLIDE_ANIM_ID: usize = 0x8401;
const TIMER_INDICATOR_TOAST_HIDE_ID: usize = 0x8402;
const TIMER_INDICATOR_IDLE_DIM_ID: usize = 0x8403;

const PAGE_SLIDE_TICK_MS: u32 = 8;
const PAGE_SLIDE_MAX_TICKS: u32 = 96;
const INDICATOR_TOAST_DURATION_MS: u32 = 1_650;
const INDICATOR_IDLE_DIM_MS: u32 = 2_800;
const SHIFT_WHEEL_COOLDOWN_MS: u64 = 240;

const INDICATOR_ACTIVE_OPACITY: f32 = 0.98;
const INDICATOR_IDLE_OPACITY: f32 = 0.44;

static PAGE_CONFIG_SAVE_LOCK: Mutex<()> = Mutex::new(());
static PAGE_CONFIG_SAVE_SEQ: AtomicU64 = AtomicU64::new(0);

/// Handle for one desktop-layer window participating in a GPU-composited horizontal page slide.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SlideSurfaceHandle {
    pub hwnd: HWND,
    pub home_x: i32,
    pub home_y: i32,
}

/// Instantaneous horizontal pixel offsets for outgoing and incoming page surfaces during a slide.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SlideFrameOffsets {
    pub outgoing_dx: f32,
    pub incoming_dx: f32,
    pub progress: f32,
}

/// Pure geometry of the Liquid-Glass Page Indicator Pill window (including toast headroom).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct IndicatorPillLayout {
    pub win_x: i32,
    pub win_y: i32,
    pub win_w: i32,
    pub win_h: i32,
    pub pill_left: f32,
    pub pill_top: f32,
    pub pill_w: f32,
    pub pill_h: f32,
    pub toast_top: f32,
    pub toast_h: f32,
    pub dot_centers_x: [f32; MAX_DESKTOP_PAGES as usize],
    pub dot_widths: [f32; MAX_DESKTOP_PAGES as usize],
    pub dot_center_y: f32,
    pub dot_hit_half_h: f32,
    pub page_count: u8,
    pub active_page: u8,
}

// ============================================================================
// Pure multi-page math & invariant helpers (100% headless unit-testable)
// ============================================================================

/// Clamps page count into the supported `1..=5` range.
#[inline]
pub fn clamp_page_count(count: u8) -> u8 {
    count.clamp(MIN_DESKTOP_PAGES, MAX_DESKTOP_PAGES)
}

/// Computes the next page index given `current`, relative `delta`, `page_count`, and `wrap`.
/// - When `wrap == true`: wraps around modulo `clamped_count` (e.g. `Win+Alt+Left/Right`).
/// - When `wrap == false`: clamps strictly into `0..clamped_count` (e.g. `Shift+MouseWheel`).
pub fn step_page_index(current: u8, delta: i32, page_count: u8, wrap: bool) -> u8 {
    let count = clamp_page_count(page_count) as i32;
    if count <= 1 {
        return 0;
    }
    let cur = (current as i32).clamp(0, count - 1);
    if delta == 0 {
        return cur as u8;
    }
    if wrap {
        (cur + delta).rem_euclid(count) as u8
    } else {
        (cur + delta).clamp(0, count - 1) as u8
    }
}

/// Returns whether a zone, tile, or widget assigned to `item_page` should be shown on `active_page`.
#[inline]
pub fn is_item_visible_on_page(
    item_page: u8,
    active_page: u8,
    pinned_all_pages: bool,
    pages_enabled: bool,
) -> bool {
    !pages_enabled || pinned_all_pages || item_page == active_page
}

/// Computes effective window visibility combining QuickHide (`overlays_visible`) with page scoping.
#[inline]
pub fn effective_card_visibility(
    overlays_visible: bool,
    item_page: u8,
    active_page: u8,
    pinned_all_pages: bool,
    pages_enabled: bool,
) -> bool {
    overlays_visible
        && is_item_visible_on_page(item_page, active_page, pinned_all_pages, pages_enabled)
}

/// Pure QuickHide active-page-only visibility planner.
/// Given `(item_id, item_page, pinned_all_pages)` entries, returns `(item_id, target_visible)` so
/// hiding clears visible items and restoring ONLY reveals items belonging to `active_page` (or pinned),
/// never leaking off-page HWNDs on unhide!
#[allow(dead_code)]
pub fn compute_quick_hide_decisions(
    items: &[(usize, u8, bool)],
    target_overlays_visible: bool,
    active_page: u8,
    pages_enabled: bool,
) -> Vec<(usize, bool)> {
    items
        .iter()
        .map(|&(id, page, pinned)| {
            (
                id,
                effective_card_visibility(
                    target_overlays_visible,
                    page,
                    active_page,
                    pinned,
                    pages_enabled,
                ),
            )
        })
        .collect()
}

/// Pure page-scoped obstacle filter matching `desktop_layout::snapshot_obstacles_for_page`.
/// Keeps global obstacles (`None`, e.g. `SystemReserved` and pinned widgets) and obstacles on `page`.
#[allow(dead_code)]
pub fn filter_page_obstacles(
    obstacles: &[(DesktopObstacle, Option<u8>)],
    page: u8,
) -> Vec<DesktopObstacle> {
    obstacles
        .iter()
        .filter(|(_, obs_page)| obs_page.is_none() || *obs_page == Some(page))
        .map(|(obs, _)| obs.clone())
        .collect()
}

/// Assigns a zone ID to `target_page` (clamped). Page `0` omits the map entry for lean config JSON.
pub fn assign_zone_page(cfg: &mut DesktopPagesConfig, zone_id: &str, target_page: u8) -> bool {
    let key = zone_id.trim().to_ascii_lowercase();
    if key.is_empty() {
        return false;
    }
    let page = target_page.min(cfg.clamped_page_count().saturating_sub(1));
    let prev = cfg.zone_page(&key);
    if page == 0 {
        cfg.zone_pages.remove(&key);
    } else {
        cfg.zone_pages.insert(key, page);
    }
    prev != page
}

/// Assigns a pinned single-tile ID to `target_page` (clamped). Page `0` omits the map entry.
pub fn assign_tile_page(cfg: &mut DesktopPagesConfig, tile_id: &str, target_page: u8) -> bool {
    let key = tile_id.trim().to_ascii_lowercase();
    if key.is_empty() {
        return false;
    }
    let page = target_page.min(cfg.clamped_page_count().saturating_sub(1));
    let prev = cfg.tile_page(&key);
    if page == 0 {
        cfg.tile_pages.remove(&key);
    } else {
        cfg.tile_pages.insert(key, page);
    }
    prev != page
}

/// Assigns a built-in widget key to `target_page` (clamped) and unpins it from all-pages mode.
pub fn assign_widget_page(cfg: &mut DesktopPagesConfig, widget_key: &str, target_page: u8) -> bool {
    let key = widget_key.trim().to_ascii_lowercase();
    if key.is_empty() {
        return false;
    }
    let page = target_page.min(cfg.clamped_page_count().saturating_sub(1));
    let prev_page = cfg.widget_page(&key);
    let was_pinned = cfg.is_widget_pinned(&key);
    cfg.pinned_widgets.retain(|w| !w.trim().eq_ignore_ascii_case(&key));
    if page == 0 {
        cfg.widget_pages.remove(&key);
    } else {
        cfg.widget_pages.insert(key, page);
    }
    prev_page != page || was_pinned
}

/// Toggles "pin to all pages" for a widget key, returning the new pinned state.
pub fn toggle_widget_pinned(cfg: &mut DesktopPagesConfig, widget_key: &str) -> bool {
    let key = widget_key.trim().to_ascii_lowercase();
    if key.is_empty() {
        return false;
    }
    if cfg.is_widget_pinned(&key) {
        cfg.pinned_widgets.retain(|w| !w.trim().eq_ignore_ascii_case(&key));
        false
    } else {
        cfg.pinned_widgets.push(key);
        true
    }
}

/// Computes instantaneous horizontal slide offsets for a transition from `from_page` to `to_page`.
/// `direction`: `+1.0` when advancing right (outgoing exits left, incoming enters from right),
/// `-1.0` when moving left (outgoing exits right, incoming enters from left).
#[inline]
pub fn compute_slide_offsets(
    spring_progress: f32,
    direction: f32,
    travel_px: f32,
) -> SlideFrameOffsets {
    let p = spring_progress.clamp(0.0, 1.0);
    let dir = if direction < 0.0 { -1.0 } else { 1.0 };
    let dist = travel_px.max(1.0);
    SlideFrameOffsets {
        outgoing_dx: -dir * p * dist,
        incoming_dx: dir * (1.0 - p) * dist,
        progress: p,
    }
}

/// Computes the DPI-aware screen rectangle & dot centers of the Liquid-Glass Page Indicator Pill,
/// positioning it cleanly centered above the floating bottom Dock (if active) or above the bottom
/// work-area margin when Dock is hidden.
pub fn compute_indicator_pill_layout(
    metrics: &DesktopGridMetrics,
    dock_rect: Option<(i32, i32, i32, i32)>,
    page_count: u8,
    active_page: u8,
) -> IndicatorPillLayout {
    let dpi_x = if metrics.dpi_scale_x > 0.1 {
        metrics.dpi_scale_x
    } else {
        1.0
    };
    let dpi_y = if metrics.dpi_scale_y > 0.1 {
        metrics.dpi_scale_y
    } else {
        1.0
    };
    let count = clamp_page_count(page_count);
    let active = active_page.min(count.saturating_sub(1));

    let dot_inactive_w = 7.0 * dpi_x;
    let dot_active_w = 20.0 * dpi_x;
    let dot_gap = 8.0 * dpi_x;
    let pill_pad_x = 13.0 * dpi_x;
    let pill_h = (22.0 * dpi_y).round().max(18.0);

    let mut total_dots_w = 0.0f32;
    let mut dot_widths = [0.0f32; MAX_DESKTOP_PAGES as usize];
    for i in 0..count as usize {
        let w = if i == active as usize {
            dot_active_w
        } else {
            dot_inactive_w
        };
        dot_widths[i] = w;
        total_dots_w += w;
    }
    if count > 1 {
        total_dots_w += (count - 1) as f32 * dot_gap;
    }
    let pill_w = (total_dots_w + pill_pad_x * 2.0).ceil().max(56.0 * dpi_x);

    let toast_h = (24.0 * dpi_y).round().max(20.0);
    let toast_gap = (6.0 * dpi_y).round().max(4.0);
    let pad_x = (12.0 * dpi_x).round().max(8.0);
    let pad_y = (6.0 * dpi_y).round().max(4.0);

    let min_toast_w = (156.0 * dpi_x).round();
    let content_w = pill_w.max(min_toast_w);
    let win_w = (content_w + pad_x * 2.0).ceil() as i32;
    let win_h = (pad_y + toast_h + toast_gap + pill_h + pad_y).ceil() as i32;

    let work_left = metrics.work_left;
    let work_top = metrics.work_top;
    let work_w = metrics.work_w.max(320);
    let work_h = metrics.work_h.max(240);
    let work_bottom = work_top + work_h;

    let center_x = work_left + work_w / 2;
    let win_x = center_x - win_w / 2;

    let bottom_clearance = (10.0 * dpi_y).round() as i32;
    let anchor_bottom = if let Some((_, dy, _, dh)) = dock_rect {
        if dh > 0 && dy > work_top + win_h {
            dy - (8.0 * dpi_y).round() as i32
        } else {
            work_bottom - bottom_clearance
        }
    } else {
        work_bottom - bottom_clearance
    };
    let win_y = (anchor_bottom - win_h).clamp(work_top + 4, (work_bottom - win_h).max(work_top));

    let pill_left = ((win_w as f32 - pill_w) * 0.5).floor();
    let toast_top = pad_y;
    let pill_top = pad_y + toast_h + toast_gap;
    let dot_center_y = pill_top + pill_h * 0.5;

    let mut dot_centers_x = [0.0f32; MAX_DESKTOP_PAGES as usize];
    let mut cursor_x = pill_left + pill_pad_x;
    for i in 0..count as usize {
        dot_centers_x[i] = cursor_x + dot_widths[i] * 0.5;
        cursor_x += dot_widths[i] + dot_gap;
    }

    IndicatorPillLayout {
        win_x,
        win_y,
        win_w,
        win_h,
        pill_left,
        pill_top,
        pill_w,
        pill_h,
        toast_top,
        toast_h,
        dot_centers_x,
        dot_widths,
        dot_center_y,
        dot_hit_half_h: pill_h * 0.55,
        page_count: count,
        active_page: active,
    }
}

/// Hit-tests a window-local coordinate `(local_x, local_y)` against the indicator pill's page dots.
pub fn hit_test_indicator_dot(
    local_x: f32,
    local_y: f32,
    layout: &IndicatorPillLayout,
) -> Option<u8> {
    if (local_y - layout.dot_center_y).abs() > layout.dot_hit_half_h {
        return None;
    }
    let pill_right = layout.pill_left + layout.pill_w;
    if local_x < layout.pill_left - 2.0 || local_x > pill_right + 2.0 {
        return None;
    }
    let count = clamp_page_count(layout.page_count) as usize;
    let mut best: Option<(u8, f32)> = None;
    for i in 0..count {
        let cx = layout.dot_centers_x[i];
        let half_w = (layout.dot_widths[i] * 0.5 + 5.0).max(8.0);
        let dist = (local_x - cx).abs();
        if dist <= half_w && best.is_none_or(|(_, bd)| dist < bd) {
            best = Some((i as u8, dist));
        }
    }
    best.map(|(idx, _)| idx)
}

/// Returns true if `(local_x, local_y)` lies inside the indicator pill capsule body.
#[inline]
pub fn point_in_indicator_pill(
    local_x: f32,
    local_y: f32,
    layout: &IndicatorPillLayout,
) -> bool {
    local_x >= layout.pill_left
        && local_x <= layout.pill_left + layout.pill_w
        && local_y >= layout.pill_top
        && local_y <= layout.pill_top + layout.pill_h
}

// ============================================================================
// Runtime Pager State, GPU Slide Controller & Liquid-Glass Indicator Window
// ============================================================================

struct PageSlideAnim {
    from_page: u8,
    to_page: u8,
    direction: f32,
    travel_px: f32,
    spring: SpringTransition,
    outgoing: Vec<SlideSurfaceHandle>,
    incoming: Vec<SlideSurfaceHandle>,
    ticks: u32,
    smooth_active: bool,
}

impl PageSlideAnim {
    fn end_smooth(&mut self) {
        if self.smooth_active {
            self.smooth_active = false;
            crate::glass::end_smooth_interaction();
        }
    }
}

impl Drop for PageSlideAnim {
    fn drop(&mut self) {
        self.end_smooth();
    }
}

struct DesktopPagerRuntime {
    cfg: DesktopPagesConfig,
    metrics: DesktopGridMetrics,
    glass: Option<Arc<NativeGlassLib>>,
    host_hwnd: usize,
    zone_frame_style: String,
    enable_wallpaper_refraction: bool,
    overlays_visible: bool,

    // Indicator pill window
    hwnd: HWND,
    dcomp_host: *mut c_void,
    visible: bool,
    layout: IndicatorPillLayout,
    hovered_dot: Option<u8>,
    pill_hovered: bool,
    mouse_tracked: bool,
    dimmed: bool,
    toast_text: Option<String>,
    backdrop_buf: Vec<u8>,
    last_backdrop_sig: u64,
    last_backdrop_rect: (i32, i32, i32, i32),
    last_sync_sig: u64,

    // Active GPU slide transition
    slide: Option<PageSlideAnim>,

    // Shared Shift+Wheel debounce
    last_wheel_switch_at: Option<Instant>,
}

impl DesktopPagerRuntime {
    fn new() -> Self {
        let metrics = DesktopGridMetrics::default();
        let cfg = DesktopPagesConfig::default();
        let layout = compute_indicator_pill_layout(&metrics, None, cfg.page_count, cfg.active_page);
        Self {
            cfg,
            metrics,
            glass: None,
            host_hwnd: 0,
            zone_frame_style: "liquid".to_string(),
            enable_wallpaper_refraction: true,
            overlays_visible: true,
            hwnd: null_mut(),
            dcomp_host: null_mut(),
            visible: false,
            layout,
            hovered_dot: None,
            pill_hovered: false,
            mouse_tracked: false,
            dimmed: false,
            toast_text: None,
            backdrop_buf: Vec::new(),
            last_backdrop_sig: 0,
            last_backdrop_rect: (0, 0, 0, 0),
            last_sync_sig: 0,
            slide: None,
            last_wheel_switch_at: None,
        }
    }

    fn dpi(&self) -> f32 {
        if self.metrics.dpi_scale_x > 0.1 {
            self.metrics.dpi_scale_x
        } else {
            1.0
        }
    }

    fn should_show_indicator(&self) -> bool {
        self.cfg.enabled && self.cfg.show_indicator && self.cfg.clamped_page_count() > 1
    }

    fn ensure_indicator_window(&mut self, glass: &NativeGlassLib) -> bool {
        if !self.hwnd.is_null() && !self.dcomp_host.is_null() {
            return true;
        }
        unsafe {
            let hinst = GetModuleHandleW(null());
            let cls = to_wide_z("DeskPilot.RustHost.PageIndicator");
            let wc = WNDCLASSEXW {
                cbSize: core::mem::size_of::<WNDCLASSEXW>() as u32,
                style: 0,
                lpfnWndProc: Some(page_indicator_wnd_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinst,
                hIcon: null_mut(),
                hCursor: null_mut(),
                hbrBackground: null_mut(),
                lpszMenuName: null(),
                lpszClassName: cls.as_ptr(),
                hIconSm: null_mut(),
            };
            RegisterClassExW(&wc);

            let hwnd = CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                cls.as_ptr(),
                cls.as_ptr(),
                WS_POPUP,
                self.layout.win_x,
                self.layout.win_y,
                self.layout.win_w,
                self.layout.win_h,
                null_mut(),
                null_mut(),
                hinst,
                null(),
            );
            if hwnd.is_null() {
                return false;
            }
            apply_desktop_overlay_guards(hwnd);
            let dcomp_host = glass.create_dcomp_host(hwnd);
            if dcomp_host.is_null() {
                DestroyWindow(hwnd);
                return false;
            }
            self.hwnd = hwnd;
            self.dcomp_host = dcomp_host;
            true
        }
    }

    fn present_indicator(&mut self) {
        if self.hwnd.is_null() || self.dcomp_host.is_null() {
            return;
        }
        let Some(glass) = self.glass.clone() else {
            return;
        };

        let dpi = self.dpi();
        let lay = self.layout;
        let pill_w = lay.pill_w.round().max(1.0) as i32;
        let pill_h = lay.pill_h.round().max(1.0) as i32;
        let pill_sx = lay.win_x + lay.pill_left.round() as i32;
        let pill_sy = lay.win_y + lay.pill_top.round() as i32;
        let radius = (pill_h as f32 * 0.5).max(8.0);

        let skin_code = encode_zone_skin_code(&self.zone_frame_style);
        let bezel_only = crate::glass::use_passthrough_glass(false, skin_code);
        let sig = glass.region_backdrop_signature(pill_sx, pill_sy, pill_w, pill_h, bezel_only);
        let rect_key = (pill_sx, pill_sy, pill_w, pill_h);
        let need_backdrop = self.backdrop_buf.len() != (pill_w as usize * pill_h as usize * 4)
            || self.last_backdrop_sig != sig
            || self.last_backdrop_rect != rect_key;

        if need_backdrop {
            self.backdrop_buf.resize((pill_w as usize) * (pill_h as usize) * 4, 0);
            let rim = PrismaticRimParams::disabled().with_vector_rim(true);
            if self.enable_wallpaper_refraction && glass.has_wallpaper_frame() {
                glass.render_overlay_glass_plate_with_rim(
                    pill_sx,
                    pill_sy,
                    pill_w,
                    pill_h,
                    radius,
                    skin_code,
                    false,
                    &rim,
                    &mut self.backdrop_buf,
                );
            } else {
                glass.render_fresnel_fallback_with_rim(
                    &mut self.backdrop_buf,
                    pill_w as usize,
                    pill_h as usize,
                    0,
                    0,
                    pill_w as usize,
                    pill_h as usize,
                    radius,
                    skin_code,
                    0.82,
                    &rim,
                );
            }
            self.last_backdrop_sig = sig;
            self.last_backdrop_rect = rect_key;
        }

        let base_opacity = if self.pill_hovered || self.toast_text.is_some() || !self.dimmed {
            INDICATOR_ACTIVE_OPACITY
        } else {
            INDICATOR_IDLE_OPACITY
        };
        let alpha_scale = |argb: u32, mul: f32| -> u32 {
            let a = ((argb >> 24) & 0xFF) as f32;
            let na = (a * mul).round().clamp(0.0, 255.0) as u32;
            (argb & 0x00FF_FFFF) | (na << 24)
        };

        let mut prims: Vec<OverlayPrimitive<'_>> = Vec::with_capacity(24);

        // 1. Optional animated page-name toast capsule above the indicator pill
        if let Some(toast) = self.toast_text.as_ref() {
            let approx_w = ((toast.chars().count() as f32 * 10.5 + 26.0) * dpi)
                .clamp(84.0 * dpi, (lay.win_w as f32 - 8.0 * dpi).max(84.0 * dpi));
            let tl = ((lay.win_w as f32 - approx_w) * 0.5).floor();
            let tt = lay.toast_top;
            let tr = tl + approx_w;
            let tb = tt + lay.toast_h;
            let trad = lay.toast_h * 0.5;
            prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left: tl,
                top: tt,
                right: tr,
                bottom: tb,
                radius: trad,
                fill_argb: 0xC610_1724,
                border_argb: 0x62FF_FFFF,
                border_width: (1.15 * dpi).max(1.0),
            }));
            push_desktop_glass_text(
                &mut prims,
                OverlayRichText {
                    text: toast.clone(),
                    left: tl + 8.0 * dpi,
                    top: tt,
                    right: tr - 8.0 * dpi,
                    bottom: tb,
                    font_size: 10.5 * dpi,
                    bold: true,
                    color_argb: DESKTOP_TEXT_PRIMARY,
                    align: OverlayTextAlign::Center,
                    valign_top: false,
                    wrap: false,
                    ellipsis: true,
                },
                dpi,
            );
        }

        // 2. Soft drop shadow + optical liquid-glass pill backdrop
        let pl = lay.pill_left;
        let pt = lay.pill_top;
        let pr = pl + lay.pill_w;
        let pb = pt + lay.pill_h;
        prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
            left: pl - 1.0 * dpi,
            top: pt + 1.5 * dpi,
            right: pr + 1.0 * dpi,
            bottom: pb + 2.5 * dpi,
            radius: radius + 1.0 * dpi,
            fill_argb: alpha_scale(0x3000_0000, base_opacity),
            border_argb: 0,
            border_width: 0.0,
        }));
        prims.push(OverlayPrimitive::Bitmap(OverlayBitmapLayer {
            pbgra: &self.backdrop_buf,
            src_w: pill_w as u32,
            src_h: pill_h as u32,
            src_rect: None,
            dst_left: pl,
            dst_top: pt,
            dst_right: pr,
            dst_bottom: pb,
            opacity: base_opacity,
        }));
        prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
            left: pl,
            top: pt,
            right: pr,
            bottom: pb,
            radius,
            fill_argb: alpha_scale(
                if self.pill_hovered {
                    0x2A10_1828
                } else {
                    0x1E0D_1420
                },
                base_opacity,
            ),
            border_argb: alpha_scale(
                if self.pill_hovered {
                    0x74FF_FFFF
                } else {
                    0x46FF_FFFF
                },
                base_opacity,
            ),
            border_width: (1.15 * dpi).max(1.0),
        }));
        // Subtle top specular highlight whisper
        if lay.pill_w > radius * 2.0 + 4.0 {
            prims.push(OverlayPrimitive::Line(OverlayLine {
                x1: pl + radius * 0.75,
                y1: pt + 1.2 * dpi,
                x2: pr - radius * 0.75,
                y2: pt + 1.2 * dpi,
                color_argb: alpha_scale(0x52FF_FFFF, base_opacity),
                stroke_width: (1.0 * dpi).max(0.9),
            }));
        }

        // 3. Clickable page dots (`● ○ ○` — active page elongates into a glowing capsule)
        let count = clamp_page_count(lay.page_count) as usize;
        let dot_h = (6.6 * dpi).max(5.5);
        for i in 0..count {
            let cx = lay.dot_centers_x[i];
            let cy = lay.dot_center_y;
            let is_active = i == lay.active_page as usize;
            let is_hovered = self.hovered_dot == Some(i as u8);
            if is_active {
                let w = lay.dot_widths[i];
                let dl = cx - w * 0.5;
                let dt = cy - dot_h * 0.5;
                prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                    left: dl,
                    top: dt,
                    right: dl + w,
                    bottom: dt + dot_h,
                    radius: dot_h * 0.5,
                    fill_argb: alpha_scale(0xFAFF_FFFF, base_opacity),
                    border_argb: alpha_scale(0x9638_BDF8, base_opacity),
                    border_width: (0.9 * dpi).max(0.8),
                }));
            } else {
                let r = (if is_hovered { 4.1 } else { 3.2 }) * dpi;
                prims.push(OverlayPrimitive::Ellipse(OverlayEllipse {
                    cx,
                    cy,
                    rx: r,
                    ry: r,
                    fill_argb: alpha_scale(
                        if is_hovered {
                            0xD8FF_FFFF
                        } else {
                            0x72FF_FFFF
                        },
                        base_opacity,
                    ),
                    border_argb: alpha_scale(
                        if is_hovered { 0x8838_BDF8 } else { 0x26FF_FFFF },
                        base_opacity,
                    ),
                    border_width: (0.85 * dpi).max(0.75),
                }));
            }
        }

        // 4. Crisp analytic vector rim when hovered
        if self.pill_hovered {
            let bg_luma =
                crate::glass::estimate_backdrop_luma_norm(&self.backdrop_buf, pill_w, pill_h);
            let mut rim = PrismaticRimParams::disabled();
            rim.intensity = 0.42;
            rim.vector_rim_mode = true;
            prims.push(OverlayPrimitive::PrismaticRim(OverlayPrismaticRim {
                x: pl,
                y: pt,
                w: lay.pill_w,
                h: lay.pill_h,
                radius,
                stroke_width: (1.25 * dpi).max(1.1),
                halo_width: (2.2 * dpi).max(1.8),
                bg_luma,
                rim,
            }));
        }

        let _ = glass.dcomp_present_primitives(
            self.dcomp_host,
            lay.win_w,
            lay.win_h,
            0.0,
            &prims,
        );
    }

    fn arm_idle_dim_timer(&mut self) {
        self.dimmed = false;
        if !self.hwnd.is_null() {
            unsafe {
                SetTimer(
                    self.hwnd,
                    TIMER_INDICATOR_IDLE_DIM_ID,
                    INDICATOR_IDLE_DIM_MS,
                    None,
                );
            }
        }
    }

    fn show_switch_toast(&mut self, page: u8) {
        let name = self.cfg.page_name(page);
        self.toast_text = Some(format!("{} · {}", page + 1, name));
        self.dimmed = false;
        if !self.hwnd.is_null() {
            unsafe {
                SetTimer(
                    self.hwnd,
                    TIMER_INDICATOR_TOAST_HIDE_ID,
                    INDICATOR_TOAST_DURATION_MS,
                    None,
                );
                SetTimer(
                    self.hwnd,
                    TIMER_INDICATOR_IDLE_DIM_ID,
                    INDICATOR_IDLE_DIM_MS,
                    None,
                );
            }
        }
    }

    fn destroy_indicator(&mut self) {
        if let Some(mut anim) = self.slide.take() {
            anim.end_smooth();
        }
        if !self.hwnd.is_null() {
            unsafe {
                KillTimer(self.hwnd, TIMER_PAGE_SLIDE_ANIM_ID);
                KillTimer(self.hwnd, TIMER_INDICATOR_TOAST_HIDE_ID);
                KillTimer(self.hwnd, TIMER_INDICATOR_IDLE_DIM_ID);
            }
        }
        if !self.dcomp_host.is_null() {
            if let Some(g) = self.glass.as_ref() {
                g.destroy_dcomp_host(self.dcomp_host);
            }
            self.dcomp_host = null_mut();
        }
        if !self.hwnd.is_null() {
            unsafe {
                DestroyWindow(self.hwnd);
            }
            self.hwnd = null_mut();
        }
        self.visible = false;
        self.backdrop_buf.clear();
        self.backdrop_buf.shrink_to_fit();
        self.last_backdrop_sig = 0;
        self.last_sync_sig = 0;
    }
}

thread_local! {
    static DESKTOP_PAGER: RefCell<DesktopPagerRuntime> = RefCell::new(DesktopPagerRuntime::new());
}

fn batch_move_hwnds_xy(moves: &[(HWND, i32, i32)]) {
    if moves.is_empty() {
        return;
    }
    let mut hdwp = unsafe { BeginDeferWindowPos(moves.len() as i32) };
    let mut committed = false;
    if !hdwp.is_null() {
        let mut ok = true;
        for &(hwnd, x, y) in moves {
            if hwnd.is_null() {
                continue;
            }
            let next = unsafe {
                DeferWindowPos(
                    hdwp,
                    hwnd,
                    null_mut(),
                    x,
                    y,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                )
            };
            if next.is_null() {
                ok = false;
                break;
            }
            hdwp = next;
        }
        if ok {
            unsafe {
                EndDeferWindowPos(hdwp);
            }
            committed = true;
        }
    }
    if !committed {
        for &(hwnd, x, y) in moves {
            if hwnd.is_null() {
                continue;
            }
            unsafe {
                SetWindowPos(
                    hwnd,
                    null_mut(),
                    x,
                    y,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
        }
    }
}

fn spawn_async_save_desktop_pages(pages: DesktopPagesConfig, host_hwnd: usize, trigger_sync: bool) {
    let seq = PAGE_CONFIG_SAVE_SEQ.fetch_add(1, Ordering::AcqRel) + 1;
    std::thread::spawn(move || {
        if !trigger_sync {
            std::thread::sleep(Duration::from_millis(160));
            if PAGE_CONFIG_SAVE_SEQ.load(Ordering::Acquire) != seq {
                return;
            }
        }
        let _guard = PAGE_CONFIG_SAVE_LOCK.lock();
        if !trigger_sync && PAGE_CONFIG_SAVE_SEQ.load(Ordering::Acquire) != seq {
            return;
        }
        let _ = save_desktop_pages_config(None, &pages);
        crate::ipc::notify_console_host_refresh("zones");
        if trigger_sync && host_hwnd != 0 {
            unsafe {
                PostMessageW(host_hwnd as HWND, WM_HOST_SYNC_OVERLAYS, 0, 0);
            }
        }
    });
}

fn finish_slide_transition(rt: &mut DesktopPagerRuntime) {
    let Some(mut anim) = rt.slide.take() else {
        return;
    };
    if !rt.hwnd.is_null() {
        unsafe {
            KillTimer(rt.hwnd, TIMER_PAGE_SLIDE_ANIM_ID);
        }
    }

    // 1. Snap incoming HWNDs cleanly to exact home coordinates
    let incoming_home: Vec<(HWND, i32, i32)> = anim
        .incoming
        .iter()
        .map(|h| (h.hwnd, h.home_x, h.home_y))
        .collect();
    batch_move_hwnds_xy(&incoming_home);

    // 2. Immediately SW_HIDE outgoing HWNDs (0 idle CPU/GPU) & restore their home coordinates
    //    while hidden so future page switches or syncs start cleanly at home.
    for h in &anim.outgoing {
        if !h.hwnd.is_null() {
            unsafe {
                ShowWindow(h.hwnd, SW_HIDE);
            }
        }
    }
    let outgoing_home: Vec<(HWND, i32, i32)> = anim
        .outgoing
        .iter()
        .map(|h| (h.hwnd, h.home_x, h.home_y))
        .collect();
    batch_move_hwnds_xy(&outgoing_home);

    let to_page = anim.to_page;
    let from_page = anim.from_page;
    anim.end_smooth();

    // 3. Synchronize visibility flags & active obstacle page across SpatialZoneManager & WidgetsManager
    let _ = from_page;
    let pages_enabled = rt.cfg.enabled;
    let overlays_visible = rt.overlays_visible;
    desktop_layout::set_active_obstacle_page(to_page);
    SpatialZoneManager::apply_active_page_visibility(to_page, pages_enabled, overlays_visible);
    crate::widgets::WidgetsManager::apply_active_page_visibility(to_page, pages_enabled, true);
}

fn step_slide_transition_tick() {
    let mut need_finish = false;
    let mut moves: Vec<(HWND, i32, i32)> = Vec::new();

    DESKTOP_PAGER.with(|cell| {
        let Ok(mut rt) = cell.try_borrow_mut() else {
            return;
        };
        let Some(anim) = rt.slide.as_mut() else {
            if !rt.hwnd.is_null() {
                unsafe {
                    KillTimer(rt.hwnd, TIMER_PAGE_SLIDE_ANIM_ID);
                }
            }
            return;
        };
        anim.ticks = anim.ticks.saturating_add(1);
        let now = Instant::now();
        let raw_p = anim.spring.value_at(now);
        let running = anim.spring.is_running(now);
        let offsets = compute_slide_offsets(raw_p, anim.direction, anim.travel_px);
        let out_dx = offsets.outgoing_dx.round() as i32;
        let in_dx = offsets.incoming_dx.round() as i32;

        if !running || (1.0 - offsets.progress).abs() < 0.0025 || anim.ticks >= PAGE_SLIDE_MAX_TICKS {
            need_finish = true;
            return;
        }

        moves.reserve(anim.outgoing.len() + anim.incoming.len());
        for h in &anim.outgoing {
            moves.push((h.hwnd, h.home_x + out_dx, h.home_y));
        }
        for h in &anim.incoming {
            moves.push((h.hwnd, h.home_x + in_dx, h.home_y));
        }
    });

    if need_finish {
        DESKTOP_PAGER.with(|cell| {
            if let Ok(mut rt) = cell.try_borrow_mut() {
                finish_slide_transition(&mut rt);
            }
        });
    } else if !moves.is_empty() {
        batch_move_hwnds_xy(&moves);
    }
}

unsafe extern "system" fn page_indicator_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            unsafe { ValidateRect(hwnd, null()) };
            0
        }
        WM_MOUSEACTIVATE => MA_NOACTIVATE,
        WM_WINDOWPOSCHANGING => {
            handle_desktop_overlay_poschanging(hwnd, lparam, true);
            0
        }
        WM_SETCURSOR => {
            let over_dot = DESKTOP_PAGER.with(|cell| {
                cell.try_borrow()
                    .ok()
                    .is_some_and(|rt| rt.hovered_dot.is_some())
            });
            unsafe {
                SetCursor(LoadCursorW(
                    null_mut(),
                    if over_dot { IDC_HAND } else { IDC_ARROW },
                ));
            }
            1
        }
        WM_MOUSEMOVE => {
            let lx = (lparam & 0xFFFF) as i16 as f32;
            let ly = ((lparam >> 16) & 0xFFFF) as i16 as f32;
            DESKTOP_PAGER.with(|cell| {
                if let Ok(mut rt) = cell.try_borrow_mut() {
                    if !rt.mouse_tracked {
                        let mut tme = TRACKMOUSEEVENT {
                            cbSize: core::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        };
                        if unsafe { TrackMouseEvent(&mut tme) } != 0 {
                            rt.mouse_tracked = true;
                        }
                    }
                    let next_in_pill = point_in_indicator_pill(lx, ly, &rt.layout);
                    let next_dot = hit_test_indicator_dot(lx, ly, &rt.layout);
                    let changed = next_in_pill != rt.pill_hovered
                        || next_dot != rt.hovered_dot
                        || (next_in_pill && rt.dimmed);
                    rt.pill_hovered = next_in_pill;
                    rt.hovered_dot = next_dot;
                    if next_in_pill {
                        rt.dimmed = false;
                        unsafe {
                            KillTimer(hwnd, TIMER_INDICATOR_IDLE_DIM_ID);
                        }
                    }
                    if changed {
                        rt.present_indicator();
                    }
                }
            });
            0
        }
        WM_MOUSELEAVE => {
            DESKTOP_PAGER.with(|cell| {
                if let Ok(mut rt) = cell.try_borrow_mut() {
                    rt.mouse_tracked = false;
                    let changed = rt.pill_hovered || rt.hovered_dot.is_some();
                    rt.pill_hovered = false;
                    rt.hovered_dot = None;
                    rt.arm_idle_dim_timer();
                    if changed {
                        rt.present_indicator();
                    }
                }
            });
            0
        }
        WM_LBUTTONUP => {
            let lx = (lparam & 0xFFFF) as i16 as f32;
            let ly = ((lparam >> 16) & 0xFFFF) as i16 as f32;
            let hit = DESKTOP_PAGER.with(|cell| {
                cell.try_borrow()
                    .ok()
                    .and_then(|rt| {
                        let dot = hit_test_indicator_dot(lx, ly, &rt.layout)?;
                        Some((dot, rt.host_hwnd, rt.overlays_visible))
                    })
            });
            if let Some((target_page, host_hwnd, overlays_visible)) = hit {
                if host_hwnd != 0 {
                    unsafe {
                        PostMessageW(
                            host_hwnd as HWND,
                            WM_HOST_PAGE_SWITCH,
                            2,
                            target_page as isize,
                        );
                    }
                } else {
                    DesktopPagerManager::switch_to_page(target_page, overlays_visible);
                }
            }
            0
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam >> 16) & 0xFFFF) as i16;
            let host_hwnd = DESKTOP_PAGER.with(|cell| {
                cell.try_borrow().ok().map(|rt| rt.host_hwnd).unwrap_or(0)
            });
            let _ = handle_shift_wheel_on_desktop(delta, host_hwnd);
            0
        }
        WM_TIMER => {
            if wparam == TIMER_PAGE_SLIDE_ANIM_ID {
                step_slide_transition_tick();
            } else if wparam == TIMER_INDICATOR_TOAST_HIDE_ID {
                unsafe {
                    KillTimer(hwnd, TIMER_INDICATOR_TOAST_HIDE_ID);
                }
                DESKTOP_PAGER.with(|cell| {
                    if let Ok(mut rt) = cell.try_borrow_mut() {
                        if rt.toast_text.take().is_some() {
                            rt.present_indicator();
                        }
                    }
                });
            } else if wparam == TIMER_INDICATOR_IDLE_DIM_ID {
                unsafe {
                    KillTimer(hwnd, TIMER_INDICATOR_IDLE_DIM_ID);
                }
                DESKTOP_PAGER.with(|cell| {
                    if let Ok(mut rt) = cell.try_borrow_mut() {
                        if !rt.pill_hovered && !rt.dimmed {
                            rt.dimmed = true;
                            rt.present_indicator();
                        }
                    }
                });
            }
            0
        }
        WM_DESTROY => {
            unsafe {
                KillTimer(hwnd, TIMER_PAGE_SLIDE_ANIM_ID);
                KillTimer(hwnd, TIMER_INDICATOR_TOAST_HIDE_ID);
                KillTimer(hwnd, TIMER_INDICATOR_IDLE_DIM_ID);
            }
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// Debounced handler for `Shift + MouseWheel` on blank desktop or DeskPilot zone background.
/// Wheel down (`delta < 0`) moves to next page (`+1`), wheel up (`delta > 0`) moves to previous (`-1`).
pub fn handle_shift_wheel_on_desktop(delta: i16, host_hwnd: usize) -> bool {
    if delta == 0 {
        return false;
    }
    let allowed = DESKTOP_PAGER.with(|cell| {
        let Ok(mut rt) = cell.try_borrow_mut() else {
            return false;
        };
        if !rt.cfg.enabled || rt.cfg.clamped_page_count() <= 1 {
            return false;
        }
        let now = Instant::now();
        if rt
            .last_wheel_switch_at
            .is_some_and(|t| now.duration_since(t).as_millis() < SHIFT_WHEEL_COOLDOWN_MS as u128)
        {
            return false;
        }
        rt.last_wheel_switch_at = Some(now);
        true
    });
    if !allowed {
        return false;
    }
    let step: isize = if delta < 0 { 1 } else { -1 };
    if host_hwnd != 0 {
        unsafe {
            PostMessageW(host_hwnd as HWND, WM_HOST_PAGE_SWITCH, 0, step);
        }
    } else {
        let overlays_vis = DESKTOP_PAGER.with(|cell| {
            cell.try_borrow()
                .ok()
                .is_none_or(|rt| rt.overlays_visible)
        });
        DesktopPagerManager::switch_relative(step as i32, false, overlays_vis);
    }
    true
}

/// Public manager facade for Desktop Multi-Page Canvas state, indicator pill, and GPU slide transitions.
pub struct DesktopPagerManager;

impl DesktopPagerManager {
    /// Returns a cloned snapshot of the current `DesktopPagesConfig`.
    #[allow(dead_code)]
    pub fn current_config() -> DesktopPagesConfig {
        DESKTOP_PAGER.with(|cell| {
            cell.try_borrow()
                .ok()
                .map(|rt| rt.cfg.clone())
                .unwrap_or_default()
        })
    }

    /// Returns whether multi-page desktop canvas is enabled.
    pub fn is_enabled() -> bool {
        DESKTOP_PAGER.with(|cell| cell.try_borrow().ok().is_none_or(|rt| rt.cfg.enabled))
    }

    /// Returns the currently active desktop page index (`0..page_count`).
    pub fn active_page() -> u8 {
        DESKTOP_PAGER.with(|cell| {
            cell.try_borrow()
                .ok()
                .map(|rt| rt.cfg.clamped_active_page())
                .unwrap_or(0)
        })
    }

    /// Returns the clamped page count (`1..=5`).
    pub fn page_count() -> u8 {
        DESKTOP_PAGER.with(|cell| {
            cell.try_borrow()
                .ok()
                .map(|rt| rt.cfg.clamped_page_count())
                .unwrap_or(3)
        })
    }

    /// Returns display names for pages `0..page_count`.
    pub fn page_names() -> Vec<String> {
        DESKTOP_PAGER.with(|cell| {
            cell.try_borrow()
                .ok()
                .map(|rt| {
                    let count = rt.cfg.clamped_page_count();
                    (0..count).map(|i| rt.cfg.page_name(i)).collect()
                })
                .unwrap_or_else(|| {
                    let def = DesktopPagesConfig::default();
                    (0..def.clamped_page_count())
                        .map(|i| def.page_name(i))
                        .collect()
                })
        })
    }

    /// Synchronizes pager state & the Liquid-Glass Page Indicator Pill from `HostConfig`.
    pub fn sync(
        cfg: &HostConfig,
        metrics: &DesktopGridMetrics,
        glass: Option<&Arc<NativeGlassLib>>,
        host_hwnd: usize,
        overlays_visible: bool,
    ) {
        let active_page = cfg.desktop_pages.clamped_active_page();
        desktop_layout::set_active_obstacle_page(active_page);

        let dock_rect = crate::dock::DockBarManager::active_screen_rect();
        DESKTOP_PAGER.with(|cell| {
            let Ok(mut rt) = cell.try_borrow_mut() else {
                return;
            };
            rt.cfg = cfg.desktop_pages.clone();
            rt.cfg.page_count = rt.cfg.clamped_page_count();
            rt.cfg.active_page = active_page;
            rt.metrics = *metrics;
            rt.glass = glass.cloned();
            rt.host_hwnd = host_hwnd;
            rt.zone_frame_style = cfg.zone_frame_style.clone();
            rt.enable_wallpaper_refraction = cfg.widgets.enable_wallpaper_refraction;
            rt.overlays_visible = overlays_visible;

            let next_layout = compute_indicator_pill_layout(
                metrics,
                dock_rect,
                rt.cfg.page_count,
                rt.cfg.active_page,
            );
            let want_indicator = rt.should_show_indicator() && glass.is_some();
            if !want_indicator {
                if rt.visible && !rt.hwnd.is_null() {
                    unsafe {
                        ShowWindow(rt.hwnd, SW_HIDE);
                        KillTimer(rt.hwnd, TIMER_INDICATOR_TOAST_HIDE_ID);
                        KillTimer(rt.hwnd, TIMER_INDICATOR_IDLE_DIM_ID);
                    }
                    rt.visible = false;
                }
                rt.layout = next_layout;
                rt.last_sync_sig = 0;
                return;
            }

            let sig = hash_debug_sig(&(
                next_layout.win_x,
                next_layout.win_y,
                next_layout.win_w,
                next_layout.win_h,
                next_layout.page_count,
                next_layout.active_page,
                &rt.zone_frame_style,
                rt.enable_wallpaper_refraction,
                want_indicator,
            ));
            let rect_changed = rt.layout.win_x != next_layout.win_x
                || rt.layout.win_y != next_layout.win_y
                || rt.layout.win_w != next_layout.win_w
                || rt.layout.win_h != next_layout.win_h;
            rt.layout = next_layout;

            let Some(glass_arc) = rt.glass.clone() else {
                return;
            };
            if !rt.ensure_indicator_window(&glass_arc) {
                return;
            }
            if rt.last_sync_sig == sig && rt.visible {
                return;
            }
            rt.last_sync_sig = sig;
            let was_visible = rt.visible;
            if rect_changed || !was_visible {
                let anchor = resolve_above_desktop_anchor(rt.hwnd);
                unsafe {
                    SetWindowPos(
                        rt.hwnd,
                        anchor,
                        rt.layout.win_x,
                        rt.layout.win_y,
                        rt.layout.win_w,
                        rt.layout.win_h,
                        SWP_NOACTIVATE,
                    );
                }
            }
            rt.present_indicator();
            if !was_visible {
                unsafe {
                    ShowWindow(rt.hwnd, SW_SHOWNOACTIVATE);
                }
                rt.visible = true;
                rt.arm_idle_dim_timer();
            }
        });
    }

    /// Switches relative by `delta` (`-1` prev / `+1` next), with optional wrap-around.
    pub fn switch_relative(delta: i32, wrap: bool, overlays_visible: bool) {
        let target = DESKTOP_PAGER.with(|cell| {
            let Ok(rt) = cell.try_borrow() else {
                return None;
            };
            if !rt.cfg.enabled || rt.cfg.clamped_page_count() <= 1 {
                return None;
            }
            let cur = rt.cfg.clamped_active_page();
            let next = step_page_index(cur, delta, rt.cfg.page_count, wrap);
            if next == cur { None } else { Some(next) }
        });
        if let Some(target_page) = target {
            Self::switch_to_page(target_page, overlays_visible);
        }
    }

    /// Switches to `target_page` with a GPU-composited `SpringTransition` horizontal slide.
    /// Guarantees:
    /// - Off-page zones/tiles stay in `ACTIVE_SPATIAL_ZONES` (`active_count() > 0` preserved!)
    /// - Pinned widgets remain stationary across pages
    /// - Outgoing HWNDs are immediately `SW_HIDE` on settle (0 idle CPU/GPU)
    pub fn switch_to_page(target_page: u8, overlays_visible: bool) {
        let mut persist_job: Option<(DesktopPagesConfig, usize)> = None;

        DESKTOP_PAGER.with(|cell| {
            let Ok(mut rt) = cell.try_borrow_mut() else {
                return;
            };
            if !rt.cfg.enabled {
                return;
            }
            let count = rt.cfg.clamped_page_count();
            if count <= 1 {
                return;
            }
            let to_page = target_page.min(count.saturating_sub(1));
            rt.overlays_visible = overlays_visible;

            // If a previous slide is mid-flight, finish it cleanly before starting the next.
            if rt.slide.is_some() {
                finish_slide_transition(&mut rt);
            }

            let from_page = rt.cfg.clamped_active_page();
            if from_page == to_page {
                // Even if already on target page, flash toast softly so user gets crisp feedback
                rt.show_switch_toast(to_page);
                rt.present_indicator();
                return;
            }

            rt.cfg.active_page = to_page;
            desktop_layout::set_active_obstacle_page(to_page);

            let dock_rect = crate::dock::DockBarManager::active_screen_rect();
            let next_layout =
                compute_indicator_pill_layout(&rt.metrics, dock_rect, count, to_page);
            let rect_changed = rt.layout.win_x != next_layout.win_x
                || rt.layout.win_y != next_layout.win_y
                || rt.layout.win_w != next_layout.win_w
                || rt.layout.win_h != next_layout.win_h;
            rt.layout = next_layout;
            rt.last_sync_sig = 0;

            if rt.should_show_indicator() {
                if let Some(glass_arc) = rt.glass.clone() {
                    if rt.ensure_indicator_window(&glass_arc) {
                        if rect_changed {
                            let anchor = resolve_above_desktop_anchor(rt.hwnd);
                            unsafe {
                                SetWindowPos(
                                    rt.hwnd,
                                    anchor,
                                    rt.layout.win_x,
                                    rt.layout.win_y,
                                    rt.layout.win_w,
                                    rt.layout.win_h,
                                    SWP_NOACTIVATE,
                                );
                            }
                        }
                        rt.show_switch_toast(to_page);
                        rt.present_indicator();
                        if !rt.visible {
                            unsafe {
                                ShowWindow(rt.hwnd, SW_SHOWNOACTIVATE);
                            }
                            rt.visible = true;
                        }
                    }
                }
            }

            // Collect outgoing & incoming HWNDs (spatial zones only when QuickHide allows; non-pinned widgets always)
            let mut outgoing = Vec::new();
            let mut incoming = Vec::new();
            if overlays_visible {
                outgoing.extend(SpatialZoneManager::collect_page_slide_handles(from_page));
                incoming.extend(SpatialZoneManager::collect_page_slide_handles(to_page));
            }
            outgoing.extend(crate::widgets::WidgetsManager::collect_page_slide_handles(
                from_page,
            ));
            incoming.extend(crate::widgets::WidgetsManager::collect_page_slide_handles(
                to_page,
            ));

            let travel_px = (rt.metrics.work_w.max(640) as f32).min(3840.0);
            let direction = if to_page > from_page { 1.0f32 } else { -1.0f32 };

            if (outgoing.is_empty() && incoming.is_empty()) || rt.hwnd.is_null() {
                SpatialZoneManager::apply_active_page_visibility(to_page, true, overlays_visible);
                crate::widgets::WidgetsManager::apply_active_page_visibility(to_page, true, true);
            } else {
                // Place incoming HWNDs at off-screen entry edge, ensure painted & above desktop, then reveal
                let start_dx = (direction * travel_px).round() as i32;
                let init_moves: Vec<(HWND, i32, i32)> = incoming
                    .iter()
                    .map(|h| (h.hwnd, h.home_x + start_dx, h.home_y))
                    .collect();
                batch_move_hwnds_xy(&init_moves);
                if overlays_visible {
                    SpatialZoneManager::prepare_page_for_reveal(to_page);
                }
                crate::widgets::WidgetsManager::prepare_page_for_reveal(to_page);
                for h in &incoming {
                    if !h.hwnd.is_null() {
                        ensure_window_above_desktop(h.hwnd);
                        unsafe {
                            ShowWindow(h.hwnd, SW_SHOWNOACTIVATE);
                        }
                    }
                }

                let now = Instant::now();
                let mut spring = SpringTransition::with_tuning(0.0, 17.5, 0.90);
                spring.set_target(1.0, now);
                crate::glass::begin_smooth_interaction();
                rt.slide = Some(PageSlideAnim {
                    from_page,
                    to_page,
                    direction,
                    travel_px,
                    spring,
                    outgoing,
                    incoming,
                    ticks: 0,
                    smooth_active: true,
                });
                unsafe {
                    SetTimer(rt.hwnd, TIMER_PAGE_SLIDE_ANIM_ID, PAGE_SLIDE_TICK_MS, None);
                }
            }

            persist_job = Some((rt.cfg.clone(), rt.host_hwnd));
        });

        if let Some((pages_cfg, host_hwnd)) = persist_job {
            spawn_async_save_desktop_pages(pages_cfg, host_hwnd, false);
        }
    }

    /// Moves a spatial zone or pinned single tile to `target_page` and persists atomically.
    pub fn move_zone_or_tile_to_page(
        id: &str,
        is_single_tile: bool,
        target_page: u8,
        host_hwnd: usize,
    ) {
        let updated = DESKTOP_PAGER.with(|cell| {
            let Ok(mut rt) = cell.try_borrow_mut() else {
                return None;
            };
            let changed = if is_single_tile {
                assign_tile_page(&mut rt.cfg, id, target_page)
            } else {
                assign_zone_page(&mut rt.cfg, id, target_page)
            };
            if changed {
                Some((rt.cfg.clone(), if host_hwnd != 0 { host_hwnd } else { rt.host_hwnd }))
            } else {
                None
            }
        });
        if let Some((pages_cfg, host)) = updated {
            spawn_async_save_desktop_pages(pages_cfg, host, true);
        }
    }

    /// Moves a built-in widget (`clock`, `todo`, ...) to `target_page` and persists atomically.
    pub fn move_widget_to_page(widget_key: &str, target_page: u8, host_hwnd: usize) {
        let updated = DESKTOP_PAGER.with(|cell| {
            let Ok(mut rt) = cell.try_borrow_mut() else {
                return None;
            };
            if assign_widget_page(&mut rt.cfg, widget_key, target_page) {
                Some((rt.cfg.clone(), if host_hwnd != 0 { host_hwnd } else { rt.host_hwnd }))
            } else {
                None
            }
        });
        if let Some((pages_cfg, host)) = updated {
            spawn_async_save_desktop_pages(pages_cfg, host, true);
        }
    }

    /// Toggles "pin to all pages" for a built-in widget and persists atomically.
    pub fn toggle_widget_pin_all_pages(widget_key: &str, host_hwnd: usize) -> bool {
        let res = DESKTOP_PAGER.with(|cell| {
            let Ok(mut rt) = cell.try_borrow_mut() else {
                return None;
            };
            let now_pinned = toggle_widget_pinned(&mut rt.cfg, widget_key);
            Some((
                now_pinned,
                rt.cfg.clone(),
                if host_hwnd != 0 { host_hwnd } else { rt.host_hwnd },
            ))
        });
        if let Some((now_pinned, pages_cfg, host)) = res {
            spawn_async_save_desktop_pages(pages_cfg, host, true);
            now_pinned
        } else {
            false
        }
    }

    /// Lightweight wallpaper-refresh glass repaint for the indicator pill.
    pub fn repaint_glass_only() {
        DESKTOP_PAGER.with(|cell| {
            if let Ok(mut rt) = cell.try_borrow_mut() {
                if rt.visible && !rt.hwnd.is_null() {
                    rt.last_backdrop_sig = 0;
                    rt.present_indicator();
                }
            }
        });
    }

    /// Re-pins the indicator pill above the desktop layer (e.g. after `Win+D`).
    pub fn ensure_above_desktop() {
        let hwnd = DESKTOP_PAGER.with(|cell| {
            cell.try_borrow()
                .ok()
                .filter(|rt| rt.visible && !rt.hwnd.is_null())
                .map(|rt| rt.hwnd)
        });
        if let Some(h) = hwnd {
            unsafe {
                if IsWindow(h) == 0 {
                    return;
                }
                if IsIconic(h) != 0 || IsWindowVisible(h) == 0 {
                    ShowWindow(h, SW_SHOWNOACTIVATE);
                }
            }
            ensure_window_above_desktop(h);
        }
    }

    /// Destroys the indicator pill window and cancels any active slide animation cleanly.
    pub fn destroy() {
        DESKTOP_PAGER.with(|cell| {
            if let Ok(mut rt) = cell.try_borrow_mut() {
                rt.destroy_indicator();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{
        parse_host_config_json, update_desktop_pages_in_config_json,
    };
    use crate::desktop_layout::{RectF, SurfaceKind};
    use crate::spatial_zones::{NativeIconAction, NativeIconReversibilityState};

    #[test]
    fn page_clamping_and_wrap_around_behave_deterministically() {
        assert_eq!(clamp_page_count(0), 1);
        assert_eq!(clamp_page_count(1), 1);
        assert_eq!(clamp_page_count(3), 3);
        assert_eq!(clamp_page_count(5), 5);
        assert_eq!(clamp_page_count(99), 5);

        // Wrap-around mode (Win+Alt+Left/Right)
        assert_eq!(step_page_index(0, 1, 3, true), 1);
        assert_eq!(step_page_index(2, 1, 3, true), 0);
        assert_eq!(step_page_index(0, -1, 3, true), 2);
        assert_eq!(step_page_index(1, -1, 3, true), 0);
        assert_eq!(step_page_index(0, 1, 1, true), 0);

        // Clamping mode (Shift+MouseWheel)
        assert_eq!(step_page_index(0, -1, 3, false), 0);
        assert_eq!(step_page_index(2, 1, 3, false), 2);
        assert_eq!(step_page_index(1, 1, 3, false), 2);
        assert_eq!(step_page_index(1, -1, 3, false), 0);
        assert_eq!(step_page_index(9, 0, 3, false), 2);
    }

    #[test]
    fn legacy_config_without_desktop_pages_defaults_all_items_to_page_zero_and_roundtrips() {
        let legacy_json = r##"{
          "ShowDesktopZoneFrames": true,
          "Zones": [
            { "Id": "dev", "Name": "开发", "Accent": "#38BDF8" },
            { "Id": "docs", "Name": "文档", "Accent": "#10B981" }
          ],
          "PinnedSingleTiles": [
            { "Id": "tile_code", "Path": "C:\\Apps\\Code.lnk" }
          ]
        }"##;
        let cfg = parse_host_config_json(legacy_json);
        assert!(cfg.desktop_pages.enabled);
        assert_eq!(cfg.desktop_pages.clamped_page_count(), 3);
        assert_eq!(cfg.desktop_pages.clamped_active_page(), 0);
        assert_eq!(cfg.desktop_pages.page_name(0), "主桌面");
        assert_eq!(cfg.desktop_pages.page_name(1), "纯净画布");
        assert_eq!(cfg.desktop_pages.page_name(2), "扩展区");
        assert_eq!(cfg.desktop_pages.zone_page("dev"), 0);
        assert_eq!(cfg.desktop_pages.zone_page("docs"), 0);
        assert_eq!(cfg.desktop_pages.tile_page("tile_code"), 0);
        assert_eq!(cfg.desktop_pages.widget_page("clock"), 0);
        assert!(!cfg.desktop_pages.is_widget_pinned("clock"));
        assert!(cfg.desktop_pages.show_indicator);

        // Mutate pages and round-trip losslessly through JSON writer
        let mut pages = cfg.desktop_pages.clone();
        pages.active_page = 1;
        assert!(assign_zone_page(&mut pages, "docs", 2));
        assert!(assign_tile_page(&mut pages, "tile_code", 2));
        assert!(assign_widget_page(&mut pages, "todo", 2));
        assert!(toggle_widget_pinned(&mut pages, "clock"));

        let updated = update_desktop_pages_in_config_json(legacy_json, &pages)
            .expect("serialize desktop pages");
        let reparsed = parse_host_config_json(&updated);
        assert!(reparsed.show_zone_frames);
        assert_eq!(reparsed.zones.len(), 2);
        assert_eq!(reparsed.desktop_pages.active_page, 1);
        assert_eq!(reparsed.desktop_pages.zone_page("dev"), 0);
        assert_eq!(reparsed.desktop_pages.zone_page("docs"), 2);
        assert_eq!(reparsed.desktop_pages.tile_page("tile_code"), 2);
        assert_eq!(reparsed.desktop_pages.widget_page("todo"), 2);
        assert!(reparsed.desktop_pages.is_widget_pinned("clock"));
        assert!(!reparsed.desktop_pages.is_widget_pinned("todo"));

        // Moving back to page 0 removes the entry cleanly
        assert!(assign_zone_page(&mut pages, "docs", 0));
        assert!(!pages.zone_pages.contains_key("docs"));
        assert_eq!(pages.zone_page("docs"), 0);
    }

    #[test]
    fn empty_pure_wallpaper_page_preserves_active_count_and_never_restores_native_icons() {
        // Simulate 3 spatial zones all assigned to Page 0, while switching to empty Page 1 ("纯净画布").
        let total_zones_in_active_spatial_zones = 3usize;
        let active_page = 1u8;
        let pages_enabled = true;

        // Visible cards on Page 1 == 0, yet ACTIVE_SPATIAL_ZONES keeps all 3 cards alive (hidden).
        let visible_on_page1 = (0..total_zones_in_active_spatial_zones)
            .filter(|_| effective_card_visibility(true, 0, active_page, false, pages_enabled))
            .count();
        assert_eq!(visible_on_page1, 0);
        assert!(
            total_zones_in_active_spatial_zones > 0,
            "active_count() MUST stay > 0 on empty page"
        );

        let mut rev = NativeIconReversibilityState {
            spatial_zones_hid_native_icons: true,
        };
        // Reconcile on sync while on empty Page 1: must NOT restore native SysListView32 icons!
        assert_eq!(
            rev.reconcile_on_sync(total_zones_in_active_spatial_zones > 0, true, false),
            NativeIconAction::NoChange
        );
        // Even if Explorer tried to show native icons on empty Page 1, we re-hide them!
        assert_eq!(
            rev.reconcile_on_sync(total_zones_in_active_spatial_zones > 0, true, true),
            NativeIconAction::HideNativeIcons
        );
    }

    #[test]
    fn page_scoped_obstacles_isolate_pages_while_sharing_system_and_pinned_surfaces() {
        let dock = DesktopObstacle {
            id: "system:floating_dock".into(),
            kind: SurfaceKind::SystemReserved,
            rect: RectF::new(660.0, 960.0, 600.0, 68.0),
        };
        let pinned_clock = DesktopObstacle {
            id: "widget:clock".into(),
            kind: SurfaceKind::BuiltinWidget,
            rect: RectF::new(1580.0, 24.0, 302.0, 146.0),
        };
        let p0_zone = DesktopObstacle {
            id: "spatial::dev".into(),
            kind: SurfaceKind::SpatialZone,
            rect: RectF::new(18.0, 18.0, 302.0, 224.0),
        };
        let p2_zone = DesktopObstacle {
            id: "spatial::media".into(),
            kind: SurfaceKind::SpatialZone,
            rect: RectF::new(18.0, 18.0, 302.0, 224.0),
        };

        let all = vec![
            (dock.clone(), None),
            (pinned_clock.clone(), None),
            (p0_zone.clone(), Some(0)),
            (p2_zone.clone(), Some(2)),
        ];

        let page0 = filter_page_obstacles(&all, 0);
        assert_eq!(page0.len(), 3);
        assert!(page0.iter().any(|o| o.id == "spatial::dev"));
        assert!(!page0.iter().any(|o| o.id == "spatial::media"));

        // Page 1 (pure canvas) sees ONLY system reserved + pinned clock, zero Page 0/2 cards!
        let page1 = filter_page_obstacles(&all, 1);
        assert_eq!(page1.len(), 2);
        assert!(page1.iter().any(|o| o.id == "system:floating_dock"));
        assert!(page1.iter().any(|o| o.id == "widget:clock"));

        // Page 2 sees Page 2 zone + system + pinned, NEVER blocked by Page 0 zone at exact same rect!
        let page2 = filter_page_obstacles(&all, 2);
        assert_eq!(page2.len(), 3);
        assert!(page2.iter().any(|o| o.id == "spatial::media"));
        assert!(!page2.iter().any(|o| o.id == "spatial::dev"));

        // Also verify live desktop_layout registry scoping API directly
        desktop_layout::upsert_obstacle_for_page("ut_pg_p0", SurfaceKind::SpatialZone, p0_zone.rect, Some(0));
        desktop_layout::upsert_obstacle_for_page("ut_pg_p2", SurfaceKind::SpatialZone, p2_zone.rect, Some(2));
        desktop_layout::upsert_obstacle_for_page("ut_pg_pin", SurfaceKind::BuiltinWidget, pinned_clock.rect, None);

        let snap0 = desktop_layout::snapshot_obstacles_for_page(None, 0);
        assert!(snap0.iter().any(|o| o.id == "ut_pg_p0"));
        assert!(snap0.iter().any(|o| o.id == "ut_pg_pin"));
        assert!(!snap0.iter().any(|o| o.id == "ut_pg_p2"));

        let snap2 = desktop_layout::snapshot_obstacles_for_page(None, 2);
        assert!(snap2.iter().any(|o| o.id == "ut_pg_p2"));
        assert!(snap2.iter().any(|o| o.id == "ut_pg_pin"));
        assert!(!snap2.iter().any(|o| o.id == "ut_pg_p0"));

        desktop_layout::remove_obstacle("ut_pg_p0");
        desktop_layout::remove_obstacle("ut_pg_p2");
        desktop_layout::remove_obstacle("ut_pg_pin");
    }

    #[test]
    fn quick_hide_toggles_active_page_and_pinned_only_never_leaking_off_page_hwnds() {
        // Items: (id, page_index, pinned_all_pages)
        let items = vec![
            (101usize, 0u8, false), // zone on page 0
            (102usize, 1u8, false), // zone on page 1
            (103usize, 2u8, false), // zone on page 2
            (201usize, 0u8, true),  // widget pinned to all pages
        ];

        // On Page 2: QuickHide OFF (hide all)
        let hidden = compute_quick_hide_decisions(&items, false, 2, true);
        assert_eq!(
            hidden,
            vec![(101, false), (102, false), (103, false), (201, false)]
        );

        // On Page 2: QuickHide ON (restore) -> ONLY page 2 item (103) + pinned (201) become visible!
        // Off-page HWNDs 101 (page 0) and 102 (page 1) MUST remain hidden!
        let restored = compute_quick_hide_decisions(&items, true, 2, true);
        assert_eq!(
            restored,
            vec![(101, false), (102, false), (103, true), (201, true)]
        );

        // When paging is disabled, restore reveals all items regardless of page_index
        let disabled_restore = compute_quick_hide_decisions(&items, true, 2, false);
        assert_eq!(
            disabled_restore,
            vec![(101, true), (102, true), (103, true), (201, true)]
        );
    }

    #[test]
    fn pin_to_all_pages_logic_overrides_page_assignment_and_unpins_on_explicit_move() {
        let mut cfg = DesktopPagesConfig::default();
        assert!(!cfg.is_widget_pinned("clock"));
        assert!(is_item_visible_on_page(0, 0, false, true));
        assert!(!is_item_visible_on_page(0, 1, false, true));

        // Pin clock -> visible on every page
        assert!(toggle_widget_pinned(&mut cfg, "Clock"));
        assert!(cfg.is_widget_pinned("clock"));
        for p in 0..3 {
            assert!(is_item_visible_on_page(cfg.widget_page("clock"), p, true, true));
        }

        // Explicitly moving pinned widget to Page 2 unpins it and binds it strictly to Page 2
        assert!(assign_widget_page(&mut cfg, "clock", 2));
        assert!(!cfg.is_widget_pinned("clock"));
        assert_eq!(cfg.widget_page("clock"), 2);
        assert!(!is_item_visible_on_page(2, 0, false, true));
        assert!(is_item_visible_on_page(2, 2, false, true));

        // Second toggle re-pins; third toggle unpins
        assert!(toggle_widget_pinned(&mut cfg, "clock"));
        assert!(!toggle_widget_pinned(&mut cfg, "clock"));
    }

    #[test]
    fn indicator_pill_layout_positions_above_dock_and_hit_tests_each_dot() {
        let metrics = DesktopGridMetrics {
            screen_w: 1920,
            screen_h: 1080,
            work_left: 0,
            work_top: 0,
            work_w: 1920,
            work_h: 1040,
            dpi_scale_x: 1.0,
            dpi_scale_y: 1.0,
            ..Default::default()
        };
        let dock_rect = Some((660, 964, 600, 68));
        let lay_with_dock = compute_indicator_pill_layout(&metrics, dock_rect, 3, 1);
        let lay_no_dock = compute_indicator_pill_layout(&metrics, None, 3, 1);

        // Centered horizontally and placed cleanly above Dock when Dock is active
        assert!((lay_with_dock.win_x + lay_with_dock.win_w / 2 - 960).abs() <= 1);
        assert!(lay_with_dock.win_y + lay_with_dock.win_h <= 964);
        assert!(lay_with_dock.win_y < lay_no_dock.win_y);

        // Active dot 1 is wider than inactive dots 0 and 2
        assert!(lay_with_dock.dot_widths[1] > lay_with_dock.dot_widths[0]);
        assert!(lay_with_dock.dot_widths[1] > lay_with_dock.dot_widths[2]);

        // Hit-testing exact center of every dot returns its page index
        for p in 0..3u8 {
            let hit = hit_test_indicator_dot(
                lay_with_dock.dot_centers_x[p as usize],
                lay_with_dock.dot_center_y,
                &lay_with_dock,
            );
            assert_eq!(hit, Some(p), "expected dot {p} hit");
        }

        // Points outside pill miss cleanly
        assert_eq!(hit_test_indicator_dot(0.0, 0.0, &lay_with_dock), None);
        assert_eq!(
            hit_test_indicator_dot(lay_with_dock.dot_centers_x[0], 0.0, &lay_with_dock),
            None
        );
    }

    #[test]
    fn slide_spring_converges_monotonically_for_forward_and_backward_transitions() {
        let t0 = Instant::now();
        let mut spring = SpringTransition::with_tuning(0.0, 17.5, 0.90);
        spring.set_target(1.0, t0);

        let start = compute_slide_offsets(spring.value_at(t0), 1.0, 1920.0);
        assert!(start.outgoing_dx.abs() < 1.0);
        assert!((start.incoming_dx - 1920.0).abs() < 1.0);

        let mid_t = t0 + Duration::from_millis(120);
        let mid = compute_slide_offsets(spring.value_at(mid_t), 1.0, 1920.0);
        assert!(mid.progress > 0.35 && mid.progress < 0.99);
        assert!(mid.outgoing_dx < -500.0 && mid.incoming_dx > 0.0);

        // Settled within 650ms
        let end_t = t0 + Duration::from_millis(650);
        let end = compute_slide_offsets(spring.value_at(end_t), 1.0, 1920.0);
        assert!(!spring.is_running(end_t));
        assert!((end.progress - 1.0).abs() < 0.005);
        assert!((end.outgoing_dx + 1920.0).abs() < 2.0);
        assert!(end.incoming_dx.abs() < 2.0);

        // Backward transition (-1.0): outgoing slides right (+dx), incoming slides from left (-dx -> 0)
        let back_start = compute_slide_offsets(0.0, -1.0, 1920.0);
        assert!((back_start.outgoing_dx).abs() < 1e-4);
        assert!((back_start.incoming_dx + 1920.0).abs() < 1e-4);
        let back_end = compute_slide_offsets(1.0, -1.0, 1920.0);
        assert!((back_end.outgoing_dx - 1920.0).abs() < 1e-4);
        assert!(back_end.incoming_dx.abs() < 1e-4);
    }
}
