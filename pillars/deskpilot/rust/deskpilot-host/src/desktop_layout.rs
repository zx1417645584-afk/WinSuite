//! Unified global desktop layout engine: zero-overlap obstacle registry, magnetic seam docking,
//! coplanar 3-plane spatial pose, and live luminous magnetic seam overlay.
#![allow(dead_code)]

use std::cell::RefCell;
use std::collections::HashMap;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicI32, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use deskpilot_glass::{
    DCompSurfaceHost, OverlayPrimitive, OverlayRoundedRect, SpatialFoldConfig, SpatialFoldMode,
    SpatialPose, build_dcomp_wing_fold_matrix,
};
use windows::Win32::Foundation::HWND as WinHwnd;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, HWND_TOPMOST, RegisterClassExW, SW_HIDE,
    SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SetWindowPos, ShowWindow, WNDCLASSEXW, WS_EX_NOACTIVATE,
    WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

use crate::desktop::to_wide_z;
use crate::glass::NativeGlassLib;

pub const MAGNETIC_SEAM_GAP_PX: f32 = 10.0;
pub const MAGNETIC_SNAP_THRESHOLD_PX: f32 = 18.0;

pub const SURFACE_CELL_LOGICAL_PX: f32 = 68.0;
pub const SURFACE_OUTER_MARGIN_X_LOGICAL: f32 = 18.0;
pub const SURFACE_TOP_MARGIN_Y_LOGICAL: f32 = 18.0;
pub const SURFACE_BOTTOM_MARGIN_Y_LOGICAL: f32 = 14.0;

static CURRENT_SURFACE_ICON_SIZE_PX: AtomicI32 = AtomicI32::new(34);

static ACTIVE_CANVAS_DRAG_COUNT: AtomicUsize = AtomicUsize::new(0);
static CANVAS_DRAG_CALLBACK: Mutex<Option<fn(bool)>> = Mutex::new(None);

/// Registers a global callback invoked on `0 -> 1` (`true`) and `1 -> 0` (`false`)
/// transitions of active free-canvas drag/resize operations (e.g. for HUD translucent pass-through).
pub fn set_canvas_drag_callback(cb: Option<fn(bool)>) {
    if let Ok(mut guard) = CANVAS_DRAG_CALLBACK.lock() {
        *guard = cb;
    }
}

/// Increments the active canvas drag counter and notifies the registered callback on `0 -> 1`.
pub fn begin_canvas_drag() {
    let prev = ACTIVE_CANVAS_DRAG_COUNT.fetch_add(1, Ordering::AcqRel);
    if prev == 0 {
        let cb = CANVAS_DRAG_CALLBACK.lock().ok().and_then(|g| *g);
        if let Some(f) = cb {
            f(true);
        }
    }
}

/// Decrements the active canvas drag counter (saturating at 0) and notifies on `1 -> 0`.
pub fn end_canvas_drag() {
    let mut cur = ACTIVE_CANVAS_DRAG_COUNT.load(Ordering::Acquire);
    loop {
        if cur == 0 {
            return;
        }
        match ACTIVE_CANVAS_DRAG_COUNT.compare_exchange_weak(
            cur,
            cur - 1,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(1) => {
                let cb = CANVAS_DRAG_CALLBACK.lock().ok().and_then(|g| *g);
                if let Some(f) = cb {
                    f(false);
                }
                return;
            }
            Ok(_) => return,
            Err(next) => cur = next,
        }
    }
}

/// Returns `true` while any desktop canvas card/widget/capsule is actively being dragged or resized.
pub fn is_canvas_dragging() -> bool {
    ACTIVE_CANVAS_DRAG_COUNT.load(Ordering::Acquire) > 0
}

#[inline]
pub fn compute_surface_cell_logical_px(icon_size_px: i32) -> f32 {
    let icon = if icon_size_px > 0 {
        icon_size_px.clamp(22, 52) as f32
    } else {
        34.0
    };
    (icon + 34.0).clamp(56.0, 86.0)
}

#[inline]
pub fn set_surface_icon_size_px(icon_size_px: i32) {
    let clamped = if icon_size_px > 0 {
        icon_size_px.clamp(22, 52)
    } else {
        34
    };
    CURRENT_SURFACE_ICON_SIZE_PX.store(clamped, Ordering::Relaxed);
}

#[inline]
pub fn current_surface_icon_size_px() -> i32 {
    CURRENT_SURFACE_ICON_SIZE_PX.load(Ordering::Relaxed)
}

#[inline]
pub fn current_surface_cell_logical_px() -> f32 {
    compute_surface_cell_logical_px(current_surface_icon_size_px())
}

#[inline]
pub fn grid_span_logical_size_for_cell(
    cols: u32,
    rows: u32,
    cell_logical: f32,
    gap_logical: f32,
) -> (f32, f32) {
    let cell = if cell_logical.is_finite() {
        cell_logical.clamp(56.0, 86.0)
    } else {
        SURFACE_CELL_LOGICAL_PX
    };
    let gap = if gap_logical.is_finite() {
        gap_logical.clamp(4.0, 24.0)
    } else {
        MAGNETIC_SEAM_GAP_PX
    };
    let c = cols.max(1);
    let r = rows.max(1);
    let w = c as f32 * cell + (c - 1) as f32 * gap;
    let h = r as f32 * cell + (r - 1) as f32 * gap;
    (w, h)
}

#[inline]
pub fn grid_span_logical_size(cols: u32, rows: u32, gap_logical: f32) -> (f32, f32) {
    grid_span_logical_size_for_cell(cols, rows, current_surface_cell_logical_px(), gap_logical)
}

pub fn snap_size_to_grid_span(
    w_px: f32,
    h_px: f32,
    min_cols: u32,
    min_rows: u32,
    max_cols: u32,
    max_rows: u32,
    gap_logical: f32,
    dpi_x: f32,
    dpi_y: f32,
) -> (f32, f32) {
    let dx = if dpi_x.is_finite() { dpi_x.clamp(0.5, 4.0) } else { 1.0 };
    let dy = if dpi_y.is_finite() { dpi_y.clamp(0.5, 4.0) } else { 1.0 };
    let gap = if gap_logical.is_finite() {
        gap_logical.clamp(4.0, 24.0)
    } else {
        MAGNETIC_SEAM_GAP_PX
    };
    let cell = current_surface_cell_logical_px();
    let step = cell + gap;
    let min_c = min_cols.max(1);
    let max_c = max_cols.max(min_c);
    let min_r = min_rows.max(1);
    let max_r = max_rows.max(min_r);
    let w_log = if w_px.is_finite() { w_px / dx } else { cell };
    let h_log = if h_px.is_finite() { h_px / dy } else { cell };
    let cols = (((w_log + gap) / step).round() as i64).clamp(min_c as i64, max_c as i64) as u32;
    let rows = (((h_log + gap) / step).round() as i64).clamp(min_r as i64, max_r as i64) as u32;
    let (lw, lh) = grid_span_logical_size_for_cell(cols, rows, cell, gap);
    (lw * dx, lh * dy)
}

#[derive(Debug, Clone, Copy)]
pub struct DesktopSurfaceGrid {
    pub work_left: f32,
    pub work_top: f32,
    pub work_right: f32,
    pub work_bottom: f32,
    pub safe_left: f32,
    pub safe_top: f32,
    pub safe_right: f32,
    pub safe_bottom: f32,
    pub dpi_x: f32,
    pub dpi_y: f32,
    pub cell_w: f32,
    pub cell_h: f32,
    pub gap_x: f32,
    pub gap_y: f32,
    pub step_x: f32,
    pub step_y: f32,
    pub max_rows: u32,
    pub dock_reserved_bottom_px: f32,
}

impl DesktopSurfaceGrid {
    pub fn from_work_area(
        work_area: RectF,
        dpi_x: f32,
        dpi_y: f32,
        gap_logical: f32,
        dock_reserved_bottom_px: f32,
    ) -> Self {
        let dpi_x = if dpi_x.is_finite() { dpi_x.clamp(0.5, 4.0) } else { 1.0 };
        let dpi_y = if dpi_y.is_finite() { dpi_y.clamp(0.5, 4.0) } else { 1.0 };
        let gap = if gap_logical.is_finite() {
            gap_logical.clamp(4.0, 24.0)
        } else {
            MAGNETIC_SEAM_GAP_PX
        };
        let dock_res = if dock_reserved_bottom_px.is_finite() {
            dock_reserved_bottom_px.max(0.0)
        } else {
            0.0
        };
        let cell_logical = current_surface_cell_logical_px();
        let cell_w = cell_logical * dpi_x;
        let cell_h = cell_logical * dpi_y;
        let gap_x = gap * dpi_x;
        let gap_y = gap * dpi_y;
        let step_x = cell_w + gap_x;
        let step_y = cell_h + gap_y;

        let work_left = work_area.x;
        let work_top = work_area.y;
        let work_right = work_area.right();
        let work_bottom = work_area.bottom();

        let safe_left = work_area.x + SURFACE_OUTER_MARGIN_X_LOGICAL * dpi_x;
        let safe_top = work_area.y + SURFACE_TOP_MARGIN_Y_LOGICAL * dpi_y;
        let safe_right = (work_area.right() - SURFACE_OUTER_MARGIN_X_LOGICAL * dpi_x)
            .max(safe_left + cell_w);
        let safe_bottom = (work_area.bottom() - SURFACE_BOTTOM_MARGIN_Y_LOGICAL * dpi_y - dock_res)
            .max(safe_top + cell_h);
        let max_rows = (((safe_bottom - safe_top) + gap_y) / step_y)
            .floor()
            .max(1.0) as u32;

        Self {
            work_left,
            work_top,
            work_right,
            work_bottom,
            safe_left,
            safe_top,
            safe_right,
            safe_bottom,
            dpi_x,
            dpi_y,
            cell_w,
            cell_h,
            gap_x,
            gap_y,
            step_x,
            step_y,
            max_rows,
            dock_reserved_bottom_px: dock_res,
        }
    }

    #[inline]
    pub fn safe_work_area(&self) -> RectF {
        RectF::new(
            self.safe_left,
            self.safe_top,
            (self.safe_right - self.safe_left).max(1.0),
            (self.safe_bottom - self.safe_top).max(1.0),
        )
    }

    #[inline]
    pub fn left_wing_x(&self, col_from_left: u32) -> f32 {
        self.safe_left + col_from_left as f32 * self.step_x
    }

    #[inline]
    pub fn right_wing_x(&self, col_from_right: u32, span_w_px: f32) -> f32 {
        self.safe_right - span_w_px - col_from_right as f32 * self.step_x
    }

    #[inline]
    pub fn row_y(&self, row: u32) -> f32 {
        self.safe_top + row as f32 * self.step_y
    }

    #[inline]
    pub fn clamp_rect_to_safe(&self, rect: RectF) -> RectF {
        clamp_rect(rect, self.safe_work_area())
    }
}

static DOCK_RESERVED_BOTTOM_PX: Mutex<f32> = Mutex::new(0.0);

pub fn set_dock_reserved_bottom_px(px: f32) {
    let safe_px = if px.is_finite() { px.max(0.0) } else { 0.0 };
    if let Ok(mut guard) = DOCK_RESERVED_BOTTOM_PX.lock() {
        *guard = safe_px;
    }
}

pub fn current_dock_reserved_bottom_px() -> f32 {
    DOCK_RESERVED_BOTTOM_PX.lock().map_or(0.0, |g| *g)
}

const AUTHORITATIVE_WIDGET_TTL: Duration = Duration::from_secs(3);

static PINNED_WIDGET_POS: LazyLock<Mutex<HashMap<String, (f32, f32, Instant)>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static PINNED_WIDGET_SIZE: LazyLock<Mutex<HashMap<String, (f32, f32, Instant)>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub fn record_authoritative_widget_pos(key: &str, logical_x: f32, logical_y: f32) {
    if key.is_empty() || !logical_x.is_finite() || !logical_y.is_finite() {
        return;
    }
    if let Ok(mut map) = PINNED_WIDGET_POS.lock() {
        map.insert(key.to_string(), (logical_x, logical_y, Instant::now()));
    }
}

pub fn get_authoritative_widget_pos(key: &str) -> Option<(f32, f32)> {
    if key.is_empty() {
        return None;
    }
    let mut map = PINNED_WIDGET_POS.lock().ok()?;
    let &(x, y, ts) = map.get(key)?;
    if ts.elapsed() <= AUTHORITATIVE_WIDGET_TTL {
        Some((x, y))
    } else {
        map.remove(key);
        None
    }
}

pub fn clear_authoritative_widget_pos(key: &str) {
    if key.is_empty() {
        return;
    }
    if let Ok(mut map) = PINNED_WIDGET_POS.lock() {
        map.remove(key);
    }
}

pub fn record_authoritative_widget_size(key: &str, logical_w: f32, logical_h: f32) {
    if key.is_empty()
        || !logical_w.is_finite()
        || !logical_h.is_finite()
        || logical_w <= 0.0
        || logical_h <= 0.0
    {
        return;
    }
    if let Ok(mut map) = PINNED_WIDGET_SIZE.lock() {
        map.insert(key.to_string(), (logical_w, logical_h, Instant::now()));
    }
}

pub fn get_authoritative_widget_size(key: &str) -> Option<(f32, f32)> {
    if key.is_empty() {
        return None;
    }
    let mut map = PINNED_WIDGET_SIZE.lock().ok()?;
    let &(w, h, ts) = map.get(key)?;
    if ts.elapsed() <= AUTHORITATIVE_WIDGET_TTL {
        Some((w, h))
    } else {
        map.remove(key);
        None
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SurfaceKind { SpatialZone, SingleTile, BuiltinWidget, CustomWidget, SystemReserved }

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RectF { pub x: f32, pub y: f32, pub w: f32, pub h: f32 }

impl RectF {
    #[inline] pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self { Self { x, y, w, h } }
    #[inline] pub fn right(self) -> f32 { self.x + self.w }
    #[inline] pub fn bottom(self) -> f32 { self.y + self.h }
    #[inline]
    pub fn intersects_with_gap(self, other: RectF, min_gap: f32) -> bool {
        let g = min_gap.max(0.0);
        self.x < other.right() + g && self.right() + g > other.x
            && self.y < other.bottom() + g && self.bottom() + g > other.y
    }
}

#[derive(Debug, Clone)]
pub struct DesktopObstacle { pub id: String, pub kind: SurfaceKind, pub rect: RectF }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeamOrientation { Vertical, Horizontal }

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MagneticSeam {
    pub orientation: SeamOrientation,
    pub axis_pos: f32,
    pub span_start: f32,
    pub span_end: f32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DockedEdges { pub left: bool, pub right: bool, pub top: bool, pub bottom: bool }

#[derive(Debug, Clone)]
pub struct MagneticDockResult {
    pub x: f32,
    pub y: f32,
    pub snapped_x: bool,
    pub snapped_y: bool,
    pub seams: Vec<MagneticSeam>,
    pub docked_edges: DockedEdges,
}

#[derive(Debug, Clone)]
struct ScopedObstacle {
    obs: DesktopObstacle,
    /// `None` means global (present on all desktop pages: `SystemReserved`, pinned widgets).
    /// `Some(p)` scopes this obstacle strictly to page `p`.
    page: Option<u8>,
}

static OBSTACLES: Mutex<Vec<ScopedObstacle>> = Mutex::new(Vec::new());
static ACTIVE_OBSTACLE_PAGE: AtomicU8 = AtomicU8::new(0);

#[inline]
pub fn set_active_obstacle_page(page: u8) {
    ACTIVE_OBSTACLE_PAGE.store(page, Ordering::Release);
}

#[inline]
pub fn active_obstacle_page() -> u8 {
    ACTIVE_OBSTACLE_PAGE.load(Ordering::Acquire)
}

pub fn upsert_obstacle_for_page(id: &str, kind: SurfaceKind, rect: RectF, page: Option<u8>) {
    if id.is_empty() || rect.w <= 0.0 || rect.h <= 0.0 { return; }
    let eff_page = if kind == SurfaceKind::SystemReserved { None } else { page };
    if let Ok(mut list) = OBSTACLES.lock() {
        if let Some(e) = list.iter_mut().find(|o| o.obs.id == id) {
            e.obs.kind = kind;
            e.obs.rect = rect;
            e.page = eff_page;
        } else {
            list.push(ScopedObstacle {
                obs: DesktopObstacle { id: id.to_string(), kind, rect },
                page: eff_page,
            });
        }
    }
}

pub fn upsert_obstacle(id: &str, kind: SurfaceKind, rect: RectF) {
    if id.is_empty() || rect.w <= 0.0 || rect.h <= 0.0 { return; }
    if let Ok(mut list) = OBSTACLES.lock() {
        if let Some(e) = list.iter_mut().find(|o| o.obs.id == id) {
            e.obs.kind = kind;
            e.obs.rect = rect;
            if kind == SurfaceKind::SystemReserved {
                e.page = None;
            }
        } else {
            let page = if kind == SurfaceKind::SystemReserved {
                None
            } else {
                Some(active_obstacle_page())
            };
            list.push(ScopedObstacle {
                obs: DesktopObstacle { id: id.to_string(), kind, rect },
                page,
            });
        }
    }
}

pub fn remove_obstacle(id: &str) {
    if let Ok(mut list) = OBSTACLES.lock() { list.retain(|o| o.obs.id != id); }
}

pub fn replace_kind_obstacles_with_pages(
    kind: SurfaceKind,
    items: Vec<(DesktopObstacle, Option<u8>)>,
) {
    if let Ok(mut list) = OBSTACLES.lock() {
        list.retain(|o| o.obs.kind != kind);
        for (mut item, page) in items {
            if !item.id.is_empty() && item.rect.w > 0.0 && item.rect.h > 0.0 {
                item.kind = kind;
                let eff_page = if kind == SurfaceKind::SystemReserved { None } else { page };
                list.push(ScopedObstacle { obs: item, page: eff_page });
            }
        }
    }
}

pub fn replace_kind_obstacles(kind: SurfaceKind, items: Vec<DesktopObstacle>) {
    let default_page = if kind == SurfaceKind::SystemReserved {
        None
    } else {
        Some(active_obstacle_page())
    };
    replace_kind_obstacles_with_pages(
        kind,
        items.into_iter().map(|item| (item, default_page)).collect(),
    );
}

pub fn snapshot_obstacles_for_page(exclude_id: Option<&str>, page: u8) -> Vec<DesktopObstacle> {
    OBSTACLES.lock().map_or_else(|_| Vec::new(), |list| {
        list.iter()
            .filter(|o| {
                (o.page.is_none() || o.page == Some(page))
                    && exclude_id.is_none_or(|ex| o.obs.id != ex)
            })
            .map(|o| o.obs.clone())
            .collect()
    })
}

pub fn snapshot_obstacles(exclude_id: Option<&str>) -> Vec<DesktopObstacle> {
    snapshot_obstacles_for_page(exclude_id, active_obstacle_page())
}

#[inline]
fn clamp_rect(rect: RectF, work_area: RectF) -> RectF {
    let max_x = (work_area.right() - rect.w).max(work_area.x);
    let max_y = (work_area.bottom() - rect.h).max(work_area.y);
    RectF::new(rect.x.clamp(work_area.x, max_x), rect.y.clamp(work_area.y, max_y), rect.w.max(1.0), rect.h.max(1.0))
}

pub fn collect_seams_and_docked(rect: RectF, obstacles: &[DesktopObstacle], dpi: f32) -> (Vec<MagneticSeam>, DockedEdges) {
    let dpi = dpi.clamp(0.5, 4.0);
    let gap = (current_magnetic_gap_px() as f32) * dpi;
    collect_seams_and_docked_with_gap(rect, obstacles, dpi, gap, gap)
}

fn collect_seams_and_docked_with_gap(
    rect: RectF,
    obstacles: &[DesktopObstacle],
    dpi: f32,
    gap_x: f32,
    gap_y: f32,
) -> (Vec<MagneticSeam>, DockedEdges) {
    let dpi = dpi.clamp(0.5, 4.0);
    let gx = gap_x.max(0.0);
    let gy = gap_y.max(0.0);
    let (tol, min_span) = (3.5 * dpi, 20.0 * dpi);
    let (mut seams, mut edges) = (Vec::new(), DockedEdges::default());
    for obs in obstacles {
        if obs.kind == SurfaceKind::SystemReserved { continue; }
        let (oy0, oy1) = (rect.y.max(obs.rect.y), rect.bottom().min(obs.rect.bottom()));
        if oy1 - oy0 >= min_span {
            if ((rect.x - obs.rect.right()) - gx).abs() <= tol {
                edges.left = true;
                seams.push(MagneticSeam { orientation: SeamOrientation::Vertical, axis_pos: 0.5 * (obs.rect.right() + rect.x), span_start: oy0, span_end: oy1 });
            }
            if ((obs.rect.x - rect.right()) - gx).abs() <= tol {
                edges.right = true;
                seams.push(MagneticSeam { orientation: SeamOrientation::Vertical, axis_pos: 0.5 * (rect.right() + obs.rect.x), span_start: oy0, span_end: oy1 });
            }
        }
        let (ox0, ox1) = (rect.x.max(obs.rect.x), rect.right().min(obs.rect.right()));
        if ox1 - ox0 >= min_span {
            if ((rect.y - obs.rect.bottom()) - gy).abs() <= tol {
                edges.top = true;
                seams.push(MagneticSeam { orientation: SeamOrientation::Horizontal, axis_pos: 0.5 * (obs.rect.bottom() + rect.y), span_start: ox0, span_end: ox1 });
            }
            if ((obs.rect.y - rect.bottom()) - gy).abs() <= tol {
                edges.bottom = true;
                seams.push(MagneticSeam { orientation: SeamOrientation::Horizontal, axis_pos: 0.5 * (rect.bottom() + obs.rect.y), span_start: ox0, span_end: ox1 });
            }
        }
    }
    (seams, edges)
}

pub fn compute_docked_edges_for(id: &str, rect: RectF, dpi: f32) -> DockedEdges {
    let obstacles = snapshot_obstacles(Some(id));
    collect_seams_and_docked(rect, &obstacles, dpi).1
}

/// Pure magnetic seam docking solver: snaps card edges to `MAGNETIC_SEAM_GAP_PX * dpi` seams
/// and aligns flush cross-axis edges against nearby desktop modules.
pub fn snap_and_dock_rect(
    candidate: RectF,
    obstacles: &[DesktopObstacle],
    work_area: RectF,
    dpi: f32,
) -> MagneticDockResult {
    let dpi = dpi.clamp(0.5, 4.0);
    let gap = (current_magnetic_gap_px() as f32) * dpi;
    snap_and_dock_rect_with_gap(candidate, obstacles, work_area, dpi, gap, gap)
}

fn snap_and_dock_rect_with_gap(
    candidate: RectF,
    obstacles: &[DesktopObstacle],
    work_area: RectF,
    dpi: f32,
    gap_x: f32,
    gap_y: f32,
) -> MagneticDockResult {
    let dpi = dpi.clamp(0.5, 4.0);
    let gx = gap_x.max(0.0);
    let gy = gap_y.max(0.0);
    let (thresh, reach) = (MAGNETIC_SNAP_THRESHOLD_PX * dpi, 24.0 * dpi);
    let cand = clamp_rect(candidate, work_area);
    let max_x = (work_area.right() - cand.w).max(work_area.x);
    let max_y = (work_area.bottom() - cand.h).max(work_area.y);

    let (mut best_x, mut best_y): (Option<(f32, f32)>, Option<(f32, f32)>) = (None, None);
    let try_axis = |slot: &mut Option<(f32, f32)>, nv: f32, cur: f32, lo: f32, hi: f32| {
        if nv < lo - 0.5 || nv > hi + 0.5 { return; }
        let d = (nv - cur).abs();
        if d <= thresh && slot.is_none_or(|(bd, _)| d < bd) { *slot = Some((d, nv.clamp(lo, hi))); }
    };

    for obs in obstacles {
        let o = obs.rect;
        if cand.y <= o.bottom() + reach && cand.bottom() >= o.y - reach {
            try_axis(&mut best_x, o.x - gx - cand.w, cand.x, work_area.x, max_x);
            try_axis(&mut best_x, o.right() + gx, cand.x, work_area.x, max_x);
        }
        if cand.x <= o.right() + reach && cand.right() >= o.x - reach {
            try_axis(&mut best_y, o.y - gy - cand.h, cand.y, work_area.y, max_y);
            try_axis(&mut best_y, o.bottom() + gy, cand.y, work_area.y, max_y);
        }
        let v_gap = (cand.y - o.bottom()).max(o.y - cand.bottom());
        if v_gap >= -thresh && v_gap <= gy + thresh + reach {
            try_axis(&mut best_x, o.x, cand.x, work_area.x, max_x);
            try_axis(&mut best_x, o.right() - cand.w, cand.x, work_area.x, max_x);
        }
        let h_gap = (cand.x - o.right()).max(o.x - cand.right());
        if h_gap >= -thresh && h_gap <= gx + thresh + reach {
            try_axis(&mut best_y, o.y, cand.y, work_area.y, max_y);
            try_axis(&mut best_y, o.bottom() - cand.h, cand.y, work_area.y, max_y);
        }
    }

    let final_rect = clamp_rect(
        RectF::new(best_x.map_or(cand.x, |(_, v)| v), best_y.map_or(cand.y, |(_, v)| v), cand.w, cand.h),
        work_area,
    );
    let (seams, docked_edges) = collect_seams_and_docked_with_gap(final_rect, obstacles, dpi, gx, gy);
    MagneticDockResult {
        x: final_rect.x,
        y: final_rect.y,
        snapped_x: best_x.is_some(),
        snapped_y: best_y.is_some(),
        seams,
        docked_edges,
    }
}

/// Tight 4-direction minimum-displacement zero-overlap solver covering ALL `obstacles`
/// (both `SystemReserved` and sibling components) inside `safe` with exact spacing `gap`.
///
/// When an obstacle hugs a workspace edge (`safe.x/y/right/bottom`) so pushing to its outer side
/// fails `fits_in_safe`, dragging past the obstacle's midpoint smoothly slides into available
/// orthogonal / edge-aligned free pockets instead of bouncing back against a dead wall.
pub fn resolve_non_overlapping_rect_tight(
    rect: RectF,
    obstacles: &[DesktopObstacle],
    safe: RectF,
    gap: f32,
) -> RectF {
    let base = clamp_rect(rect, safe);
    let push_gap = gap.max(0.0);
    let hit_gap = (push_gap - 0.5).max(0.0);
    let collides_any = |r: RectF| -> bool {
        obstacles
            .iter()
            .any(|o| r.intersects_with_gap(o.rect, hit_gap))
    };
    if !collides_any(base) {
        return base;
    }

    let fits_in_safe = |r: RectF| -> bool {
        r.x >= safe.x - 0.5
            && r.right() <= safe.right() + 0.5
            && r.y >= safe.y - 0.5
            && r.bottom() <= safe.bottom() + 0.5
    };
    let dist_sq_orig = |r: RectF| -> f32 {
        let dx = r.x - base.x;
        let dy = r.y - base.y;
        dx * dx + dy * dy
    };
    let total_overlap_area = |r: RectF| -> f32 {
        let mut area = 0.0f32;
        for o in obstacles {
            let ix = (r.right().min(o.rect.right() + hit_gap) - r.x.max(o.rect.x - hit_gap)).max(0.0);
            let iy = (r.bottom().min(o.rect.bottom() + hit_gap) - r.y.max(o.rect.y - hit_gap)).max(0.0);
            area += ix * iy;
        }
        area
    };

    // Detect when the user has dragged past the midpoint of an edge-hugging obstacle toward the
    // blocked workspace edge so orthogonal / edge-aligned pockets beat bouncing back against a wall.
    let base_cx = base.x + base.w * 0.5;
    let base_cy = base.y + base.h * 0.5;
    let mut blocked_left_push: Option<(f32, f32)> = None;
    let mut blocked_right_push: Option<(f32, f32)> = None;
    let mut blocked_top_push: Option<(f32, f32)> = None;
    let mut blocked_bottom_push: Option<(f32, f32)> = None;
    for obs in obstacles {
        if !base.intersects_with_gap(obs.rect, hit_gap) {
            continue;
        }
        let o = obs.rect;
        let o_cx = o.x + o.w * 0.5;
        let o_cy = o.y + o.h * 0.5;
        if o.x - push_gap - base.w < safe.x - 0.5 && base_cx <= o_cx + 0.5 {
            let span = (o.w + base.w).max(160.0);
            blocked_left_push = Some(match blocked_left_push {
                Some((r, s)) => (r.max(o.right()), s.max(span)),
                None => (o.right(), span),
            });
        }
        if o.right() + push_gap + base.w > safe.right() + 0.5 && base_cx >= o_cx - 0.5 {
            let span = (o.w + base.w).max(160.0);
            blocked_right_push = Some(match blocked_right_push {
                Some((l, s)) => (l.min(o.x), s.max(span)),
                None => (o.x, span),
            });
        }
        if o.y - push_gap - base.h < safe.y - 0.5 && base_cy <= o_cy + 0.5 {
            let span = (o.h + base.h).max(160.0);
            blocked_top_push = Some(match blocked_top_push {
                Some((b, s)) => (b.max(o.bottom()), s.max(span)),
                None => (o.bottom(), span),
            });
        }
        if o.bottom() + push_gap + base.h > safe.bottom() + 0.5 && base_cy >= o_cy - 0.5 {
            let span = (o.h + base.h).max(160.0);
            blocked_bottom_push = Some(match blocked_bottom_push {
                Some((t, s)) => (t.min(o.y), s.max(span)),
                None => (o.y, span),
            });
        }
    }

    let cand_score = |c: RectF| -> f32 {
        let mut score = dist_sq_orig(c);
        if let Some((obs_right, span)) = blocked_left_push {
            if c.x >= obs_right - 0.5 {
                score += span * span;
            }
        }
        if let Some((obs_left, span)) = blocked_right_push {
            if c.right() <= obs_left + 0.5 {
                score += span * span;
            }
        }
        if let Some((obs_bottom, span)) = blocked_top_push {
            if c.y >= obs_bottom - 0.5 {
                score += span * span;
            }
        }
        if let Some((obs_top, span)) = blocked_bottom_push {
            if c.bottom() <= obs_top + 0.5 {
                score += span * span;
            }
        }
        score
    };

    let mut cur = base;
    let mut best_fallback = (total_overlap_area(base), 0.0f32, base);

    for iter in 0..6 {
        let mut best_free: Option<(f32, RectF)> = None;
        let mut best_step: Option<(f32, f32, RectF)> = None;

        let mut eval_candidate = |raw: RectF| {
            if !fits_in_safe(raw) {
                return;
            }
            let c = clamp_rect(raw, safe);
            let score = cand_score(c);
            if !collides_any(c) {
                if best_free.is_none_or(|(bd, _)| score < bd) {
                    best_free = Some((score, c));
                }
                return;
            }
            let ov = total_overlap_area(c);
            if ov < best_fallback.0 - 0.5
                || ((ov - best_fallback.0).abs() <= 0.5 && score < best_fallback.1)
            {
                best_fallback = (ov, score, c);
            }
            if (c.x - cur.x).abs() > 0.5 || (c.y - cur.y).abs() > 0.5 {
                let better = match best_step {
                    None => true,
                    Some((bo, bd, _)) => ov < bo - 0.5 || ((ov - bo).abs() <= 0.5 && score < bd),
                };
                if better {
                    best_step = Some((ov, score, c));
                }
            }
        };

        for obs in obstacles {
            if !cur.intersects_with_gap(obs.rect, hit_gap) {
                continue;
            }
            let o = obs.rect;
            let cand_l = RectF::new(o.x - push_gap - cur.w, cur.y, cur.w, cur.h);
            let cand_r = RectF::new(o.right() + push_gap, cur.y, cur.w, cur.h);
            let cand_u = RectF::new(cur.x, o.y - push_gap - cur.h, cur.w, cur.h);
            let cand_d = RectF::new(cur.x, o.bottom() + push_gap, cur.w, cur.h);
            for raw in [cand_l, cand_r, cand_u, cand_d] {
                eval_candidate(raw);
            }
            // When pushing past an edge-hugging obstacle fails `fits_in_safe`, offer flush-to-edge
            // orthogonal pockets above/below (or left/right) of the obstacle.
            let right_edge_x = (safe.right() - cur.w).max(safe.x);
            let bottom_edge_y = (safe.bottom() - cur.h).max(safe.y);
            if !fits_in_safe(cand_l) {
                eval_candidate(RectF::new(safe.x, o.y - push_gap - cur.h, cur.w, cur.h));
                eval_candidate(RectF::new(safe.x, o.bottom() + push_gap, cur.w, cur.h));
            }
            if !fits_in_safe(cand_r) {
                eval_candidate(RectF::new(right_edge_x, o.y - push_gap - cur.h, cur.w, cur.h));
                eval_candidate(RectF::new(right_edge_x, o.bottom() + push_gap, cur.w, cur.h));
            }
            if !fits_in_safe(cand_u) {
                eval_candidate(RectF::new(o.x - push_gap - cur.w, safe.y, cur.w, cur.h));
                eval_candidate(RectF::new(o.right() + push_gap, safe.y, cur.w, cur.h));
            }
            if !fits_in_safe(cand_d) {
                eval_candidate(RectF::new(o.x - push_gap - cur.w, bottom_edge_y, cur.w, cur.h));
                eval_candidate(RectF::new(o.right() + push_gap, bottom_edge_y, cur.w, cur.h));
            }
        }

        // On pass 0, when dragging past an edge-hugging obstacle stack, probe every obstacle-bounded
        // free pocket flush along the target workspace edge so stacked wing cards never form a wall.
        if iter == 0 {
            let right_edge_x = (safe.right() - cur.w).max(safe.x);
            let bottom_edge_y = (safe.bottom() - cur.h).max(safe.y);
            if blocked_left_push.is_some() {
                eval_candidate(RectF::new(safe.x, safe.y, cur.w, cur.h));
                eval_candidate(RectF::new(safe.x, bottom_edge_y, cur.w, cur.h));
                for obs in obstacles {
                    eval_candidate(RectF::new(safe.x, obs.rect.y - push_gap - cur.h, cur.w, cur.h));
                    eval_candidate(RectF::new(safe.x, obs.rect.bottom() + push_gap, cur.w, cur.h));
                }
            }
            if blocked_right_push.is_some() {
                eval_candidate(RectF::new(right_edge_x, safe.y, cur.w, cur.h));
                eval_candidate(RectF::new(right_edge_x, bottom_edge_y, cur.w, cur.h));
                for obs in obstacles {
                    eval_candidate(RectF::new(right_edge_x, obs.rect.y - push_gap - cur.h, cur.w, cur.h));
                    eval_candidate(RectF::new(right_edge_x, obs.rect.bottom() + push_gap, cur.w, cur.h));
                }
            }
            if blocked_top_push.is_some() {
                eval_candidate(RectF::new(safe.x, safe.y, cur.w, cur.h));
                eval_candidate(RectF::new(right_edge_x, safe.y, cur.w, cur.h));
                for obs in obstacles {
                    eval_candidate(RectF::new(obs.rect.x - push_gap - cur.w, safe.y, cur.w, cur.h));
                    eval_candidate(RectF::new(obs.rect.right() + push_gap, safe.y, cur.w, cur.h));
                }
            }
            if blocked_bottom_push.is_some() {
                eval_candidate(RectF::new(safe.x, bottom_edge_y, cur.w, cur.h));
                eval_candidate(RectF::new(right_edge_x, bottom_edge_y, cur.w, cur.h));
                for obs in obstacles {
                    eval_candidate(RectF::new(obs.rect.x - push_gap - cur.w, bottom_edge_y, cur.w, cur.h));
                    eval_candidate(RectF::new(obs.rect.right() + push_gap, bottom_edge_y, cur.w, cur.h));
                }
            }
        }

        if let Some((_, free_rect)) = best_free {
            return free_rect;
        }
        if let Some((_, _, next_rect)) = best_step {
            cur = next_rect;
        } else {
            break;
        }
    }

    best_fallback.2
}

/// Locally pushes `rect` out of any overlapping `SurfaceKind::SystemReserved` obstacle
/// (e.g. centered floating Dock capsule, top Dynamic Island, top system bar) by choosing
/// the minimum-displacement outer-edge placement inside `safe` that does not collide with
/// any `SystemReserved` obstacle. Corners outside the capsule remain completely untouched.
fn avoid_system_reserved_obstacles(
    rect: RectF,
    obstacles: &[DesktopObstacle],
    safe: RectF,
    gap: f32,
) -> RectF {
    let push_gap = gap.max(0.0);
    let hit_gap = (push_gap - 0.5).max(0.0);
    let collides_sys = |r: RectF| -> bool {
        obstacles
            .iter()
            .any(|o| o.kind == SurfaceKind::SystemReserved && r.intersects_with_gap(o.rect, hit_gap))
    };
    if !collides_sys(rect) {
        return rect;
    }

    let fits_in_safe = |r: RectF| -> bool {
        r.x >= safe.x - 0.5
            && r.right() <= safe.right() + 0.5
            && r.y >= safe.y - 0.5
            && r.bottom() <= safe.bottom() + 0.5
    };
    let dist_sq_orig = |r: RectF| -> f32 {
        let dx = r.x - rect.x;
        let dy = r.y - rect.y;
        dx * dx + dy * dy
    };
    let sys_overlap_area = |r: RectF| -> f32 {
        let mut area = 0.0f32;
        for o in obstacles {
            if o.kind != SurfaceKind::SystemReserved {
                continue;
            }
            let ix = (r.right().min(o.rect.right() + hit_gap) - r.x.max(o.rect.x - hit_gap)).max(0.0);
            let iy = (r.bottom().min(o.rect.bottom() + hit_gap) - r.y.max(o.rect.y - hit_gap)).max(0.0);
            area += ix * iy;
        }
        area
    };

    let mut cur = rect;
    let mut best_fallback = (sys_overlap_area(rect), 0.0f32, rect);

    for _iter in 0..4 {
        let mut best_free: Option<(f32, RectF)> = None;
        let mut best_step: Option<(f32, f32, RectF)> = None;

        for obs in obstacles {
            if obs.kind != SurfaceKind::SystemReserved || !cur.intersects_with_gap(obs.rect, hit_gap) {
                continue;
            }
            let o = obs.rect;
            let candidates = [
                RectF::new(o.x - push_gap - cur.w, cur.y, cur.w, cur.h),
                RectF::new(o.right() + push_gap, cur.y, cur.w, cur.h),
                RectF::new(cur.x, o.y - push_gap - cur.h, cur.w, cur.h),
                RectF::new(cur.x, o.bottom() + push_gap, cur.w, cur.h),
            ];
            for raw in candidates {
                if !fits_in_safe(raw) {
                    continue;
                }
                let c = clamp_rect(raw, safe);
                let d_sq = dist_sq_orig(c);
                if !collides_sys(c) {
                    if best_free.is_none_or(|(bd, _)| d_sq < bd) {
                        best_free = Some((d_sq, c));
                    }
                    continue;
                }
                let ov = sys_overlap_area(c);
                if ov < best_fallback.0 - 0.5
                    || ((ov - best_fallback.0).abs() <= 0.5 && d_sq < best_fallback.1)
                {
                    best_fallback = (ov, d_sq, c);
                }
                if (c.x - cur.x).abs() > 0.5 || (c.y - cur.y).abs() > 0.5 {
                    let better = match best_step {
                        None => true,
                        Some((bo, bd, _)) => ov < bo - 0.5 || ((ov - bo).abs() <= 0.5 && d_sq < bd),
                    };
                    if better {
                        best_step = Some((ov, d_sq, c));
                    }
                }
            }
        }

        if let Some((_, free_rect)) = best_free {
            return free_rect;
        }
        if let Some((_, _, next_rect)) = best_step {
            cur = next_rect;
        } else {
            break;
        }
    }

    best_fallback.2
}

/// Unified WYSIWYG free-canvas drag magnetic snapping:
/// - Regular drag (`!free_mode`): magnetically docks to neighbor seams (`grid.gap_x/gap_y`)
///   and outer workspace edges within a gentle `14*dpi` threshold (never forcing 78px coarse grid
///   stepping), then enforces zero overlap against ALL obstacles (siblings + `SystemReserved`).
/// - Alt free-mode (`free_mode`): skips magnetic snapping, clamps to `safe`, and avoids ONLY
///   `SystemReserved` obstacles (`4*dpi` clearance) during mid-drag so cards can glide freely
///   across siblings; final drop (`WM_LBUTTONUP`) still resolves zero overlap via
///   [`resolve_non_overlapping_rect_tight`].
pub fn snap_drag_rect_unified(
    candidate: RectF,
    obstacles: &[DesktopObstacle],
    grid: &DesktopSurfaceGrid,
    free_mode: bool,
) -> MagneticDockResult {
    let safe = grid.safe_work_area();
    let clamped = grid.clamp_rect_to_safe(candidate);
    let dpi = 0.5 * (grid.dpi_x + grid.dpi_y);
    if free_mode {
        let min_gap = 4.0 * dpi;
        let resolved = avoid_system_reserved_obstacles(clamped, obstacles, safe, min_gap);
        return MagneticDockResult {
            x: resolved.x,
            y: resolved.y,
            snapped_x: false,
            snapped_y: false,
            seams: Vec::new(),
            docked_edges: DockedEdges::default(),
        };
    }

    let mut res = snap_and_dock_rect_with_gap(clamped, obstacles, safe, dpi, grid.gap_x, grid.gap_y);
    let max_x = (grid.safe_right - clamped.w).max(grid.safe_left);
    let max_y = (grid.safe_bottom - clamped.h).max(grid.safe_top);

    let mut fx = res.x;
    let mut fy = res.y;
    let mut snapped_x = res.snapped_x;
    let mut snapped_y = res.snapped_y;
    let mut extra_x_seam_axis: Option<f32> = None;
    let mut extra_y_seam_axis: Option<f32> = None;

    // Gentle workspace outer-edge reference snapping only (no 78px coarse grid stepping).
    if !snapped_x {
        let thresh_x = 14.0 * grid.dpi_x;
        let mut best_x: Option<(f32, f32, f32)> = None;
        let consider_x = |slot: &mut Option<(f32, f32, f32)>, target_x: f32, seam_axis: f32| {
            if target_x < grid.safe_left - 0.5 || target_x > max_x + 0.5 {
                return;
            }
            let d = (target_x - fx).abs();
            if d <= thresh_x && slot.is_none_or(|(bd, _, _)| d < bd) {
                *slot = Some((d, target_x.clamp(grid.safe_left, max_x), seam_axis));
            }
        };

        consider_x(&mut best_x, grid.safe_left, grid.safe_left);
        consider_x(&mut best_x, grid.safe_right - clamped.w, grid.safe_right);

        if let Some((_, tx, axis)) = best_x {
            fx = tx;
            snapped_x = true;
            extra_x_seam_axis = Some(axis);
        }
    }

    if !snapped_y {
        let thresh_y = 14.0 * grid.dpi_y;
        let mut best_y: Option<(f32, f32, f32)> = None;
        let consider_y = |slot: &mut Option<(f32, f32, f32)>, target_y: f32, seam_axis: f32| {
            if target_y < grid.safe_top - 0.5 || target_y > max_y + 0.5 {
                return;
            }
            let d = (target_y - fy).abs();
            if d <= thresh_y && slot.is_none_or(|(bd, _, _)| d < bd) {
                *slot = Some((d, target_y.clamp(grid.safe_top, max_y), seam_axis));
            }
        };

        consider_y(&mut best_y, grid.safe_top, grid.safe_top);
        consider_y(&mut best_y, grid.safe_bottom - clamped.h, grid.safe_bottom);

        if let Some((_, ty, axis)) = best_y {
            fy = ty;
            snapped_y = true;
            extra_y_seam_axis = Some(axis);
        }
    }

    let mut final_rect = grid.clamp_rect_to_safe(RectF::new(fx, fy, clamped.w, clamped.h));
    let tight_gap = grid.gap_x.min(grid.gap_y).max(4.0 * dpi);
    let avoided_rect = resolve_non_overlapping_rect_tight(final_rect, obstacles, safe, tight_gap);
    if (avoided_rect.x - final_rect.x).abs() > 0.5 || (avoided_rect.y - final_rect.y).abs() > 0.5 {
        if (avoided_rect.x - final_rect.x).abs() > 0.5 {
            snapped_x = true;
            extra_x_seam_axis = None;
        }
        if (avoided_rect.y - final_rect.y).abs() > 0.5 {
            snapped_y = true;
            extra_y_seam_axis = None;
        }
        final_rect = avoided_rect;
        let (recomputed_seams, recomputed_edges) =
            collect_seams_and_docked_with_gap(final_rect, obstacles, dpi, grid.gap_x, grid.gap_y);
        res.seams = recomputed_seams;
        res.docked_edges = recomputed_edges;
    }
    if let Some(axis) = extra_x_seam_axis {
        res.seams.push(MagneticSeam {
            orientation: SeamOrientation::Vertical,
            axis_pos: axis,
            span_start: final_rect.y,
            span_end: final_rect.bottom(),
        });
    }
    if let Some(axis) = extra_y_seam_axis {
        res.seams.push(MagneticSeam {
            orientation: SeamOrientation::Horizontal,
            axis_pos: axis,
            span_start: final_rect.x,
            span_end: final_rect.right(),
        });
    }

    res.x = final_rect.x;
    res.y = final_rect.y;
    res.snapped_x = snapped_x;
    res.snapped_y = snapped_y;
    res
}

/// Dual-wing initial slot allocator for builtin/custom widgets: guarantees zero-overlap
/// placement along the outer wings while protecting the golden center desktop corridor.
pub fn allocate_wing_slot_for_widget(
    w_px: f32,
    h_px: f32,
    prefer_right_wing: bool,
    obstacles: &[DesktopObstacle],
    grid: &DesktopSurfaceGrid,
) -> RectF {
    let w = w_px.max(1.0);
    let h = h_px.max(1.0);
    let gap = (grid.gap_x.min(grid.gap_y) - 1.0).max(0.0);
    let work_w = (grid.work_right - grid.work_left).max(1.0);
    let center = 0.5 * (grid.work_left + grid.work_right);
    let center_lo = center - 0.14 * work_w;
    let center_hi = center + 0.14 * work_w;

    let is_free = |r: RectF| -> bool {
        r.x >= grid.safe_left - 0.5
            && r.right() <= grid.safe_right + 0.5
            && r.y >= grid.safe_top - 0.5
            && r.bottom() <= grid.safe_bottom + 0.5
            && !obstacles.iter().any(|o| r.intersects_with_gap(o.rect, gap))
    };
    let invades_center = |r: RectF| -> bool { r.x < center_hi && r.right() > center_lo };
    let scan_col = |x: f32, guard_center: bool| -> Option<RectF> {
        for row in 0..grid.max_rows {
            let r = RectF::new(x, grid.row_y(row), w, h);
            if guard_center && invades_center(r) {
                continue;
            }
            if is_free(r) {
                return Some(grid.clamp_rect_to_safe(r));
            }
        }
        None
    };

    let right_col0 = grid.right_wing_x(0, w);
    let left_col0 = grid.left_wing_x(0);
    let (primary_col0, secondary_col0) = if prefer_right_wing {
        (right_col0, left_col0)
    } else {
        (left_col0, right_col0)
    };

    if let Some(slot) = scan_col(primary_col0, false) {
        return slot;
    }
    if let Some(slot) = scan_col(secondary_col0, false) {
        return slot;
    }

    let max_wing_cols = (((grid.safe_right - grid.safe_left) / grid.step_x.max(1.0)).ceil() as u32)
        .clamp(1, 16);
    for col in 1..=max_wing_cols {
        let primary_x = if prefer_right_wing {
            grid.right_wing_x(col, w)
        } else {
            grid.left_wing_x(col)
        };
        let secondary_x = if prefer_right_wing {
            grid.left_wing_x(col)
        } else {
            grid.right_wing_x(col, w)
        };
        let p_invades = invades_center(RectF::new(primary_x, grid.safe_top, w, h));
        let s_invades = invades_center(RectF::new(secondary_x, grid.safe_top, w, h));
        if !p_invades {
            if let Some(slot) = scan_col(primary_x, true) {
                return slot;
            }
        }
        if !s_invades {
            if let Some(slot) = scan_col(secondary_x, true) {
                return slot;
            }
        }
        if p_invades && s_invades {
            break;
        }
    }

    grid.clamp_rect_to_safe(RectF::new(primary_col0, grid.row_y(0), w, h))
}

/// Pure global zero-overlap solver using gentle single-axis minimal-distance nudges
/// (at most 3 local iterations, never flinging cards across the screen via wide spirals).
/// If no collision-free spot exists within local reach, returns the minimal-overlap clamped rect.
pub fn resolve_non_overlapping_rect(
    desired: RectF,
    obstacles: &[DesktopObstacle],
    work_area: RectF,
    dpi: f32,
) -> RectF {
    resolve_non_overlapping_rect_with_gap(
        desired,
        obstacles,
        work_area,
        dpi,
        current_magnetic_gap_px() as f32,
    )
}

fn resolve_non_overlapping_rect_with_gap(
    desired: RectF,
    obstacles: &[DesktopObstacle],
    work_area: RectF,
    dpi: f32,
    magnetic_gap_px: f32,
) -> RectF {
    let dpi = dpi.clamp(0.5, 4.0);
    let safe_magnetic = if magnetic_gap_px.is_finite() {
        magnetic_gap_px.clamp(4.0, 24.0)
    } else {
        MAGNETIC_SEAM_GAP_PX
    };
    let seam_gap = safe_magnetic * dpi;
    let mod_gap = seam_gap.min(6.0 * dpi).max(4.0 * dpi);
    let sys_gap = 4.0 * dpi;
    let base = clamp_rect(desired, work_area);
    let obs_gap = |o: &DesktopObstacle| -> f32 {
        if o.kind == SurfaceKind::SystemReserved {
            sys_gap
        } else {
            mod_gap
        }
    };
    let is_free = |r: RectF| -> bool {
        !obstacles
            .iter()
            .any(|o| r.intersects_with_gap(o.rect, obs_gap(o)))
    };
    if is_free(base) {
        return base;
    }

    let overlap_area = |r: RectF| -> f32 {
        let mut area = 0.0f32;
        for o in obstacles {
            let g = obs_gap(o);
            let ix = (r.right().min(o.rect.right() + g) - r.x.max(o.rect.x - g)).max(0.0);
            let iy = (r.bottom().min(o.rect.bottom() + g) - r.y.max(o.rect.y - g)).max(0.0);
            area += ix * iy;
        }
        area
    };
    let dist_sq_base = |r: RectF| -> f32 {
        let (dx, dy) = (r.x - base.x, r.y - base.y);
        dx * dx + dy * dy
    };

    let max_local_nudge = 96.0 * dpi;
    let max_local_nudge_sq = max_local_nudge * max_local_nudge;
    let max_sys_nudge = 120.0 * dpi;
    let max_sys_nudge_sq = max_sys_nudge * max_sys_nudge;

    let mut cur = base;
    let mut best_fallback = (overlap_area(base), 0.0f32, base);

    for _iter in 0..2 {
        let mut best_free: Option<(f32, RectF)> = None;
        let mut best_step: Option<(f32, f32, RectF)> = None;

        for obs in obstacles {
            if !cur.intersects_with_gap(obs.rect, obs_gap(obs)) {
                continue;
            }
            let o = obs.rect;
            let push_gap = if obs.kind == SurfaceKind::SystemReserved {
                safe_magnetic.clamp(4.0, 12.0) * dpi
            } else {
                seam_gap.max(mod_gap)
            };
            let nudge_limit_sq = if obs.kind == SurfaceKind::SystemReserved {
                max_sys_nudge_sq
            } else {
                max_local_nudge_sq
            };
            let candidates = [
                RectF::new(o.right() + push_gap, cur.y, base.w, base.h),
                RectF::new(o.x - push_gap - base.w, cur.y, base.w, base.h),
                RectF::new(cur.x, o.bottom() + push_gap, base.w, base.h),
                RectF::new(cur.x, o.y - push_gap - base.h, base.w, base.h),
            ];
            for raw in candidates {
                let c = clamp_rect(raw, work_area);
                let d_sq = dist_sq_base(c);
                if d_sq > nudge_limit_sq {
                    continue;
                }
                if is_free(c) {
                    if best_free.is_none_or(|(bd, _)| d_sq < bd) {
                        best_free = Some((d_sq, c));
                    }
                    continue;
                }
                let ov = overlap_area(c);
                if ov < best_fallback.0 - 0.5
                    || ((ov - best_fallback.0).abs() <= 0.5 && d_sq < best_fallback.1)
                {
                    best_fallback = (ov, d_sq, c);
                }
                if (c.x - cur.x).abs() > 0.5 || (c.y - cur.y).abs() > 0.5 {
                    let better = match best_step {
                        None => true,
                        Some((bo, bd, _)) => ov < bo - 0.5 || ((ov - bo).abs() <= 0.5 && d_sq < bd),
                    };
                    if better {
                        best_step = Some((ov, d_sq, c));
                    }
                }
            }
        }

        if let Some((_, free_rect)) = best_free {
            return free_rect;
        }
        if let Some((_, _, next_rect)) = best_step {
            cur = next_rect;
        } else {
            break;
        }
    }

    best_fallback.2
}

/// Pure coplanar 3-plane spatial pose evaluator with explicit center deadzone and hover-flatten ratios.
pub fn compute_unified_coplanar_pose_with_ratios(
    cfg: SpatialFoldConfig,
    card_cx: f32,
    work_left: f32,
    work_w: f32,
    hover_flatten_t: f32,
    flat_center_ratio: f64,
    hover_flatten_ratio: f64,
) -> SpatialPose {
    let nx = (((card_cx - work_left) / work_w.max(1.0)) * 2.0 - 1.0).clamp(-1.0, 1.0);
    let hover_t = hover_flatten_t.clamp(0.0, 1.0);
    if !cfg.enabled || cfg.max_angle_deg.abs() < 0.01 {
        return SpatialPose { yaw_deg: 0.0, pitch_deg: 0.0, norm_x: nx, norm_y: 0.0, hover_t, tilt_factor: 0.0 };
    }
    let abs_nx = nx.abs();
    let flat_center = if flat_center_ratio.is_finite() { (flat_center_ratio as f32).clamp(0.10, 0.50) } else { 0.30 };
    let transition_span = match cfg.mode {
        SpatialFoldMode::Adaptive => 0.08_f32,
        SpatialFoldMode::Trifold => 0.10_f32,
    };
    let wing_edge = (flat_center + transition_span).min(0.95);
    let plane_w = if abs_nx <= flat_center {
        0.0
    } else if abs_nx >= wing_edge {
        1.0
    } else {
        let t = (abs_nx - flat_center) / (wing_edge - flat_center).max(0.01);
        t * t * (3.0 - 2.0 * t)
    };
    let hover_ratio = if hover_flatten_ratio.is_finite() { (hover_flatten_ratio as f32).clamp(0.0, 0.60) } else { 0.32 };
    let tilt_factor = (plane_w * if cfg.hover_flatten { 1.0 - hover_ratio * hover_t } else { 1.0 }).clamp(0.0, 1.0);
    let yaw_deg = if tilt_factor <= 0.0 { 0.0 } else { -nx.signum() * cfg.max_angle_deg.clamp(0.0, 22.0) * tilt_factor };
    SpatialPose { yaw_deg, pitch_deg: 0.0, norm_x: nx, norm_y: 0.0, hover_t, tilt_factor }
}

/// Shared coplanar 3-plane spatial pose so modules docked together on the Left wing,
/// Center plane, or Right wing share an identical 3D plane with razor-parallel seams.
pub fn compute_unified_coplanar_pose(
    cfg: SpatialFoldConfig,
    card_cx: f32,
    work_left: f32,
    work_w: f32,
    hover_flatten_t: f32,
) -> SpatialPose {
    compute_unified_coplanar_pose_with_ratios(
        cfg,
        card_cx,
        work_left,
        work_w,
        hover_flatten_t,
        current_flat_center_ratio(),
        current_hover_flatten_ratio(),
    )
}

// --- Lightweight Live Luminous Magnetic Seam Overlay (single reusable DComp popup) ---

struct SeamOverlayState { hwnd: HWND, dcomp: DCompSurfaceHost, visible: bool }

thread_local! {
    static SEAM_GLASS: RefCell<Option<Arc<NativeGlassLib>>> = const { RefCell::new(None) };
    static SEAM_OVERLAY: RefCell<Option<SeamOverlayState>> = const { RefCell::new(None) };
}

unsafe extern "system" fn seam_wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn ensure_seam_overlay() -> bool {
    SEAM_OVERLAY.with(|slot| {
        if slot.borrow().is_some() { return true; }
        unsafe {
            let hinst = GetModuleHandleW(null());
            let cls = to_wide_z("DeskPilot_MagneticSeam");
            let mut wc: WNDCLASSEXW = core::mem::zeroed();
            wc.cbSize = core::mem::size_of::<WNDCLASSEXW>() as u32;
            wc.lpfnWndProc = Some(seam_wnd_proc);
            wc.hInstance = hinst;
            wc.lpszClassName = cls.as_ptr();
            let _ = RegisterClassExW(&wc);
            let ex = WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_TRANSPARENT;
            let hwnd = CreateWindowExW(ex, cls.as_ptr(), cls.as_ptr(), WS_POPUP, 0, 0, 16, 16, null_mut(), null_mut(), hinst, null_mut());
            if hwnd.is_null() { return false; }
            let Some(dcomp) = DCompSurfaceHost::create(WinHwnd(hwnd)) else {
                let _ = DestroyWindow(hwnd);
                return false;
            };
            *slot.borrow_mut() = Some(SeamOverlayState { hwnd, dcomp, visible: false });
            true
        }
    })
}

#[derive(Debug, Clone, Copy)]
struct SpatialVisualContext {
    fold_cfg: SpatialFoldConfig,
    flat_center_ratio: f64,
    hover_flatten_ratio: f64,
    magnetic_gap_px: f64,
    show_magnetic_seams: bool,
}

static SPATIAL_VISUAL_CTX: Mutex<SpatialVisualContext> = Mutex::new(SpatialVisualContext {
    fold_cfg: SpatialFoldConfig {
        enabled: true,
        mode: SpatialFoldMode::Adaptive,
        max_angle_deg: 10.0,
        hover_flatten: true,
        prismatic_rim_intensity: 0.78,
    },
    flat_center_ratio: 0.30,
    hover_flatten_ratio: 0.32,
    magnetic_gap_px: 10.0,
    show_magnetic_seams: true,
});

static SEAM_FOLD_CTX: Mutex<Option<(SpatialFoldConfig, RectF)>> = Mutex::new(None);

pub fn set_spatial_visual_context(
    fold_cfg: SpatialFoldConfig,
    flat_center_ratio: f64,
    hover_flatten_ratio: f64,
    magnetic_gap_px: f64,
    show_magnetic_seams: bool,
) {
    let safe_flat = if flat_center_ratio.is_finite() { flat_center_ratio.clamp(0.10, 0.50) } else { 0.30 };
    let safe_hover = if hover_flatten_ratio.is_finite() { hover_flatten_ratio.clamp(0.0, 0.60) } else { 0.32 };
    let safe_gap = if magnetic_gap_px.is_finite() { magnetic_gap_px.clamp(4.0, 24.0) } else { 10.0 };
    if let Ok(mut guard) = SPATIAL_VISUAL_CTX.lock() {
        guard.fold_cfg = fold_cfg;
        guard.flat_center_ratio = safe_flat;
        guard.hover_flatten_ratio = safe_hover;
        guard.magnetic_gap_px = safe_gap;
        guard.show_magnetic_seams = show_magnetic_seams;
    }
    if let Ok(mut guard) = SEAM_FOLD_CTX.lock() {
        if let Some((_, work_area)) = *guard {
            *guard = Some((fold_cfg, work_area));
        }
    }
}

pub fn current_magnetic_gap_px() -> f64 {
    SPATIAL_VISUAL_CTX.lock().map_or(10.0, |g| g.magnetic_gap_px)
}

pub fn show_magnetic_seams_enabled() -> bool {
    SPATIAL_VISUAL_CTX.lock().map_or(true, |g| g.show_magnetic_seams)
}

pub fn current_flat_center_ratio() -> f64 {
    SPATIAL_VISUAL_CTX.lock().map_or(0.30, |g| g.flat_center_ratio)
}

pub fn current_hover_flatten_ratio() -> f64 {
    SPATIAL_VISUAL_CTX.lock().map_or(0.32, |g| g.hover_flatten_ratio)
}

pub fn set_seam_fold_context(fold_cfg: SpatialFoldConfig, work_area: RectF) {
    if let Ok(mut guard) = SEAM_FOLD_CTX.lock() {
        *guard = Some((fold_cfg, work_area));
    }
    if let Ok(mut guard) = SPATIAL_VISUAL_CTX.lock() {
        guard.fold_cfg = fold_cfg;
    }
}

pub fn set_seam_glass(glass: Option<Arc<NativeGlassLib>>) {
    SEAM_GLASS.with(|slot| *slot.borrow_mut() = glass);
}

pub fn show_magnetic_seams(seams: &[MagneticSeam], dpi: f32) {
    if !show_magnetic_seams_enabled() || seams.is_empty() { hide_magnetic_seams(); return; }
    if !ensure_seam_overlay() { return; }
    let dpi = dpi.clamp(0.5, 4.0);
    let (mut s_min_x, mut s_min_y, mut s_max_x, mut s_max_y) = (f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY);
    for s in seams {
        let (x0, y0, x1, y1) = match s.orientation {
            SeamOrientation::Vertical => (s.axis_pos, s.span_start, s.axis_pos, s.span_end),
            SeamOrientation::Horizontal => (s.span_start, s.axis_pos, s.span_end, s.axis_pos),
        };
        s_min_x = s_min_x.min(x0.min(x1));
        s_max_x = s_max_x.max(x0.max(x1));
        s_min_y = s_min_y.min(y0.min(y1));
        s_max_y = s_max_y.max(y0.max(y1));
    }
    let seam_cx = 0.5 * (s_min_x + s_max_x);
    let fold_ctx = SEAM_FOLD_CTX.lock().ok().and_then(|g| *g);
    let active_fold = fold_ctx.and_then(|(fold_cfg, work_area)| {
        if fold_cfg.enabled && fold_cfg.max_angle_deg > 0.05 && work_area.w > 1.0 {
            let pose = compute_unified_coplanar_pose(fold_cfg, seam_cx, work_area.x, work_area.w, 0.0);
            if pose.yaw_deg.abs() > 0.05 {
                return Some((work_area, pose));
            }
        }
        None
    });
    let pad = if active_fold.is_some() { (36.0 * dpi).ceil() } else { (10.0 * dpi).ceil() };
    let (wx, wy) = ((s_min_x - pad).floor() as i32, (s_min_y - pad).floor() as i32);
    let (ww, wh) = (((s_max_x + pad).ceil() as i32 - wx).clamp(8, 4096), ((s_max_y + pad).ceil() as i32 - wy).clamp(8, 4096));

    let mut prims: Vec<OverlayPrimitive<'static>> = Vec::with_capacity(seams.len() * 2);
    for s in seams {
        let span_lo = s.span_start.min(s.span_end);
        let span_hi = s.span_start.max(s.span_end);
        let span_len = (span_hi - span_lo).max(0.0);
        let trim = (12.0 * dpi).min(span_len * 0.16);
        let t0 = span_lo + trim;
        let t1 = span_hi - trim;
        let (x0, y0, x1, y1) = match s.orientation {
            SeamOrientation::Vertical => (s.axis_pos - wx as f32, t0 - wy as f32, s.axis_pos - wx as f32, t1 - wy as f32),
            SeamOrientation::Horizontal => (t0 - wx as f32, s.axis_pos - wy as f32, t1 - wx as f32, s.axis_pos - wy as f32),
        };
        for (half, argb) in [(2.4 * dpi, 0x1CFF_FFFF), (0.65 * dpi, 0xC4FF_FFFF)] {
            prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left: x0.min(x1) - half, top: y0.min(y1) - half, right: x0.max(x1) + half, bottom: y0.max(y1) + half,
                radius: half, fill_argb: argb, border_argb: 0, border_width: 0.0,
            }));
        }
    }

    let fold_matrix = active_fold.and_then(|(work_area, pose)| {
        build_dcomp_wing_fold_matrix(
            wx as f32,
            wy as f32,
            work_area.x,
            work_area.y,
            work_area.w,
            work_area.h,
            pose.yaw_deg,
        )
    });

    SEAM_OVERLAY.with(|slot| {
        if let Some(st) = slot.borrow_mut().as_mut() {
            unsafe { let _ = SetWindowPos(st.hwnd, HWND_TOPMOST, wx, wy, ww, wh, SWP_NOACTIVATE); }
            let _ = st.dcomp.set_spatial_fold_3d(fold_matrix.as_ref());
            let _ = st.dcomp.present_primitives(ww, wh, 0.0, &prims);
            if !st.visible {
                unsafe { let _ = ShowWindow(st.hwnd, SW_SHOWNOACTIVATE); }
                st.visible = true;
            }
        }
    });
}

pub fn hide_magnetic_seams() {
    SEAM_OVERLAY.with(|slot| {
        if let Some(st) = slot.borrow_mut().as_mut() {
            if st.visible {
                unsafe { let _ = ShowWindow(st.hwnd, SW_HIDE); }
                st.visible = false;
            }
        }
    });
}

pub fn trim_magnetic_seams_if_hidden() {
    SEAM_OVERLAY.with(|slot| {
        if let Ok(mut guard) = slot.try_borrow_mut() {
            if let Some(st) = guard.as_mut() {
                if !st.visible {
                    st.dcomp.release_surface();
                    let _ = st.dcomp.set_spatial_fold_3d(None);
                }
            }
        }
    });
}

pub fn destroy_magnetic_seams() {
    SEAM_OVERLAY.with(|slot| {
        if let Some(st) = slot.borrow_mut().take() {
            drop(st.dcomp);
            unsafe { let _ = DestroyWindow(st.hwnd); }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    const WORK: RectF = RectF::new(0.0, 0.0, 1920.0, 1040.0);
    fn obs(id: &str, kind: SurfaceKind, x: f32, y: f32, w: f32, h: f32) -> DesktopObstacle {
        DesktopObstacle { id: id.to_string(), kind, rect: RectF::new(x, y, w, h) }
    }

    #[test]
    fn magnetic_snap_docks_edge_aligns_cross_axis_and_emits_exact_seam() {
        let obstacles = vec![obs("z1", SurfaceKind::SpatialZone, 100.0, 120.0, 240.0, 200.0)];
        let res = snap_and_dock_rect(RectF::new(360.0, 128.0, 200.0, 180.0), &obstacles, WORK, 1.0);
        assert!(res.snapped_x && res.snapped_y);
        assert!((res.x - 350.0).abs() < 0.01 && (res.y - 120.0).abs() < 0.01);
        assert_eq!(res.docked_edges, DockedEdges { left: true, right: false, top: false, bottom: false });
        assert_eq!(res.seams.len(), 1);
        assert_eq!(res.seams[0].orientation, SeamOrientation::Vertical);
        assert!((res.seams[0].axis_pos - 345.0).abs() < 0.01);
        assert!((res.seams[0].span_start - 120.0).abs() < 0.01 && (res.seams[0].span_end - 300.0).abs() < 0.01);
    }

    #[test]
    fn magnetic_snap_docks_vertically_with_right_edge_flush_alignment() {
        let obstacles = vec![obs("w1", SurfaceKind::BuiltinWidget, 600.0, 100.0, 260.0, 140.0)];
        let res = snap_and_dock_rect(RectF::new(668.0, 258.0, 200.0, 120.0), &obstacles, WORK, 1.0);
        assert!(res.snapped_x && res.snapped_y);
        assert!((res.x - 660.0).abs() < 0.01 && (res.y - 250.0).abs() < 0.01 && res.docked_edges.top);
        assert_eq!(res.seams.len(), 1);
        assert_eq!(res.seams[0].orientation, SeamOrientation::Horizontal);
        assert!((res.seams[0].axis_pos - 245.0).abs() < 0.01);
        assert!((res.seams[0].span_start - 660.0).abs() < 0.01 && (res.seams[0].span_end - 860.0).abs() < 0.01);
    }

    #[test]
    fn resolve_non_overlapping_pushes_colliding_card_flush_to_nearest_edge() {
        let obstacles = vec![obs("z_left", SurfaceKind::SpatialZone, 200.0, 200.0, 260.0, 220.0)];
        let placed = resolve_non_overlapping_rect(RectF::new(380.0, 210.0, 200.0, 180.0), &obstacles, WORK, 1.0);
        assert!((placed.x - 470.0).abs() < 0.01 && (placed.y - 210.0).abs() < 0.01);
        assert!(!placed.intersects_with_gap(obstacles[0].rect, 6.0));
    }

    #[test]
    fn resolve_non_overlapping_avoids_system_reserved_surfaces() {
        let obstacles = vec![
            obs("sys_top_capsule", SurfaceKind::SystemReserved, 760.0, 0.0, 400.0, 56.0),
            obs("sys_island", SurfaceKind::SystemReserved, 810.0, 56.0, 300.0, 52.0),
            obs("sys_dock", SurfaceKind::SystemReserved, 660.0, 960.0, 600.0, 80.0),
        ];
        for desired in [RectF::new(820.0, 12.0, 240.0, 140.0), RectF::new(840.0, 920.0, 240.0, 120.0)] {
            let placed = resolve_non_overlapping_rect(desired, &obstacles, WORK, 1.0);
            for o in &obstacles {
                assert!(!placed.intersects_with_gap(o.rect, 4.0), "collided with {}", o.id);
            }
        }
    }

    #[test]
    fn registry_compute_docked_edges_detects_all_four_sides_and_ignores_system() {
        let center = RectF::new(500.0, 400.0, 200.0, 160.0);
        upsert_obstacle("ut_de_left", SurfaceKind::SpatialZone, RectF::new(290.0, 400.0, 200.0, 160.0));
        upsert_obstacle("ut_de_right", SurfaceKind::SingleTile, RectF::new(710.0, 410.0, 120.0, 140.0));
        upsert_obstacle("ut_de_top", SurfaceKind::BuiltinWidget, RectF::new(500.0, 230.0, 200.0, 160.0));
        upsert_obstacle("ut_de_bottom", SurfaceKind::CustomWidget, RectF::new(520.0, 570.0, 160.0, 120.0));
        upsert_obstacle("ut_de_self", SurfaceKind::SpatialZone, center);
        assert_eq!(compute_docked_edges_for("ut_de_self", center, 1.0), DockedEdges { left: true, right: true, top: true, bottom: true });

        remove_obstacle("ut_de_top");
        upsert_obstacle("ut_de_sys_top", SurfaceKind::SystemReserved, RectF::new(500.0, 230.0, 200.0, 160.0));
        let edges2 = compute_docked_edges_for("ut_de_self", center, 1.0);
        assert!(!edges2.top && edges2.left && edges2.right && edges2.bottom);
        for id in ["ut_de_left", "ut_de_right", "ut_de_bottom", "ut_de_self", "ut_de_sys_top"] { remove_obstacle(id); }
    }

    #[test]
    fn unified_coplanar_pose_locks_exact_three_planes_with_smooth_transition() {
        let cfg = SpatialFoldConfig { enabled: true, max_angle_deg: 10.0, hover_flatten: true, ..SpatialFoldConfig::default() };
        let l1 = compute_unified_coplanar_pose(cfg, 180.0, 0.0, 1920.0, 0.0);
        let l2 = compute_unified_coplanar_pose(cfg, 440.0, 0.0, 1920.0, 0.0);
        assert!((l1.yaw_deg - 10.0).abs() < 1e-5 && (l2.yaw_deg - 10.0).abs() < 1e-5 && l1.pitch_deg == 0.0);
        assert_eq!(compute_unified_coplanar_pose(cfg, 960.0, 0.0, 1920.0, 0.0).yaw_deg, 0.0);
        assert_eq!(compute_unified_coplanar_pose(cfg, 672.0, 0.0, 1920.0, 0.0).yaw_deg, 0.0);
        assert_eq!(compute_unified_coplanar_pose(cfg, 1248.0, 0.0, 1920.0, 0.0).yaw_deg, 0.0);
        let r1 = compute_unified_coplanar_pose(cfg, 1480.0, 0.0, 1920.0, 0.0);
        let r2 = compute_unified_coplanar_pose(cfg, 1740.0, 0.0, 1920.0, 0.0);
        assert!((r1.yaw_deg + 10.0).abs() < 1e-5 && (r2.yaw_deg + 10.0).abs() < 1e-5);
        assert!((compute_unified_coplanar_pose(cfg, 0.5 * 1.34 * 1920.0, 0.0, 1920.0, 0.0).yaw_deg + 5.0).abs() < 0.02);
        assert!((compute_unified_coplanar_pose(cfg, 0.5 * 0.66 * 1920.0, 0.0, 1920.0, 0.0).yaw_deg - 5.0).abs() < 0.02);
        let hovered = compute_unified_coplanar_pose(cfg, 180.0, 0.0, 1920.0, 1.0);
        assert!((hovered.yaw_deg - 6.8).abs() < 1e-4 && (hovered.tilt_factor - 0.68).abs() < 1e-4);
    }

    #[test]
    fn left_wing_col1_and_adjacent_col2_share_identical_yaw_on_1080p() {
        let cfg = SpatialFoldConfig {
            enabled: true,
            mode: SpatialFoldMode::Adaptive,
            max_angle_deg: 10.0,
            hover_flatten: true,
            prismatic_rim_intensity: 0.78,
        };
        let col1 = compute_unified_coplanar_pose_with_ratios(cfg, 170.0, 0.0, 1920.0, 0.0, 0.30, 0.32);
        let col2 = compute_unified_coplanar_pose_with_ratios(cfg, 480.0, 0.0, 1920.0, 0.0, 0.30, 0.32);
        assert!(
            (col1.yaw_deg - 10.0).abs() < 1e-5 && (col2.yaw_deg - 10.0).abs() < 1e-5,
            "col1 ({col1:?}) and col2 ({col2:?}) must share identical full wing yaw"
        );
        assert!((col1.yaw_deg - col2.yaw_deg).abs() < 1e-6);
    }

    #[test]
    fn grid_span_logical_size_matches_bento_standards() {
        assert_eq!(grid_span_logical_size(2, 2, 10.0), (146.0, 146.0));
        assert_eq!(grid_span_logical_size(4, 1, 10.0), (302.0, 68.0));
        assert_eq!(grid_span_logical_size(4, 2, 10.0), (302.0, 146.0));
        assert_eq!(grid_span_logical_size(4, 3, 10.0), (302.0, 224.0));
        // Clamp gap to 4..=24 and cols/rows to >=1
        assert_eq!(grid_span_logical_size(0, 0, 1.0), (68.0, 68.0));
        assert_eq!(grid_span_logical_size(2, 2, 100.0), (160.0, 160.0));
    }

    #[test]
    fn snap_size_to_grid_span_snaps_to_nearest_bento_cell_at_hidpi() {
        let (w, h) = snap_size_to_grid_span(445.0, 225.0, 2, 1, 6, 6, 10.0, 1.5, 1.5);
        // 4x2 at 1.5x DPI => (302 * 1.5, 146 * 1.5) = (453.0, 219.0)
        assert!((w - 453.0).abs() < 0.01 && (h - 219.0).abs() < 0.01);

        let (cw, ch) = snap_size_to_grid_span(50.0, 50.0, 2, 2, 4, 4, 10.0, 1.0, 1.0);
        assert_eq!((cw, ch), (146.0, 146.0));
    }

    #[test]
    fn allocate_wing_slot_avoids_overlap_and_protects_center_at_hidpi() {
        let work_4k = RectF::new(0.0, 0.0, 2560.0, 1440.0);
        let grid = DesktopSurfaceGrid::from_work_area(work_4k, 1.5, 1.5, 10.0, 72.0);
        let (w, h) = snap_size_to_grid_span(453.0, 219.0, 2, 2, 6, 6, 10.0, 1.5, 1.5);

        let mut obstacles = Vec::new();
        let slot1 = allocate_wing_slot_for_widget(w, h, true, &obstacles, &grid);
        assert!((slot1.right() - grid.safe_right).abs() < 0.5);
        assert!((slot1.y - grid.safe_top).abs() < 0.5);
        obstacles.push(obs("w1", SurfaceKind::BuiltinWidget, slot1.x, slot1.y, slot1.w, slot1.h));

        let slot2 = allocate_wing_slot_for_widget(w, h, true, &obstacles, &grid);
        assert!((slot2.right() - grid.safe_right).abs() < 0.5);
        assert!(!slot2.intersects_with_gap(slot1, grid.gap_y - 1.0));
        assert!(slot2.bottom() <= grid.safe_bottom + 0.5);

        // Fill entire right wing and left wing with tall blockers; second col must stay outside center corridor
        let mut full_obs = vec![
            obs("r_full", SurfaceKind::SpatialZone, grid.right_wing_x(0, w), grid.safe_top, w, grid.safe_bottom - grid.safe_top),
            obs("l_full", SurfaceKind::SpatialZone, grid.left_wing_x(0), grid.safe_top, w, grid.safe_bottom - grid.safe_top),
        ];
        let small_w = grid.cell_w * 2.0 + grid.gap_x;
        let slot3 = allocate_wing_slot_for_widget(small_w, h, true, &full_obs, &grid);
        let center = 0.5 * (grid.work_left + grid.work_right);
        let center_lo = center - 0.14 * (grid.work_right - grid.work_left);
        let center_hi = center + 0.14 * (grid.work_right - grid.work_left);
        assert!(slot3.right() <= center_lo + 0.5 || slot3.x >= center_hi - 0.5);
        for o in &full_obs {
            assert!(!slot3.intersects_with_gap(o.rect, grid.gap_x - 1.0));
        }
        full_obs.clear();
    }

    #[test]
    fn snap_drag_rect_unified_snaps_to_wing_and_respects_free_mode() {
        let grid = DesktopSurfaceGrid::from_work_area(WORK, 1.0, 1.0, 10.0, 64.0);
        // Near left wing outer edge (safe_left = 18.0) and row 0 (safe_top = 18.0)
        let cand = RectF::new(26.0, 24.0, 302.0, 146.0);
        let snapped = snap_drag_rect_unified(cand, &[], &grid, false);
        assert!(snapped.snapped_x && snapped.snapped_y);
        assert!((snapped.x - grid.safe_left).abs() < 0.01);
        assert!((snapped.y - grid.safe_top).abs() < 0.01);
        assert_eq!(snapped.seams.len(), 2);

        // Free mode (Alt held) disables snapping and emits no seams, still clamping to safe area
        let free = snap_drag_rect_unified(RectF::new(26.0, 990.0, 302.0, 146.0), &[], &grid, true);
        assert!(!free.snapped_x && !free.snapped_y);
        assert!(free.seams.is_empty());
        assert!((free.x - 26.0).abs() < 0.01);
        assert!(free.y + 146.0 <= grid.safe_bottom + 0.01);
    }

    #[test]
    fn authoritative_widget_pos_and_size_roundtrip() {
        let key = "ut_widget_auth_clock";
        clear_authoritative_widget_pos(key);
        assert_eq!(get_authoritative_widget_pos(key), None);

        record_authoritative_widget_pos(key, 128.5, 64.0);
        assert_eq!(get_authoritative_widget_pos(key), Some((128.5, 64.0)));

        clear_authoritative_widget_pos(key);
        assert_eq!(get_authoritative_widget_pos(key), None);

        record_authoritative_widget_size(key, 302.0, 146.0);
        assert_eq!(get_authoritative_widget_size(key), Some((302.0, 146.0)));
    }

    #[test]
    fn snap_drag_rect_unified_excludes_centered_dock_capsule_while_keeping_bottom_corners_free() {
        let grid = DesktopSurfaceGrid::from_work_area(WORK, 1.0, 1.0, 10.0, 0.0);
        let dock_rect = RectF::new(660.0, 962.0, 600.0, 68.0);
        let obstacles = vec![obs(
            "system:floating_dock",
            SurfaceKind::SystemReserved,
            dock_rect.x,
            dock_rect.y,
            dock_rect.w,
            dock_rect.h,
        )];

        // Bottom-left corner: flush to safe_left and safe_bottom without any Dock interference
        // (1.5px from safe_bottom so bottom-edge snap wins over the nearby row_y(11) = 876.0 line)
        let bl = snap_drag_rect_unified(
            RectF::new(grid.safe_left + 4.0, grid.safe_bottom - 146.0 - 1.5, 302.0, 146.0),
            &obstacles,
            &grid,
            false,
        );
        assert!((bl.x - grid.safe_left).abs() < 0.01);
        assert!((bl.y + 146.0 - grid.safe_bottom).abs() < 0.01);

        // Bottom-right corner: flush to safe_right and safe_bottom without any Dock interference
        let br = snap_drag_rect_unified(
            RectF::new(grid.safe_right - 302.0 - 4.0, grid.safe_bottom - 146.0 - 1.5, 302.0, 146.0),
            &obstacles,
            &grid,
            false,
        );
        assert!((br.x + 302.0 - grid.safe_right).abs() < 0.01);
        assert!((br.y + 146.0 - grid.safe_bottom).abs() < 0.01);

        // Dragged directly over the centered Dock capsule: locally pushed outside Dock with gap
        let over_center = snap_drag_rect_unified(
            RectF::new(800.0, 900.0, 302.0, 126.0),
            &obstacles,
            &grid,
            false,
        );
        let over_rect = RectF::new(over_center.x, over_center.y, 302.0, 126.0);
        assert!(!over_rect.intersects_with_gap(dock_rect, 9.5));
        assert!((over_rect.bottom() + 10.0 - dock_rect.y).abs() < 0.5);

        // Dragged overlapping the left shoulder of the Dock capsule: pushed cleanly to left outer edge
        let over_left = snap_drag_rect_unified(
            RectF::new(400.0, 900.0, 302.0, 126.0),
            &obstacles,
            &grid,
            false,
        );
        let over_left_rect = RectF::new(over_left.x, over_left.y, 302.0, 126.0);
        assert!(!over_left_rect.intersects_with_gap(dock_rect, 9.5));
        assert!((over_left_rect.right() + 10.0 - dock_rect.x).abs() < 0.5);
    }

    #[test]
    fn compute_surface_cell_and_span_scale_dynamically_with_icon_size() {
        assert_eq!(compute_surface_cell_logical_px(0), 68.0);
        assert_eq!(compute_surface_cell_logical_px(-8), 68.0);
        assert_eq!(compute_surface_cell_logical_px(10), 56.0);
        assert_eq!(compute_surface_cell_logical_px(22), 56.0);
        assert_eq!(compute_surface_cell_logical_px(34), 68.0);
        assert_eq!(compute_surface_cell_logical_px(40), 74.0);
        assert_eq!(compute_surface_cell_logical_px(52), 86.0);
        assert_eq!(compute_surface_cell_logical_px(80), 86.0);

        // 4x2 spans at 10px gap for 22px, 34px, 40px, 52px icons
        assert_eq!(
            grid_span_logical_size_for_cell(4, 2, compute_surface_cell_logical_px(22), 10.0),
            (254.0, 122.0)
        );
        assert_eq!(
            grid_span_logical_size_for_cell(4, 2, compute_surface_cell_logical_px(34), 10.0),
            (302.0, 146.0)
        );
        assert_eq!(
            grid_span_logical_size_for_cell(4, 2, compute_surface_cell_logical_px(40), 10.0),
            (326.0, 158.0)
        );
        assert_eq!(
            grid_span_logical_size_for_cell(4, 2, compute_surface_cell_logical_px(52), 10.0),
            (374.0, 182.0)
        );
    }

    #[test]
    fn gap_4px_keeps_4x3_widget_flush_above_row3_zone_without_overlap_or_6px_push() {
        let gap = 4.0_f32;
        let grid = DesktopSurfaceGrid::from_work_area(WORK, 1.0, 1.0, gap, 0.0);
        let (w_4x3, h_4x3) = grid_span_logical_size(4, 3, gap);
        assert_eq!((w_4x3, h_4x3), (284.0, 212.0));

        // 4x3 widget (e.g. Calendar) at row 0, and 4-col SpatialZone card directly below at row 3
        let widget_rect = RectF::new(grid.left_wing_x(0), grid.row_y(0), w_4x3, h_4x3);
        let zone_rect = RectF::new(grid.left_wing_x(0), grid.row_y(3), w_4x3, 212.0);
        let net_gap = zone_rect.y - widget_rect.bottom();
        assert!(
            (net_gap - gap).abs() < 1e-4,
            "expected exact 4.0px net gap between row-0 4x3 widget and row-3 zone, got {net_gap}"
        );
        assert!(!widget_rect.intersects_with_gap(zone_rect, gap));

        // Non-overlap solver with gap = 4.0 must keep the 4px-flush widget intact (never pushed to 6px)
        let obstacles = vec![obs("z_row3", SurfaceKind::SpatialZone, zone_rect.x, zone_rect.y, zone_rect.w, zone_rect.h)];
        let kept = resolve_non_overlapping_rect_with_gap(widget_rect, &obstacles, WORK, 1.0, gap);
        assert!((kept.x - widget_rect.x).abs() < 1e-4 && (kept.y - widget_rect.y).abs() < 1e-4);

        // When actually overlapping by 2px, solver pushes back to exact 4.0px seam (not 6.0px)
        let overlapping = RectF::new(widget_rect.x, widget_rect.y + 6.0, widget_rect.w, widget_rect.h);
        let resolved = resolve_non_overlapping_rect_with_gap(overlapping, &obstacles, WORK, 1.0, gap);
        assert!((zone_rect.y - resolved.bottom() - gap).abs() < 1e-4);
    }

    #[test]
    fn canvas_drag_atomic_counter_notifies_only_on_zero_transitions_and_guards_underflow() {
        use std::sync::atomic::AtomicI32;
        static EVENTS: AtomicI32 = AtomicI32::new(0);
        static LAST_STATE: AtomicI32 = AtomicI32::new(-1);
        fn on_drag(active: bool) {
            EVENTS.fetch_add(1, Ordering::SeqCst);
            LAST_STATE.store(if active { 1 } else { 0 }, Ordering::SeqCst);
        }

        // Reset any residual state and test underflow safety
        while is_canvas_dragging() {
            end_canvas_drag();
        }
        EVENTS.store(0, Ordering::SeqCst);
        LAST_STATE.store(-1, Ordering::SeqCst);
        set_canvas_drag_callback(Some(on_drag));

        end_canvas_drag(); // underflow no-op
        assert!(!is_canvas_dragging());
        assert_eq!(EVENTS.load(Ordering::SeqCst), 0);

        begin_canvas_drag(); // 0 -> 1: fires true
        assert!(is_canvas_dragging());
        assert_eq!(EVENTS.load(Ordering::SeqCst), 1);
        assert_eq!(LAST_STATE.load(Ordering::SeqCst), 1);

        begin_canvas_drag(); // 1 -> 2: no duplicate notification
        assert!(is_canvas_dragging());
        assert_eq!(EVENTS.load(Ordering::SeqCst), 1);

        end_canvas_drag(); // 2 -> 1: still dragging
        assert!(is_canvas_dragging());
        assert_eq!(EVENTS.load(Ordering::SeqCst), 1);

        end_canvas_drag(); // 1 -> 0: fires false
        assert!(!is_canvas_dragging());
        assert_eq!(EVENTS.load(Ordering::SeqCst), 2);
        assert_eq!(LAST_STATE.load(Ordering::SeqCst), 0);

        set_canvas_drag_callback(None);
    }

    #[test]
    fn snap_drag_rect_unified_allows_fine_free_positions_without_78px_grid_stepping_and_avoids_siblings() {
        let grid = DesktopSurfaceGrid::from_work_area(WORK, 1.0, 1.0, 4.0, 0.0);
        // Arbitrary mid-canvas coordinate far from workspace edges: must NOT jump to any 78px grid cell
        let mid_cand = RectF::new(513.0, 327.0, 260.0, 180.0);
        let mid_res = snap_drag_rect_unified(mid_cand, &[], &grid, false);
        assert!(!mid_res.snapped_x && !mid_res.snapped_y);
        assert!((mid_res.x - 513.0).abs() < 0.01);
        assert!((mid_res.y - 327.0).abs() < 0.01);

        // Dragging directly over a sibling widget must resolve zero-overlap with exact 4px gap (not 6px)
        let sibling = obs("w_mid", SurfaceKind::BuiltinWidget, 500.0, 300.0, 240.0, 180.0);
        let overlap_cand = RectF::new(520.0, 320.0, 200.0, 160.0);
        let res = snap_drag_rect_unified(overlap_cand, &[sibling.clone()], &grid, false);
        let placed = RectF::new(res.x, res.y, 200.0, 160.0);
        assert!(
            !placed.intersects_with_gap(sibling.rect, 3.5),
            "dragged card must not overlap sibling: placed={placed:?}, sibling={:?}",
            sibling.rect
        );

        // In Alt free_mode, mid-drag glides freely over sibling cards without hard pushback
        // while still avoiding SystemReserved surfaces (top bar / Dynamic Island / Dock).
        let sys_bar = obs("system:top_bar", SurfaceKind::SystemReserved, 760.0, 10.0, 400.0, 44.0);
        let free_res = snap_drag_rect_unified(overlap_cand, &[sibling.clone(), sys_bar.clone()], &grid, true);
        assert!(
            (free_res.x - overlap_cand.x).abs() < 0.01 && (free_res.y - overlap_cand.y).abs() < 0.01,
            "Alt free_mode mid-drag should glide freely over sibling: got ({}, {})",
            free_res.x,
            free_res.y
        );
        let over_sys = RectF::new(820.0, 18.0, 200.0, 140.0);
        let free_sys = snap_drag_rect_unified(over_sys, &[sibling.clone(), sys_bar.clone()], &grid, true);
        let free_sys_rect = RectF::new(free_sys.x, free_sys.y, 200.0, 140.0);
        assert!(
            !free_sys_rect.intersects_with_gap(sys_bar.rect, 3.5),
            "Alt free_mode must still avoid SystemReserved: placed={free_sys_rect:?}"
        );

        // Final drop settle (`WM_LBUTTONUP`) always resolves strictly zero overlap against siblings
        let settled = resolve_non_overlapping_rect_tight(
            RectF::new(free_res.x, free_res.y, overlap_cand.w, overlap_cand.h),
            &[sibling.clone(), sys_bar],
            grid.safe_work_area(),
            4.0,
        );
        assert!(
            !settled.intersects_with_gap(sibling.rect, 3.5),
            "drop settle must guarantee zero overlap after Alt free-drag: settled={settled:?}"
        );
    }

    #[test]
    fn resolve_non_overlapping_rect_tight_slides_past_edge_hugging_obstacles_without_dead_wall() {
        let grid = DesktopSurfaceGrid::from_work_area(WORK, 1.0, 1.0, 10.0, 0.0);
        let safe = grid.safe_work_area();

        // 1. Tall obstacle flush to left edge: dragging past midpoint toward safe.x slides cleanly
        // into the free left-edge pocket below instead of bouncing back right against a dead wall.
        let left_stack = vec![
            obs("left_1", SurfaceKind::SpatialZone, safe.x, safe.y, 240.0, 200.0),
            obs("left_2", SurfaceKind::SpatialZone, safe.x, safe.y + 210.0, 240.0, 200.0),
        ];
        let drag_left_edge = RectF::new(safe.x, safe.y + 80.0, 240.0, 160.0);
        let res_left = resolve_non_overlapping_rect_tight(drag_left_edge, &left_stack, safe, 10.0);
        assert!(
            (res_left.x - safe.x).abs() < 0.5,
            "expected smooth slide to left edge pocket (safe.x={}), got {res_left:?}",
            safe.x
        );
        for o in &left_stack {
            assert!(
                !res_left.intersects_with_gap(o.rect, 9.5),
                "left-edge slide overlapped {}: {res_left:?}",
                o.id
            );
        }

        // 2. Symmetric right-edge obstacle stack: dragging past midpoint toward safe.right slides
        // cleanly into the right-edge free pocket instead of bouncing back left.
        let right_x = safe.right() - 240.0;
        let right_stack = vec![
            obs("right_1", SurfaceKind::SpatialZone, right_x, safe.y, 240.0, 200.0),
            obs("right_2", SurfaceKind::SpatialZone, right_x, safe.y + 210.0, 240.0, 200.0),
        ];
        let drag_right_edge = RectF::new(right_x, safe.y + 80.0, 240.0, 160.0);
        let res_right = resolve_non_overlapping_rect_tight(drag_right_edge, &right_stack, safe, 10.0);
        assert!(
            (res_right.right() - safe.right()).abs() < 0.5,
            "expected smooth slide to right edge pocket (safe.right={}), got {res_right:?}",
            safe.right()
        );
        for o in &right_stack {
            assert!(
                !res_right.intersects_with_gap(o.rect, 9.5),
                "right-edge slide overlapped {}: {res_right:?}",
                o.id
            );
        }
    }
}
