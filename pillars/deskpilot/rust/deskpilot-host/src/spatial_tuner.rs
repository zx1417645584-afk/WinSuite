//! Pure-Rust Optical Liquid Glass "Spatial Tuner" capsule (`Alt+E` Edit Mode).
//!
//! Appears centered near the top of the primary work area while safely clearing
//! `TopSystemBar`, `DynamicIsland`, and `desktop_layout` `SystemReserved` zones.
//! Uses `WS_EX_NOACTIVATE` + `WM_MOUSEACTIVATE => MA_NOACTIVATE` so `Esc` and
//! `Alt+E` global hotkeys keep working without focus stealing.

#![allow(dead_code)]

use std::cell::RefCell;
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use deskpilot_glass::{
    OverlayBitmapLayer, OverlayEllipse, OverlayLine, OverlayPrimitive, OverlayPrismaticRim,
    OverlayRichText, OverlayRoundedRect, OverlayTextAlign, PrismaticRimParams,
};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::DwmFlush;
use windows_sys::Win32::Graphics::Gdi::ValidateRect;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GWL_EXSTYLE, GetClientRect, GetCursorPos,
    GetForegroundWindow, GetWindowLongPtrW, GetWindowRect, HWND_TOPMOST, IsWindowVisible,
    KillTimer, MA_NOACTIVATE, PostMessageW, RegisterClassExW, SW_HIDE, SW_SHOWNOACTIVATE,
    SWP_NOACTIVATE, SWP_NOSIZE, SWP_SHOWWINDOW, SetTimer, SetWindowDisplayAffinity,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, WDA_EXCLUDEFROMCAPTURE, WDA_NONE,
    WM_CAPTURECHANGED, WM_ERASEBKGND, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE,
    WM_MOUSEMOVE, WM_PAINT, WM_TIMER, WNDCLASSEXW, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

use crate::config::{
    DesktopGridMetrics, HostConfig, SpatialVisualPatch, normalize_global_skin,
    probe_desktop_metrics, resolve_current_wallpaper_path, save_spatial_visual_settings,
};
use crate::desktop::to_wide_z;
use crate::desktop_layout::{
    SurfaceKind, is_canvas_dragging, set_canvas_drag_callback, snapshot_obstacles,
};
use crate::glass::{
    DESKTOP_TEXT_PRIMARY, DESKTOP_TEXT_SECONDARY, GlassSkin, LivePopupBackdrop, NativeGlassLib,
    PopupEntranceAnim, begin_smooth_interaction, capture_popup_backdrop, end_smooth_interaction,
    estimate_backdrop_luma_norm, push_desktop_glass_text, render_popup_glass_plate_with_live,
    resolve_concentric_inner_radius_px, resolve_unified_outer_radius_px,
};
use crate::ipc::{LiveSpatialUpdate, notify_console_host_refresh};

const BASE_CARD_W: f32 = 540.0;
const BASE_CARD_H: f32 = 148.0;
const COLLAPSED_CARD_W: f32 = 188.0;
const COLLAPSED_CARD_H: f32 = 38.0;
const DEFAULT_TOP_OFFSET: f32 = 80.0;
const LIVE_BACKDROP_PAD: i32 = 22;
const TIMER_TUNER_ENTRANCE: usize = 0x7601;
const TIMER_TUNER_BACKDROP: usize = 0x7602;
const BACKDROP_POLL_INTERVAL_MS: u32 = 350;
const BACKDROP_HOVER_COOLDOWN_MS: u128 = 180;
const PANEL_DRAG_THROTTLE_MS: u128 = 16;
const GHOST_PASSTHROUGH_OPACITY: f32 = 0.26;
const WM_MOUSELEAVE: u32 = 0x02A3;

pub const DEFAULT_ICON_SIZE: i32 = 34;
pub const DEFAULT_MAX_ANGLE: f64 = 10.0;
pub const DEFAULT_RIM_INTENSITY: f64 = 0.78;
pub const DEFAULT_CARD_OPACITY: f64 = 0.96;
pub const DEFAULT_MAGNETIC_GAP_PX: i32 = 10;

pub const MIN_ICON_SIZE: i32 = 22;
pub const MAX_ICON_SIZE: i32 = 52;
pub const MIN_MAX_ANGLE: f64 = 0.0;
pub const MAX_MAX_ANGLE: f64 = 22.0;
pub const MIN_RIM_INTENSITY: f64 = 0.0;
pub const MAX_RIM_INTENSITY: f64 = 1.0;
pub const MIN_CARD_OPACITY: f64 = 0.50;
pub const MAX_CARD_OPACITY: f64 = 1.0;
pub const MIN_MAGNETIC_GAP_PX: i32 = 4;
pub const MAX_MAGNETIC_GAP_PX: i32 = 24;

static PENDING_UPDATES: Mutex<Vec<LiveSpatialUpdate>> = Mutex::new(Vec::new());

fn push_pending_update(update: LiveSpatialUpdate) {
    if let Ok(mut queue) = PENDING_UPDATES.lock() {
        let new_disc = core::mem::discriminant(&update);
        if let Some(slot) = queue
            .iter_mut()
            .find(|existing| core::mem::discriminant(*existing) == new_disc)
        {
            *slot = update;
        } else {
            queue.push(update);
        }
    }
}

/// Drains coalesced live spatial updates emitted by the tuner for 60fps host application.
pub fn take_pending_updates() -> Vec<LiveSpatialUpdate> {
    match PENDING_UPDATES.lock() {
        Ok(mut queue) => core::mem::take(&mut *queue),
        Err(_) => Vec::new(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TunerSliderKind {
    IconSize,
    MaxAngle,
    RimIntensity,
    CardOpacity,
    MagneticGap,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TunerHitTarget {
    BtnCornerToggle,
    BtnHeadersToggle,
    BtnFlatToggle,
    BtnResetDefault,
    BtnCollapseToggle,
    BtnDone,
    Slider(TunerSliderKind),
}

#[derive(Debug, Clone, Copy)]
struct TunerHitRect {
    id: TunerHitTarget,
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
}

impl TunerHitRect {
    #[inline]
    fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.left && x <= self.right && y >= self.top && y <= self.bottom
    }
}

#[derive(Debug, Clone, Copy)]
struct TunerValues {
    icon_size: i32,
    max_angle: f64,
    rim_intensity: f64,
    card_opacity: f64,
    magnetic_gap_px: i32,
    show_card_headers: bool,
    card_corner_radius: i32,
}

impl Default for TunerValues {
    fn default() -> Self {
        Self {
            icon_size: DEFAULT_ICON_SIZE,
            max_angle: DEFAULT_MAX_ANGLE,
            rim_intensity: DEFAULT_RIM_INTENSITY,
            card_opacity: DEFAULT_CARD_OPACITY,
            magnetic_gap_px: DEFAULT_MAGNETIC_GAP_PX,
            show_card_headers: true,
            card_corner_radius: 18,
        }
    }
}

impl TunerValues {
    fn from_config(cfg: &HostConfig) -> Self {
        Self {
            icon_size: clamp_icon_size(cfg.bento_icon_size),
            max_angle: clamp_max_angle(cfg.spatial_fold_max_angle),
            rim_intensity: clamp_rim_intensity(cfg.prismatic_rim_intensity),
            card_opacity: clamp_card_opacity(cfg.bento_card_opacity),
            magnetic_gap_px: clamp_magnetic_gap(cfg.bento_magnetic_gap_px),
            show_card_headers: cfg.bento_show_card_headers,
            card_corner_radius: if cfg.bento_card_corner_radius < 0 {
                18
            } else {
                cfg.bento_card_corner_radius.clamp(0, 28)
            },
        }
    }

    fn to_patch(self) -> SpatialVisualPatch {
        SpatialVisualPatch {
            spatial_fold_max_angle: Some(self.max_angle),
            prismatic_rim_intensity: Some(self.rim_intensity),
            bento_icon_size: Some(self.icon_size),
            bento_card_corner_radius: Some(self.card_corner_radius),
            bento_card_opacity: Some(self.card_opacity),
            bento_magnetic_gap_px: Some(self.magnetic_gap_px),
            bento_show_card_headers: Some(self.show_card_headers),
            ..SpatialVisualPatch::default()
        }
    }
}

#[inline]
pub fn clamp_icon_size(v: i32) -> i32 {
    if v <= 0 {
        DEFAULT_ICON_SIZE
    } else {
        v.clamp(MIN_ICON_SIZE, MAX_ICON_SIZE)
    }
}

#[inline]
pub fn clamp_max_angle(v: f64) -> f64 {
    if v.is_finite() {
        v.clamp(MIN_MAX_ANGLE, MAX_MAX_ANGLE)
    } else {
        DEFAULT_MAX_ANGLE
    }
}

#[inline]
pub fn clamp_rim_intensity(v: f64) -> f64 {
    if v.is_finite() {
        v.clamp(MIN_RIM_INTENSITY, MAX_RIM_INTENSITY)
    } else {
        DEFAULT_RIM_INTENSITY
    }
}

#[inline]
pub fn clamp_card_opacity(v: f64) -> f64 {
    if v.is_finite() {
        if v <= 0.01 {
            DEFAULT_CARD_OPACITY
        } else {
            v.clamp(MIN_CARD_OPACITY, MAX_CARD_OPACITY)
        }
    } else {
        DEFAULT_CARD_OPACITY
    }
}

#[inline]
pub fn clamp_magnetic_gap(v: i32) -> i32 {
    if v <= 0 {
        DEFAULT_MAGNETIC_GAP_PX
    } else {
        v.clamp(MIN_MAGNETIC_GAP_PX, MAX_MAGNETIC_GAP_PX)
    }
}

#[inline]
pub fn compute_slider_ratio_from_x(x: f32, track_left: f32, track_right: f32) -> f32 {
    if !x.is_finite() {
        return 0.0;
    }
    let w = (track_right - track_left).max(1.0);
    ((x - track_left) / w).clamp(0.0, 1.0)
}

#[inline]
pub fn compute_slider_percent_from_x(x: f32, track_left: f32, track_right: f32) -> i32 {
    (compute_slider_ratio_from_x(x, track_left, track_right) * 100.0).round() as i32
}

#[inline]
pub fn ratio_to_icon_size(ratio: f32) -> i32 {
    let r = if ratio.is_finite() {
        ratio.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let span = (MAX_ICON_SIZE - MIN_ICON_SIZE) as f32;
    (MIN_ICON_SIZE as f32 + r * span)
        .round()
        .clamp(MIN_ICON_SIZE as f32, MAX_ICON_SIZE as f32) as i32
}

#[inline]
pub fn icon_size_to_ratio(v: i32) -> f32 {
    let c = v.clamp(MIN_ICON_SIZE, MAX_ICON_SIZE);
    (c - MIN_ICON_SIZE) as f32 / (MAX_ICON_SIZE - MIN_ICON_SIZE) as f32
}

#[inline]
pub fn ratio_to_max_angle(ratio: f32) -> f64 {
    let r = if ratio.is_finite() {
        ratio.clamp(0.0, 1.0) as f64
    } else {
        0.0
    };
    let raw = MIN_MAX_ANGLE + r * (MAX_MAX_ANGLE - MIN_MAX_ANGLE);
    ((raw * 2.0).round() * 0.5).clamp(MIN_MAX_ANGLE, MAX_MAX_ANGLE)
}

#[inline]
pub fn max_angle_to_ratio(v: f64) -> f32 {
    let c = clamp_max_angle(v);
    ((c - MIN_MAX_ANGLE) / (MAX_MAX_ANGLE - MIN_MAX_ANGLE)) as f32
}

#[inline]
pub fn ratio_to_rim_intensity(ratio: f32) -> f64 {
    let r = if ratio.is_finite() {
        ratio.clamp(0.0, 1.0) as f64
    } else {
        0.0
    };
    let raw = MIN_RIM_INTENSITY + r * (MAX_RIM_INTENSITY - MIN_RIM_INTENSITY);
    ((raw * 100.0).round() / 100.0).clamp(MIN_RIM_INTENSITY, MAX_RIM_INTENSITY)
}

#[inline]
pub fn rim_intensity_to_ratio(v: f64) -> f32 {
    let c = clamp_rim_intensity(v);
    ((c - MIN_RIM_INTENSITY) / (MAX_RIM_INTENSITY - MIN_RIM_INTENSITY)) as f32
}

#[inline]
pub fn ratio_to_card_opacity(ratio: f32) -> f64 {
    let r = if ratio.is_finite() {
        ratio.clamp(0.0, 1.0) as f64
    } else {
        0.5
    };
    let raw = MIN_CARD_OPACITY + r * (MAX_CARD_OPACITY - MIN_CARD_OPACITY);
    ((raw * 100.0).round() / 100.0).clamp(MIN_CARD_OPACITY, MAX_CARD_OPACITY)
}

#[inline]
pub fn card_opacity_to_ratio(v: f64) -> f32 {
    let c = clamp_card_opacity(v);
    ((c - MIN_CARD_OPACITY) / (MAX_CARD_OPACITY - MIN_CARD_OPACITY)) as f32
}

#[inline]
pub fn ratio_to_magnetic_gap(ratio: f32) -> i32 {
    let r = if ratio.is_finite() {
        ratio.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let span = (MAX_MAGNETIC_GAP_PX - MIN_MAGNETIC_GAP_PX) as f32;
    (MIN_MAGNETIC_GAP_PX as f32 + r * span)
        .round()
        .clamp(MIN_MAGNETIC_GAP_PX as f32, MAX_MAGNETIC_GAP_PX as f32) as i32
}

#[inline]
pub fn magnetic_gap_to_ratio(v: i32) -> f32 {
    let c = v.clamp(MIN_MAGNETIC_GAP_PX, MAX_MAGNETIC_GAP_PX);
    (c - MIN_MAGNETIC_GAP_PX) as f32 / (MAX_MAGNETIC_GAP_PX - MIN_MAGNETIC_GAP_PX) as f32
}

#[inline]
pub fn percent_to_icon_size(pct: i32) -> i32 {
    ratio_to_icon_size(pct.clamp(0, 100) as f32 / 100.0)
}

#[inline]
pub fn icon_size_to_percent(v: i32) -> i32 {
    (icon_size_to_ratio(v) * 100.0).round() as i32
}

#[inline]
pub fn percent_to_max_angle(pct: i32) -> f64 {
    ratio_to_max_angle(pct.clamp(0, 100) as f32 / 100.0)
}

#[inline]
pub fn max_angle_to_percent(v: f64) -> i32 {
    (max_angle_to_ratio(v) * 100.0).round() as i32
}

#[inline]
pub fn percent_to_rim_intensity(pct: i32) -> f64 {
    ratio_to_rim_intensity(pct.clamp(0, 100) as f32 / 100.0)
}

#[inline]
pub fn rim_intensity_to_percent(v: f64) -> i32 {
    (rim_intensity_to_ratio(v) * 100.0).round() as i32
}

#[inline]
pub fn percent_to_card_opacity(pct: i32) -> f64 {
    ratio_to_card_opacity(pct.clamp(0, 100) as f32 / 100.0)
}

#[inline]
pub fn card_opacity_to_percent(v: f64) -> i32 {
    (card_opacity_to_ratio(v) * 100.0).round() as i32
}

#[inline]
pub fn percent_to_magnetic_gap(pct: i32) -> i32 {
    ratio_to_magnetic_gap(pct.clamp(0, 100) as f32 / 100.0)
}

#[inline]
pub fn magnetic_gap_to_percent(v: i32) -> i32 {
    (magnetic_gap_to_ratio(v) * 100.0).round() as i32
}

/// Computes the top-centered tuner popup rect `(x, y, w, h)` safely below
/// `TopSystemBar`, `DynamicIsland`, and any top `desktop_layout::SystemReserved` obstacle.
pub fn compute_tuner_rect_with_obstacles(
    metrics: &DesktopGridMetrics,
    topbar_rect: Option<(i32, i32, i32, i32)>,
    island_rect: Option<(i32, i32, i32, i32)>,
    reserved_rects: &[(f32, f32, f32, f32)],
) -> (i32, i32, i32, i32) {
    let dx = if metrics.dpi_scale_x > 0.1 {
        metrics.dpi_scale_x
    } else {
        1.0
    };
    let dy = if metrics.dpi_scale_y > 0.1 {
        metrics.dpi_scale_y
    } else {
        1.0
    };
    let max_w = (metrics.work_w - 20).max(320);
    let max_h = (metrics.work_h - 20).max(120);
    let w = ((BASE_CARD_W * dx).round() as i32).min(max_w);
    let h = ((BASE_CARD_H * dy).round() as i32).min(max_h);

    let min_x = metrics.work_left + 10;
    let max_x = (metrics.work_left + metrics.work_w - w - 10).max(min_x);
    let x = (metrics.work_left + (metrics.work_w - w) / 2).clamp(min_x, max_x);

    let top_base = metrics.work_top.max(metrics.top_external_bar_bottom);
    let gap = (14.0 * dy).round() as i32;
    let top_zone_limit = top_base + (240.0 * dy).round() as i32;
    let mut y = top_base + (DEFAULT_TOP_OFFSET * dy).round() as i32;

    let mut avoid_rect = |rx: i32, ry: i32, rw: i32, rh: i32| {
        if rw <= 0 || rh <= 0 {
            return;
        }
        let horiz_overlap = x < rx + rw + 8 && x + w > rx - 8;
        if horiz_overlap && ry < top_zone_limit && (ry + rh) > (top_base - 16) {
            y = y.max(ry + rh + gap);
        }
    };

    if let Some((tx, ty, tw, th)) = topbar_rect {
        avoid_rect(tx, ty, tw, th);
    }
    if let Some((ix, iy, iw, ih)) = island_rect {
        avoid_rect(ix, iy, iw, ih);
    }
    for &(rx, ry, rw, rh) in reserved_rects {
        avoid_rect(
            rx.floor() as i32,
            ry.floor() as i32,
            rw.ceil() as i32,
            rh.ceil() as i32,
        );
    }

    let min_y = top_base + gap;
    let max_y = (metrics.work_top + metrics.work_h - h - 10).max(min_y);
    (x, y.clamp(min_y, max_y), w, h)
}

/// Computes the physical pixel `(w, h)` of the tuner window in expanded or collapsed capsule mode.
pub fn compute_tuner_size(metrics: &DesktopGridMetrics, collapsed: bool) -> (i32, i32) {
    let dx = if metrics.dpi_scale_x > 0.1 {
        metrics.dpi_scale_x
    } else {
        1.0
    };
    let dy = if metrics.dpi_scale_y > 0.1 {
        metrics.dpi_scale_y
    } else {
        1.0
    };
    if collapsed {
        let max_w = (metrics.work_w - 16).max(140);
        let max_h = (metrics.work_h - 16).max(32);
        let w = ((COLLAPSED_CARD_W * dx).round() as i32).min(max_w);
        let h = ((COLLAPSED_CARD_H * dy).round() as i32).min(max_h);
        (w, h)
    } else {
        let max_w = (metrics.work_w - 20).max(320);
        let max_h = (metrics.work_h - 20).max(120);
        let w = ((BASE_CARD_W * dx).round() as i32).min(max_w);
        let h = ((BASE_CARD_H * dy).round() as i32).min(max_h);
        (w, h)
    }
}

/// Clamps a tuner top-left position `(x, y)` inside the primary work area with a comfortable margin.
pub fn clamp_tuner_pos(
    metrics: &DesktopGridMetrics,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
) -> (i32, i32) {
    let margin = 8;
    let min_x = metrics.work_left + margin;
    let max_x = (metrics.work_left + metrics.work_w - w - margin).max(min_x);
    let min_y = metrics.work_top + margin;
    let max_y = (metrics.work_top + metrics.work_h - h - margin).max(min_y);
    (x.clamp(min_x, max_x), y.clamp(min_y, max_y))
}

/// Resolves the tuner window rect honoring `user_custom_pos` (never snapping back to top-center
/// once the user has dragged the panel) and `collapsed` capsule state.
pub fn resolve_tuner_rect(
    metrics: &DesktopGridMetrics,
    user_custom_pos: Option<(i32, i32)>,
    collapsed: bool,
    topbar_rect: Option<(i32, i32, i32, i32)>,
    island_rect: Option<(i32, i32, i32, i32)>,
    reserved_rects: &[(f32, f32, f32, f32)],
) -> (i32, i32, i32, i32) {
    let (w, h) = compute_tuner_size(metrics, collapsed);
    if let Some((ux, uy)) = user_custom_pos {
        let (cx, cy) = clamp_tuner_pos(metrics, ux, uy, w, h);
        return (cx, cy, w, h);
    }
    let (def_x, def_y, def_w, _def_h) =
        compute_tuner_rect_with_obstacles(metrics, topbar_rect, island_rect, reserved_rects);
    if collapsed {
        let centered_x = def_x + (def_w - w) / 2;
        let (cx, cy) = clamp_tuner_pos(metrics, centered_x, def_y, w, h);
        (cx, cy, w, h)
    } else {
        (def_x, def_y, w, h)
    }
}

/// Pure state transition rule for automatic translucent + `WS_EX_TRANSPARENT` ghost passthrough
/// while any external desktop component is being dragged/resized.
#[inline]
pub fn should_enable_ghost_passthrough(
    visible: bool,
    external_canvas_dragging: bool,
    self_slider_dragging: bool,
    self_panel_dragging: bool,
) -> bool {
    visible && external_canvas_dragging && !self_slider_dragging && !self_panel_dragging
}

fn resolve_tuner_rect_live(
    metrics: &DesktopGridMetrics,
    user_custom_pos: Option<(i32, i32)>,
    collapsed: bool,
) -> (i32, i32, i32, i32) {
    let topbar_rect = crate::topbar_capsule::TopCapsuleWindow::active_screen_rect();
    let island_rect = crate::island::DynamicIslandManager::active_screen_rect();
    let mut reserved: Vec<(f32, f32, f32, f32)> = snapshot_obstacles(None)
        .into_iter()
        .filter(|o| o.kind == SurfaceKind::SystemReserved)
        .map(|o| (o.rect.x, o.rect.y, o.rect.w, o.rect.h))
        .collect();
    if let Some(org_rc) = crate::organizer::active_screen_rect() {
        reserved.push((org_rc.x, org_rc.y, org_rc.w, org_rc.h));
    }
    resolve_tuner_rect(
        metrics,
        user_custom_pos,
        collapsed,
        topbar_rect,
        island_rect,
        &reserved,
    )
}

fn compute_tuner_rect(metrics: &DesktopGridMetrics) -> (i32, i32, i32, i32) {
    resolve_tuner_rect_live(metrics, None, false)
}

#[derive(Debug, Clone, Copy)]
struct SliderSlotLayout {
    kind: TunerSliderKind,
    cell_l: f32,
    cell_t: f32,
    cell_r: f32,
    cell_b: f32,
    track_l: f32,
    track_t: f32,
    track_r: f32,
    track_b: f32,
}

#[derive(Debug, Clone)]
struct TunerLayout {
    pad_x: f32,
    btn_corner: TunerHitRect,
    btn_headers: TunerHitRect,
    btn_flat: TunerHitRect,
    btn_reset: TunerHitRect,
    btn_collapse: TunerHitRect,
    btn_done: TunerHitRect,
    divider_y: f32,
    sliders: [SliderSlotLayout; 5],
}

#[derive(Debug, Clone, Copy)]
struct CollapsedTunerLayout {
    dot_cx: f32,
    dot_cy: f32,
    dot_r: f32,
    title_l: f32,
    title_r: f32,
    btn_expand: TunerHitRect,
    btn_done: TunerHitRect,
}

fn compute_collapsed_layout(w: f32, h: f32, dx: f32, dy: f32) -> CollapsedTunerLayout {
    let pad_x = 11.0 * dx;
    let btn_gap = 5.0 * dx;
    let btn_h = (24.0 * dy).min((h - 8.0).max(16.0));
    let btn_t = ((h - btn_h) * 0.5).max(3.0);
    let btn_b = btn_t + btn_h;

    let done_w = 42.0 * dx;
    let expand_w = 42.0 * dx;

    let done_r = w - pad_x;
    let done_l = done_r - done_w;
    let expand_r = done_l - btn_gap;
    let expand_l = expand_r - expand_w;

    let dot_r = 3.5 * dx.min(dy);
    let dot_cx = pad_x + dot_r + 1.5 * dx;
    let dot_cy = h * 0.5;
    let title_l = dot_cx + dot_r + 5.5 * dx;
    let title_r = (expand_l - 4.0 * dx).max(title_l + 24.0);

    CollapsedTunerLayout {
        dot_cx,
        dot_cy,
        dot_r,
        title_l,
        title_r,
        btn_expand: TunerHitRect {
            id: TunerHitTarget::BtnCollapseToggle,
            left: expand_l,
            top: btn_t,
            right: expand_r,
            bottom: btn_b,
        },
        btn_done: TunerHitRect {
            id: TunerHitTarget::BtnDone,
            left: done_l,
            top: btn_t,
            right: done_r,
            bottom: btn_b,
        },
    }
}

fn compute_tuner_layout(w: f32, h: f32, dx: f32, dy: f32) -> TunerLayout {
    let _ = h;
    let pad_x = 16.0 * dx;
    let inner_w = (w - pad_x * 2.0).max(160.0);

    let btn_t = 10.5 * dy;
    let btn_b = 32.5 * dy;
    let btn_gap = 5.0 * dx;

    let done_w = 70.0 * dx;
    let collapse_w = 40.0 * dx;
    let reset_w = 56.0 * dx;
    let flat_w = 54.0 * dx;
    let headers_w = 48.0 * dx;
    let corner_w = 42.0 * dx;

    let done_r = w - pad_x;
    let done_l = done_r - done_w;
    let collapse_r = done_l - btn_gap;
    let collapse_l = collapse_r - collapse_w;
    let reset_r = collapse_l - btn_gap;
    let reset_l = reset_r - reset_w;
    let flat_r = reset_l - btn_gap;
    let flat_l = flat_r - flat_w;
    let headers_r = flat_l - btn_gap;
    let headers_l = headers_r - headers_w;
    let corner_r = headers_l - btn_gap;
    let corner_l = corner_r - corner_w;

    let col_gap = 14.0 * dx;
    let col_w = ((inner_w - col_gap) * 0.5).max(80.0);
    let left_l = pad_x;
    let left_r = left_l + col_w;
    let right_l = left_r + col_gap;
    let right_r = pad_x + inner_w;

    let row_h = 28.0 * dy;
    let row_gap = 6.0 * dy;
    let row0_t = 42.0 * dy;
    let row1_t = row0_t + row_h + row_gap;
    let row2_t = row1_t + row_h + row_gap;

    let mk_slot = |kind: TunerSliderKind, l: f32, t: f32, r: f32| -> SliderSlotLayout {
        SliderSlotLayout {
            kind,
            cell_l: l,
            cell_t: t,
            cell_r: r,
            cell_b: t + row_h,
            track_l: l,
            track_t: t + 15.0 * dy,
            track_r: r,
            track_b: t + 27.0 * dy,
        }
    };

    TunerLayout {
        pad_x,
        btn_corner: TunerHitRect {
            id: TunerHitTarget::BtnCornerToggle,
            left: corner_l,
            top: btn_t,
            right: corner_r,
            bottom: btn_b,
        },
        btn_headers: TunerHitRect {
            id: TunerHitTarget::BtnHeadersToggle,
            left: headers_l,
            top: btn_t,
            right: headers_r,
            bottom: btn_b,
        },
        btn_flat: TunerHitRect {
            id: TunerHitTarget::BtnFlatToggle,
            left: flat_l,
            top: btn_t,
            right: flat_r,
            bottom: btn_b,
        },
        btn_reset: TunerHitRect {
            id: TunerHitTarget::BtnResetDefault,
            left: reset_l,
            top: btn_t,
            right: reset_r,
            bottom: btn_b,
        },
        btn_collapse: TunerHitRect {
            id: TunerHitTarget::BtnCollapseToggle,
            left: collapse_l,
            top: btn_t,
            right: collapse_r,
            bottom: btn_b,
        },
        btn_done: TunerHitRect {
            id: TunerHitTarget::BtnDone,
            left: done_l,
            top: btn_t,
            right: done_r,
            bottom: btn_b,
        },
        divider_y: 37.5 * dy,
        sliders: [
            mk_slot(TunerSliderKind::IconSize, left_l, row0_t, left_r),
            mk_slot(TunerSliderKind::MaxAngle, right_l, row0_t, right_r),
            mk_slot(TunerSliderKind::RimIntensity, left_l, row1_t, left_r),
            mk_slot(TunerSliderKind::CardOpacity, right_l, row1_t, right_r),
            mk_slot(TunerSliderKind::MagneticGap, left_l, row2_t, right_r),
        ],
    }
}

/// Skin-consistent translucent optical mist inside premultiplied BGRA so the tuner stays
/// airy and unified with the active global skin (Aurora/Crystal/Liquid/Frosted/Obsidian)
/// while preserving crisp typography over very bright wallpapers.
fn apply_tuner_readability_veil(
    plate_pbgra: &mut [u8],
    live: Option<&LivePopupBackdrop>,
    skin: GlassSkin,
) {
    let luma = if let Some(b) = live {
        b.luma as f32
    } else {
        let mut sum = 0.0f64;
        let mut cnt = 0u64;
        for px in plate_pbgra.chunks_exact(4).step_by(11) {
            if px[3] >= 200 {
                let y = 0.114 * px[0] as f64 + 0.587 * px[1] as f64 + 0.299 * px[2] as f64;
                sum += y;
                cnt += 1;
            }
        }
        if cnt > 0 { (sum / cnt as f64) as f32 } else { 0.0 }
    };

    let bright_t = ((luma - 140.0) / 115.0).clamp(0.0, 1.0);
    let (veil, mist_b, mist_g, mist_r) = match skin {
        GlassSkin::Obsidian => (0.16 + bright_t * 0.10, 40.0f32, 30.0f32, 22.0f32),
        GlassSkin::Frosted => (0.08 + bright_t * 0.16, 68.0f32, 52.0f32, 36.0f32),
        // Aurora / Crystal / Liquid / Hairline / Hud / Minimal: luminous cool cyan-blue optical mist
        _ => (0.06 + bright_t * 0.20, 82.0f32, 58.0f32, 28.0f32),
    };
    let veil = veil.clamp(0.0, 0.28);
    if veil <= 0.005 {
        return;
    }
    let inv = 1.0 - veil;
    for px in plate_pbgra.chunks_exact_mut(4) {
        let a = px[3];
        if a == 0 {
            continue;
        }
        let af = a as f32 / 255.0;
        let max_c = a as f32;
        px[0] = (px[0] as f32 * inv + mist_b * veil * af).min(max_c) as u8;
        px[1] = (px[1] as f32 * inv + mist_g * veil * af).min(max_c) as u8;
        px[2] = (px[2] as f32 * inv + mist_r * veil * af).min(max_c) as u8;
    }
}

#[allow(clippy::too_many_arguments)]
fn push_pill_slider(
    prims: &mut Vec<OverlayPrimitive<'_>>,
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
    ratio: f32,
    highlighted: bool,
    track_radius: f32,
) {
    let th = (bottom - top).max(10.0);
    let half_h = th * 0.5;
    let rad = track_radius.clamp(0.0, half_h);
    prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
        left,
        top,
        right,
        bottom,
        radius: rad,
        fill_argb: if highlighted { 0x38FF_FFFF } else { 0x2AFF_FFFF },
        border_argb: if highlighted { 0x5EFF_FFFF } else { 0x42FF_FFFF },
        border_width: 1.0,
    }));

    let p = ratio.clamp(0.0, 1.0);
    let fill_w = ((right - left) * p).max(th);
    let fill_r = (left + fill_w).min(right);
    if p > 0.005 {
        prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
            left,
            top,
            right: fill_r,
            bottom,
            radius: rad,
            fill_argb: if highlighted { 0xFAFF_FFFF } else { 0xEBFF_FFFF },
            border_argb: 0xFFFF_FFFF,
            border_width: 0.8,
        }));
        let hl_inset = rad.max(2.0) * 0.6;
        prims.push(OverlayPrimitive::Line(OverlayLine {
            x1: left + hl_inset,
            y1: top + 1.4,
            x2: (fill_r - hl_inset).max(left + hl_inset),
            y2: top + 1.4,
            color_argb: 0xFFFF_FFFF,
            stroke_width: 0.9,
        }));
    }

    let knob_cx = if p <= 0.005 {
        left + half_h
    } else {
        (fill_r - half_h).clamp(left + half_h, right - half_h)
    };
    let knob_cy = (top + bottom) * 0.5;
    let knob_r = (half_h - 1.8).max(3.8);
    prims.push(OverlayPrimitive::Ellipse(OverlayEllipse {
        cx: knob_cx,
        cy: knob_cy,
        rx: knob_r,
        ry: knob_r,
        fill_argb: 0xFFFF_FFFF,
        border_argb: 0x480F_172A,
        border_width: 1.0,
    }));
}

fn capture_tuner_live_backdrop(
    hwnd: HWND,
    sx: i32,
    sy: i32,
    w: i32,
    h: i32,
) -> Option<LivePopupBackdrop> {
    if w <= 0 || h <= 0 {
        return None;
    }
    let mut excluded = false;
    unsafe {
        if !hwnd.is_null() && IsWindowVisible(hwnd) != 0 {
            if SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) != 0 {
                excluded = true;
                let _ = DwmFlush();
            }
        }
    }
    let captured = capture_popup_backdrop(
        sx - LIVE_BACKDROP_PAD,
        sy - LIVE_BACKDROP_PAD,
        (w + LIVE_BACKDROP_PAD * 2).max(1) as u32,
        (h + LIVE_BACKDROP_PAD * 2).max(1) as u32,
    );
    if excluded {
        unsafe {
            let _ = SetWindowDisplayAffinity(hwnd, WDA_NONE);
        }
    }
    captured
}

fn query_foreground_sig(self_hwnd: HWND) -> (usize, i32, i32, i32, i32) {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_null() || fg == self_hwnd {
            return (0, 0, 0, 0, 0);
        }
        let mut rc: RECT = core::mem::zeroed();
        if GetWindowRect(fg, &mut rc) != 0 {
            (fg as usize, rc.left, rc.top, rc.right, rc.bottom)
        } else {
            (fg as usize, 0, 0, 0, 0)
        }
    }
}

#[inline]
fn sig_overlaps_rect(sig: (usize, i32, i32, i32, i32), l: i32, t: i32, r: i32, b: i32) -> bool {
    let (hwnd_raw, sl, st, sr, sb) = sig;
    hwnd_raw != 0 && sr > sl && sb > st && sl < r && sr > l && st < b && sb > t
}

struct SpatialTunerInner {
    hwnd: HWND,
    dcomp_host: *mut c_void,
    glass: Arc<NativeGlassLib>,
    skin_name: String,
    metrics: DesktopGridMetrics,
    host_hwnd: usize,
    live_notify_msg: u32,
    exit_edit_msg: u32,
    visible: bool,

    values: TunerValues,
    hovered: Option<TunerHitTarget>,
    dragging: Option<TunerSliderKind>,
    tracks: [(TunerSliderKind, f32, f32); 5],
    hit_rects: Vec<TunerHitRect>,

    collapsed: bool,
    user_custom_pos: Option<(i32, i32)>,
    panel_dragging: bool,
    panel_drag_start_cursor: (i32, i32),
    panel_drag_start_win: (i32, i32),
    last_panel_drag_at: Option<Instant>,
    ghost_passthrough: bool,
    canvas_drag_active: bool,

    live_backdrop: Option<LivePopupBackdrop>,
    backdrop_buf: Vec<u8>,
    backdrop_gen: u64,
    backdrop_key: (i32, i32, i32, i32, i32, u64),
    last_fg_sig: (usize, i32, i32, i32, i32),
    last_backdrop_refresh: Instant,
    mouse_tracking: bool,

    shown_at: Instant,
    entrance: PopupEntranceAnim,
    entrance_timer_active: bool,
    backdrop_timer_active: bool,
    smooth_boost_active: bool,
}

impl SpatialTunerInner {
    fn entrance_pivot(&self) -> (f32, f32) {
        let mut rc: RECT = unsafe { core::mem::zeroed() };
        if !self.hwnd.is_null() && unsafe { GetClientRect(self.hwnd, &mut rc) } != 0 {
            let w = (rc.right - rc.left).max(1) as f32;
            (w * 0.5, 0.0)
        } else {
            (BASE_CARD_W * 0.5, 0.0)
        }
    }

    fn set_smooth_boost(&mut self, active: bool) {
        if self.smooth_boost_active == active {
            return;
        }
        self.smooth_boost_active = active;
        if active {
            begin_smooth_interaction();
        } else {
            end_smooth_interaction();
        }
    }

    fn start_entrance_anim(&mut self) {
        if self.hwnd.is_null() || self.dcomp_host.is_null() {
            return;
        }
        let (px, py) = self.entrance_pivot();
        self.entrance = PopupEntranceAnim::new(0.955, -8.0, 140);
        self.entrance.begin(0);
        self.entrance.apply_start_raw(self.dcomp_host, px, py);
        self.set_smooth_boost(true);
        unsafe {
            SetTimer(self.hwnd, TIMER_TUNER_ENTRANCE, 8, None);
        }
        self.entrance_timer_active = true;
    }

    fn stop_entrance_anim(&mut self) {
        if self.entrance_timer_active && !self.hwnd.is_null() {
            unsafe {
                KillTimer(self.hwnd, TIMER_TUNER_ENTRANCE);
            }
        }
        self.entrance_timer_active = false;
        self.entrance.cancel_raw(self.dcomp_host);
        if self.ghost_passthrough {
            let (px, py) = self.entrance_pivot();
            let _ = self.glass.dcomp_set_visual_entrance(
                self.dcomp_host,
                1.0,
                0.0,
                GHOST_PASSTHROUGH_OPACITY,
                px,
                py,
            );
        }
        if self.dragging.is_none() && !self.panel_dragging {
            self.set_smooth_boost(false);
        }
    }

    fn set_ex_transparent(&self, enabled: bool) {
        if self.hwnd.is_null() {
            return;
        }
        unsafe {
            let ex = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE);
            let desired = if enabled {
                ex | (WS_EX_TRANSPARENT as isize)
            } else {
                ex & !(WS_EX_TRANSPARENT as isize)
            };
            if desired != ex {
                let _ = SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, desired);
            }
        }
    }

    fn apply_ghost_passthrough_state(&mut self, external_active: bool) {
        self.canvas_drag_active = external_active;
        let next_ghost = should_enable_ghost_passthrough(
            self.visible,
            external_active,
            self.dragging.is_some(),
            self.panel_dragging,
        );
        if next_ghost == self.ghost_passthrough {
            if !next_ghost {
                self.set_ex_transparent(false);
            }
            return;
        }
        self.ghost_passthrough = next_ghost;
        self.set_ex_transparent(next_ghost);
        if self.dcomp_host.is_null() {
            return;
        }
        if next_ghost {
            if self.entrance_timer_active && !self.hwnd.is_null() {
                unsafe {
                    KillTimer(self.hwnd, TIMER_TUNER_ENTRANCE);
                }
                self.entrance_timer_active = false;
            }
            self.hovered = None;
            let (px, py) = self.entrance_pivot();
            let _ = self.glass.dcomp_set_visual_entrance(
                self.dcomp_host,
                1.0,
                0.0,
                GHOST_PASSTHROUGH_OPACITY,
                px,
                py,
            );
        } else {
            self.glass.dcomp_reset_visual_entrance(self.dcomp_host);
            if self.visible {
                self.render_and_present();
            }
        }
    }

    fn toggle_collapsed(&mut self) {
        self.collapsed = !self.collapsed;
        self.hovered = None;
        self.dragging = None;
        let (nx, ny, nw, nh) =
            resolve_tuner_rect_live(&self.metrics, self.user_custom_pos, self.collapsed);
        if self.user_custom_pos.is_some() {
            self.user_custom_pos = Some((nx, ny));
        }
        if !self.hwnd.is_null() {
            unsafe {
                SetWindowPos(
                    self.hwnd,
                    HWND_TOPMOST,
                    nx,
                    ny,
                    nw,
                    nh,
                    SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
            }
            self.backdrop_key = (0, 0, 0, 0, -1, 0);
            self.refresh_live_backdrop(nx, ny, nw, nh);
            self.last_fg_sig = query_foreground_sig(self.hwnd);
            self.render_and_present();
        }
    }

    fn start_backdrop_timer(&mut self) {
        if !self.backdrop_timer_active && !self.hwnd.is_null() {
            unsafe {
                SetTimer(
                    self.hwnd,
                    TIMER_TUNER_BACKDROP,
                    BACKDROP_POLL_INTERVAL_MS,
                    None,
                );
            }
            self.backdrop_timer_active = true;
        }
    }

    fn stop_backdrop_timer(&mut self) {
        if self.backdrop_timer_active && !self.hwnd.is_null() {
            unsafe {
                KillTimer(self.hwnd, TIMER_TUNER_BACKDROP);
            }
        }
        self.backdrop_timer_active = false;
    }

    fn current_window_rect(&self) -> Option<(i32, i32, i32, i32)> {
        if self.hwnd.is_null() {
            return None;
        }
        let mut rc: RECT = unsafe { core::mem::zeroed() };
        if unsafe { GetWindowRect(self.hwnd, &mut rc) } != 0 {
            let w = rc.right - rc.left;
            let h = rc.bottom - rc.top;
            if w > 0 && h > 0 {
                return Some((rc.left, rc.top, w, h));
            }
        }
        None
    }

    fn refresh_live_backdrop(&mut self, sx: i32, sy: i32, w: i32, h: i32) {
        let captured = capture_tuner_live_backdrop(self.hwnd, sx, sy, w, h);
        if captured.is_some() || self.live_backdrop.is_none() {
            self.live_backdrop = captured;
        }
        self.backdrop_gen = self.backdrop_gen.wrapping_add(1).max(1);
        self.backdrop_key = (0, 0, 0, 0, -1, 0);
        self.last_backdrop_refresh = Instant::now();
    }

    fn notify_host_live(&self) {
        if self.host_hwnd != 0 && self.live_notify_msg != 0 {
            unsafe {
                let _ = PostMessageW(self.host_hwnd as HWND, self.live_notify_msg, 0, 0);
            }
        }
    }

    fn post_exit_edit(&self) {
        if self.host_hwnd != 0 && self.exit_edit_msg != 0 {
            unsafe {
                let _ = PostMessageW(self.host_hwnd as HWND, self.exit_edit_msg, 0, 0);
            }
        }
    }

    fn persist_patch(&self, patch: &SpatialVisualPatch) {
        let _ = save_spatial_visual_settings(patch);
        notify_console_host_refresh("zones");
        notify_console_host_refresh("beauty");
    }

    fn track_for(&self, kind: TunerSliderKind) -> (f32, f32) {
        self.tracks
            .iter()
            .find(|(k, _, _)| *k == kind)
            .map_or((0.0, 1.0), |(_, l, r)| (*l, *r))
    }

    fn apply_slider_x(&mut self, kind: TunerSliderKind, lx: f32) -> bool {
        let (tl, tr) = self.track_for(kind);
        let ratio = compute_slider_ratio_from_x(lx, tl, tr);
        let mut changed = false;
        match kind {
            TunerSliderKind::IconSize => {
                let next = ratio_to_icon_size(ratio);
                if self.values.icon_size != next {
                    self.values.icon_size = next;
                    push_pending_update(LiveSpatialUpdate::IconSize(next));
                    changed = true;
                }
            }
            TunerSliderKind::MaxAngle => {
                let next = ratio_to_max_angle(ratio);
                if (self.values.max_angle - next).abs() > 1e-4 {
                    self.values.max_angle = next;
                    push_pending_update(LiveSpatialUpdate::MaxAngle(next));
                    changed = true;
                }
            }
            TunerSliderKind::RimIntensity => {
                let next = ratio_to_rim_intensity(ratio);
                if (self.values.rim_intensity - next).abs() > 1e-4 {
                    self.values.rim_intensity = next;
                    push_pending_update(LiveSpatialUpdate::RimIntensity(next));
                    changed = true;
                }
            }
            TunerSliderKind::CardOpacity => {
                let next = ratio_to_card_opacity(ratio);
                if (self.values.card_opacity - next).abs() > 1e-4 {
                    self.values.card_opacity = next;
                    push_pending_update(LiveSpatialUpdate::CardOpacity(next));
                    changed = true;
                }
            }
            TunerSliderKind::MagneticGap => {
                let next = ratio_to_magnetic_gap(ratio);
                if self.values.magnetic_gap_px != next {
                    self.values.magnetic_gap_px = next;
                    push_pending_update(LiveSpatialUpdate::MagneticGapPx(next));
                    changed = true;
                }
            }
        }
        if changed {
            self.notify_host_live();
            self.render_and_present();
        }
        changed
    }

    fn toggle_corner_style(&mut self) {
        let next = if self.values.card_corner_radius == 0 {
            18
        } else {
            0
        };
        self.values.card_corner_radius = next;
        push_pending_update(LiveSpatialUpdate::CornerRadius(next));
        self.notify_host_live();
        self.persist_patch(&SpatialVisualPatch {
            bento_card_corner_radius: Some(next),
            ..SpatialVisualPatch::default()
        });
        self.render_and_present();
    }

    fn toggle_card_headers(&mut self) {
        let next = !self.values.show_card_headers;
        self.values.show_card_headers = next;
        push_pending_update(LiveSpatialUpdate::ShowCardHeaders(next));
        self.notify_host_live();
        self.persist_patch(&SpatialVisualPatch {
            bento_show_card_headers: Some(next),
            ..SpatialVisualPatch::default()
        });
        self.render_and_present();
    }

    fn toggle_flat_angle(&mut self) {
        let next = if self.values.max_angle > 0.05 {
            0.0
        } else {
            DEFAULT_MAX_ANGLE
        };
        if (self.values.max_angle - next).abs() > 1e-4 {
            self.values.max_angle = next;
            push_pending_update(LiveSpatialUpdate::MaxAngle(next));
            self.notify_host_live();
            self.persist_patch(&SpatialVisualPatch {
                spatial_fold_max_angle: Some(next),
                ..SpatialVisualPatch::default()
            });
            self.render_and_present();
        }
    }

    fn reset_defaults(&mut self) {
        let defs = TunerValues::default();
        self.values = defs;
        push_pending_update(LiveSpatialUpdate::IconSize(defs.icon_size));
        push_pending_update(LiveSpatialUpdate::MaxAngle(defs.max_angle));
        push_pending_update(LiveSpatialUpdate::RimIntensity(defs.rim_intensity));
        push_pending_update(LiveSpatialUpdate::CardOpacity(defs.card_opacity));
        push_pending_update(LiveSpatialUpdate::MagneticGapPx(defs.magnetic_gap_px));
        push_pending_update(LiveSpatialUpdate::ShowCardHeaders(defs.show_card_headers));
        push_pending_update(LiveSpatialUpdate::CornerRadius(defs.card_corner_radius));
        self.notify_host_live();
        self.persist_patch(&defs.to_patch());
        self.render_and_present();
    }

    fn hit_test(&self, x: f32, y: f32) -> Option<TunerHitTarget> {
        self.hit_rects
            .iter()
            .rev()
            .find(|r| r.contains(x, y))
            .map(|r| r.id)
    }

    fn render_and_present(&mut self) {
        if self.hwnd.is_null() || self.dcomp_host.is_null() {
            return;
        }
        let mut rc: RECT = unsafe { core::mem::zeroed() };
        let (w, h) = if unsafe { GetClientRect(self.hwnd, &mut rc) } != 0 {
            ((rc.right - rc.left).max(1), (rc.bottom - rc.top).max(1))
        } else {
            return;
        };
        let mut wrc: RECT = unsafe { core::mem::zeroed() };
        let (sx, sy) = if unsafe { GetWindowRect(self.hwnd, &mut wrc) } != 0 {
            (wrc.left, wrc.top)
        } else {
            (0, 0)
        };

        if self.live_backdrop.is_none() && !self.glass.has_wallpaper_frame() {
            if let Some(wp) = resolve_current_wallpaper_path() {
                let _ = self.glass.load_static_wallpaper(
                    &wp,
                    self.metrics.screen_w,
                    self.metrics.screen_h,
                );
            }
        }

        let skin = GlassSkin::from_name(&self.skin_name);
        let skin_code = skin as i32;
        let dx = if self.metrics.dpi_scale_x > 0.1 {
            self.metrics.dpi_scale_x
        } else {
            1.0
        };
        let dy = if self.metrics.dpi_scale_y > 0.1 {
            self.metrics.dpi_scale_y
        } else {
            1.0
        };
        let dpi = dx.min(dy);
        let fw = w as f32;
        let fh = h as f32;
        let radius = if self.collapsed {
            (fh * 0.5).min(19.0 * dpi)
        } else {
            resolve_unified_outer_radius_px(self.values.card_corner_radius, dpi, fw, fh)
        };
        let style_key = skin_code * 128
            + (self.values.card_corner_radius.clamp(0, 28) * 2)
            + i32::from(self.collapsed);

        let key = (sx, sy, w, h, style_key, self.backdrop_gen);
        let needed = (w as usize) * (h as usize) * 4;
        if self.backdrop_buf.len() != needed {
            self.backdrop_buf.resize(needed, 0);
            self.backdrop_key = (0, 0, 0, 0, -1, 0);
        }
        if self.backdrop_key != key {
            if let Some(mut plate) = render_popup_glass_plate_with_live(
                skin,
                sx,
                sy,
                w as u32,
                h as u32,
                radius,
                0,
                self.live_backdrop.as_ref(),
            ) {
                apply_tuner_readability_veil(&mut plate, self.live_backdrop.as_ref(), skin);
                self.backdrop_buf = plate;
                self.backdrop_key = key;
            }
        }

        let bg_luma = self
            .live_backdrop
            .as_ref()
            .map(|b| (b.luma as f32 / 255.0).clamp(0.0, 1.0))
            .unwrap_or_else(|| estimate_backdrop_luma_norm(&self.backdrop_buf, w, h));
        let rim_strength = (self.values.rim_intensity as f32).max(0.55).min(1.0);

        let mut prims: Vec<OverlayPrimitive<'_>> = Vec::with_capacity(if self.collapsed { 16 } else { 54 });
        prims.push(OverlayPrimitive::Bitmap(OverlayBitmapLayer {
            pbgra: &self.backdrop_buf,
            src_w: w as u32,
            src_h: h as u32,
            src_rect: None,
            dst_left: 0.0,
            dst_top: 0.0,
            dst_right: fw,
            dst_bottom: fh,
            opacity: 1.0,
        }));

        // Unified Aurora/Ice-Crystal prismatic rim sheen
        prims.push(OverlayPrimitive::PrismaticRim(OverlayPrismaticRim {
            x: 0.75,
            y: 0.75,
            w: (fw - 1.5).max(1.0),
            h: (fh - 1.5).max(1.0),
            radius: resolve_concentric_inner_radius_px(
                radius,
                0.75,
                (fw - 1.5).max(1.0),
                (fh - 1.5).max(1.0),
            ),
            stroke_width: 1.35 * dpi,
            halo_width: 2.2 * dpi,
            bg_luma,
            rim: PrismaticRimParams {
                intensity: rim_strength,
                hover_boost: if self.hovered.is_some() || self.panel_dragging {
                    0.18
                } else {
                    0.0
                },
                yaw_deg: 0.0,
                pitch_deg: 0.0,
                norm_x: 0.0,
                norm_y: 0.0,
                vector_rim_mode: true,
            },
        }));

        // 1px bright ice-crystal outer frame
        prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
            left: 0.5,
            top: 0.5,
            right: fw - 0.5,
            bottom: fh - 0.5,
            radius: resolve_concentric_inner_radius_px(
                radius,
                0.5,
                (fw - 1.0).max(1.0),
                (fh - 1.0).max(1.0),
            ),
            fill_argb: 0,
            border_argb: 0x74E0_F2FE,
            border_width: 1.0,
        }));

        self.hit_rects.clear();

        if self.collapsed {
            let cl = compute_collapsed_layout(fw, fh, dx, dy);
            // Status indicator dot
            prims.push(OverlayPrimitive::Ellipse(OverlayEllipse {
                cx: cl.dot_cx,
                cy: cl.dot_cy,
                rx: cl.dot_r,
                ry: cl.dot_r,
                fill_argb: 0xFF38_BDF8,
                border_argb: 0xCCFF_FFFF,
                border_width: 0.8,
            }));
            push_desktop_glass_text(
                &mut prims,
                OverlayRichText {
                    text: "空间微调".to_string(),
                    left: cl.title_l,
                    top: 2.0,
                    right: cl.title_r,
                    bottom: fh - 2.0,
                    font_size: 11.5 * dy,
                    bold: true,
                    color_argb: DESKTOP_TEXT_PRIMARY,
                    align: OverlayTextAlign::Leading,
                    valign_top: false,
                    wrap: false,
                    ellipsis: true,
                },
                dpi,
            );

            let capsule_btns = [
                (cl.btn_expand, "展开", false),
                (cl.btn_done, "完成", true),
            ];
            for (rect, label, is_primary) in capsule_btns {
                self.hit_rects.push(rect);
                let hovered = self.hovered == Some(rect.id);
                let (fill_argb, border_argb) = if is_primary {
                    if hovered {
                        (0x7438_BDF8, 0xD493_C5FD)
                    } else {
                        (0x5238_BDF8, 0xA87D_D3FC)
                    }
                } else if hovered {
                    (0x48FF_FFFF, 0x80FF_FFFF)
                } else {
                    (0x2AFF_FFFF, 0x4EFF_FFFF)
                };
                let btn_h = (rect.bottom - rect.top).max(12.0);
                prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                    left: rect.left,
                    top: rect.top,
                    right: rect.right,
                    bottom: rect.bottom,
                    radius: btn_h * 0.5,
                    fill_argb,
                    border_argb,
                    border_width: 1.0,
                }));
                push_desktop_glass_text(
                    &mut prims,
                    OverlayRichText {
                        text: label.to_string(),
                        left: rect.left + 1.0,
                        top: rect.top,
                        right: rect.right - 1.0,
                        bottom: rect.bottom,
                        font_size: 10.2 * dy,
                        bold: true,
                        color_argb: DESKTOP_TEXT_PRIMARY,
                        align: OverlayTextAlign::Center,
                        valign_top: false,
                        wrap: false,
                        ellipsis: false,
                    },
                    dpi,
                );
            }

            let _ = self
                .glass
                .dcomp_present_primitives(self.dcomp_host, w, h, radius, &prims);
            return;
        }

        let layout = compute_tuner_layout(fw, fh, dx, dy);

        // Top header title
        push_desktop_glass_text(
            &mut prims,
            OverlayRichText {
                text: "空间微调 · Alt+E".to_string(),
                left: layout.pad_x + 2.0,
                top: 9.0 * dy,
                right: (layout.btn_corner.left - 6.0 * dx).max(layout.pad_x + 40.0),
                bottom: 34.0 * dy,
                font_size: 12.2 * dy,
                bold: true,
                color_argb: DESKTOP_TEXT_PRIMARY,
                align: OverlayTextAlign::Leading,
                valign_top: false,
                wrap: false,
                ellipsis: true,
            },
            dpi,
        );

        // Top header buttons
        let is_flat = self.values.max_angle <= 0.05;
        let is_sharp = self.values.card_corner_radius == 0;
        let btns = [
            (
                layout.btn_corner,
                if is_sharp { "直角" } else { "圆角" },
                is_sharp,
                false,
            ),
            (layout.btn_headers, "标题栏", self.values.show_card_headers, false),
            (layout.btn_flat, "0° 平面", is_flat, false),
            (layout.btn_reset, "重置默认", false, false),
            (layout.btn_collapse, "收起", false, false),
            (layout.btn_done, "完成 (Esc)", false, true),
        ];
        for (rect, label, is_active, is_primary) in btns {
            self.hit_rects.push(rect);
            let hovered = self.hovered == Some(rect.id);
            let (fill_argb, border_argb) = if is_primary {
                if hovered {
                    (0x7038_BDF8, 0xCC93_C5FD)
                } else {
                    (0x4E38_BDF8, 0x997D_D3FC)
                }
            } else if is_active {
                if hovered {
                    (0x6038_BDF8, 0xAA93_C5FD)
                } else {
                    (0x4838_BDF8, 0x887D_D3FC)
                }
            } else if hovered {
                (0x44FF_FFFF, 0x70FF_FFFF)
            } else {
                (0x28FF_FFFF, 0x42FF_FFFF)
            };
            let btn_w = (rect.right - rect.left).max(12.0);
            let btn_h = (rect.bottom - rect.top).max(12.0);
            let btn_rad = resolve_concentric_inner_radius_px(radius, rect.top, btn_w, btn_h);
            prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left: rect.left,
                top: rect.top,
                right: rect.right,
                bottom: rect.bottom,
                radius: btn_rad,
                fill_argb,
                border_argb,
                border_width: 1.0,
            }));
            push_desktop_glass_text(
                &mut prims,
                OverlayRichText {
                    text: label.to_string(),
                    left: rect.left + 2.0,
                    top: rect.top,
                    right: rect.right - 2.0,
                    bottom: rect.bottom,
                    font_size: 10.5 * dy,
                    bold: true,
                    color_argb: DESKTOP_TEXT_PRIMARY,
                    align: OverlayTextAlign::Center,
                    valign_top: false,
                    wrap: false,
                    ellipsis: false,
                },
                dpi,
            );
        }

        // Subtle divider below header
        prims.push(OverlayPrimitive::Line(OverlayLine {
            x1: layout.pad_x,
            y1: layout.divider_y,
            x2: fw - layout.pad_x,
            y2: layout.divider_y,
            color_argb: 0x26FF_FFFF,
            stroke_width: 1.0,
        }));

        // 5 interactive pill sliders
        for (idx, slot) in layout.sliders.iter().enumerate() {
            self.tracks[idx] = (slot.kind, slot.track_l, slot.track_r);
            self.hit_rects.push(TunerHitRect {
                id: TunerHitTarget::Slider(slot.kind),
                left: slot.track_l - 6.0,
                top: slot.cell_t,
                right: slot.track_r + 6.0,
                bottom: slot.track_b + 3.0,
            });

            let (label, val_text, ratio) = match slot.kind {
                TunerSliderKind::IconSize => (
                    "图标大小",
                    format!("{}px", self.values.icon_size),
                    icon_size_to_ratio(self.values.icon_size),
                ),
                TunerSliderKind::MaxAngle => {
                    let clean_deg = if self.values.max_angle.abs() < 0.05 {
                        0.0
                    } else {
                        self.values.max_angle
                    };
                    (
                        "3D 镜面倾角",
                        format!("{:.0}°", clean_deg),
                        max_angle_to_ratio(self.values.max_angle),
                    )
                }
                TunerSliderKind::RimIntensity => (
                    "棱镜光感",
                    format!("{}%", (self.values.rim_intensity * 100.0).round() as i32),
                    rim_intensity_to_ratio(self.values.rim_intensity),
                ),
                TunerSliderKind::CardOpacity => (
                    "卡片通透",
                    format!("{}%", (self.values.card_opacity * 100.0).round() as i32),
                    card_opacity_to_ratio(self.values.card_opacity),
                ),
                TunerSliderKind::MagneticGap => (
                    "磁吸缝隙",
                    format!("{}px", self.values.magnetic_gap_px),
                    magnetic_gap_to_ratio(self.values.magnetic_gap_px),
                ),
            };

            let is_active = self.dragging == Some(slot.kind)
                || self.hovered == Some(TunerHitTarget::Slider(slot.kind));

            push_desktop_glass_text(
                &mut prims,
                OverlayRichText {
                    text: label.to_string(),
                    left: slot.cell_l + 1.0,
                    top: slot.cell_t,
                    right: (slot.cell_r - 48.0 * dx).max(slot.cell_l + 40.0),
                    bottom: slot.cell_t + 14.0 * dy,
                    font_size: 10.5 * dy,
                    bold: true,
                    color_argb: if is_active {
                        DESKTOP_TEXT_PRIMARY
                    } else {
                        DESKTOP_TEXT_SECONDARY
                    },
                    align: OverlayTextAlign::Leading,
                    valign_top: false,
                    wrap: false,
                    ellipsis: false,
                },
                dpi,
            );
            push_desktop_glass_text(
                &mut prims,
                OverlayRichText {
                    text: val_text,
                    left: (slot.cell_r - 52.0 * dx).max(slot.cell_l),
                    top: slot.cell_t,
                    right: slot.cell_r - 1.0,
                    bottom: slot.cell_t + 14.0 * dy,
                    font_size: 10.5 * dy,
                    bold: true,
                    color_argb: DESKTOP_TEXT_PRIMARY,
                    align: OverlayTextAlign::Trailing,
                    valign_top: false,
                    wrap: false,
                    ellipsis: false,
                },
                dpi,
            );

            let track_rad = resolve_concentric_inner_radius_px(
                radius,
                12.0 * dpi,
                (slot.track_r - slot.track_l).max(1.0),
                (slot.track_b - slot.track_t).max(10.0),
            );
            push_pill_slider(
                &mut prims,
                slot.track_l,
                slot.track_t,
                slot.track_r,
                slot.track_b,
                ratio,
                is_active,
                track_rad,
            );
        }

        let _ = self
            .glass
            .dcomp_present_primitives(self.dcomp_host, w, h, radius, &prims);
    }
}

impl Drop for SpatialTunerInner {
    fn drop(&mut self) {
        set_canvas_drag_callback(None);
        self.ghost_passthrough = false;
        self.canvas_drag_active = false;
        self.panel_dragging = false;
        self.set_ex_transparent(false);
        self.stop_entrance_anim();
        self.stop_backdrop_timer();
        self.set_smooth_boost(false);
        self.live_backdrop = None;
        self.backdrop_buf.clear();
        self.backdrop_buf.shrink_to_fit();
        self.backdrop_key = (0, 0, 0, 0, -1, 0);
        if !self.dcomp_host.is_null() {
            self.glass.destroy_dcomp_host(self.dcomp_host);
            self.dcomp_host = null_mut();
        }
        if !self.hwnd.is_null() {
            unsafe { DestroyWindow(self.hwnd) };
            self.hwnd = null_mut();
        }
    }
}

thread_local! {
    static ACTIVE_TUNER: RefCell<Option<SpatialTunerInner>> = const { RefCell::new(None) };
}

fn on_canvas_drag_changed(active: bool) {
    ACTIVE_TUNER.with(|cell| {
        if let Ok(mut guard) = cell.try_borrow_mut() {
            if let Some(t) = guard.as_mut() {
                t.apply_ghost_passthrough_state(active);
            }
        }
    });
}

unsafe extern "system" fn tuner_wnd_proc(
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
        WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
        WM_MOUSEMOVE => {
            let lx = (lparam & 0xFFFF) as i16 as f32;
            let ly = ((lparam >> 16) & 0xFFFF) as i16 as f32;
            ACTIVE_TUNER.with(|cell| {
                let Ok(mut guard) = cell.try_borrow_mut() else {
                    return;
                };
                if let Some(t) = guard.as_mut() {
                    if t.panel_dragging {
                        let ready = t
                            .last_panel_drag_at
                            .is_none_or(|ts| ts.elapsed().as_millis() >= PANEL_DRAG_THROTTLE_MS);
                        if ready {
                            let mut pt = POINT { x: 0, y: 0 };
                            unsafe {
                                let _ = GetCursorPos(&mut pt);
                            }
                            let dx = pt.x - t.panel_drag_start_cursor.0;
                            let dy = pt.y - t.panel_drag_start_cursor.1;
                            let (w, h) = t
                                .current_window_rect()
                                .map(|(_, _, w, h)| (w, h))
                                .unwrap_or_else(|| compute_tuner_size(&t.metrics, t.collapsed));
                            let (nx, ny) = clamp_tuner_pos(
                                &t.metrics,
                                t.panel_drag_start_win.0 + dx,
                                t.panel_drag_start_win.1 + dy,
                                w,
                                h,
                            );
                            t.user_custom_pos = Some((nx, ny));
                            unsafe {
                                SetWindowPos(
                                    hwnd,
                                    HWND_TOPMOST,
                                    nx,
                                    ny,
                                    0,
                                    0,
                                    SWP_NOSIZE | SWP_NOACTIVATE,
                                );
                            }
                            t.last_panel_drag_at = Some(Instant::now());
                        }
                    } else if let Some(kind) = t.dragging {
                        let _ = t.apply_slider_x(kind, lx);
                    } else {
                        let mut backdrop_refreshed = false;
                        if !t.mouse_tracking {
                            let mut tme = TRACKMOUSEEVENT {
                                cbSize: core::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                                dwFlags: TME_LEAVE,
                                hwndTrack: hwnd,
                                dwHoverTime: 0,
                            };
                            if unsafe { TrackMouseEvent(&mut tme) } != 0 {
                                t.mouse_tracking = true;
                            }
                            if t.visible
                                && t.last_backdrop_refresh.elapsed().as_millis()
                                    >= BACKDROP_HOVER_COOLDOWN_MS
                            {
                                if let Some((sx, sy, w, h)) = t.current_window_rect() {
                                    t.refresh_live_backdrop(sx, sy, w, h);
                                    t.last_fg_sig = query_foreground_sig(t.hwnd);
                                    backdrop_refreshed = true;
                                }
                            }
                        }
                        let hit = t.hit_test(lx, ly);
                        if hit != t.hovered || backdrop_refreshed {
                            t.hovered = hit;
                            t.render_and_present();
                        }
                    }
                }
            });
            0
        }
        WM_MOUSELEAVE => {
            ACTIVE_TUNER.with(|cell| {
                let Ok(mut guard) = cell.try_borrow_mut() else {
                    return;
                };
                if let Some(t) = guard.as_mut() {
                    t.mouse_tracking = false;
                    if t.hovered.take().is_some() && t.dragging.is_none() && !t.panel_dragging {
                        t.render_and_present();
                    }
                }
            });
            0
        }
        WM_LBUTTONDOWN => {
            let lx = (lparam & 0xFFFF) as i16 as f32;
            let ly = ((lparam >> 16) & 0xFFFF) as i16 as f32;
            let mut captured = false;
            ACTIVE_TUNER.with(|cell| {
                let Ok(mut guard) = cell.try_borrow_mut() else {
                    return;
                };
                if let Some(t) = guard.as_mut() {
                    match t.hit_test(lx, ly) {
                        Some(TunerHitTarget::Slider(kind)) => {
                            t.dragging = Some(kind);
                            t.set_smooth_boost(true);
                            let _ = t.apply_slider_x(kind, lx);
                            captured = true;
                        }
                        None => {
                            let mut pt = POINT { x: 0, y: 0 };
                            let mut wrc: RECT = unsafe { core::mem::zeroed() };
                            unsafe {
                                let _ = GetCursorPos(&mut pt);
                                let _ = GetWindowRect(hwnd, &mut wrc);
                            }
                            t.panel_dragging = true;
                            t.panel_drag_start_cursor = (pt.x, pt.y);
                            t.panel_drag_start_win = (wrc.left, wrc.top);
                            t.last_panel_drag_at = None;
                            t.hovered = None;
                            t.set_smooth_boost(true);
                            captured = true;
                        }
                        Some(_) => {}
                    }
                }
            });
            if captured {
                unsafe { SetCapture(hwnd) };
            }
            0
        }
        WM_LBUTTONUP => {
            let lx = (lparam & 0xFFFF) as i16 as f32;
            let ly = ((lparam >> 16) & 0xFFFF) as i16 as f32;
            let mut finished_drag = false;
            let mut should_hide_fallback = false;
            ACTIVE_TUNER.with(|cell| {
                let Ok(mut guard) = cell.try_borrow_mut() else {
                    return;
                };
                if let Some(t) = guard.as_mut() {
                    if t.panel_dragging {
                        t.panel_dragging = false;
                        t.last_panel_drag_at = None;
                        let mut pt = POINT { x: 0, y: 0 };
                        unsafe {
                            let _ = GetCursorPos(&mut pt);
                        }
                        let dx = pt.x - t.panel_drag_start_cursor.0;
                        let dy = pt.y - t.panel_drag_start_cursor.1;
                        let (w, h) = t
                            .current_window_rect()
                            .map(|(_, _, w, h)| (w, h))
                            .unwrap_or_else(|| compute_tuner_size(&t.metrics, t.collapsed));
                        let (nx, ny) = clamp_tuner_pos(
                            &t.metrics,
                            t.panel_drag_start_win.0 + dx,
                            t.panel_drag_start_win.1 + dy,
                            w,
                            h,
                        );
                        t.user_custom_pos = Some((nx, ny));
                        unsafe {
                            SetWindowPos(
                                hwnd,
                                HWND_TOPMOST,
                                nx,
                                ny,
                                0,
                                0,
                                SWP_NOSIZE | SWP_NOACTIVATE,
                            );
                        }
                        if !t.entrance_timer_active {
                            t.set_smooth_boost(false);
                        }
                        t.refresh_live_backdrop(nx, ny, w, h);
                        t.last_fg_sig = query_foreground_sig(t.hwnd);
                        t.render_and_present();
                        if t.canvas_drag_active {
                            t.apply_ghost_passthrough_state(true);
                        }
                        finished_drag = true;
                        return;
                    }
                    if t.dragging.take().is_some() {
                        if !t.entrance_timer_active {
                            t.set_smooth_boost(false);
                        }
                        let patch = t.values.to_patch();
                        t.persist_patch(&patch);
                        if t.canvas_drag_active {
                            t.apply_ghost_passthrough_state(true);
                        }
                        finished_drag = true;
                        return;
                    }
                    match t.hit_test(lx, ly) {
                        Some(TunerHitTarget::BtnCornerToggle) => t.toggle_corner_style(),
                        Some(TunerHitTarget::BtnHeadersToggle) => t.toggle_card_headers(),
                        Some(TunerHitTarget::BtnFlatToggle) => t.toggle_flat_angle(),
                        Some(TunerHitTarget::BtnResetDefault) => t.reset_defaults(),
                        Some(TunerHitTarget::BtnCollapseToggle) => t.toggle_collapsed(),
                        Some(TunerHitTarget::BtnDone) => {
                            if t.host_hwnd != 0 && t.exit_edit_msg != 0 {
                                t.post_exit_edit();
                            } else {
                                should_hide_fallback = true;
                            }
                        }
                        Some(TunerHitTarget::Slider(_)) | None => {}
                    }
                }
            });
            if finished_drag {
                unsafe { ReleaseCapture() };
            } else if should_hide_fallback {
                let mut mgr = SpatialTunerManager::new();
                mgr.hide();
            }
            0
        }
        WM_CAPTURECHANGED => {
            ACTIVE_TUNER.with(|cell| {
                let Ok(mut guard) = cell.try_borrow_mut() else {
                    return;
                };
                if let Some(t) = guard.as_mut() {
                    if t.panel_dragging {
                        t.panel_dragging = false;
                        t.last_panel_drag_at = None;
                        if !t.entrance_timer_active {
                            t.set_smooth_boost(false);
                        }
                        if t.canvas_drag_active {
                            t.apply_ghost_passthrough_state(true);
                        }
                    }
                    if t.dragging.take().is_some() {
                        if !t.entrance_timer_active {
                            t.set_smooth_boost(false);
                        }
                        let patch = t.values.to_patch();
                        t.persist_patch(&patch);
                        if t.canvas_drag_active {
                            t.apply_ghost_passthrough_state(true);
                        }
                    }
                }
            });
            0
        }
        WM_TIMER => {
            if wparam == TIMER_TUNER_ENTRANCE {
                ACTIVE_TUNER.with(|cell| {
                    if let Ok(mut guard) = cell.try_borrow_mut() {
                        if let Some(t) = guard.as_mut() {
                            let (px, py) = t.entrance_pivot();
                            let now_ms = t.shown_at.elapsed().as_millis() as u64;
                            if !t.entrance.step_host_raw(t.dcomp_host, now_ms, px, py) {
                                t.stop_entrance_anim();
                            }
                        } else {
                            unsafe {
                                KillTimer(hwnd, TIMER_TUNER_ENTRANCE);
                            }
                        }
                    }
                });
                return 0;
            }
            if wparam == TIMER_TUNER_BACKDROP {
                ACTIVE_TUNER.with(|cell| {
                    if let Ok(mut guard) = cell.try_borrow_mut() {
                        if let Some(t) = guard.as_mut() {
                            if !t.visible
                                || t.dragging.is_some()
                                || t.panel_dragging
                                || t.ghost_passthrough
                            {
                                return;
                            }
                            let Some((sx, sy, w, h)) = t.current_window_rect() else {
                                return;
                            };
                            let target = resolve_tuner_rect_live(
                                &t.metrics,
                                t.user_custom_pos,
                                t.collapsed,
                            );
                            if target != (sx, sy, w, h) {
                                unsafe {
                                    SetWindowPos(
                                        t.hwnd,
                                        HWND_TOPMOST,
                                        target.0,
                                        target.1,
                                        target.2,
                                        target.3,
                                        SWP_NOACTIVATE | SWP_SHOWWINDOW,
                                    );
                                }
                                t.refresh_live_backdrop(target.0, target.1, target.2, target.3);
                                t.last_fg_sig = query_foreground_sig(t.hwnd);
                                t.render_and_present();
                                return;
                            }
                            let cur_sig = query_foreground_sig(t.hwnd);
                            if cur_sig != t.last_fg_sig {
                                let prev_sig = t.last_fg_sig;
                                t.last_fg_sig = cur_sig;
                                let (r, b) = (sx + w, sy + h);
                                // Only trigger WDA_EXCLUDEFROMCAPTURE + DwmFlush backdrop recapture when
                                // an overlapping window actually enters/leaves/moves behind the tuner;
                                // never blink on unrelated desktop/focus clicks elsewhere on screen!
                                let affected = sig_overlaps_rect(prev_sig, sx, sy, r, b)
                                    || sig_overlaps_rect(cur_sig, sx, sy, r, b);
                                if affected {
                                    t.refresh_live_backdrop(sx, sy, w, h);
                                    t.render_and_present();
                                }
                            }
                        } else {
                            unsafe {
                                KillTimer(hwnd, TIMER_TUNER_BACKDROP);
                            }
                        }
                    }
                });
                return 0;
            }
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// Manages the pure-Rust Liquid Glass "Spatial Tuner" capsule shown during `Alt+E` edit mode.
#[derive(Debug, Default)]
pub struct SpatialTunerManager;

impl SpatialTunerManager {
    pub fn new() -> Self {
        Self
    }

    pub fn show_for_edit_mode(
        &mut self,
        cfg: &HostConfig,
        glass: &Arc<NativeGlassLib>,
        host_hwnd: usize,
        live_notify_msg: u32,
        exit_edit_msg: u32,
    ) {
        let metrics = probe_desktop_metrics();
        let skin_name = normalize_global_skin(&cfg.global_skin).to_string();
        let next_values = TunerValues::from_config(cfg);

        set_canvas_drag_callback(Some(on_canvas_drag_changed));

        let reused = ACTIVE_TUNER.with(|cell| {
            let Ok(mut guard) = cell.try_borrow_mut() else {
                return false;
            };
            let Some(t) = guard.as_mut() else {
                return false;
            };
            if t.hwnd.is_null() || t.dcomp_host.is_null() {
                return false;
            }
            let was_visible = t.visible;
            t.metrics = metrics;
            t.skin_name = skin_name.clone();
            t.host_hwnd = host_hwnd;
            t.live_notify_msg = live_notify_msg;
            t.exit_edit_msg = exit_edit_msg;
            t.values = next_values;
            t.hovered = None;
            t.dragging = None;
            t.panel_dragging = false;
            t.last_panel_drag_at = None;
            let (x, y, w, h) = resolve_tuner_rect_live(&metrics, t.user_custom_pos, t.collapsed);

            if !was_visible {
                t.live_backdrop = None;
                t.ghost_passthrough = false;
                t.set_ex_transparent(false);
                unsafe {
                    SetWindowPos(t.hwnd, HWND_TOPMOST, x, y, w, h, SWP_NOACTIVATE);
                }
                t.refresh_live_backdrop(x, y, w, h);
                t.last_fg_sig = query_foreground_sig(t.hwnd);
                t.render_and_present();
                t.shown_at = Instant::now();
                t.start_entrance_anim();
                t.start_backdrop_timer();
                unsafe {
                    ShowWindow(t.hwnd, SW_SHOWNOACTIVATE);
                }
                t.visible = true;
            } else {
                unsafe {
                    SetWindowPos(
                        t.hwnd,
                        HWND_TOPMOST,
                        x,
                        y,
                        w,
                        h,
                        SWP_NOACTIVATE | SWP_SHOWWINDOW,
                    );
                }
                t.refresh_live_backdrop(x, y, w, h);
                t.last_fg_sig = query_foreground_sig(t.hwnd);
                t.start_backdrop_timer();
                t.render_and_present();
            }
            if is_canvas_dragging() {
                t.apply_ghost_passthrough_state(true);
            }
            true
        });
        if reused {
            return;
        }

        let (x, y, w, h) = compute_tuner_rect(&metrics);

        unsafe {
            let hinst = GetModuleHandleW(null());
            let cls = to_wide_z("DeskPilot.RustHost.SpatialTuner");
            let wc = WNDCLASSEXW {
                cbSize: core::mem::size_of::<WNDCLASSEXW>() as u32,
                style: 0,
                lpfnWndProc: Some(tuner_wnd_proc),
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
                WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
                cls.as_ptr(),
                cls.as_ptr(),
                WS_POPUP,
                x,
                y,
                w,
                h,
                null_mut(),
                null_mut(),
                hinst,
                null(),
            );
            if hwnd.is_null() {
                return;
            }
            let dcomp_host = glass.create_dcomp_host(hwnd);
            if dcomp_host.is_null() {
                DestroyWindow(hwnd);
                return;
            }

            let live_backdrop = capture_tuner_live_backdrop(hwnd, x, y, w, h);
            let mut inner = SpatialTunerInner {
                hwnd,
                dcomp_host,
                glass: Arc::clone(glass),
                skin_name,
                metrics,
                host_hwnd,
                live_notify_msg,
                exit_edit_msg,
                visible: true,
                values: next_values,
                hovered: None,
                dragging: None,
                tracks: [
                    (TunerSliderKind::IconSize, 0.0, 1.0),
                    (TunerSliderKind::MaxAngle, 0.0, 1.0),
                    (TunerSliderKind::RimIntensity, 0.0, 1.0),
                    (TunerSliderKind::CardOpacity, 0.0, 1.0),
                    (TunerSliderKind::MagneticGap, 0.0, 1.0),
                ],
                hit_rects: Vec::with_capacity(12),
                collapsed: false,
                user_custom_pos: None,
                panel_dragging: false,
                panel_drag_start_cursor: (0, 0),
                panel_drag_start_win: (x, y),
                last_panel_drag_at: None,
                ghost_passthrough: false,
                canvas_drag_active: false,
                live_backdrop,
                backdrop_buf: Vec::new(),
                backdrop_gen: 1,
                backdrop_key: (0, 0, 0, 0, -1, 0),
                last_fg_sig: query_foreground_sig(hwnd),
                last_backdrop_refresh: Instant::now(),
                mouse_tracking: false,
                shown_at: Instant::now(),
                entrance: PopupEntranceAnim::new(0.955, -8.0, 140),
                entrance_timer_active: false,
                backdrop_timer_active: false,
                smooth_boost_active: false,
            };

            SetWindowPos(hwnd, HWND_TOPMOST, x, y, w, h, SWP_NOACTIVATE);
            inner.render_and_present();
            inner.shown_at = Instant::now();
            inner.start_entrance_anim();
            inner.start_backdrop_timer();
            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            if is_canvas_dragging() {
                inner.apply_ghost_passthrough_state(true);
            }

            let prev = ACTIVE_TUNER.with(|cell| {
                cell.try_borrow_mut().ok().and_then(|mut g| g.replace(inner))
            });
            drop(prev);
        }
    }

    pub fn hide(&mut self) {
        set_canvas_drag_callback(None);
        let mut need_release_capture = false;
        ACTIVE_TUNER.with(|cell| {
            if let Ok(mut guard) = cell.try_borrow_mut() {
                if let Some(t) = guard.as_mut() {
                    if t.dragging.take().is_some() || t.panel_dragging {
                        t.panel_dragging = false;
                        t.last_panel_drag_at = None;
                        need_release_capture = true;
                    }
                    t.ghost_passthrough = false;
                    t.canvas_drag_active = false;
                    t.set_ex_transparent(false);
                    t.stop_entrance_anim();
                    t.stop_backdrop_timer();
                    t.set_smooth_boost(false);
                    if !t.dcomp_host.is_null() {
                        t.glass.dcomp_reset_visual_entrance(t.dcomp_host);
                    }
                    t.hovered = None;
                    t.mouse_tracking = false;
                    t.visible = false;
                    if !t.hwnd.is_null() {
                        unsafe {
                            let _ = ShowWindow(t.hwnd, SW_HIDE);
                        }
                    }
                    t.live_backdrop = None;
                    t.backdrop_buf.clear();
                    t.backdrop_buf.shrink_to_fit();
                    t.backdrop_key = (0, 0, 0, 0, -1, 0);
                    t.last_fg_sig = (0, 0, 0, 0, 0);
                    if !t.dcomp_host.is_null() {
                        t.glass.dcomp_release_surface(t.dcomp_host);
                    }
                }
            }
        });
        if need_release_capture {
            unsafe {
                ReleaseCapture();
            }
        }
    }

    pub fn is_visible(&self) -> bool {
        ACTIVE_TUNER.with(|cell| {
            cell.try_borrow()
                .ok()
                .is_some_and(|g| g.as_ref().is_some_and(|t| t.visible))
        })
    }

    pub fn sync_from_config(&mut self, cfg: &HostConfig) {
        let _ = crate::widgets::base::set_global_card_opacity(cfg.bento_card_opacity);
        ACTIVE_TUNER.with(|cell| {
            if let Ok(mut guard) = cell.try_borrow_mut() {
                if let Some(t) = guard.as_mut() {
                    let next_skin = normalize_global_skin(&cfg.global_skin);
                    if !t.skin_name.eq_ignore_ascii_case(next_skin) {
                        t.skin_name = next_skin.to_string();
                        t.backdrop_key = (0, 0, 0, 0, -1, 0);
                    }
                    let next = TunerValues::from_config(cfg);
                    if t.dragging != Some(TunerSliderKind::IconSize) {
                        t.values.icon_size = next.icon_size;
                    }
                    if t.dragging != Some(TunerSliderKind::MaxAngle) {
                        t.values.max_angle = next.max_angle;
                    }
                    if t.dragging != Some(TunerSliderKind::RimIntensity) {
                        t.values.rim_intensity = next.rim_intensity;
                    }
                    if t.dragging != Some(TunerSliderKind::CardOpacity) {
                        t.values.card_opacity = next.card_opacity;
                    }
                    if t.dragging != Some(TunerSliderKind::MagneticGap) {
                        t.values.magnetic_gap_px = next.magnetic_gap_px;
                    }
                    t.values.show_card_headers = next.show_card_headers;
                    t.values.card_corner_radius = next.card_corner_radius;
                    if t.visible {
                        t.render_and_present();
                    }
                }
            }
        });
    }

    pub fn sync_live_update(&mut self, update: &LiveSpatialUpdate) {
        ACTIVE_TUNER.with(|cell| {
            if let Ok(mut guard) = cell.try_borrow_mut() {
                if let Some(t) = guard.as_mut() {
                    let mut changed = false;
                    match *update {
                        LiveSpatialUpdate::IconSize(v)
                            if t.dragging != Some(TunerSliderKind::IconSize) =>
                        {
                            let c = clamp_icon_size(v);
                            if t.values.icon_size != c {
                                t.values.icon_size = c;
                                changed = true;
                            }
                        }
                        LiveSpatialUpdate::MaxAngle(v)
                            if t.dragging != Some(TunerSliderKind::MaxAngle) =>
                        {
                            let c = clamp_max_angle(v);
                            if (t.values.max_angle - c).abs() > 1e-4 {
                                t.values.max_angle = c;
                                changed = true;
                            }
                        }
                        LiveSpatialUpdate::RimIntensity(v)
                            if t.dragging != Some(TunerSliderKind::RimIntensity) =>
                        {
                            let c = clamp_rim_intensity(v);
                            if (t.values.rim_intensity - c).abs() > 1e-4 {
                                t.values.rim_intensity = c;
                                changed = true;
                            }
                        }
                        LiveSpatialUpdate::CardOpacity(v)
                            if t.dragging != Some(TunerSliderKind::CardOpacity) =>
                        {
                            let c = clamp_card_opacity(v);
                            if (t.values.card_opacity - c).abs() > 1e-4 {
                                t.values.card_opacity = c;
                                changed = true;
                            }
                        }
                        LiveSpatialUpdate::MagneticGapPx(v)
                            if t.dragging != Some(TunerSliderKind::MagneticGap) =>
                        {
                            let c = clamp_magnetic_gap(v);
                            if t.values.magnetic_gap_px != c {
                                t.values.magnetic_gap_px = c;
                                changed = true;
                            }
                        }
                        LiveSpatialUpdate::ShowCardHeaders(b) => {
                            if t.values.show_card_headers != b {
                                t.values.show_card_headers = b;
                                changed = true;
                            }
                        }
                        LiveSpatialUpdate::CornerRadius(r) => {
                            let c = if r < 0 { 18 } else { r.clamp(0, 28) };
                            if t.values.card_corner_radius != c {
                                t.values.card_corner_radius = c;
                                changed = true;
                            }
                        }
                        _ => {}
                    }
                    if changed && t.visible {
                        t.render_and_present();
                    }
                }
            }
        });
    }

    pub fn destroy(&mut self) {
        set_canvas_drag_callback(None);
        let prev = ACTIVE_TUNER.with(|cell| cell.try_borrow_mut().ok().and_then(|mut g| g.take()));
        drop(prev);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slider_percent_and_ratio_clamp_strictly() {
        assert_eq!(compute_slider_percent_from_x(-50.0, 20.0, 220.0), 0);
        assert_eq!(compute_slider_percent_from_x(20.0, 20.0, 220.0), 0);
        assert_eq!(compute_slider_percent_from_x(120.0, 20.0, 220.0), 50);
        assert_eq!(compute_slider_percent_from_x(220.0, 20.0, 220.0), 100);
        assert_eq!(compute_slider_percent_from_x(999.0, 20.0, 220.0), 100);
        assert!((compute_slider_ratio_from_x(f32::NAN, 0.0, 100.0) - 0.0).abs() < 1e-6);
    }

    #[test]
    fn bidirectional_parameter_mapping_roundtrips_and_clamps() {
        // IconSize: 22..=52
        assert_eq!(percent_to_icon_size(-10), 22);
        assert_eq!(percent_to_icon_size(0), 22);
        assert_eq!(percent_to_icon_size(50), 37);
        assert_eq!(percent_to_icon_size(100), 52);
        assert_eq!(percent_to_icon_size(150), 52);
        assert_eq!(icon_size_to_percent(22), 0);
        assert_eq!(icon_size_to_percent(37), 50);
        assert_eq!(icon_size_to_percent(52), 100);

        // MaxAngle: 0.0..=22.0
        assert!((percent_to_max_angle(0) - 0.0).abs() < 1e-6);
        assert!((percent_to_max_angle(50) - 11.0).abs() < 1e-6);
        assert!((percent_to_max_angle(100) - 22.0).abs() < 1e-6);
        assert_eq!(max_angle_to_percent(0.0), 0);
        assert_eq!(max_angle_to_percent(11.0), 50);
        assert_eq!(max_angle_to_percent(22.0), 100);
        assert!((clamp_max_angle(f64::NAN) - DEFAULT_MAX_ANGLE).abs() < 1e-6);
        assert!((clamp_max_angle(99.0) - 22.0).abs() < 1e-6);

        // RimIntensity: 0.0..=1.0
        assert!((percent_to_rim_intensity(0) - 0.0).abs() < 1e-6);
        assert!((percent_to_rim_intensity(78) - 0.78).abs() < 1e-6);
        assert!((percent_to_rim_intensity(100) - 1.0).abs() < 1e-6);
        assert_eq!(rim_intensity_to_percent(0.78), 78);

        // CardOpacity: 0.50..=1.0
        assert!((percent_to_card_opacity(0) - 0.50).abs() < 1e-6);
        assert!((percent_to_card_opacity(50) - 0.75).abs() < 1e-6);
        assert!((percent_to_card_opacity(100) - 1.0).abs() < 1e-6);
        assert_eq!(card_opacity_to_percent(0.50), 0);
        assert_eq!(card_opacity_to_percent(0.75), 50);
        assert_eq!(card_opacity_to_percent(1.0), 100);
        assert!((clamp_card_opacity(0.10) - 0.50).abs() < 1e-6);

        // MagneticGapPx: 4..=24
        assert_eq!(percent_to_magnetic_gap(0), 4);
        assert_eq!(percent_to_magnetic_gap(50), 14);
        assert_eq!(percent_to_magnetic_gap(100), 24);
        assert_eq!(magnetic_gap_to_percent(4), 0);
        assert_eq!(magnetic_gap_to_percent(14), 50);
        assert_eq!(magnetic_gap_to_percent(24), 100);
    }

    #[test]
    fn layout_buttons_and_sliders_hit_test_cleanly_without_overlap() {
        let layout = compute_tuner_layout(BASE_CARD_W, BASE_CARD_H, 1.0, 1.0);
        let cx = |r: TunerHitRect| ((r.left + r.right) * 0.5, (r.top + r.bottom) * 0.5);

        let (fx, fy) = cx(layout.btn_flat);
        let (rx, ry) = cx(layout.btn_reset);
        let (colx, coly) = cx(layout.btn_collapse);
        let (dx, dy) = cx(layout.btn_done);
        assert!(layout.btn_flat.contains(fx, fy));
        assert!(!layout.btn_reset.contains(fx, fy));
        assert!(layout.btn_reset.contains(rx, ry));
        assert!(layout.btn_collapse.contains(colx, coly));
        assert!(!layout.btn_done.contains(colx, coly));
        assert!(layout.btn_done.contains(dx, dy));
        assert!(layout.btn_reset.right < layout.btn_collapse.left);
        assert!(layout.btn_collapse.right < layout.btn_done.left);

        for (i, s) in layout.sliders.iter().enumerate() {
            assert!(s.track_r > s.track_l + 100.0);
            assert!(s.track_b <= BASE_CARD_H);
            let mx = (s.track_l + s.track_r) * 0.5;
            let my = (s.track_t + s.track_b) * 0.5;
            assert!(mx >= s.cell_l && mx <= s.cell_r);
            assert!(my >= s.cell_t && my <= s.cell_b);
            for (j, other) in layout.sliders.iter().enumerate() {
                if i != j {
                    let overlap_x = s.cell_l < other.cell_r && s.cell_r > other.cell_l;
                    let overlap_y = s.cell_t < other.cell_b && s.cell_b > other.cell_t;
                    assert!(!(overlap_x && overlap_y), "slider {i} overlaps {j}");
                }
            }
        }
    }

    #[test]
    fn tuner_rect_stays_centered_and_avoids_topbar_island_and_reserved() {
        let metrics = DesktopGridMetrics {
            screen_w: 1920,
            screen_h: 1080,
            work_left: 0,
            work_top: 0,
            work_w: 1920,
            work_h: 1032,
            dpi_scale_x: 1.0,
            dpi_scale_y: 1.0,
            ..DesktopGridMetrics::default()
        };

        let (x0, y0, w0, h0) = compute_tuner_rect_with_obstacles(&metrics, None, None, &[]);
        assert_eq!(w0, 540);
        assert_eq!(h0, 148);
        assert_eq!(x0, (1920 - 540) / 2);
        assert_eq!(y0, 80);

        let (_, y1, _, _) = compute_tuner_rect_with_obstacles(
            &metrics,
            Some((760, 12, 400, 96)),
            Some((810, 6, 300, 44)),
            &[(700.0, 0.0, 520.0, 112.0)],
        );
        assert!(y1 >= 120);
    }

    #[test]
    fn pending_updates_queue_coalesces_by_variant_and_drains() {
        let _ = take_pending_updates();
        push_pending_update(LiveSpatialUpdate::IconSize(28));
        push_pending_update(LiveSpatialUpdate::IconSize(38));
        push_pending_update(LiveSpatialUpdate::MaxAngle(14.5));
        push_pending_update(LiveSpatialUpdate::MagneticGapPx(16));

        let drained = take_pending_updates();
        assert_eq!(drained.len(), 3);
        assert!(drained.contains(&LiveSpatialUpdate::IconSize(38)));
        assert!(drained.contains(&LiveSpatialUpdate::MaxAngle(14.5)));
        assert!(drained.contains(&LiveSpatialUpdate::MagneticGapPx(16)));
        assert!(take_pending_updates().is_empty());
    }

    #[test]
    fn collapsed_capsule_dimensions_and_hit_targets_are_compact_and_non_overlapping() {
        let metrics_1x = DesktopGridMetrics {
            screen_w: 1920,
            screen_h: 1080,
            work_left: 0,
            work_top: 0,
            work_w: 1920,
            work_h: 1032,
            dpi_scale_x: 1.0,
            dpi_scale_y: 1.0,
            ..DesktopGridMetrics::default()
        };
        assert_eq!(compute_tuner_size(&metrics_1x, false), (540, 148));
        assert_eq!(compute_tuner_size(&metrics_1x, true), (188, 38));

        let metrics_15x = DesktopGridMetrics {
            dpi_scale_x: 1.5,
            dpi_scale_y: 1.5,
            ..metrics_1x
        };
        assert_eq!(compute_tuner_size(&metrics_15x, true), (282, 57));

        let cl = compute_collapsed_layout(COLLAPSED_CARD_W, COLLAPSED_CARD_H, 1.0, 1.0);
        assert!(cl.dot_cx > 0.0 && cl.title_l > cl.dot_cx + cl.dot_r);
        assert!(cl.title_r < cl.btn_expand.left);
        assert!(cl.btn_expand.right < cl.btn_done.left);
        assert!(cl.btn_done.right <= COLLAPSED_CARD_W);
        assert_eq!(cl.btn_expand.id, TunerHitTarget::BtnCollapseToggle);
        assert_eq!(cl.btn_done.id, TunerHitTarget::BtnDone);
    }

    #[test]
    fn custom_drag_position_is_preserved_and_clamped_without_snapping_back_to_top_center() {
        let metrics = DesktopGridMetrics {
            screen_w: 1920,
            screen_h: 1080,
            work_left: 0,
            work_top: 0,
            work_w: 1920,
            work_h: 1032,
            dpi_scale_x: 1.0,
            dpi_scale_y: 1.0,
            ..DesktopGridMetrics::default()
        };

        // User dragged the panel to bottom-left; obstacles at top must NOT pull it back.
        let custom = Some((120, 740));
        let (x, y, w, h) = resolve_tuner_rect(
            &metrics,
            custom,
            false,
            Some((760, 12, 400, 96)),
            Some((810, 6, 300, 44)),
            &[(700.0, 0.0, 520.0, 112.0)],
        );
        assert_eq!((x, y, w, h), (120, 740, 540, 148));

        // Collapsing preserves custom top-left position while shrinking to capsule size.
        let (cx, cy, cw, ch) = resolve_tuner_rect(&metrics, custom, true, None, None, &[]);
        assert_eq!((cx, cy, cw, ch), (120, 740, 188, 38));

        // Expanding from near the right/bottom edge clamps cleanly inside work area.
        let near_edge = Some((1720, 960));
        let (ex, ey, ew, eh) = resolve_tuner_rect(&metrics, near_edge, false, None, None, &[]);
        assert_eq!((ew, eh), (540, 148));
        assert!(ex + ew <= metrics.work_left + metrics.work_w - 8);
        assert!(ey + eh <= metrics.work_top + metrics.work_h - 8);
    }

    #[test]
    fn ghost_passthrough_state_machine_respects_visibility_and_self_drag() {
        // External drag while visible & idle -> enable ghost passthrough
        assert!(should_enable_ghost_passthrough(true, true, false, false));
        // External drag ends -> disable
        assert!(!should_enable_ghost_passthrough(true, false, false, false));
        // Hidden panel -> never enable
        assert!(!should_enable_ghost_passthrough(false, true, false, false));
        // Self slider drag -> do not passthrough
        assert!(!should_enable_ghost_passthrough(true, true, true, false));
        // Self panel drag -> do not passthrough
        assert!(!should_enable_ghost_passthrough(true, true, false, true));
    }

    #[test]
    fn resolve_tuner_rect_live_avoids_active_organizer_rect() {
        let metrics = DesktopGridMetrics {
            work_left: 0,
            work_top: 0,
            work_w: 1920,
            work_h: 1040,
            dpi_scale_x: 1.0,
            dpi_scale_y: 1.0,
            top_external_bar_bottom: 0,
            ..DesktopGridMetrics::default()
        };
        crate::organizer::set_active_screen_rect_for_test(None);
        let (base_x, base_y, base_w, _base_h) = resolve_tuner_rect_live(&metrics, None, false);

        // Place Organizer capsule horizontally overlapping top-center tuner band (e.g., (1185, 70))
        let org_rect = crate::desktop_layout::RectF::new(1185.0, 70.0, 236.0, 46.0);
        crate::organizer::set_active_screen_rect_for_test(Some(org_rect));
        let (avoid_x, avoid_y, avoid_w, _avoid_h) = resolve_tuner_rect_live(&metrics, None, false);
        crate::organizer::set_active_screen_rect_for_test(None);

        assert_eq!(avoid_x, base_x);
        assert_eq!(avoid_w, base_w);
        assert!(
            avoid_y >= (70 + 46 + 14),
            "expected tuner y ({avoid_y}) to clear organizer bottom + gap (>= 130), base_y={base_y}"
        );
    }
}
