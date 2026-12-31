//! Tab 0 (`ConsoleTab::ZonesMap`) — Interactive Desktop Zone Canvas & Scrollable Property Inspector.
//!
//! Splits cleanly into:
//! - [`mod.rs`]: State machine (`ZonesView`), public shell contract (`ZonesAction`, `ZonesCursor`,
//!   `ZoneRectDip`), pure geometry/snap/anti-overlap/8-way-resize math, and headless unit tests.
//! - [`canvas`]: Left `1*` workbench (toolbar, 1:1 wallpaper mirror with 6 optical zone materials,
//!   draggable/resizable zones, floating island/top-bar/dock/12 built-in widgets, compact 28px
//!   context strip, bottom quick-adjuster).
//! - [`inspector`]: Right scrollable Monochrome Obsidian inspector (rename with Chinese IME,
//!   auto-size toggle, 2×2 steppers, per-box icon size slider + 4 presets, 3-mode header selector,
//!   capacity summary, virtualized searchable member list with unclipped cross-zone migration).

mod canvas;
mod inspector;

use std::collections::HashMap;
use std::time::Instant;

use windows::Win32::Graphics::Direct2D::ID2D1Bitmap1;

use crate::config_store::{ConfigStore, ZoneModel, normalize_global_skin};
use crate::desktop_scan::DesktopEntry;
use crate::ime_input::TextInputState;
use crate::ipc_client::DesktopLayoutSnapshot;
use crate::layout::Rect;
use crate::renderer::FramePainter;
use crate::theme::{ThemeMode, ThemePalette};
use crate::widgets::{DropdownState, LumeSlider, LumeSwitch, ScrollView, ToastKind};

// ---------------------------------------------------------------------------
// Layout & Interaction Constants
// ---------------------------------------------------------------------------

pub const INSPECTOR_WIDTH: f32 = 276.0;
pub const SPLIT_GAP: f32 = 12.0;
pub const MIN_ZONE_W_DIP: f64 = 120.0;
pub const MIN_ZONE_H_DIP: f64 = 84.0;
pub const COLLISION_GAP_DIP: f64 = 4.0;
pub const SNAP_TOLERANCE_DIP: f64 = 8.0;
pub const OFFLINE_MARGIN_X: f64 = 18.0;
pub const OFFLINE_MARGIN_Y: f64 = 18.0;
pub const DEFAULT_WORK_W: f64 = 1920.0;
pub const DEFAULT_WORK_H: f64 = 1040.0;

pub(crate) const BORDER_STYLES: [(&str, &str); 6] = [
    ("liquid", "液态玻璃"),
    ("aurora", "极光冰晶"),
    ("crystal", "清透水晶"),
    ("obsidian", "黑曜石"),
    ("frosted", "柔雾磨砂"),
    ("minimal", "极简轻框"),
];

/// Normalizes a zone border style token (folding legacy aliases such as
/// `hairline`/`hud` -> `minimal`, `dark`/`matte` -> `obsidian`, `frost` -> `frosted`)
/// into one of the 6 canonical `BORDER_STYLES` keys.
pub fn normalize_zone_border_skin(raw: &str) -> &'static str {
    match normalize_global_skin(raw) {
        "aurora" => "aurora",
        "crystal" => "crystal",
        "obsidian" => "obsidian",
        "frosted" => "frosted",
        "minimal" | "hairline" | "hud" => "minimal",
        _ => "liquid",
    }
}

/// Resolves the active zone frame border skin from `ConfigStore`:
/// prefers `ZoneFrameStyle` when non-empty, falling back to `store.effective_global_skin()`.
pub fn resolve_zone_border_skin(store: &ConfigStore) -> &'static str {
    let raw = store.get_str("ZoneFrameStyle", "");
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        normalize_zone_border_skin(store.effective_global_skin())
    } else {
        normalize_zone_border_skin(trimmed)
    }
}

/// Computes `(left_workbench_rect, right_inspector_rect)` inside `bounds`,
/// strictly guaranteeing `left.w + gap + insp.w <= bounds.w` and `insp.right() <= bounds.right()`
/// at any window width or DPI scaling (100% / 150% / 175%+).
pub fn compute_split_rects(bounds: Rect) -> (Rect, Rect) {
    if bounds.w <= 0.0 || bounds.h <= 0.0 {
        return (Rect::ZERO, Rect::ZERO);
    }
    let gap = SPLIT_GAP.min((bounds.w * 0.04).max(0.0));
    let avail = (bounds.w - gap).max(0.0);
    let mut insp_w = INSPECTOR_WIDTH.min((bounds.w * 0.30).max(220.0));
    insp_w = insp_w.min((bounds.w - 240.0 - gap).max(180.0));
    insp_w = insp_w.min(avail * 0.55).max(0.0);
    let left_w = (avail - insp_w).max(0.0);
    let insp_x = bounds.x + left_w + gap;
    let clamped_insp_w = (bounds.right() - insp_x).max(0.0);
    (
        Rect::new(bounds.x, bounds.y, left_w, bounds.h),
        Rect::new(insp_x, bounds.y, clamped_insp_w, bounds.h),
    )
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct BuiltinWidgetMeta {
    pub id: &'static str,
    pub key_prefix: &'static str,
    pub label: &'static str,
    pub default_x: f64,
    pub default_y: f64,
    pub w: f64,
    pub h: f64,
}

/// Built-in 12 desktop widgets aligned 1:1 with `deskpilot-host/src/widgets/base.rs::WidgetKind::ALL`.
pub(crate) const BUILTIN_WIDGETS: [BuiltinWidgetMeta; 12] = [
    BuiltinWidgetMeta { id: "clock", key_prefix: "Clock", label: "时钟", default_x: 780.0, default_y: 96.0, w: 220.0, h: 112.0 },
    BuiltinWidgetMeta { id: "pomodoro", key_prefix: "Pomodoro", label: "番茄钟", default_x: 1020.0, default_y: 96.0, w: 200.0, h: 112.0 },
    BuiltinWidgetMeta { id: "countdown", key_prefix: "Countdown", label: "倒数日", default_x: 780.0, default_y: 224.0, w: 200.0, h: 108.0 },
    BuiltinWidgetMeta { id: "note", key_prefix: "Note", label: "便签", default_x: 1000.0, default_y: 224.0, w: 240.0, h: 150.0 },
    BuiltinWidgetMeta { id: "spectrum", key_prefix: "Spectrum", label: "音频频谱", default_x: 780.0, default_y: 348.0, w: 280.0, h: 86.0 },
    BuiltinWidgetMeta { id: "media", key_prefix: "Media", label: "媒体控制", default_x: 780.0, default_y: 450.0, w: 220.0, h: 112.0 },
    BuiltinWidgetMeta { id: "calendar", key_prefix: "Calendar", label: "日历", default_x: 1020.0, default_y: 390.0, w: 220.0, h: 164.0 },
    BuiltinWidgetMeta { id: "weather", key_prefix: "Weather", label: "天气", default_x: 780.0, default_y: 578.0, w: 200.0, h: 112.0 },
    BuiltinWidgetMeta { id: "todo", key_prefix: "Todo", label: "待办清单", default_x: 1000.0, default_y: 570.0, w: 220.0, h: 170.0 },
    BuiltinWidgetMeta { id: "almanac", key_prefix: "Almanac", label: "今日黄历", default_x: 780.0, default_y: 706.0, w: 220.0, h: 164.0 },
    BuiltinWidgetMeta { id: "perf", key_prefix: "Perf", label: "性能监控", default_x: 1020.0, default_y: 756.0, w: 200.0, h: 118.0 },
    BuiltinWidgetMeta { id: "photo", key_prefix: "Photo", label: "桌面相框", default_x: 1240.0, default_y: 96.0, w: 220.0, h: 164.0 },
];

// ---------------------------------------------------------------------------
// Public Shell Contract Types
// ---------------------------------------------------------------------------

/// Actions emitted by [`ZonesView`] back to `shell.rs`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ZonesAction {
    None,
    ConfigSavedSyncZones,
    ConfigSavedSyncZonesWithToast(String, ToastKind),
    ConfigSavedSyncBeauty,
    ConfigSavedRefreshGlass,
    RequestReloadWallpaper,
    RequestRescanDesktop,
    RequestToggleSpatialEdit,
    ShowToast(String, ToastKind),
    SetStatus(String),
}

/// Alias kept for ergonomics across callers.
pub type ZonesEvent = ZonesAction;

/// Cursor feedback returned from [`ZonesView::on_pointer_move`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ZonesCursor {
    #[default]
    Arrow,
    Hand,
    IBeam,
    SizeAll,
    SizeNS,
    SizeWE,
    SizeNWSE,
    SizeNESW,
}

/// Logical desktop DIP rectangle (work-area origin `(0, 0)`).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ZoneRectDip {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl ZoneRectDip {
    #[inline]
    pub const fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Self { x, y, w, h }
    }

    #[inline]
    pub fn right(self) -> f64 {
        self.x + self.w
    }

    #[inline]
    pub fn bottom(self) -> f64 {
        self.y + self.h
    }

    #[inline]
    pub fn center_x(self) -> f64 {
        self.x + self.w * 0.5
    }

    #[inline]
    pub fn center_y(self) -> f64 {
        self.y + self.h * 0.5
    }

    #[inline]
    pub fn overlaps_with_gap(self, other: Self, gap: f64) -> bool {
        self.x < other.right() + gap - 1e-4
            && self.right() + gap - 1e-4 > other.x
            && self.y < other.bottom() + gap - 1e-4
            && self.bottom() + gap - 1e-4 > other.y
    }

    #[inline]
    pub fn round1(self) -> Self {
        Self {
            x: round_tenths(self.x),
            y: round_tenths(self.y),
            w: round_tenths(self.w),
            h: round_tenths(self.h),
        }
    }

    #[inline]
    pub fn clamp_in_work(self, work_w: f64, work_h: f64) -> Self {
        let max_w = work_w.max(1.0);
        let max_h = work_h.max(1.0);
        let w = self.w.clamp(1.0, max_w);
        let h = self.h.clamp(1.0, max_h);
        let x = self.x.clamp(0.0, (max_w - w).max(0.0));
        let y = self.y.clamp(0.0, (max_h - h).max(0.0));
        Self { x, y, w, h }
    }
}

#[inline]
pub fn round_tenths(v: f64) -> f64 {
    if v.is_finite() {
        (v * 10.0).round() / 10.0
    } else {
        0.0
    }
}

/// 8-way resize edge/corner handle identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResizeEdge {
    N,
    S,
    E,
    W,
    NE,
    NW,
    SE,
    SW,
}

impl ResizeEdge {
    pub const ALL: [Self; 8] = [
        Self::NW,
        Self::N,
        Self::NE,
        Self::E,
        Self::SE,
        Self::S,
        Self::SW,
        Self::W,
    ];

    pub const fn cursor(self) -> ZonesCursor {
        match self {
            Self::N | Self::S => ZonesCursor::SizeNS,
            Self::E | Self::W => ZonesCursor::SizeWE,
            Self::NW | Self::SE => ZonesCursor::SizeNWSE,
            Self::NE | Self::SW => ZonesCursor::SizeNESW,
        }
    }
}

/// Magnetic alignment guideline emitted during drag.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SnapGuide {
    Vertical(f64),
    Horizontal(f64),
}

/// Inspector 2×2 grid stepper target field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepperField {
    Cols,
    Rows,
    StartCol,
    StartRow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FloatingBarTarget {
    TopBar,
    Dock,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DragKind {
    ZoneMove(String),
    ZoneResize(String, ResizeEdge),
    TopBar,
    Dock,
    Island,
    Widget(String),
}

#[derive(Debug, Clone)]
pub(crate) struct ActiveDrag {
    pub kind: DragKind,
    pub start_ptr_x: f32,
    pub start_ptr_y: f32,
    pub start_rect: ZoneRectDip,
    pub last_valid: ZoneRectDip,
    pub current_rect: ZoneRectDip,
    pub moved: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct MemberRowHit {
    pub entry_index: usize,
    pub row_rect: Rect,
    pub move_btn_rect: Rect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ToolbarBtn {
    WingAuto,
    FramesToggle,
    AutoAdapt,
    AddZone,
    ReloadWallpaper,
    ResetDefault,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ContextBtn {
    SpatialEdit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum QuickBarBtn {
    SelectTopBar,
    SelectDock,
    SizeMinus,
    SizePlus,
    ToggleOrientation,
    ZeroTilt,
    CenterPos,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InspectorBtn {
    DeleteZone,
    Stepper(StepperField, i32),
    IconPreset(i32),
    HeaderMode(u8),
}

// ---------------------------------------------------------------------------
// Pure Layout, Snap, Anti-Overlap & 8-Way Resize Functions
// ---------------------------------------------------------------------------

#[inline]
fn strip_prefix_ascii_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() >= prefix.len() && s[..prefix.len()].eq_ignore_ascii_case(prefix) {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

/// Resolves a spatial zone or single-tile rectangle from a live host `DesktopLayoutSnapshot`.
/// Compatible with both canonical host IDs (`"spatial::<zone_id>"`) and bare `<zone_id>`,
/// with `Kind` in `{"spatial_zone", "single_tile", "zone", ""}`.
pub fn find_snapshot_zone_rect(
    snapshot: &DesktopLayoutSnapshot,
    zone_id: &str,
    work_w: f64,
    work_h: f64,
) -> Option<ZoneRectDip> {
    snapshot
        .items
        .iter()
        .find(|it| {
            if it.w <= 10.0 || it.h <= 10.0 {
                return false;
            }
            let kind_ok = it.kind.is_empty()
                || it.kind.eq_ignore_ascii_case("spatial_zone")
                || it.kind.eq_ignore_ascii_case("single_tile")
                || it.kind.eq_ignore_ascii_case("zone");
            if !kind_ok {
                return false;
            }
            it.id.eq_ignore_ascii_case(zone_id)
                || strip_prefix_ascii_ci(&it.id, "spatial::")
                    .is_some_and(|rest| rest.eq_ignore_ascii_case(zone_id))
        })
        .map(|it| ZoneRectDip::new(it.x, it.y, it.w, it.h).clamp_in_work(work_w, work_h))
}

/// Resolves a system reserved surface (`TopBar` / `DynamicIsland` / `Dock`) from a host snapshot.
/// Accepts canonical `"system:*"` IDs as well as legacy aliases when `Kind` is `"system_reserved"` or `""`.
pub fn find_snapshot_system_rect(
    snapshot: &DesktopLayoutSnapshot,
    aliases: &[&str],
    work_w: f64,
    work_h: f64,
) -> Option<ZoneRectDip> {
    snapshot
        .items
        .iter()
        .find(|it| {
            if it.w <= 8.0 || it.h <= 8.0 {
                return false;
            }
            let kind_ok = it.kind.is_empty() || it.kind.eq_ignore_ascii_case("system_reserved");
            kind_ok && aliases.iter().any(|alias| it.id.eq_ignore_ascii_case(alias))
        })
        .map(|it| ZoneRectDip::new(it.x, it.y, it.w, it.h).clamp_in_work(work_w, work_h))
}

/// Resolves a built-in widget rectangle from a host snapshot.
/// Compatible with both canonical `"widget:<id>"` and bare `<id>`, with `Kind` in `{"builtin_widget", ""}`.
pub fn find_snapshot_builtin_widget_rect(
    snapshot: &DesktopLayoutSnapshot,
    widget_id: &str,
    work_w: f64,
    work_h: f64,
) -> Option<ZoneRectDip> {
    snapshot
        .items
        .iter()
        .find(|it| {
            if it.w <= 8.0 || it.h <= 8.0 {
                return false;
            }
            let kind_ok = it.kind.is_empty() || it.kind.eq_ignore_ascii_case("builtin_widget");
            if !kind_ok {
                return false;
            }
            it.id.eq_ignore_ascii_case(widget_id)
                || strip_prefix_ascii_ci(&it.id, "widget:")
                    .is_some_and(|rest| rest.eq_ignore_ascii_case(widget_id))
        })
        .map(|it| ZoneRectDip::new(it.x, it.y, it.w, it.h).clamp_in_work(work_w, work_h))
}

/// Extracts all live `custom_widget` rectangles from a host snapshot so custom widgets
/// are preserved and mirrored on the preview canvas.
pub fn snapshot_custom_widget_rects(
    snapshot: &DesktopLayoutSnapshot,
    work_w: f64,
    work_h: f64,
) -> Vec<(String, ZoneRectDip)> {
    snapshot
        .items
        .iter()
        .filter(|it| it.kind.eq_ignore_ascii_case("custom_widget") && it.w > 8.0 && it.h > 8.0)
        .map(|it| {
            let label = strip_prefix_ascii_ci(&it.id, "custom_widget:")
                .unwrap_or(&it.id)
                .trim();
            let display = if label.is_empty() {
                "自定义组件".to_string()
            } else {
                label.to_string()
            };
            (
                display,
                ZoneRectDip::new(it.x, it.y, it.w, it.h).clamp_in_work(work_w, work_h),
            )
        })
        .collect()
}

/// Computes a zone's logical desktop DIP rectangle with SSOT priority:
/// 1. Explicit custom `FreeX/Y/W/H` when `CustomPosition == true`
/// 2. Live `QueryDesktopLayout` host snapshot item
/// 3. Offline fallback with `18px/18px` margins on a `16×10` logical grid.
pub fn compute_zone_rect_dip(
    zone: &ZoneModel,
    work_w: f64,
    work_h: f64,
    snapshot: Option<&DesktopLayoutSnapshot>,
) -> ZoneRectDip {
    if zone.custom_position {
        if let (Some(x), Some(y), Some(w), Some(h)) =
            (zone.free_x, zone.free_y, zone.free_w, zone.free_h)
        {
            return ZoneRectDip::new(x, y, w.max(MIN_ZONE_W_DIP), h.max(MIN_ZONE_H_DIP))
                .clamp_in_work(work_w, work_h);
        }
    }

    if let Some(snap) = snapshot {
        if let Some(rect) = find_snapshot_zone_rect(snap, &zone.id, work_w, work_h) {
            return rect;
        }
    }

    let inner_w = (work_w - OFFLINE_MARGIN_X * 2.0).max(200.0);
    let inner_h = (work_h - OFFLINE_MARGIN_Y * 2.0).max(160.0);
    let cell_w = inner_w / 16.0;
    let cell_h = inner_h / 10.0;
    let gap = 8.0;

    let col = zone.start_col.clamp(0, 15) as f64;
    let row = zone.start_row.clamp(0, 9) as f64;
    let cols = zone.cols.clamp(1, 16) as f64;
    let rows = zone.rows.clamp(1, 10) as f64;

    let x = OFFLINE_MARGIN_X + col * cell_w;
    let y = OFFLINE_MARGIN_Y + row * cell_h;
    let w = (cols * cell_w - gap).max(MIN_ZONE_W_DIP);
    let h = (rows * cell_h - gap).max(MIN_ZONE_H_DIP);
    ZoneRectDip::new(x, y, w, h).clamp_in_work(work_w, work_h)
}

/// Applies magnetic snapping to work-area edges/center and peer rectangle edges/centers.
pub fn snap_rect_to_targets(
    candidate: ZoneRectDip,
    work_w: f64,
    work_h: f64,
    peers: &[ZoneRectDip],
    tolerance: f64,
) -> (ZoneRectDip, Vec<SnapGuide>) {
    let mut x_anchors = vec![
        0.0,
        OFFLINE_MARGIN_X,
        work_w * 0.5,
        (work_w - OFFLINE_MARGIN_X).max(0.0),
        work_w,
    ];
    let mut y_anchors = vec![
        0.0,
        OFFLINE_MARGIN_Y,
        work_h * 0.5,
        (work_h - OFFLINE_MARGIN_Y).max(0.0),
        work_h,
    ];
    for p in peers {
        x_anchors.push(p.x);
        x_anchors.push(p.center_x());
        x_anchors.push(p.right());
        x_anchors.push(p.right() + COLLISION_GAP_DIP);
        x_anchors.push(p.x - COLLISION_GAP_DIP);
        y_anchors.push(p.y);
        y_anchors.push(p.center_y());
        y_anchors.push(p.bottom());
        y_anchors.push(p.bottom() + COLLISION_GAP_DIP);
        y_anchors.push(p.y - COLLISION_GAP_DIP);
    }

    let mut out = candidate;
    let mut guides = Vec::new();

    let mut best_dx: Option<(f64, f64)> = None;
    let x_edges = [candidate.x, candidate.center_x(), candidate.right()];
    for &anchor in &x_anchors {
        for &edge in &x_edges {
            let delta = anchor - edge;
            if delta.abs() <= tolerance {
                let better = best_dx.map_or(true, |(cur, _)| delta.abs() < cur.abs());
                if better {
                    best_dx = Some((delta, anchor));
                }
            }
        }
    }
    if let Some((dx, line_x)) = best_dx {
        out.x += dx;
        guides.push(SnapGuide::Vertical(line_x));
    }

    let mut best_dy: Option<(f64, f64)> = None;
    let y_edges = [candidate.y, candidate.center_y(), candidate.bottom()];
    for &anchor in &y_anchors {
        for &edge in &y_edges {
            let delta = anchor - edge;
            if delta.abs() <= tolerance {
                let better = best_dy.map_or(true, |(cur, _)| delta.abs() < cur.abs());
                if better {
                    best_dy = Some((delta, anchor));
                }
            }
        }
    }
    if let Some((dy, line_y)) = best_dy {
        out.y += dy;
        guides.push(SnapGuide::Horizontal(line_y));
    }

    (out.clamp_in_work(work_w, work_h), guides)
}

/// Resolves free-drag overlap with `4 DIP` clearance and single-axis sliding fallback.
/// Returns `(resolved_rect, collided)`.
pub fn resolve_drag_overlap(
    desired: ZoneRectDip,
    last_valid: ZoneRectDip,
    obstacles: &[ZoneRectDip],
    work_w: f64,
    work_h: f64,
    gap: f64,
) -> (ZoneRectDip, bool) {
    let clamped = desired.clamp_in_work(work_w, work_h);
    let hits = |r: ZoneRectDip| obstacles.iter().any(|o| r.overlaps_with_gap(*o, gap));
    if !hits(clamped) {
        return (clamped, false);
    }

    // Attempt single-axis sliding along X or Y so dragging along an obstacle feels silky smooth.
    let slide_x = ZoneRectDip::new(clamped.x, last_valid.y, clamped.w, clamped.h)
        .clamp_in_work(work_w, work_h);
    let slide_y = ZoneRectDip::new(last_valid.x, clamped.y, clamped.w, clamped.h)
        .clamp_in_work(work_w, work_h);
    let x_ok = !hits(slide_x);
    let y_ok = !hits(slide_y);

    match (x_ok, y_ok) {
        (true, false) => (slide_x, true),
        (false, true) => (slide_y, true),
        (true, true) => {
            let dx = (slide_x.x - clamped.x).hypot(slide_x.y - clamped.y);
            let dy = (slide_y.x - clamped.x).hypot(slide_y.y - clamped.y);
            if dx <= dy {
                (slide_x, true)
            } else {
                (slide_y, true)
            }
        }
        (false, false) => (last_valid.clamp_in_work(work_w, work_h), true),
    }
}

/// Computes an 8-way resize rectangle clamped to minimum `120×84` DIP and work area bounds,
/// while preserving the anchored opposite edges and enforcing `4 DIP` obstacle clearance.
pub fn apply_resize_edge(
    start: ZoneRectDip,
    edge: ResizeEdge,
    dx: f64,
    dy: f64,
    work_w: f64,
    work_h: f64,
    obstacles: &[ZoneRectDip],
    last_valid: ZoneRectDip,
) -> (ZoneRectDip, bool) {
    let mut left = start.x;
    let mut top = start.y;
    let mut right = start.right();
    let mut bottom = start.bottom();

    match edge {
        ResizeEdge::W | ResizeEdge::NW | ResizeEdge::SW => {
            left = (start.x + dx).clamp(0.0, right - MIN_ZONE_W_DIP);
        }
        _ => {}
    }
    match edge {
        ResizeEdge::E | ResizeEdge::NE | ResizeEdge::SE => {
            right = (start.right() + dx).clamp(left + MIN_ZONE_W_DIP, work_w.max(MIN_ZONE_W_DIP));
        }
        _ => {}
    }
    match edge {
        ResizeEdge::N | ResizeEdge::NW | ResizeEdge::NE => {
            top = (start.y + dy).clamp(0.0, bottom - MIN_ZONE_H_DIP);
        }
        _ => {}
    }
    match edge {
        ResizeEdge::S | ResizeEdge::SW | ResizeEdge::SE => {
            bottom = (start.bottom() + dy).clamp(top + MIN_ZONE_H_DIP, work_h.max(MIN_ZONE_H_DIP));
        }
        _ => {}
    }

    let candidate = ZoneRectDip::new(
        left,
        top,
        (right - left).max(MIN_ZONE_W_DIP),
        (bottom - top).max(MIN_ZONE_H_DIP),
    );
    let collided = obstacles
        .iter()
        .any(|o| candidate.overlaps_with_gap(*o, COLLISION_GAP_DIP));
    if collided {
        (last_valid, true)
    } else {
        (candidate, false)
    }
}

/// Applies an inspector 2×2 grid stepper delta to a [`ZoneModel`].
pub fn apply_inspector_stepper(zone: &mut ZoneModel, field: StepperField, delta: i32) -> bool {
    let before = (zone.cols, zone.rows, zone.start_col, zone.start_row, zone.auto_size);
    match field {
        StepperField::Cols => {
            zone.cols = (zone.cols + delta).clamp(1, 12);
            zone.auto_size = false;
        }
        StepperField::Rows => {
            zone.rows = (zone.rows + delta).clamp(1, 10);
            zone.auto_size = false;
        }
        StepperField::StartCol => {
            zone.start_col = (zone.start_col + delta).clamp(0, 15);
            zone.custom_position = false;
            zone.free_x = None;
            zone.free_y = None;
            zone.free_w = None;
            zone.free_h = None;
        }
        StepperField::StartRow => {
            zone.start_row = (zone.start_row + delta).clamp(0, 9);
            zone.custom_position = false;
            zone.free_x = None;
            zone.free_y = None;
            zone.free_w = None;
            zone.free_h = None;
        }
    }
    before != (zone.cols, zone.rows, zone.start_col, zone.start_row, zone.auto_size)
}

/// Persists a trimmed zone rename into `ConfigStore`. Returns `true` if the name changed.
pub fn commit_zone_rename(store: &mut ConfigStore, zone_id: &str, new_name: &str) -> bool {
    let trimmed = new_name.trim();
    if trimmed.is_empty() {
        return false;
    }
    let Some(mut zone) = store
        .zones()
        .into_iter()
        .find(|z| z.id.eq_ignore_ascii_case(zone_id))
    else {
        return false;
    };
    if zone.name == trimmed {
        return false;
    }
    zone.name = trimmed.to_string();
    store.upsert_zone(&zone);
    true
}

pub(crate) fn infer_theme_mode(palette: &ThemePalette) -> ThemeMode {
    if palette.is_light() {
        ThemeMode::LumeLight
    } else if palette.top_dome_sheen_top.a > 0.01 {
        ThemeMode::LumeGlass
    } else {
        ThemeMode::LumeDark
    }
}

// ---------------------------------------------------------------------------
// ZonesView State Machine
// ---------------------------------------------------------------------------

pub struct ZonesView {
    pub(crate) zones: Vec<ZoneModel>,
    pub(crate) selected_zone_id: Option<String>,
    pub(crate) search_query: String,
    pub(crate) snapshot: Option<DesktopLayoutSnapshot>,
    pub(crate) work_w: f64,
    pub(crate) work_h: f64,
    pub(crate) dpi_x: f64,

    // Cached layout frames
    pub(crate) last_bounds: Rect,
    pub(crate) left_rect: Rect,
    pub(crate) inspector_rect: Rect,
    pub(crate) canvas_outer_rect: Rect,
    pub(crate) canvas_stage_rect: Rect,

    // Top toolbar
    pub(crate) style_dropdown: DropdownState,
    pub(crate) toolbar_btn_rects: Vec<(ToolbarBtn, Rect)>,
    pub(crate) hovered_toolbar: Option<ToolbarBtn>,
    pub(crate) pressed_toolbar: Option<ToolbarBtn>,

    // Canvas interaction
    pub(crate) drag: Option<ActiveDrag>,
    pub(crate) snap_guides: Vec<SnapGuide>,
    pub(crate) drag_collided: bool,
    pub(crate) hovered_zone_id: Option<String>,
    pub(crate) hovered_resize: Option<(String, ResizeEdge)>,
    pub(crate) hovered_floating: Option<String>,
    pub(crate) live_zone_rects: HashMap<String, ZoneRectDip>,

    // Outside context bar & bottom floating quick-adjust bar
    pub(crate) context_btn_rects: Vec<(ContextBtn, Rect)>,
    pub(crate) hovered_context: Option<ContextBtn>,
    pub(crate) floating_target: FloatingBarTarget,
    pub(crate) quick_btn_rects: Vec<(QuickBarBtn, Rect)>,
    pub(crate) hovered_quick: Option<QuickBarBtn>,
    pub(crate) tilt_slider: LumeSlider,
    pub(crate) tilt_slider_rect: Rect,
    pub(crate) last_tilt_ipc: Option<Instant>,

    // Inspector state
    pub(crate) name_input: TextInputState,
    pub(crate) name_input_rect: Rect,
    pub(crate) name_hovered: bool,
    pub(crate) auto_size_switch: LumeSwitch,
    pub(crate) auto_size_rect: Rect,
    pub(crate) auto_size_hovered: bool,
    pub(crate) icon_slider: LumeSlider,
    pub(crate) icon_slider_rect: Rect,
    pub(crate) inspector_btn_rects: Vec<(InspectorBtn, Rect)>,
    pub(crate) hovered_inspector: Option<InspectorBtn>,
    pub(crate) inspector_scroll: ScrollView,
    pub(crate) inspector_viewport: Rect,
    pub(crate) visible_members: Vec<MemberRowHit>,
    pub(crate) hovered_member_row: Option<usize>,
    pub(crate) hovered_member_move: Option<usize>,
    pub(crate) member_move_dropdown: DropdownState,
    pub(crate) member_move_entry_path: Option<String>,
    pub(crate) member_move_zone_ids: Vec<String>,
}

impl ZonesView {
    pub fn new(store: &ConfigStore) -> Self {
        let style_opts: Vec<String> = BORDER_STYLES.iter().map(|(_, lbl)| (*lbl).to_string()).collect();
        let cur_skin = resolve_zone_border_skin(store);
        let style_idx = BORDER_STYLES
            .iter()
            .position(|(k, _)| *k == cur_skin)
            .unwrap_or(0);

        let mut view = Self {
            zones: Vec::new(),
            selected_zone_id: None,
            search_query: String::new(),
            snapshot: None,
            work_w: DEFAULT_WORK_W,
            work_h: DEFAULT_WORK_H,
            dpi_x: 1.0,
            last_bounds: Rect::ZERO,
            left_rect: Rect::ZERO,
            inspector_rect: Rect::ZERO,
            canvas_outer_rect: Rect::ZERO,
            canvas_stage_rect: Rect::ZERO,
            style_dropdown: DropdownState::new(style_opts, style_idx),
            toolbar_btn_rects: Vec::with_capacity(6),
            hovered_toolbar: None,
            pressed_toolbar: None,
            drag: None,
            snap_guides: Vec::new(),
            drag_collided: false,
            hovered_zone_id: None,
            hovered_resize: None,
            hovered_floating: None,
            live_zone_rects: HashMap::new(),
            context_btn_rects: Vec::with_capacity(4),
            hovered_context: None,
            floating_target: FloatingBarTarget::TopBar,
            quick_btn_rects: Vec::with_capacity(7),
            hovered_quick: None,
            tilt_slider: LumeSlider::new(-45.0, 45.0, 1.0, 0.0),
            tilt_slider_rect: Rect::ZERO,
            last_tilt_ipc: None,
            name_input: TextInputState::new("输入分区名称...").with_max_chars(32),
            name_input_rect: Rect::ZERO,
            name_hovered: false,
            auto_size_switch: LumeSwitch::new(true),
            auto_size_rect: Rect::ZERO,
            auto_size_hovered: false,
            icon_slider: LumeSlider::new(22.0, 52.0, 2.0, 36.0),
            icon_slider_rect: Rect::ZERO,
            inspector_btn_rects: Vec::with_capacity(16),
            hovered_inspector: None,
            inspector_scroll: ScrollView::new(),
            inspector_viewport: Rect::ZERO,
            visible_members: Vec::new(),
            hovered_member_row: None,
            hovered_member_move: None,
            member_move_dropdown: DropdownState::new(Vec::new(), 0),
            member_move_entry_path: None,
            member_move_zone_ids: Vec::new(),
        };
        view.sync_from_store(store, None, &[]);
        view
    }

    pub fn sync_from_store(
        &mut self,
        store: &ConfigStore,
        snapshot: Option<DesktopLayoutSnapshot>,
        _entries: &[DesktopEntry],
    ) {
        if let Some(snap) = snapshot {
            if snap.work_width > 100.0 && snap.work_height > 100.0 {
                self.work_w = snap.work_width;
                self.work_h = snap.work_height;
            }
            if snap.dpi_x > 0.2 {
                self.dpi_x = snap.dpi_x;
            }
            self.snapshot = Some(snap);
        }

        self.zones = store.zones();
        let skin = resolve_zone_border_skin(store);
        if let Some(idx) = BORDER_STYLES.iter().position(|(k, _)| *k == skin) {
            self.style_dropdown.selected = idx;
        }

        let still_exists = self.selected_zone_id.as_deref().is_some_and(|id| {
            self.zones.iter().any(|z| z.id.eq_ignore_ascii_case(id))
        });
        if !still_exists {
            self.selected_zone_id = self
                .zones
                .iter()
                .find(|z| !z.id.eq_ignore_ascii_case("system"))
                .or_else(|| self.zones.first())
                .map(|z| z.id.clone());
        }

        self.sync_inspector_widgets(store);
        self.sync_tilt_slider_from_store(store);
    }

    pub(crate) fn sync_inspector_widgets(&mut self, _store: &ConfigStore) {
        if let Some(zone) = self.selected_zone().cloned() {
            if !self.name_input.focused && self.name_input.text != zone.name {
                self.name_input.set_text(zone.name);
            }
            self.auto_size_switch.set_checked(zone.auto_size);
            let slider_val = if zone.bento_icon_size <= 0 {
                36.0
            } else {
                zone.bento_icon_size as f32
            };
            if !self.icon_slider.dragging {
                self.icon_slider.set_value(slider_val);
            }
        }
    }

    pub(crate) fn sync_tilt_slider_from_store(&mut self, store: &ConfigStore) {
        if self.tilt_slider.dragging {
            return;
        }
        let deg = match self.floating_target {
            FloatingBarTarget::TopBar => store.get_f64(("TopSystemBar", "TiltAngle"), 0.0),
            FloatingBarTarget::Dock => store.get_f64(("Dock", "TiltAngle"), 0.0),
        };
        self.tilt_slider.set_value(deg.clamp(-45.0, 45.0) as f32);
    }

    pub(crate) fn active_border_skin(&self) -> &'static str {
        BORDER_STYLES
            .get(self.style_dropdown.selected)
            .map(|(k, _)| *k)
            .unwrap_or("liquid")
    }

    pub(crate) fn selected_zone(&self) -> Option<&ZoneModel> {
        let id = self.selected_zone_id.as_deref()?;
        self.zones.iter().find(|z| z.id.eq_ignore_ascii_case(id))
    }

    pub(crate) fn select_zone(&mut self, id: &str, store: &ConfigStore) {
        if self
            .selected_zone_id
            .as_deref()
            .is_some_and(|cur| cur.eq_ignore_ascii_case(id))
        {
            return;
        }
        self.selected_zone_id = Some(id.to_string());
        self.inspector_scroll.jump_to(0.0);
        self.member_move_dropdown.close();
        self.name_input.focused = false;
        self.sync_inspector_widgets(store);
    }

    pub fn set_search_query(&mut self, q: &str) {
        let trimmed = q.trim();
        if self.search_query != trimmed {
            self.search_query = trimmed.to_string();
        }
    }

    pub fn active_ime_input_mut(&mut self) -> Option<(&mut TextInputState, Rect)> {
        if self.name_input.focused && !self.name_input_rect.is_empty() {
            Some((&mut self.name_input, self.name_input_rect))
        } else {
            None
        }
    }

    pub fn is_dragging(&self) -> bool {
        self.drag.is_some()
            || self.tilt_slider.dragging
            || self.icon_slider.dragging
            || self.inspector_scroll.dragging_thumb
            || self.name_input.dragging_select
    }

    pub fn has_active_animations(&self) -> bool {
        let sw_target = if self.auto_size_switch.checked { 1.0 } else { 0.0 };
        let switch_active = (sw_target - self.auto_size_switch.anim_t).abs() >= 0.004;
        let scroll_active = (self.inspector_scroll.target_y - self.inspector_scroll.scroll_y).abs()
            >= ScrollView::STOP_EPSILON_PX;
        switch_active || scroll_active
    }

    pub fn needs_caret_blink(&self) -> bool {
        self.name_input.focused && !self.name_input.ime_composing
    }

    pub fn step_caret_blink(&mut self, dt_sec: f32) -> bool {
        self.name_input.step_caret_blink(dt_sec)
    }

    pub fn on_mouse_leave(&mut self) -> bool {
        let had = self.hovered_toolbar.is_some()
            || self.hovered_zone_id.is_some()
            || self.hovered_resize.is_some()
            || self.hovered_floating.is_some()
            || self.hovered_context.is_some()
            || self.hovered_quick.is_some()
            || self.name_hovered
            || self.auto_size_hovered
            || self.hovered_inspector.is_some()
            || self.hovered_member_row.is_some()
            || self.hovered_member_move.is_some()
            || (self.tilt_slider.hovered && !self.tilt_slider.dragging)
            || (self.icon_slider.hovered && !self.icon_slider.dragging)
            || (self.inspector_scroll.scrollbar_hovered && !self.inspector_scroll.dragging_thumb)
            || self.style_dropdown.trigger_hovered
            || self.member_move_dropdown.trigger_hovered;

        self.hovered_toolbar = None;
        self.hovered_zone_id = None;
        self.hovered_resize = None;
        self.hovered_floating = None;
        self.hovered_context = None;
        self.hovered_quick = None;
        self.name_hovered = false;
        self.auto_size_hovered = false;
        self.hovered_inspector = None;
        self.hovered_member_row = None;
        self.hovered_member_move = None;
        self.tilt_slider.hovered = self.tilt_slider.dragging;
        self.icon_slider.hovered = self.icon_slider.dragging;
        self.inspector_scroll.scrollbar_hovered = self.inspector_scroll.dragging_thumb;
        self.style_dropdown.trigger_hovered = false;
        self.member_move_dropdown.trigger_hovered = false;
        had
    }

    pub fn cancel_rename(&mut self) {
        if !self.name_input.focused {
            return;
        }
        self.name_input.focused = false;
        self.name_input.dragging_select = false;
        self.name_input.handle_ime_end();
        if let Some(z) = self.selected_zone() {
            self.name_input.set_text(z.name.clone());
        }
    }

    pub fn step_animation(&mut self, dt_sec: f32) -> bool {
        let mut animating = false;
        if self.auto_size_switch.step(dt_sec) {
            animating = true;
        }
        if self.inspector_scroll.step_animation(dt_sec) {
            animating = true;
        }
        animating
    }

    pub fn has_open_overlay(&self) -> bool {
        self.style_dropdown.open || self.member_move_dropdown.open
    }

    pub fn paint(
        &mut self,
        painter: &mut FramePainter<'_>,
        bounds: Rect,
        palette: &ThemePalette,
        store: &ConfigStore,
        entries: &[DesktopEntry],
        wallpaper_bmp: Option<&ID2D1Bitmap1>,
    ) {
        self.last_bounds = bounds;
        if bounds.is_empty() {
            return;
        }

        let (left_rect, inspector_rect) = compute_split_rects(bounds);
        self.left_rect = left_rect;
        self.inspector_rect = inspector_rect;

        self.paint_canvas_workbench(painter, self.left_rect, palette, store, entries, wallpaper_bmp);
        self.paint_inspector_panel(painter, self.inspector_rect, palette, store, entries);
    }

    pub fn paint_overlays(&mut self, painter: &mut FramePainter<'_>, palette: &ThemePalette) {
        let mode = infer_theme_mode(palette);
        if self.style_dropdown.open {
            self.style_dropdown
                .paint_overlay(painter, self.last_bounds, mode, palette);
        }
        if self.member_move_dropdown.open {
            self.member_move_dropdown
                .paint_overlay(painter, self.last_bounds, mode, palette);
        }
    }

    pub fn on_pointer_move(
        &mut self,
        x: f32,
        y: f32,
        alt_held: bool,
        store: &mut ConfigStore,
    ) -> (ZonesCursor, ZonesAction) {
        if self.style_dropdown.open {
            self.style_dropdown.on_pointer_move(self.last_bounds, x, y);
            return (ZonesCursor::Hand, ZonesAction::None);
        }
        if self.member_move_dropdown.open {
            self.member_move_dropdown
                .on_pointer_move(self.last_bounds, x, y);
            return (ZonesCursor::Hand, ZonesAction::None);
        }

        if self.drag.is_some() || self.tilt_slider.dragging {
            return self.on_canvas_pointer_move(x, y, alt_held, store);
        }
        if self.icon_slider.dragging
            || self.inspector_scroll.dragging_thumb
            || self.name_input.dragging_select
        {
            return self.on_inspector_pointer_move(x, y, store);
        }

        if self.inspector_rect.contains(x, y) {
            self.hovered_toolbar = None;
            self.hovered_context = None;
            self.hovered_quick = None;
            self.hovered_zone_id = None;
            self.hovered_resize = None;
            self.hovered_floating = None;
            self.on_inspector_pointer_move(x, y, store)
        } else {
            self.hovered_inspector = None;
            self.hovered_member_row = None;
            self.hovered_member_move = None;
            self.name_hovered = false;
            self.auto_size_hovered = false;
            self.inspector_scroll.scrollbar_hovered = false;
            self.on_canvas_pointer_move(x, y, alt_held, store)
        }
    }

    pub fn on_pointer_down(
        &mut self,
        x: f32,
        y: f32,
        alt_held: bool,
        double_click: bool,
        store: &mut ConfigStore,
        entries: &[DesktopEntry],
    ) -> ZonesAction {
        if self.style_dropdown.open {
            return self.handle_style_dropdown_down(x, y, store);
        }
        if self.member_move_dropdown.open {
            return self.handle_member_dropdown_down(x, y, store);
        }

        // Clicking outside the zone name input commits any pending rename first.
        let mut blur_action = ZonesAction::None;
        if self.name_input.focused && !self.name_input_rect.contains(x, y) {
            blur_action = self.blur_inputs(store);
        }

        let act = if self.inspector_rect.contains(x, y) {
            self.on_inspector_pointer_down(x, y, double_click, store, entries)
        } else {
            self.on_canvas_pointer_down(x, y, alt_held, store)
        };

        if act != ZonesAction::None {
            act
        } else {
            blur_action
        }
    }

    pub fn on_pointer_up(
        &mut self,
        x: f32,
        y: f32,
        store: &mut ConfigStore,
    ) -> ZonesAction {
        self.pressed_toolbar = None;
        self.name_input.on_pointer_up();
        self.inspector_scroll.on_pointer_up();

        if self.icon_slider.on_pointer_up() {
            return self.commit_inspector_icon_size(store);
        }
        let canvas_act = self.on_canvas_pointer_up(x, y, store);
        if canvas_act != ZonesAction::None {
            return canvas_act;
        }
        ZonesAction::None
    }

    pub fn on_wheel(
        &mut self,
        x: f32,
        y: f32,
        delta_lines: f32,
        _shift_held: bool,
        _store: &mut ConfigStore,
    ) -> ZonesAction {
        if self.inspector_rect.contains(x, y) || self.inspector_viewport.contains(x, y) {
            self.inspector_scroll.on_wheel(delta_lines);
        }
        ZonesAction::None
    }

    pub fn blur_inputs(&mut self, store: &mut ConfigStore) -> ZonesAction {
        if !self.name_input.focused {
            return ZonesAction::None;
        }
        self.name_input.focused = false;
        self.name_input.dragging_select = false;
        self.name_input.handle_ime_end();
        let Some(zone_id) = self.selected_zone_id.clone() else {
            return ZonesAction::None;
        };
        if commit_zone_rename(store, &zone_id, &self.name_input.text) {
            self.zones = store.zones();
            if store.save_atomic().is_ok() {
                return ZonesAction::ConfigSavedSyncZones;
            }
        } else if let Some(z) = self.selected_zone() {
            self.name_input.set_text(z.name.clone());
        }
        ZonesAction::None
    }
}

// ---------------------------------------------------------------------------
// Headless Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn drag_overlap_enforces_4dip_clearance_and_single_axis_sliding() {
        let obstacle = ZoneRectDip::new(300.0, 100.0, 200.0, 160.0);
        let last_valid = ZoneRectDip::new(80.0, 100.0, 200.0, 160.0);

        // Diagonal drag into obstacle: X collides (280 + 200 = 480 > 300), Y-only slide stays clear.
        let desired = ZoneRectDip::new(260.0, 130.0, 200.0, 160.0);
        let (resolved, collided) = resolve_drag_overlap(
            desired,
            last_valid,
            &[obstacle],
            1920.0,
            1040.0,
            COLLISION_GAP_DIP,
        );
        assert!(collided);
        assert!((resolved.x - last_valid.x).abs() < 1e-4);
        assert!((resolved.y - 130.0).abs() < 1e-4);
        assert!(!resolved.overlaps_with_gap(obstacle, COLLISION_GAP_DIP));

        // 2 DIP clearance is still rejected (must be >= 4 DIP).
        let too_close = ZoneRectDip::new(98.0, 100.0, 200.0, 160.0);
        assert!(too_close.overlaps_with_gap(obstacle, COLLISION_GAP_DIP));
        let exact_clear = ZoneRectDip::new(95.0, 100.0, 200.0, 160.0);
        assert!(!exact_clear.overlaps_with_gap(obstacle, COLLISION_GAP_DIP));
    }

    #[test]
    fn magnetic_snap_aligns_edges_and_emits_guides() {
        let peer = ZoneRectDip::new(400.0, 120.0, 240.0, 180.0);
        let candidate = ZoneRectDip::new(405.0, 309.0, 200.0, 140.0);
        let (snapped, guides) =
            snap_rect_to_targets(candidate, 1920.0, 1040.0, &[peer], SNAP_TOLERANCE_DIP);

        assert!((snapped.x - 400.0).abs() < 1e-4);
        assert!((snapped.y - 304.0).abs() < 1e-4); // snaps to peer.bottom + 4 DIP
        assert!(guides.contains(&SnapGuide::Vertical(400.0)));
        assert!(guides.contains(&SnapGuide::Horizontal(304.0)));
    }

    #[test]
    fn resize_8way_clamps_min_120x84_preserving_opposite_anchor() {
        let start = ZoneRectDip::new(200.0, 150.0, 240.0, 180.0);
        // Drag NW handle far past SE corner: SE anchor (440, 330) must stay locked.
        let (nw, collided) = apply_resize_edge(
            start,
            ResizeEdge::NW,
            300.0,
            300.0,
            1920.0,
            1040.0,
            &[],
            start,
        );
        assert!(!collided);
        assert!((nw.w - MIN_ZONE_W_DIP).abs() < 1e-4);
        assert!((nw.h - MIN_ZONE_H_DIP).abs() < 1e-4);
        assert!((nw.right() - start.right()).abs() < 1e-4);
        assert!((nw.bottom() - start.bottom()).abs() < 1e-4);

        // Drag SE handle negative: NW anchor (200, 150) stays locked.
        let (se, _) = apply_resize_edge(
            start,
            ResizeEdge::SE,
            -500.0,
            -500.0,
            1920.0,
            1040.0,
            &[],
            start,
        );
        assert!((se.x - 200.0).abs() < 1e-4);
        assert!((se.y - 150.0).abs() < 1e-4);
        assert!((se.w - MIN_ZONE_W_DIP).abs() < 1e-4);
        assert!((se.h - MIN_ZONE_H_DIP).abs() < 1e-4);
    }

    #[test]
    fn inspector_steppers_and_zone_rename_persist_to_store() {
        let mut store = ConfigStore::load_from(PathBuf::from(
            std::env::temp_dir().join("deskpilot_zones_test_nonexistent.json"),
        ));
        store.reset_zones_to_default();

        let mut dev = store
            .zones()
            .into_iter()
            .find(|z| z.id == "dev")
            .expect("default dev zone");
        assert!(dev.auto_size);
        assert!(apply_inspector_stepper(&mut dev, StepperField::Cols, 1));
        assert_eq!(dev.cols, 5);
        assert!(!dev.auto_size);
        assert!(apply_inspector_stepper(&mut dev, StepperField::StartRow, -1));
        assert_eq!(dev.start_row, 5);

        assert!(commit_zone_rename(&mut store, "dev", "  AI 研发核心区  "));
        let updated = store
            .zones()
            .into_iter()
            .find(|z| z.id == "dev")
            .expect("renamed dev zone");
        assert_eq!(updated.name, "AI 研发核心区");
    }

    #[test]
    fn zone_rect_priority_prefers_free_then_snapshot_then_offline_18px() {
        let mut z = ZoneModel {
            id: "dev".to_string(),
            start_col: 0,
            start_row: 0,
            cols: 4,
            rows: 3,
            ..Default::default()
        };
        let offline = compute_zone_rect_dip(&z, 1920.0, 1040.0, None);
        assert!((offline.x - OFFLINE_MARGIN_X).abs() < 1e-4);
        assert!((offline.y - OFFLINE_MARGIN_Y).abs() < 1e-4);

        let snap = DesktopLayoutSnapshot {
            work_width: 1920.0,
            work_height: 1040.0,
            items: vec![crate::ipc_client::DesktopLayoutItem {
                id: "dev".to_string(),
                kind: "zone".to_string(),
                x: 50.0,
                y: 60.0,
                w: 320.0,
                h: 220.0,
            }],
            ..Default::default()
        };
        let from_snap = compute_zone_rect_dip(&z, 1920.0, 1040.0, Some(&snap));
        assert!((from_snap.x - 50.0).abs() < 1e-4);

        z.custom_position = true;
        z.free_x = Some(123.44);
        z.free_y = Some(88.66);
        z.free_w = Some(260.0);
        z.free_h = Some(180.0);
        let from_free = compute_zone_rect_dip(&z, 1920.0, 1040.0, Some(&snap)).round1();
        assert!((from_free.x - 123.4).abs() < 1e-4);
        assert!((from_free.y - 88.7).abs() < 1e-4);
    }

    #[test]
    fn border_style_dropdown_updates_zone_frame_style_and_preserves_dock_style() {
        let tmp = std::env::temp_dir().join(format!(
            "deskpilot_zones_border_test_{}.json",
            std::process::id()
        ));
        let mut store = ConfigStore::load_from(tmp.clone());
        store.set_bool("ShowDesktopZoneFrames", false);
        store.set_str(("Dock", "Style"), "reflection");

        let mut view = ZonesView::new(&store);
        view.last_bounds = Rect::new(0.0, 0.0, 1100.0, 720.0);

        for (idx, &(expected_key, _)) in BORDER_STYLES.iter().enumerate() {
            store.set_bool("ShowDesktopZoneFrames", false);
            view.style_dropdown.trigger_rect = Rect::new(16.0, 16.0, 108.0, 32.0);
            view.style_dropdown.open = true;

            let popup = view.style_dropdown.popup_rect(view.last_bounds);
            let click_x = popup.center_x();
            let click_y = popup.y
                + crate::widgets::DropdownState::POPUP_PAD
                + (idx as f32 + 0.5) * crate::widgets::DropdownState::ITEM_HEIGHT;

            let act = view.on_pointer_down(click_x, click_y, false, false, &mut store, &[]);
            assert_eq!(act, ZonesAction::ConfigSavedRefreshGlass);
            assert_eq!(store.get_str("ZoneFrameStyle", ""), expected_key);
            assert!(store.get_bool("ShowDesktopZoneFrames", false));
            assert_eq!(store.get_str(("Dock", "Style"), ""), "reflection");
            assert_eq!(view.active_border_skin(), expected_key);
        }

        let _ = std::fs::remove_file(&tmp);
        let _ = std::fs::remove_file(tmp.with_extension("json.bak"));
    }

    #[test]
    fn border_style_alias_normalization_and_fallback_to_effective_global_skin() {
        assert_eq!(normalize_zone_border_skin("hairline"), "minimal");
        assert_eq!(normalize_zone_border_skin("HUD"), "minimal");
        assert_eq!(normalize_zone_border_skin("dark"), "obsidian");
        assert_eq!(normalize_zone_border_skin("matte"), "obsidian");
        assert_eq!(normalize_zone_border_skin("frost"), "frosted");
        assert_eq!(normalize_zone_border_skin("aurora"), "aurora");
        assert_eq!(normalize_zone_border_skin("crystal"), "crystal");
        assert_eq!(normalize_zone_border_skin("unknown_token"), "liquid");

        let mut store = ConfigStore::load_from(PathBuf::from(
            std::env::temp_dir().join("deskpilot_zones_alias_nonexistent.json"),
        ));

        // Empty ZoneFrameStyle falls back to store.effective_global_skin()
        store.set_str("ZoneFrameStyle", "");
        store.set_str("GlobalSkin", "aurora");
        let mut view = ZonesView::new(&store);
        assert_eq!(view.active_border_skin(), "aurora");

        // Legacy alias in ZoneFrameStyle resolves to canonical dropdown index
        for (raw, canonical) in [
            ("hairline", "minimal"),
            ("hud", "minimal"),
            ("dark", "obsidian"),
            ("frost", "frosted"),
            ("crystal", "crystal"),
            ("liquid", "liquid"),
        ] {
            store.set_str("ZoneFrameStyle", raw);
            view.sync_from_store(&store, None, &[]);
            assert_eq!(view.active_border_skin(), canonical);
        }
    }

    #[test]
    fn split_layout_never_overflows_bounds_on_narrow_or_high_dpi_windows() {
        for &w in &[260.0_f32, 360.0, 440.0, 520.0, 640.0, 760.0, 920.0, 1200.0, 1600.0] {
            let bounds = Rect::new(16.0, 60.0, w, 620.0);
            let (left, insp) = compute_split_rects(bounds);
            assert!(left.w > 0.0, "left width must stay positive at w={w}");
            assert!(insp.w > 0.0, "inspector width must stay positive at w={w}");
            assert!(left.x >= bounds.x - 1e-4);
            assert!(insp.x >= left.right() - 1e-4);
            assert!(
                insp.right() <= bounds.right() + 1e-4,
                "inspector right ({}) exceeded bounds right ({}) at w={w}",
                insp.right(),
                bounds.right()
            );
        }
    }

    #[test]
    fn inspector_scroll_handles_wheel_and_animates_smoothly() {
        let mut store = ConfigStore::load_from(PathBuf::from(
            std::env::temp_dir().join("deskpilot_zones_scroll_nonexistent.json"),
        ));
        let mut view = ZonesView::new(&store);
        view.inspector_rect = Rect::new(600.0, 60.0, 270.0, 400.0);
        view.inspector_viewport = view.inspector_rect.inset(2.0, 4.0);
        view.inspector_scroll.set_bounds(392.0, 760.0);

        assert!(view.inspector_scroll.is_scrollable());
        view.on_wheel(700.0, 200.0, -3.0, false, &mut store);
        assert!(view.inspector_scroll.target_y > 0.0);
        assert!(view.has_active_animations());
        assert!(view.step_animation(0.016));
        assert!(view.inspector_scroll.scroll_y > 0.0);
    }

    #[test]
    fn builtin_widgets_align_1to1_with_host_widget_kind_all() {
        let expected: [(&str, &str); 12] = [
            ("clock", "Clock"),
            ("pomodoro", "Pomodoro"),
            ("countdown", "Countdown"),
            ("note", "Note"),
            ("spectrum", "Spectrum"),
            ("media", "Media"),
            ("calendar", "Calendar"),
            ("weather", "Weather"),
            ("todo", "Todo"),
            ("almanac", "Almanac"),
            ("perf", "Perf"),
            ("photo", "Photo"),
        ];
        assert_eq!(BUILTIN_WIDGETS.len(), expected.len());
        for (meta, (exp_id, exp_prefix)) in BUILTIN_WIDGETS.iter().zip(expected.iter()) {
            assert_eq!(meta.id, *exp_id);
            assert_eq!(meta.key_prefix, *exp_prefix);
            assert!(!meta.label.trim().is_empty());
            assert!(meta.w > 20.0 && meta.h > 20.0);
        }
    }

    #[test]
    fn snapshot_protocol_resolves_spatial_system_builtin_and_custom_widgets() {
        use crate::ipc_client::DesktopLayoutItem;

        let snap = DesktopLayoutSnapshot {
            work_width: 1920.0,
            work_height: 1040.0,
            dpi_x: 1.25,
            dpi_y: 1.25,
            items: vec![
                DesktopLayoutItem {
                    id: "spatial::dev".to_string(),
                    kind: "spatial_zone".to_string(),
                    x: 24.0,
                    y: 420.0,
                    w: 360.0,
                    h: 260.0,
                },
                DesktopLayoutItem {
                    id: "spatial::tile_app".to_string(),
                    kind: "single_tile".to_string(),
                    x: 420.0,
                    y: 120.0,
                    w: 120.0,
                    h: 120.0,
                },
                DesktopLayoutItem {
                    id: "system:top_capsule".to_string(),
                    kind: "system_reserved".to_string(),
                    x: 700.0,
                    y: 12.0,
                    w: 520.0,
                    h: 44.0,
                },
                DesktopLayoutItem {
                    id: "system:dynamic_island".to_string(),
                    kind: "system_reserved".to_string(),
                    x: 840.0,
                    y: 8.0,
                    w: 240.0,
                    h: 36.0,
                },
                DesktopLayoutItem {
                    id: "system:floating_dock".to_string(),
                    kind: "system_reserved".to_string(),
                    x: 610.0,
                    y: 960.0,
                    w: 700.0,
                    h: 68.0,
                },
                DesktopLayoutItem {
                    id: "widget:calendar".to_string(),
                    kind: "builtin_widget".to_string(),
                    x: 1010.0,
                    y: 220.0,
                    w: 260.0,
                    h: 180.0,
                },
                DesktopLayoutItem {
                    id: "widget:note".to_string(),
                    kind: "builtin_widget".to_string(),
                    x: 1010.0,
                    y: 420.0,
                    w: 240.0,
                    h: 150.0,
                },
                DesktopLayoutItem {
                    id: "custom_widget:zen_quote".to_string(),
                    kind: "custom_widget".to_string(),
                    x: 1300.0,
                    y: 200.0,
                    w: 280.0,
                    h: 110.0,
                },
            ],
            ..Default::default()
        };

        // Spatial zone & single tile matching
        let dev_zone = ZoneModel {
            id: "dev".to_string(),
            ..Default::default()
        };
        let dev_rect = compute_zone_rect_dip(&dev_zone, 1920.0, 1040.0, Some(&snap));
        assert!((dev_rect.x - 24.0).abs() < 1e-4);
        assert!((dev_rect.w - 360.0).abs() < 1e-4);

        let tile_rect =
            find_snapshot_zone_rect(&snap, "TILE_APP", 1920.0, 1040.0).expect("single_tile");
        assert!((tile_rect.x - 420.0).abs() < 1e-4);

        // System reserved surfaces
        let top = find_snapshot_system_rect(
            &snap,
            &["system:top_capsule", "top_system_bar", "topbar"],
            1920.0,
            1040.0,
        )
        .expect("top_capsule");
        assert!((top.w - 520.0).abs() < 1e-4);

        let island = find_snapshot_system_rect(
            &snap,
            &["system:dynamic_island", "dynamic_island", "island"],
            1920.0,
            1040.0,
        )
        .expect("dynamic_island");
        assert!((island.w - 240.0).abs() < 1e-4);

        let dock = find_snapshot_system_rect(
            &snap,
            &["system:floating_dock", "dock"],
            1920.0,
            1040.0,
        )
        .expect("floating_dock");
        assert!((dock.y - 960.0).abs() < 1e-4);

        // Builtin widgets ("widget:<id>" prefix & legacy bare ID)
        let cal = find_snapshot_builtin_widget_rect(&snap, "calendar", 1920.0, 1040.0)
            .expect("widget:calendar");
        assert!((cal.x - 1010.0).abs() < 1e-4);
        let note = find_snapshot_builtin_widget_rect(&snap, "note", 1920.0, 1040.0)
            .expect("widget:note");
        assert!((note.y - 420.0).abs() < 1e-4);

        // Custom widgets preserved
        let customs = snapshot_custom_widget_rects(&snap, 1920.0, 1040.0);
        assert_eq!(customs.len(), 1);
        assert_eq!(customs[0].0, "zen_quote");
        assert!((customs[0].1.x - 1300.0).abs() < 1e-4);
    }

    #[test]
    fn auto_adapt_and_wing_auto_toolbar_buttons_persist_and_emit_sync_feedback() {
        let tmp = std::env::temp_dir().join(format!(
            "deskpilot_zones_toolbar_test_{}.json",
            std::process::id()
        ));
        let mut store = ConfigStore::load_from(tmp.clone());
        store.reset_zones_to_default();
        store.set_bool("AutoAdaptLayout", true);

        let mut view = ZonesView::new(&store);
        let act = view.exec_toolbar_btn(ToolbarBtn::AutoAdapt, &mut store);
        assert!(!store.get_bool("AutoAdaptLayout", true));
        assert!(matches!(
            act,
            ZonesAction::ConfigSavedSyncZonesWithToast(_, ToastKind::Info)
        ));

        let mut dev = store.zones().into_iter().find(|z| z.id == "dev").unwrap();
        dev.custom_position = true;
        dev.free_x = Some(120.0);
        dev.free_y = Some(120.0);
        dev.free_w = Some(300.0);
        dev.free_h = Some(200.0);
        store.upsert_zone(&dev);

        let wing_act = view.exec_toolbar_btn(ToolbarBtn::WingAuto, &mut store);
        assert!(matches!(
            wing_act,
            ZonesAction::ConfigSavedSyncZonesWithToast(_, ToastKind::Success)
        ));
        let after = store.zones().into_iter().find(|z| z.id == "dev").unwrap();
        assert!(!after.custom_position);
        assert_eq!(after.free_x, None);

        let _ = std::fs::remove_file(&tmp);
        let _ = std::fs::remove_file(tmp.with_extension("json.bak"));
    }
}
