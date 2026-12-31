//! Stage 2: Dual-Wing 4-Column 3D-Tilted Bento Interactive Desktop Icon Zone Frames.
//!
//! Submodules:
//! - `types`: shared Bento enums, layout geometry structs, and Win32 constants.
//! - `reversibility`: crash-proof native `SysListView32` hide/restore state machine.
//! - `bento_grid`: 3-pass Dual-Wing 4-column Bento Magnetic Grid, Golden Smart Auto-Arranger,
//!   resize snapping, view-mode resolution, and inverse-homography hit-testing.
//! - `scan`: desktop item scanner extracting `PinnedSingleTiles` before auto-classification.
//! - `render`: 2× SSAA DirectComposition multi-shape Bento renderer (`1×1` crystal tile,
//!   `4×1`/`2×1`/`1×4` strips, `2×2`/`4×2`/`4×3` grids, `4×2` document list) + edit-mode chrome.
//! - `drag_ghost`: topmost click-through Liquid-Glass floating preview for icon tear-off/merge.
//! - `interact`: Win32 window procedure, smooth hover flatten, scroll, drag, and context menus.

mod bento_grid;
mod drag_ghost;
mod interact;
pub mod pager;
mod render;
mod reversibility;
mod scan;
mod types;

#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use deskpilot_glass::{
    PrismaticRimParams, SpatialFoldConfig, SpatialFoldMode, SpatialPose, SpringTransition,
    build_dcomp_wing_fold_matrix_for_card_interactive,
};
use windows_numerics::Matrix4x4;
use windows_sys::Win32::Foundation::{HWND, POINT};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    BeginDeferWindowPos, CS_DBLCLKS, CreateWindowExW, DeferWindowPos, DestroyWindow,
    EndDeferWindowPos, IsIconic, IsWindow, IsWindowVisible, KillTimer, RegisterClassExW, SW_HIDE,
    SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOREDRAW, SWP_NOZORDER, SetTimer, SetWindowPos,
    ShowWindow, WNDCLASSEXW, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW,
    WS_POPUP,
};

use crate::config::{DesktopGridMetrics, HostConfig, ZoneConfig, hash_debug_sig};
use crate::desktop::{
    apply_desktop_overlay_guards, ensure_window_above_desktop, resolve_above_desktop_anchor,
    to_wide_z,
};
use crate::desktop_layout::{
    self, DesktopObstacle, DockedEdges, RectF, SurfaceKind, compute_unified_coplanar_pose_with_ratios,
};
use crate::glass::NativeGlassLib;

pub use pager::{DesktopPagerManager, WM_HOST_PAGE_SWITCH};
pub use reversibility::{NativeIconAction, NativeIconReversibilityState};
#[allow(unused_imports)]
pub use bento_grid::{
    BENTO_WING_COLS, BentoPlacedItem, apply_card_inner_layout_metrics,
    clamp_resized_rect_against_obstacles, compute_bento_grid_metrics, compute_bento_layout,
    compute_bento_layout_with_obstacles, compute_card_icon_grid_layout,
    compute_compact_zone_layouts, compute_dock_reserved_bottom_px, compute_eight_way_resized_rect,
    compute_max_scroll_y, compute_zone_fold_padding, find_first_free_single_cell,
    format_bento_shape_badge, hit_test_card_point, map_client_to_card_with_matrix,
    resolve_effective_view_mode, screen_point_to_bento_cell, snap_bento_resize_shape,
    snap_screen_point_to_nearest_bento_cell,
};
use bento_grid::{build_compact_layout_from_spec, compute_bento_grid_metrics_from_params};
#[cfg(test)]
pub use bento_grid::find_nearest_free_single_cell;
#[allow(unused_imports)]
pub use interact::{
    apply_bento_box_move_to_config_json, apply_bento_item_drop_to_config_json,
    apply_unpin_single_tile_to_config_json, persist_bento_box_move, persist_bento_item_drop,
};
#[allow(unused_imports)]
pub use drag_ghost::{DragGhostMode, format_drag_ghost_pill, truncate_ghost_text};
#[allow(unused_imports)]
pub use types::{
    BentoBoxSpec, BentoCardKind, BentoDragItemSource, BentoDropTarget, BentoGridMetrics,
    BentoViewMode, CardIconGridMetrics, CompactZoneLayout, DropTargetHalo, ResizeEdge,
    SpatialHitTarget, SpatialVisualState, SpatialZoneItem, WM_HOST_TOGGLE_BENTO_EDIT,
    ZoneContentStats, ZoneWing, resolve_effective_icon_size, resolve_effective_show_header,
};

use interact::spatial_zone_wnd_proc;
use types::{
    BentoCardSource, BentoResolvedCard, SPATIAL_ZONE_FOLD_ANIM_MS,
    TIMER_SPATIAL_ZONE_DRAG_SETTLE_ID, TIMER_SPATIAL_ZONE_FOLD_ANIM_ID,
    TIMER_SPATIAL_ZONE_SCROLL_HIDE_ID,
};

static BENTO_EDIT_MODE: AtomicBool = AtomicBool::new(false);
static SPATIAL_OVERLAYS_VISIBLE: AtomicBool = AtomicBool::new(true);

thread_local! {
    static ACTIVE_SPATIAL_ZONES: RefCell<Vec<SpatialZoneInstance>> = const { RefCell::new(Vec::new()) };
    static CURRENT_SPATIAL_VISUAL: std::cell::Cell<SpatialVisualState> =
        std::cell::Cell::new(SpatialVisualState {
            bento_icon_size: 34,
            bento_label_font_size: 10.0,
            bento_card_corner_radius: 18,
            bento_card_opacity: 0.96,
            bento_magnetic_gap_px: 10,
            bento_show_magnetic_seams: true,
            bento_show_card_headers: true,
            fold_cfg: SpatialFoldConfig {
                enabled: true,
                mode: SpatialFoldMode::Adaptive,
                max_angle_deg: 10.0,
                hover_flatten: true,
                prismatic_rim_intensity: 0.78,
            },
            flat_center_ratio: 0.30,
            hover_flatten_ratio: 0.32,
        });
    static REPAINT_BATCH_CURSOR: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static ACTIVE_DROP_TARGET: std::cell::Cell<(isize, DropTargetHalo)> =
        const { std::cell::Cell::new((0, DropTargetHalo::None)) };
}

/// Returns whether Bento edit mode (inner edit frame, anchor dots, resize handles) is active.
pub fn is_edit_mode() -> bool {
    BENTO_EDIT_MODE.load(Ordering::Acquire)
}

/// Sets global Bento edit mode and immediately repaints all visible spatial cards if changed.
/// Returns the new edit-mode state.
#[allow(dead_code)]
pub fn set_edit_mode(enabled: bool) -> bool {
    let prev = BENTO_EDIT_MODE.swap(enabled, Ordering::AcqRel);
    if prev != enabled {
        if !enabled {
            desktop_layout::hide_magnetic_seams();
            desktop_layout::trim_magnetic_seams_if_hidden();
        }
        SpatialZoneManager::repaint_all_for_edit_mode();
    }
    enabled
}

/// Toggles global Bento edit mode and immediately repaints all visible spatial cards.
/// Returns the new edit-mode state.
#[allow(dead_code)]
pub fn toggle_edit_mode() -> bool {
    let next = !is_edit_mode();
    set_edit_mode(next)
}

pub(crate) struct SpatialZoneInstance {
    pub(crate) card_key: String,
    pub(crate) zone: ZoneConfig,
    pub(crate) layout: CompactZoneLayout,
    pub(crate) hwnd: HWND,
    pub(crate) host_hwnd: usize,
    pub(crate) dcomp_host: *mut c_void,
    pub(crate) glass: Option<Arc<NativeGlassLib>>,
    pub(crate) metrics: DesktopGridMetrics,
    pub(crate) grid_metrics: BentoGridMetrics,
    pub(crate) fold_cfg: SpatialFoldConfig,
    pub(crate) visual: SpatialVisualState,
    pub(crate) icon_size_override: i32,
    pub(crate) zone_frame_style: String,
    pub(crate) enable_wallpaper_refraction: bool,
    pub(crate) dock_reserved_bottom_px: i32,
    pub(crate) items: Vec<SpatialZoneItem>,
    pub(crate) scroll_y: f32,
    pub(crate) scroll_indicator_active: bool,
    pub(crate) hovered_target: Option<SpatialHitTarget>,
    pub(crate) selected_item: Option<usize>,
    pub(crate) mouse_tracked: bool,
    pub(crate) dragging: bool,
    pub(crate) drag_moved: bool,
    pub(crate) drag_start_cursor: POINT,
    pub(crate) drag_start_logical: (i32, i32),
    pub(crate) resizing: bool,
    pub(crate) resize_edge: ResizeEdge,
    pub(crate) resize_start_cursor: POINT,
    pub(crate) resize_start_cols: i32,
    pub(crate) resize_start_rows: i32,
    pub(crate) resize_start_layout: CompactZoneLayout,
    pub(crate) drag_item_pending: Option<usize>,
    pub(crate) dragging_item_idx: Option<usize>,
    pub(crate) drop_halo: DropTargetHalo,
    pub(crate) smooth_active: bool,
    pub(crate) canvas_drag_active: bool,
    pub(crate) last_drag_move_at: Option<Instant>,
    pub(crate) fold_pad_x: i32,
    pub(crate) fold_pad_y: i32,
    pub(crate) hover_spring: SpringTransition,
    pub(crate) zone_hovered: bool,
    pub(crate) hover_pointer_nx: f32,
    pub(crate) hover_pointer_ny: f32,
    pub(crate) hover_pointer_active: bool,
    pub(crate) last_hover_frame_at: Option<Instant>,
    pub(crate) fold_anim_active: bool,
    pub(crate) fold_anim_ticks: u32,
    pub(crate) active_fold_matrix: Option<Matrix4x4>,
    pub(crate) fold_matrix_applied: bool,
    pub(crate) last_fold_interactive: bool,
    pub(crate) last_rim: PrismaticRimParams,
    pub(crate) backdrop_buf: Vec<u8>,
    pub(crate) last_sig: u64,
    pub(crate) last_sx: i32,
    pub(crate) last_sy: i32,
    pub(crate) last_w: i32,
    pub(crate) last_h: i32,
    pub(crate) last_radius: f32,
    pub(crate) sync_sig: u64,
    pub(crate) visible: bool,
    pub(crate) page_index: u8,
    #[allow(dead_code)]
    pub docked_edges: DockedEdges,
}

#[inline]
pub(crate) fn spatial_obstacle_id(card_key: &str) -> String {
    format!("spatial::{card_key}")
}

#[inline]
pub(crate) fn is_spatial_fold_interactive(
    dragging: bool,
    resizing: bool,
    fold_anim_active: bool,
) -> bool {
    dragging || resizing || fold_anim_active
}

#[inline]
pub(crate) fn should_skip_spatial_fold_apply(
    already_applied: bool,
    prev_matrix: Option<&Matrix4x4>,
    next_matrix: Option<&Matrix4x4>,
    prev_interactive: bool,
    next_interactive: bool,
) -> bool {
    already_applied
        && prev_interactive == next_interactive
        && fold_matrix_approx_eq(prev_matrix, next_matrix)
}

#[inline]
fn fold_matrix_approx_eq(a: Option<&Matrix4x4>, b: Option<&Matrix4x4>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => {
            const EPS: f32 = 1e-5;
            (x.M11 - y.M11).abs() <= EPS
                && (x.M12 - y.M12).abs() <= EPS
                && (x.M13 - y.M13).abs() <= EPS
                && (x.M14 - y.M14).abs() <= EPS
                && (x.M21 - y.M21).abs() <= EPS
                && (x.M22 - y.M22).abs() <= EPS
                && (x.M23 - y.M23).abs() <= EPS
                && (x.M24 - y.M24).abs() <= EPS
                && (x.M31 - y.M31).abs() <= EPS
                && (x.M32 - y.M32).abs() <= EPS
                && (x.M33 - y.M33).abs() <= EPS
                && (x.M34 - y.M34).abs() <= EPS
                && (x.M41 - y.M41).abs() <= EPS
                && (x.M42 - y.M42).abs() <= EPS
                && (x.M43 - y.M43).abs() <= EPS
                && (x.M44 - y.M44).abs() <= EPS
        }
        _ => false,
    }
}

impl Drop for SpatialZoneInstance {
    fn drop(&mut self) {
        self.disarm_drag_settle_timer();
        self.disarm_fold_anim_timer();
        self.disarm_scroll_hide_timer();
        self.set_canvas_drag_active(false);
        self.set_smooth_active(false);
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
    }
}

impl SpatialZoneInstance {
    pub(crate) fn dpi_x(&self) -> f32 {
        if self.metrics.dpi_scale_x > 0.1 {
            self.metrics.dpi_scale_x
        } else {
            1.0
        }
    }

    pub(crate) fn dpi_y(&self) -> f32 {
        if self.metrics.dpi_scale_y > 0.1 {
            self.metrics.dpi_scale_y
        } else {
            1.0
        }
    }

    pub(crate) fn set_smooth_active(&mut self, active: bool) {
        if self.smooth_active == active {
            return;
        }
        self.smooth_active = active;
        if active {
            crate::glass::begin_smooth_interaction();
        } else {
            crate::glass::end_smooth_interaction();
        }
    }

    pub(crate) fn set_canvas_drag_active(&mut self, active: bool) {
        if self.canvas_drag_active == active {
            return;
        }
        self.canvas_drag_active = active;
        if active {
            desktop_layout::begin_canvas_drag();
        } else {
            desktop_layout::end_canvas_drag();
        }
    }

    pub(crate) fn disarm_drag_settle_timer(&self) {
        if !self.hwnd.is_null() {
            unsafe {
                KillTimer(self.hwnd, TIMER_SPATIAL_ZONE_DRAG_SETTLE_ID);
            }
        }
    }

    pub(crate) fn disarm_fold_anim_timer(&mut self) {
        self.fold_anim_active = false;
        if !self.hwnd.is_null() {
            unsafe {
                KillTimer(self.hwnd, TIMER_SPATIAL_ZONE_FOLD_ANIM_ID);
            }
        }
    }

    pub(crate) fn disarm_scroll_hide_timer(&mut self) {
        self.scroll_indicator_active = false;
        if !self.hwnd.is_null() {
            unsafe {
                KillTimer(self.hwnd, TIMER_SPATIAL_ZONE_SCROLL_HIDE_ID);
            }
        }
    }

    pub(crate) fn current_hover_t(&self) -> f32 {
        self.hover_spring.value_at(Instant::now()).clamp(0.0, 1.0)
    }

    pub(crate) fn obstacle_id(&self) -> String {
        spatial_obstacle_id(&self.card_key)
    }

    pub(crate) fn effective_icon_size(&self) -> i32 {
        resolve_effective_icon_size(self.visual.bento_icon_size, self.icon_size_override)
    }

    pub(crate) fn effective_show_header(&self) -> bool {
        resolve_effective_show_header(
            self.visual.bento_show_card_headers,
            &self.zone.bento_header_mode,
        )
    }

    pub(crate) fn refresh_inner_layout_in_place(&mut self) {
        let show_hdr = self.effective_show_header();
        let eff_icon = self.effective_icon_size();
        let label_pt = self.visual.bento_label_font_size as f32;
        let dx = self.dpi_x();
        let dy = self.dpi_y();
        apply_card_inner_layout_metrics(&mut self.layout, show_hdr, eff_icon, label_pt, dx, dy);
        self.clamp_scroll();
    }

    pub(crate) fn compute_current_pose(&self, hover_t: f32) -> SpatialPose {
        let cx = self.layout.logical_x as f32 + self.layout.logical_w as f32 * 0.5;
        compute_unified_coplanar_pose_with_ratios(
            self.fold_cfg,
            cx,
            self.metrics.work_left as f32,
            self.metrics.work_w as f32,
            hover_t,
            self.visual.flat_center_ratio,
            0.0,
        )
    }

    pub(crate) fn apply_spatial_fold_matrix_with_pose(
        &mut self,
        glass: &NativeGlassLib,
        pose: SpatialPose,
    ) {
        let hover_t = if self.dragging || self.resizing {
            0.0
        } else {
            self.current_hover_t()
        };
        let (hover_yaw, hover_pitch, hover_scale) =
            if !self.dragging && !self.resizing && self.hover_pointer_active && hover_t > 0.01 {
                (
                    self.hover_pointer_nx * 1.8 * hover_t,
                    -self.hover_pointer_ny * 1.8 * hover_t,
                    1.0 + 0.008 * hover_t,
                )
            } else {
                (0.0, 0.0, 1.0)
            };
        let has_transform = self.fold_cfg.enabled
            && (pose.yaw_deg.abs() >= 1e-4
                || hover_yaw.abs() >= 1e-4
                || hover_pitch.abs() >= 1e-4
                || (hover_scale - 1.0).abs() >= 1e-4);
        let mat = if has_transform {
            let arr = build_dcomp_wing_fold_matrix_for_card_interactive(
                (self.layout.logical_x - self.fold_pad_x) as f32,
                (self.layout.logical_y - self.fold_pad_y) as f32,
                self.layout.logical_x as f32,
                self.layout.logical_y as f32,
                self.layout.logical_w as f32,
                self.layout.logical_h as f32,
                self.metrics.work_left as f32,
                self.metrics.work_top as f32,
                self.metrics.work_w as f32,
                self.metrics.work_h as f32,
                pose.yaw_deg,
                hover_yaw,
                hover_pitch,
                hover_scale,
            );
            Some(Matrix4x4 {
                M11: arr[0],
                M12: arr[1],
                M13: arr[2],
                M14: arr[3],
                M21: arr[4],
                M22: arr[5],
                M23: arr[6],
                M24: arr[7],
                M31: arr[8],
                M32: arr[9],
                M33: arr[10],
                M34: arr[11],
                M41: arr[12],
                M42: arr[13],
                M43: arr[14],
                M44: arr[15],
            })
        } else {
            None
        };
        let interactive = is_spatial_fold_interactive(
            self.dragging,
            self.resizing,
            self.fold_anim_active,
        );
        if should_skip_spatial_fold_apply(
            self.fold_matrix_applied,
            self.active_fold_matrix.as_ref(),
            mat.as_ref(),
            self.last_fold_interactive,
            interactive,
        ) {
            return;
        }
        let _ = glass.dcomp_set_spatial_fold_3d_interactive(
            self.dcomp_host,
            mat.as_ref(),
            interactive,
        );
        self.active_fold_matrix = mat;
        self.fold_matrix_applied = true;
        self.last_fold_interactive = interactive;
    }

    pub(crate) fn map_client_to_card(&self, client_x: f32, client_y: f32) -> (f32, f32) {
        map_client_to_card_with_matrix(
            client_x,
            client_y,
            self.fold_pad_x,
            self.fold_pad_y,
            self.active_fold_matrix.as_ref(),
        )
    }

    pub(crate) fn hit_test_client(&self, client_x: f32, client_y: f32) -> Option<SpatialHitTarget> {
        let (card_x, card_y) = self.map_client_to_card(client_x, client_y);
        hit_test_card_point(
            card_x,
            card_y,
            &self.layout,
            self.dpi_x(),
            self.dpi_y(),
            self.scroll_y,
            self.items.len(),
            is_edit_mode(),
        )
    }

    pub(crate) fn set_zone_hovered(&mut self, hovered: bool) {
        if self.zone_hovered == hovered {
            return;
        }
        self.zone_hovered = hovered;
        if !self.fold_cfg.enabled && self.fold_cfg.prismatic_rim_intensity <= 0.01 {
            self.present_glass();
            return;
        }
        let now = Instant::now();
        self.hover_spring
            .set_target(if hovered { 1.0 } else { 0.0 }, now);
        self.fold_anim_ticks = 0;
        if !self.hwnd.is_null() {
            unsafe {
                SetTimer(
                    self.hwnd,
                    TIMER_SPATIAL_ZONE_FOLD_ANIM_ID,
                    SPATIAL_ZONE_FOLD_ANIM_MS,
                    None,
                );
            }
            self.fold_anim_active = true;
        }
        self.present_glass();
    }

    pub(crate) fn step_fold_animation(&mut self) {
        let now = Instant::now();
        let hover_t = self.hover_spring.value_at(now).clamp(0.0, 1.0);
        let still_running = self.hover_spring.is_running(now);
        self.fold_anim_ticks = self.fold_anim_ticks.wrapping_add(1);
        if !still_running {
            self.disarm_fold_anim_timer();
            self.present_glass();
            return;
        }
        if self.fold_anim_ticks.is_multiple_of(3) {
            self.present_glass();
        } else {
            let pose = self.compute_current_pose(hover_t);
            if let Some(glass) = self.glass.clone() {
                self.apply_spatial_fold_matrix_with_pose(&glass, pose);
            }
        }
    }

    pub(crate) fn clamp_scroll(&mut self) {
        let max_s = compute_max_scroll_y(&self.layout, self.dpi_y(), self.items.len());
        self.scroll_y = self.scroll_y.clamp(0.0, max_s);
    }
}

pub(crate) fn with_spatial_zone<R>(
    hwnd: HWND,
    f: impl FnOnce(&mut SpatialZoneInstance) -> R,
) -> Option<R> {
    ACTIVE_SPATIAL_ZONES.with(|cell| {
        let mut guard = cell.try_borrow_mut().ok()?;
        let z = guard.iter_mut().find(|z| z.hwnd == hwnd)?;
        Some(f(z))
    })
}

pub(crate) fn with_spatial_zone_ref<R>(
    hwnd: HWND,
    f: impl FnOnce(&SpatialZoneInstance) -> R,
) -> Option<R> {
    ACTIVE_SPATIAL_ZONES.with(|cell| {
        let guard = cell.try_borrow().ok()?;
        let z = guard.iter().find(|z| z.hwnd == hwnd)?;
        Some(f(z))
    })
}

/// Clears `selected_item` on every spatial zone card other than `keep_hwnd` and repaints any
/// modified visible card, guaranteeing a single desktop-wide selection across all Bento cards.
pub(crate) fn clear_all_other_selections(keep_hwnd: HWND) {
    ACTIVE_SPATIAL_ZONES.with(|cell| {
        let Ok(mut guard) = cell.try_borrow_mut() else {
            return;
        };
        for z in guard.iter_mut() {
            if z.hwnd != keep_hwnd && z.selected_item.take().is_some() && z.visible && !z.hwnd.is_null() {
                z.present_glass();
            }
        }
    });
}

/// Returns `true` when `(screen_x, screen_y)` lies inside the inner 50% center region
/// (25% inset on every side) of a card so passing near card edges never triggers accidental merge.
#[inline]
pub(crate) fn point_in_merge_center_zone(
    screen_x: i32,
    screen_y: i32,
    lx: i32,
    ly: i32,
    lw: i32,
    lh: i32,
) -> bool {
    let inset_x = ((lw as f32) * 0.25).round() as i32;
    let inset_y = ((lh as f32) * 0.25).round() as i32;
    let inner_l = lx + inset_x;
    let inner_r = (lx + lw - inset_x).max(inner_l);
    let inner_t = ly + inset_y;
    let inner_b = (ly + lh - inset_y).max(inner_t);
    screen_x >= inner_l && screen_x <= inner_r && screen_y >= inner_t && screen_y <= inner_b
}

/// Resolves the live drop-target card under `(screen_x, screen_y)` for drag-ghost & merge-halo
/// preview, returning `(target_hwnd, halo, target_box_name)`. Uses the 25%-inset center hit zone
/// to prevent accidental merges while dragging past edges.
pub(crate) fn find_live_drop_hover_at_screen_point(
    screen_x: i32,
    screen_y: i32,
    exclude_hwnd: HWND,
) -> (isize, DropTargetHalo, Option<String>) {
    ACTIVE_SPATIAL_ZONES.with(|cell| {
        let Ok(guard) = cell.try_borrow() else {
            return (0, DropTargetHalo::None, None);
        };
        let mut multi_hit: Option<(isize, String)> = None;
        for z in guard.iter() {
            if !z.visible || z.hwnd.is_null() || z.hwnd == exclude_hwnd {
                continue;
            }
            if !point_in_merge_center_zone(
                screen_x,
                screen_y,
                z.layout.logical_x,
                z.layout.logical_y,
                z.layout.logical_w,
                z.layout.logical_h,
            ) {
                continue;
            }
            if z.layout.card_kind == BentoCardKind::SingleTile {
                if z.items.first().is_some_and(|it| !it.full_path.is_empty()) {
                    return (z.hwnd as isize, DropTargetHalo::MergeSingle, None);
                }
            } else if multi_hit.is_none() {
                multi_hit = Some((z.hwnd as isize, z.zone.name.clone()));
            }
        }
        if let Some((hwnd_id, name)) = multi_hit {
            (hwnd_id, DropTargetHalo::AbsorbBox, Some(name))
        } else {
            (0, DropTargetHalo::None, None)
        }
    })
}

/// Inspects active spatial zone windows to determine the Bento drop target under `(screen_x, screen_y)`.
/// Prioritizes `SingleTile` targets before `MultiBox` targets (within each card's 25%-inset center
/// merge zone), and falls back to `EmptyCell` snapped via `.round()` from `card_origin` (when
/// dragging a `1×1 SingleTile`) or the cursor without external-obstacle flinging.
pub(crate) fn find_drop_target_at_screen_point(
    screen_x: i32,
    screen_y: i32,
    card_origin: Option<(i32, i32)>,
    exclude_hwnd: HWND,
) -> Option<BentoDropTarget> {
    ACTIVE_SPATIAL_ZONES.with(|cell| {
        let guard = cell.try_borrow().ok()?;
        let mut multi_hit: Option<BentoDropTarget> = None;

        for z in guard.iter() {
            if !z.visible || z.hwnd.is_null() || z.hwnd == exclude_hwnd {
                continue;
            }
            if !point_in_merge_center_zone(
                screen_x,
                screen_y,
                z.layout.logical_x,
                z.layout.logical_y,
                z.layout.logical_w,
                z.layout.logical_h,
            ) {
                continue;
            }
            if z.layout.card_kind == BentoCardKind::SingleTile {
                let tile_path = z
                    .items
                    .first()
                    .map(|it| it.full_path.clone())
                    .unwrap_or_default();
                if !tile_path.is_empty() {
                    return Some(BentoDropTarget::SingleTile {
                        tile_id: z.zone.id.clone(),
                        path: tile_path,
                        wing: z.layout.wing,
                        col: z.layout.bento_col,
                        row: z.layout.bento_row,
                    });
                }
            } else if multi_hit.is_none() {
                multi_hit = Some(BentoDropTarget::MultiBox {
                    zone_id: z.zone.id.clone(),
                });
            }
        }

        if multi_hit.is_some() {
            return multi_hit;
        }

        let grid = guard.first().map(|z| z.grid_metrics)?;
        let occupied: Vec<(ZoneWing, i32, i32, i32, i32)> = guard
            .iter()
            .filter(|z| z.visible && !z.hwnd.is_null() && z.hwnd != exclude_hwnd)
            .map(|z| {
                (
                    z.layout.wing,
                    z.layout.bento_col,
                    z.layout.bento_row,
                    z.layout.bento_cols.max(1),
                    z.layout.bento_rows.max(1),
                )
            })
            .collect();
        let (snap_x, snap_y) = if let Some((ox, oy)) = card_origin {
            (ox as f32, oy as f32)
        } else {
            (
                (screen_x - grid.cell_w / 2) as f32,
                (screen_y - grid.cell_h / 2) as f32,
            )
        };
        let (pref_wing, pref_col, pref_row) =
            snap_screen_point_to_nearest_bento_cell(snap_x, snap_y, 1, 1, &grid);
        let (wing, col, row) = bento_grid::find_nearest_free_single_cell_in_grid(
            &occupied,
            &grid,
            &[],
            pref_wing,
            pref_col,
            pref_row,
        );
        Some(BentoDropTarget::EmptyCell { wing, col, row })
    })
}

/// Finds the first unoccupied `1×1` Bento grid cell across active cards (preferring `preferred_wing`).
pub(crate) fn find_first_free_bento_cell(preferred_wing: ZoneWing) -> (ZoneWing, i32, i32) {
    ACTIVE_SPATIAL_ZONES.with(|cell| {
        let Ok(guard) = cell.try_borrow() else {
            return (preferred_wing, 0, 0);
        };
        let max_rows = guard.first().map(|z| z.grid_metrics.max_rows).unwrap_or(10);
        let occupied: Vec<(ZoneWing, i32, i32, i32, i32)> = guard
            .iter()
            .filter(|z| z.visible)
            .map(|z| {
                (
                    z.layout.wing,
                    z.layout.bento_col,
                    z.layout.bento_row,
                    z.layout.bento_cols.max(1),
                    z.layout.bento_rows.max(1),
                )
            })
            .collect();
        find_first_free_single_cell(&occupied, max_rows, preferred_wing)
    })
}

/// Manager owning the lifecycle of all Dual-Wing 3D Bento Interactive Icon Zone Frames.
pub struct SpatialZoneManager;

impl SpatialZoneManager {
    /// Marks the desktop file/icon scan cache stale (e.g. when `AutoWatcher` detects file changes).
    pub fn invalidate_scan() {
        scan::invalidate_scan_cache();
    }

    /// Returns number of active 3D spatial icon zone windows currently alive.
    #[allow(dead_code)]
    pub fn active_count() -> usize {
        ACTIVE_SPATIAL_ZONES.with(|cell| cell.try_borrow().map(|g| g.len()).unwrap_or(0))
    }

    /// Immediately repaints all visible spatial cards so edit-mode chrome toggles in 1 frame.
    /// When exiting edit mode (`!is_edit_mode()`), cleanly cancels any in-progress drag/resize,
    /// hides drag ghost and magnetic seams, and clears active drop halos.
    pub fn repaint_all_for_edit_mode() {
        let edit_now = is_edit_mode();
        if !edit_now {
            drag_ghost::hide();
            desktop_layout::hide_magnetic_seams();
            ACTIVE_DROP_TARGET.with(|c| c.set((0, DropTargetHalo::None)));
        }
        let mut need_release_capture = false;
        ACTIVE_SPATIAL_ZONES.with(|cell| {
            if let Ok(mut guard) = cell.try_borrow_mut() {
                for z in guard.iter_mut() {
                    if !edit_now {
                        let was_active = z.dragging
                            || z.resizing
                            || z.drag_item_pending.is_some()
                            || z.dragging_item_idx.is_some();
                        if was_active {
                            need_release_capture = true;
                            z.sync_sig = 0;
                        }
                        z.dragging = false;
                        z.drag_moved = false;
                        z.resizing = false;
                        z.drag_item_pending = None;
                        z.dragging_item_idx = None;
                        z.drop_halo = DropTargetHalo::None;
                        if z.hovered_target.is_some_and(|h| h.resize_edge().is_some()) {
                            z.hovered_target = None;
                        }
                        z.disarm_drag_settle_timer();
                        z.set_canvas_drag_active(false);
                        z.set_smooth_active(false);
                    }
                    if z.visible && !z.hwnd.is_null() {
                        z.present_glass();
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

    /// Updates the currently hovered drop-target card halo, repainting ONLY the previously
    /// highlighted card (to clear its halo) and the newly highlighted card (to draw its halo).
    pub fn set_active_drop_target(target_hwnd: isize, halo: DropTargetHalo) {
        let normalized = if target_hwnd == 0 || halo == DropTargetHalo::None {
            (0isize, DropTargetHalo::None)
        } else {
            (target_hwnd, halo)
        };
        let prev = ACTIVE_DROP_TARGET.with(|c| c.get());
        if prev == normalized {
            return;
        }
        ACTIVE_DROP_TARGET.with(|c| c.set(normalized));

        ACTIVE_SPATIAL_ZONES.with(|cell| {
            let Ok(mut guard) = cell.try_borrow_mut() else {
                return;
            };
            for z in guard.iter_mut() {
                let z_hwnd = z.hwnd as isize;
                let desired = if z_hwnd != 0 && z_hwnd == normalized.0 {
                    normalized.1
                } else {
                    DropTargetHalo::None
                };
                if z.drop_halo != desired {
                    z.drop_halo = desired;
                    if z.visible && !z.hwnd.is_null() {
                        z.present_glass();
                    }
                }
            }
        });
    }

    /// Returns the currently active `(target_hwnd, DropTargetHalo)` pair.
    #[allow(dead_code)]
    pub fn active_drop_target() -> (isize, DropTargetHalo) {
        ACTIVE_DROP_TARGET.with(|c| c.get())
    }

    /// Returns the currently active global Bento + 3D spatial visual state.
    pub fn current_visual() -> SpatialVisualState {
        CURRENT_SPATIAL_VISUAL.with(|c| c.get())
    }

    /// Applies a `LiveSpatialUpdate` in memory with minimal-cost refresh (zero disk rescan).
    #[allow(dead_code)]
    pub fn apply_live_spatial_update(update: &crate::ipc::LiveSpatialUpdate) {
        let mut vis = CURRENT_SPATIAL_VISUAL.with(|c| c.get());
        let mut need_context_sync = false;
        let mut need_grid_relayout = false;
        let mut need_inner_relayout = false;
        let mut need_pad_recalc = false;
        let mut need_backdrop_invalidate = false;

        match update {
            crate::ipc::LiveSpatialUpdate::MaxAngle(deg) => {
                vis.fold_cfg.max_angle_deg = if deg.is_finite() {
                    (*deg as f32).clamp(0.0, 22.0)
                } else {
                    10.0
                };
                need_context_sync = true;
                need_pad_recalc = true;
            }
            crate::ipc::LiveSpatialUpdate::RimIntensity(rim) => {
                vis.fold_cfg.prismatic_rim_intensity = if rim.is_finite() {
                    (*rim as f32).clamp(0.0, 1.0)
                } else {
                    0.78
                };
                need_context_sync = true;
            }
            crate::ipc::LiveSpatialUpdate::FlatCenterRatio(ratio) => {
                vis.flat_center_ratio = if ratio.is_finite() {
                    ratio.clamp(0.10, 0.50)
                } else {
                    0.30
                };
                need_context_sync = true;
                need_pad_recalc = true;
            }
            crate::ipc::LiveSpatialUpdate::HoverFlattenRatio(ratio) => {
                vis.hover_flatten_ratio = if ratio.is_finite() {
                    ratio.clamp(0.0, 0.60)
                } else {
                    0.32
                };
                need_context_sync = true;
            }
            crate::ipc::LiveSpatialUpdate::IconSize(px) => {
                let sz = if *px <= 0 { 34 } else { (*px).clamp(22, 52) };
                vis.bento_icon_size = sz;
                desktop_layout::set_surface_icon_size_px(sz);
                // Zero window destroy/recreate: recalculate Bento grid & card frames in place
                // and commit all HWND geometry changes atomically in one DeferWindowPos batch.
                need_grid_relayout = true;
                need_inner_relayout = true;
            }
            crate::ipc::LiveSpatialUpdate::LabelFontSize(pt) => {
                vis.bento_label_font_size = if pt.is_finite() {
                    pt.clamp(8.0, 14.0)
                } else {
                    10.0
                };
                need_inner_relayout = true;
            }
            crate::ipc::LiveSpatialUpdate::CornerRadius(r) => {
                vis.bento_card_corner_radius = if *r < 0 { 18 } else { (*r).clamp(0, 28) };
                need_backdrop_invalidate = true;
            }
            crate::ipc::LiveSpatialUpdate::CardOpacity(op) => {
                vis.bento_card_opacity = if op.is_finite() {
                    op.clamp(0.50, 1.0)
                } else {
                    0.96
                };
            }
            crate::ipc::LiveSpatialUpdate::MagneticGapPx(gap) => {
                vis.bento_magnetic_gap_px = if *gap <= 0 { 10 } else { (*gap).clamp(4, 24) };
                need_context_sync = true;
                need_grid_relayout = true;
            }
            crate::ipc::LiveSpatialUpdate::ShowMagneticSeams(show) => {
                vis.bento_show_magnetic_seams = *show;
                need_context_sync = true;
                if !*show {
                    desktop_layout::hide_magnetic_seams();
                }
            }
            crate::ipc::LiveSpatialUpdate::ShowCardHeaders(show) => {
                vis.bento_show_card_headers = *show;
                need_inner_relayout = true;
            }
            crate::ipc::LiveSpatialUpdate::FoldEnabled(enabled) => {
                vis.fold_cfg.enabled = *enabled;
                need_context_sync = true;
                need_pad_recalc = true;
            }
            crate::ipc::LiveSpatialUpdate::HoverFlatten(enabled) => {
                vis.fold_cfg.hover_flatten = *enabled;
                need_context_sync = true;
            }
            crate::ipc::LiveSpatialUpdate::FoldMode(mode) => {
                vis.fold_cfg.mode = SpatialFoldMode::from_str_lossy(mode);
                need_context_sync = true;
                need_pad_recalc = true;
            }
        }

        CURRENT_SPATIAL_VISUAL.with(|c| c.set(vis));
        if need_context_sync {
            desktop_layout::set_spatial_visual_context(
                vis.fold_cfg,
                vis.flat_center_ratio,
                vis.hover_flatten_ratio,
                vis.bento_magnetic_gap_px as f64,
                vis.bento_show_magnetic_seams,
            );
        }

        let overlays_visible = SPATIAL_OVERLAYS_VISIBLE.load(Ordering::Acquire);
        let pages_enabled = pager::DesktopPagerManager::is_enabled();
        let active_page = pager::DesktopPagerManager::active_page();
        let mut zone_obs = Vec::new();
        let mut tile_obs = Vec::new();
        let mut has_any_zones = false;

        ACTIVE_SPATIAL_ZONES.with(|cell| {
            let Ok(mut guard) = cell.try_borrow_mut() else {
                return;
            };
            has_any_zones = !guard.is_empty();
            let mut pending_moves: Vec<(HWND, i32, i32, i32, i32)> =
                Vec::with_capacity(guard.len());
            let mut pending_vis: Vec<(HWND, bool)> = Vec::new();
            let mut page_placed_obs: HashMap<u8, Vec<DesktopObstacle>> = HashMap::new();

            for z in guard.iter_mut() {
                z.visual = vis;
                z.fold_cfg = vis.fold_cfg;
                z.sync_sig = 0;
                if need_backdrop_invalidate {
                    z.last_sig = 0;
                }
                if need_grid_relayout || need_pad_recalc || need_context_sync {
                    z.fold_matrix_applied = false;
                }
                if !vis.fold_cfg.enabled {
                    z.disarm_fold_anim_timer();
                }

                let target_vis = pager::effective_card_visibility(
                    overlays_visible,
                    z.page_index,
                    active_page,
                    false,
                    pages_enabled,
                );
                if z.visible != target_vis {
                    z.visible = target_vis;
                    if !z.hwnd.is_null() {
                        pending_vis.push((z.hwnd, target_vis));
                    }
                }

                if need_grid_relayout && !z.dragging && !z.resizing {
                    z.grid_metrics = compute_bento_grid_metrics_from_params(
                        vis.bento_icon_size,
                        vis.bento_magnetic_gap_px,
                        z.dock_reserved_bottom_px,
                        &z.metrics,
                    );
                    let is_free_card = z.zone.free_x.is_some() && z.zone.free_y.is_some();
                    if !is_free_card {
                        let is_tile = z.layout.card_kind == BentoCardKind::SingleTile;
                        let max_r = z.grid_metrics.max_rows.max(1);
                        let clamped_rows = if is_tile {
                            1
                        } else {
                            z.layout.bento_rows.max(1).min(max_r)
                        };
                        let clamped_row = z.layout.bento_row.clamp(0, (max_r - clamped_rows).max(0));
                        let spec = BentoBoxSpec {
                            wing: z.layout.wing,
                            col: z.layout.bento_col,
                            row: clamped_row,
                            cols: if is_tile { 1 } else { z.layout.bento_cols.max(1) },
                            rows: clamped_rows,
                            view_mode: z.layout.view_mode,
                        };
                        z.layout = build_compact_layout_from_spec(
                            spec,
                            z.layout.card_kind,
                            &z.grid_metrics,
                        );
                    }
                    // Defensively clamp card outer bounds to desktop work area and resolve any
                    // overlap against external obstacles or earlier same-page cards.
                    let work_left = z.metrics.work_left;
                    let work_top = z.metrics.work_top;
                    let work_right = work_left + z.metrics.work_w.max(1);
                    let work_bottom = work_top + z.metrics.work_h.max(1);
                    z.layout.logical_w = z.layout.logical_w.clamp(48, z.metrics.work_w.max(48));
                    z.layout.logical_h = z.layout.logical_h.clamp(48, z.metrics.work_h.max(48));
                    z.layout.logical_x = z
                        .layout
                        .logical_x
                        .clamp(work_left, (work_right - z.layout.logical_w).max(work_left));
                    z.layout.logical_y = z
                        .layout
                        .logical_y
                        .clamp(work_top, (work_bottom - z.layout.logical_h).max(work_top));

                    let page_obs = page_placed_obs.entry(z.page_index).or_insert_with(|| {
                        desktop_layout::snapshot_obstacles_for_page(None, z.page_index)
                            .into_iter()
                            .filter(|o| {
                                matches!(
                                    o.kind,
                                    SurfaceKind::SystemReserved
                                        | SurfaceKind::BuiltinWidget
                                        | SurfaceKind::CustomWidget
                                )
                            })
                            .collect()
                    });
                    let work_area = RectF::new(
                        work_left as f32,
                        work_top as f32,
                        z.metrics.work_w.max(1) as f32,
                        z.metrics.work_h.max(1) as f32,
                    );
                    let surface_grid = desktop_layout::DesktopSurfaceGrid::from_work_area(
                        work_area,
                        z.dpi_x(),
                        z.dpi_y(),
                        vis.bento_magnetic_gap_px as f32,
                        z.dock_reserved_bottom_px.max(0) as f32,
                    );
                    let safe = surface_grid.safe_work_area();
                    let avg_dpi = 0.5 * (z.dpi_x() + z.dpi_y());
                    let tight_gap = surface_grid.gap_x.min(surface_grid.gap_y).max(4.0 * avg_dpi);
                    let cand_rect = RectF::new(
                        z.layout.logical_x as f32,
                        z.layout.logical_y as f32,
                        z.layout.logical_w as f32,
                        z.layout.logical_h as f32,
                    );
                    let resolved = desktop_layout::resolve_non_overlapping_rect_tight(
                        cand_rect,
                        page_obs,
                        safe,
                        tight_gap,
                    );
                    z.layout.logical_x = resolved.x.round() as i32;
                    z.layout.logical_y = resolved.y.round() as i32;
                    let is_tile = z.layout.card_kind == BentoCardKind::SingleTile;
                    page_obs.push(DesktopObstacle {
                        id: z.obstacle_id(),
                        kind: if is_tile {
                            SurfaceKind::SingleTile
                        } else {
                            SurfaceKind::SpatialZone
                        },
                        rect: RectF::new(
                            z.layout.logical_x as f32,
                            z.layout.logical_y as f32,
                            z.layout.logical_w as f32,
                            z.layout.logical_h as f32,
                        ),
                    });

                    z.refresh_inner_layout_in_place();
                    let (pad_x, pad_y) = compute_zone_fold_padding(
                        z.layout.logical_x,
                        z.layout.logical_y,
                        z.layout.logical_w,
                        z.layout.logical_h,
                        &z.metrics,
                        &z.fold_cfg,
                    );
                    z.fold_pad_x = pad_x;
                    z.fold_pad_y = pad_y;
                    z.last_sig = 0;
                    if !z.hwnd.is_null() {
                        pending_moves.push((
                            z.hwnd,
                            z.layout.logical_x - pad_x,
                            z.layout.logical_y - pad_y,
                            z.layout.logical_w + pad_x * 2,
                            z.layout.logical_h + pad_y * 2,
                        ));
                    }
                } else if need_pad_recalc && !z.dragging && !z.resizing {
                    if need_inner_relayout {
                        z.refresh_inner_layout_in_place();
                    }
                    let (pad_x, pad_y) = compute_zone_fold_padding(
                        z.layout.logical_x,
                        z.layout.logical_y,
                        z.layout.logical_w,
                        z.layout.logical_h,
                        &z.metrics,
                        &z.fold_cfg,
                    );
                    if (pad_x, pad_y) != (z.fold_pad_x, z.fold_pad_y) {
                        z.fold_pad_x = pad_x;
                        z.fold_pad_y = pad_y;
                        z.last_sig = 0;
                        if !z.hwnd.is_null() {
                            pending_moves.push((
                                z.hwnd,
                                z.layout.logical_x - pad_x,
                                z.layout.logical_y - pad_y,
                                z.layout.logical_w + pad_x * 2,
                                z.layout.logical_h + pad_y * 2,
                            ));
                        }
                    }
                } else if need_inner_relayout {
                    z.refresh_inner_layout_in_place();
                }

                if need_grid_relayout || need_pad_recalc {
                    let is_tile = z.layout.card_kind == BentoCardKind::SingleTile;
                    let obs = DesktopObstacle {
                        id: z.obstacle_id(),
                        kind: if is_tile {
                            SurfaceKind::SingleTile
                        } else {
                            SurfaceKind::SpatialZone
                        },
                        rect: RectF::new(
                            z.layout.logical_x as f32,
                            z.layout.logical_y as f32,
                            z.layout.logical_w as f32,
                            z.layout.logical_h as f32,
                        ),
                    };
                    if is_tile {
                        tile_obs.push((obs, Some(z.page_index)));
                    } else {
                        zone_obs.push((obs, Some(z.page_index)));
                    }
                }
            }

            if !pending_moves.is_empty() {
                let mut hdwp = unsafe { BeginDeferWindowPos(pending_moves.len() as i32) };
                let mut committed = false;
                if !hdwp.is_null() {
                    let mut ok = true;
                    for &(hwnd, wx, wy, ww, wh) in &pending_moves {
                        let next = unsafe {
                            DeferWindowPos(
                                hdwp,
                                hwnd,
                                null_mut(),
                                wx,
                                wy,
                                ww,
                                wh,
                                SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOREDRAW,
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
                    for &(hwnd, wx, wy, ww, wh) in &pending_moves {
                        unsafe {
                            SetWindowPos(
                                hwnd,
                                null_mut(),
                                wx,
                                wy,
                                ww,
                                wh,
                                SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOREDRAW,
                            );
                        }
                    }
                }
            }

            for &(hwnd, show) in &pending_vis {
                unsafe {
                    ShowWindow(hwnd, if show { SW_SHOWNOACTIVATE } else { SW_HIDE });
                }
            }

            for z in guard.iter_mut() {
                if z.visible && !z.hwnd.is_null() {
                    z.present_glass();
                }
            }
        });

        if (need_grid_relayout || need_pad_recalc) && overlays_visible && has_any_zones {
            desktop_layout::replace_kind_obstacles_with_pages(SurfaceKind::SpatialZone, zone_obs);
            desktop_layout::replace_kind_obstacles_with_pages(SurfaceKind::SingleTile, tile_obs);
        }
    }

    /// Synchronizes all 3D Bento icon zone and 1×1 pinned tile windows from `cfg` and desktop metrics.
    /// Returns the count of active 3D spatial cards after sync.
    pub fn sync(
        cfg: &HostConfig,
        metrics: &DesktopGridMetrics,
        glass: Option<&Arc<NativeGlassLib>>,
        host_hwnd: usize,
        visible: bool,
    ) -> usize {
        if !cfg.spatial_fold_enabled
            || !cfg.show_zone_frames
            || (cfg.zones.is_empty() && cfg.pinned_single_tiles.is_empty())
        {
            Self::destroy();
            return 0;
        }
        let Some(glass_arc) = glass else {
            Self::destroy();
            return 0;
        };

        let skip_system = cfg.top_system_bar_enabled && cfg.top_system_bar_hide_native_icons;
        let active_zone_ids: Vec<String> = cfg
            .zones
            .iter()
            .filter(|z| !(skip_system && z.id.eq_ignore_ascii_case("system")))
            .map(|z| z.id.clone())
            .collect();

        if active_zone_ids.is_empty() && cfg.pinned_single_tiles.is_empty() {
            Self::destroy();
            return 0;
        }

        if !glass_arc.has_wallpaper_frame() {
            let _ =
                glass_arc.refresh_wallpaper_for_desktop(metrics.screen_w, metrics.screen_h, true);
        }
        drag_ghost::set_glass(Some(Arc::clone(glass_arc)));
        desktop_layout::set_seam_glass(Some(Arc::clone(glass_arc)));

        let visual = SpatialVisualState::from_host_config(cfg);
        CURRENT_SPATIAL_VISUAL.with(|c| c.set(visual));
        desktop_layout::set_spatial_visual_context(
            visual.fold_cfg,
            visual.flat_center_ratio,
            visual.hover_flatten_ratio,
            visual.bento_magnetic_gap_px as f64,
            visual.bento_show_magnetic_seams,
        );
        if !visual.bento_show_magnetic_seams {
            desktop_layout::hide_magnetic_seams();
        }

        let dpi_x = if metrics.dpi_scale_x > 0.1 {
            metrics.dpi_scale_x
        } else {
            1.0
        };
        let icon_px = crate::desktop_snapshot::preferred_desktop_icon_extract_px(dpi_x);
        let scan_res = scan::get_or_refresh_desktop_items(cfg, &active_zone_ids, icon_px);

        SPATIAL_OVERLAYS_VISIBLE.store(visible, Ordering::Release);
        let pages_enabled = cfg.desktop_pages.enabled;
        let page_count = cfg.desktop_pages.clamped_page_count();
        let active_page = cfg.desktop_pages.clamped_active_page();
        desktop_layout::set_active_obstacle_page(active_page);

        let grid = compute_bento_grid_metrics(cfg, metrics);
        let mut cards: Vec<BentoResolvedCard> =
            Vec::with_capacity(cfg.zones.len() + cfg.pinned_single_tiles.len());

        let page_iter_count = if pages_enabled { page_count } else { 1 };
        for page_idx in 0..page_iter_count {
            let page_zones: Vec<ZoneConfig> = cfg
                .zones
                .iter()
                .filter(|z| {
                    let zp = if pages_enabled {
                        cfg.desktop_pages.zone_page(&z.id)
                    } else {
                        0
                    };
                    zp == page_idx
                })
                .cloned()
                .collect();
            let page_tiles: Vec<crate::config::PinnedSingleTileConfig> = cfg
                .pinned_single_tiles
                .iter()
                .filter(|t| {
                    let tp = if pages_enabled {
                        cfg.desktop_pages.tile_page(&t.id)
                    } else {
                        0
                    };
                    tp == page_idx
                })
                .cloned()
                .collect();
            if page_zones.is_empty() && page_tiles.is_empty() {
                continue;
            }
            let page_ext_obs: Vec<DesktopObstacle> =
                desktop_layout::snapshot_obstacles_for_page(None, page_idx)
                    .into_iter()
                    .filter(|o| {
                        matches!(
                            o.kind,
                            SurfaceKind::SystemReserved
                                | SurfaceKind::BuiltinWidget
                                | SurfaceKind::CustomWidget
                        )
                    })
                    .collect();
            let (_, placed) = compute_bento_layout_with_obstacles(
                &page_zones,
                &page_tiles,
                Some(&scan_res.zone_stats),
                cfg,
                metrics,
                &page_ext_obs,
            );
            for p in placed {
                match p.source {
                    BentoCardSource::Zone(zone_idx) => {
                        let zcfg = &page_zones[zone_idx];
                        let key = zcfg.id.to_ascii_lowercase();
                        let items = scan_res.by_zone.get(&key).cloned().unwrap_or_default();
                        cards.push(BentoResolvedCard {
                            key,
                            source: p.source,
                            zone: zcfg.clone(),
                            icon_size_override: zcfg.bento_icon_size,
                            layout: p.layout,
                            items,
                            page_index: page_idx,
                        });
                    }
                    BentoCardSource::SingleTile(tile_idx) => {
                        let tile = &page_tiles[tile_idx];
                        let tile_id = tile.id.to_ascii_lowercase();
                        let key = format!("tile::{tile_id}");
                        let item = scan_res.by_tile.get(&tile_id).cloned();
                        let label = item
                            .as_ref()
                            .map(|it| it.label.clone())
                            .unwrap_or_else(|| tile.custom_label.clone());
                        let accent = if tile.accent.trim().is_empty() {
                            "#38BDF8".to_string()
                        } else {
                            tile.accent.clone()
                        };
                        let synth_zone = ZoneConfig {
                            id: tile.id.clone(),
                            name: label,
                            accent_hex: accent,
                            bento_wing: tile.wing.clone(),
                            bento_col: p.spec.col,
                            bento_row: p.spec.row,
                            bento_cols: 1,
                            bento_rows: 1,
                            bento_view_mode: "icons".to_string(),
                            bento_group_kind: "single_tile".to_string(),
                            bento_icon_size: tile.icon_size,
                            free_x: tile.free_x,
                            free_y: tile.free_y,
                            ..Default::default()
                        };
                        cards.push(BentoResolvedCard {
                            key,
                            source: p.source,
                            zone: synth_zone,
                            icon_size_override: tile.icon_size,
                            layout: p.layout,
                            items: item.into_iter().collect(),
                            page_index: page_idx,
                        });
                    }
                }
            }
        }
        if cards.is_empty() {
            Self::destroy();
            return 0;
        }

        if visible {
            let mut zone_obs = Vec::new();
            let mut tile_obs = Vec::new();
            for card in &cards {
                let is_tile = card.layout.card_kind == BentoCardKind::SingleTile;
                let obs = DesktopObstacle {
                    id: spatial_obstacle_id(&card.key),
                    kind: if is_tile {
                        SurfaceKind::SingleTile
                    } else {
                        SurfaceKind::SpatialZone
                    },
                    rect: RectF::new(
                        card.layout.logical_x as f32,
                        card.layout.logical_y as f32,
                        card.layout.logical_w as f32,
                        card.layout.logical_h as f32,
                    ),
                };
                if is_tile {
                    tile_obs.push((obs, Some(card.page_index)));
                } else {
                    zone_obs.push((obs, Some(card.page_index)));
                }
            }
            desktop_layout::replace_kind_obstacles_with_pages(SurfaceKind::SpatialZone, zone_obs);
            desktop_layout::replace_kind_obstacles_with_pages(SurfaceKind::SingleTile, tile_obs);
        } else {
            desktop_layout::replace_kind_obstacles_with_pages(SurfaceKind::SpatialZone, Vec::new());
            desktop_layout::replace_kind_obstacles_with_pages(SurfaceKind::SingleTile, Vec::new());
            desktop_layout::hide_magnetic_seams();
        }

        let fold_cfg = visual.fold_cfg;
        let dock_reserved = compute_dock_reserved_bottom_px(cfg, metrics);
        let enable_refraction = cfg.widgets.enable_wallpaper_refraction;
        let edit_mode_now = is_edit_mode();

        // Drain existing windows outside RefCell borrow to prevent DestroyWindow re-entrancy
        let existing_list: Vec<SpatialZoneInstance> = ACTIVE_SPATIAL_ZONES.with(|cell| {
            cell.try_borrow_mut()
                .ok()
                .map(|mut g| core::mem::take(&mut *g))
                .unwrap_or_default()
        });
        let mut existing_map: HashMap<String, SpatialZoneInstance> = existing_list
            .into_iter()
            .map(|z| (z.card_key.clone(), z))
            .collect();

        let mut next_active = Vec::with_capacity(cards.len());

        unsafe {
            let hinst = GetModuleHandleW(null());
            let cls = to_wide_z("DeskPilot.RustHost.SpatialZone");
            let wc = WNDCLASSEXW {
                cbSize: core::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_DBLCLKS,
                lpfnWndProc: Some(spatial_zone_wnd_proc),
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

            for card in cards {
                let layout = card.layout;
                let (pad_x, pad_y) = compute_zone_fold_padding(
                    layout.logical_x,
                    layout.logical_y,
                    layout.logical_w,
                    layout.logical_h,
                    metrics,
                    &fold_cfg,
                );
                let surf_x = layout.logical_x - pad_x;
                let surf_y = layout.logical_y - pad_y;
                let surf_w = layout.logical_w + pad_x * 2;
                let surf_h = layout.logical_h + pad_y * 2;

                let card_visible = pager::effective_card_visibility(
                    visible,
                    card.page_index,
                    active_page,
                    false,
                    pages_enabled,
                );
                let obs_id = spatial_obstacle_id(&card.key);
                let docked_edges = if card_visible {
                    desktop_layout::compute_docked_edges_for(
                        &obs_id,
                        RectF::new(
                            layout.logical_x as f32,
                            layout.logical_y as f32,
                            layout.logical_w as f32,
                            layout.logical_h as f32,
                        ),
                        dpi_x,
                    )
                } else {
                    DockedEdges::default()
                };

                let item_sig = hash_debug_sig(
                    &card
                        .items
                        .iter()
                        .map(|it| (&it.full_path, &it.label))
                        .collect::<Vec<_>>(),
                );
                let sig = hash_debug_sig(&(
                    (&card.key, &card.zone.name, &card.zone.accent_hex, &cfg.zone_frame_style),
                    (
                        layout.logical_x,
                        layout.logical_y,
                        layout.logical_w,
                        layout.logical_h,
                        layout.header_h,
                        layout.compact_cols,
                        layout.cell_h,
                        layout.card_kind,
                        layout.view_mode,
                        pad_x,
                        pad_y,
                    ),
                    (
                        enable_refraction,
                        fold_cfg.enabled,
                        fold_cfg.mode as u8,
                        fold_cfg.max_angle_deg.to_bits(),
                        fold_cfg.hover_flatten,
                        fold_cfg.prismatic_rim_intensity.to_bits(),
                        visual.flat_center_ratio.to_bits(),
                        visual.hover_flatten_ratio.to_bits(),
                    ),
                    (
                        visual.bento_icon_size,
                        card.icon_size_override,
                        visual.bento_label_font_size.to_bits(),
                        visual.bento_card_corner_radius,
                        visual.bento_card_opacity.to_bits(),
                        visual.bento_magnetic_gap_px,
                        visual.bento_show_magnetic_seams,
                        visual.bento_show_card_headers,
                        &card.zone.bento_header_mode,
                        edit_mode_now,
                    ),
                    (
                        docked_edges.left,
                        docked_edges.right,
                        docked_edges.top,
                        docked_edges.bottom,
                        item_sig,
                        card_visible,
                        card.page_index,
                    ),
                ));

                if let Some(mut inst) = existing_map.remove(&card.key) {
                    if inst.sync_sig == sig {
                        next_active.push(inst);
                        continue;
                    }
                    let prev_surf = (
                        inst.layout.logical_x - inst.fold_pad_x,
                        inst.layout.logical_y - inst.fold_pad_y,
                        inst.layout.logical_w + inst.fold_pad_x * 2,
                        inst.layout.logical_h + inst.fold_pad_y * 2,
                    );
                    let rect_changed = prev_surf != (surf_x, surf_y, surf_w, surf_h);
                    let vis_changed = inst.visible != card_visible;
                    let backdrop_style_changed = inst.zone_frame_style != cfg.zone_frame_style
                        || inst.enable_wallpaper_refraction != enable_refraction;
                    inst.zone = card.zone;
                    inst.layout = layout;
                    inst.host_hwnd = host_hwnd;
                    inst.glass = Some(Arc::clone(glass_arc));
                    inst.metrics = *metrics;
                    inst.grid_metrics = grid;
                    inst.fold_cfg = fold_cfg;
                    inst.visual = visual;
                    inst.icon_size_override = card.icon_size_override;
                    inst.zone_frame_style = cfg.zone_frame_style.clone();
                    inst.enable_wallpaper_refraction = enable_refraction;
                    inst.dock_reserved_bottom_px = dock_reserved;
                    inst.items = card.items;
                    inst.fold_pad_x = pad_x;
                    inst.fold_pad_y = pad_y;
                    inst.sync_sig = sig;
                    inst.visible = card_visible;
                    inst.page_index = card.page_index;
                    inst.docked_edges = docked_edges;
                    if backdrop_style_changed {
                        inst.last_sig = 0;
                    }
                    if inst
                        .selected_item
                        .is_some_and(|sel| sel >= inst.items.len())
                    {
                        inst.selected_item = None;
                    }

                    if rect_changed || (vis_changed && card_visible) {
                        let (anchor, flags) = if vis_changed && card_visible {
                            (
                                resolve_above_desktop_anchor(inst.hwnd),
                                SWP_NOACTIVATE | SWP_NOREDRAW,
                            )
                        } else {
                            (
                                null_mut(),
                                SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOREDRAW,
                            )
                        };
                        SetWindowPos(
                            inst.hwnd,
                            anchor,
                            surf_x,
                            surf_y,
                            surf_w,
                            surf_h,
                            flags,
                        );
                    }
                    if !card_visible {
                        inst.dragging = false;
                        inst.drag_moved = false;
                        inst.resizing = false;
                        inst.drag_item_pending = None;
                        inst.dragging_item_idx = None;
                        inst.drop_halo = DropTargetHalo::None;
                        inst.zone_hovered = false;
                        inst.hover_pointer_active = false;
                        inst.hover_pointer_nx = 0.0;
                        inst.hover_pointer_ny = 0.0;
                        inst.last_hover_frame_at = None;
                        inst.disarm_drag_settle_timer();
                        inst.disarm_fold_anim_timer();
                        inst.disarm_scroll_hide_timer();
                        inst.set_canvas_drag_active(false);
                        inst.set_smooth_active(false);
                    }
                    if card_visible {
                        inst.present_glass();
                    }
                    if vis_changed {
                        ShowWindow(
                            inst.hwnd,
                            if card_visible { SW_SHOWNOACTIVATE } else { SW_HIDE },
                        );
                    }
                    next_active.push(inst);
                    continue;
                }

                let hwnd = CreateWindowExW(
                    WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                    cls.as_ptr(),
                    cls.as_ptr(),
                    WS_POPUP,
                    surf_x,
                    surf_y,
                    surf_w,
                    surf_h,
                    null_mut(),
                    null_mut(),
                    hinst,
                    null(),
                );
                if hwnd.is_null() {
                    continue;
                }
                apply_desktop_overlay_guards(hwnd);
                let dcomp_host = glass_arc.create_dcomp_host(hwnd);
                if dcomp_host.is_null() {
                    DestroyWindow(hwnd);
                    continue;
                }

                let mut inst = SpatialZoneInstance {
                    card_key: card.key,
                    zone: card.zone,
                    layout,
                    hwnd,
                    host_hwnd,
                    dcomp_host,
                    glass: Some(Arc::clone(glass_arc)),
                    metrics: *metrics,
                    grid_metrics: grid,
                    fold_cfg,
                    visual,
                    icon_size_override: card.icon_size_override,
                    zone_frame_style: cfg.zone_frame_style.clone(),
                    enable_wallpaper_refraction: enable_refraction,
                    dock_reserved_bottom_px: dock_reserved,
                    items: card.items,
                    scroll_y: 0.0,
                    scroll_indicator_active: false,
                    hovered_target: None,
                    selected_item: None,
                    mouse_tracked: false,
                    dragging: false,
                    drag_moved: false,
                    drag_start_cursor: POINT { x: 0, y: 0 },
                    drag_start_logical: (layout.logical_x, layout.logical_y),
                    resizing: false,
                    resize_edge: ResizeEdge::SE,
                    resize_start_cursor: POINT { x: 0, y: 0 },
                    resize_start_cols: layout.bento_cols.max(1),
                    resize_start_rows: layout.bento_rows.max(1),
                    resize_start_layout: layout,
                    drag_item_pending: None,
                    dragging_item_idx: None,
                    drop_halo: DropTargetHalo::None,
                    smooth_active: false,
                    canvas_drag_active: false,
                    last_drag_move_at: None,
                    fold_pad_x: pad_x,
                    fold_pad_y: pad_y,
                    hover_spring: SpringTransition::with_tuning(0.0, 16.2, 0.88),
                    zone_hovered: false,
                    hover_pointer_nx: 0.0,
                    hover_pointer_ny: 0.0,
                    hover_pointer_active: false,
                    last_hover_frame_at: None,
                    fold_anim_active: false,
                    fold_anim_ticks: 0,
                    active_fold_matrix: None,
                    fold_matrix_applied: false,
                    last_fold_interactive: false,
                    last_rim: PrismaticRimParams::disabled(),
                    backdrop_buf: Vec::new(),
                    last_sig: 0,
                    last_sx: 0,
                    last_sy: 0,
                    last_w: 0,
                    last_h: 0,
                    last_radius: 0.0,
                    sync_sig: sig,
                    visible: card_visible,
                    page_index: card.page_index,
                    docked_edges,
                };

                if card_visible {
                    inst.present_glass();
                }
                let anchor = resolve_above_desktop_anchor(hwnd);
                SetWindowPos(
                    hwnd,
                    anchor,
                    surf_x,
                    surf_y,
                    surf_w,
                    surf_h,
                    SWP_NOACTIVATE,
                );
                ShowWindow(
                    hwnd,
                    if card_visible { SW_SHOWNOACTIVATE } else { SW_HIDE },
                );
                next_active.push(inst);
            }
        }

        // Drop removed stale zones cleanly outside ACTIVE_SPATIAL_ZONES borrow
        drop(existing_map);

        let count = next_active.len();
        ACTIVE_SPATIAL_ZONES.with(|cell| {
            if let Ok(mut guard) = cell.try_borrow_mut() {
                *guard = next_active;
            }
        });
        count
    }

    /// Shows or hides ONLY the currently active page's 3D icon zone windows (used by QuickHide).
    /// Off-page HWNDs remain hidden on unhide and stay registered in `ACTIVE_SPATIAL_ZONES`.
    pub fn set_all_visible(visible: bool) {
        let pages_enabled = pager::DesktopPagerManager::is_enabled();
        let active_page = pager::DesktopPagerManager::active_page();
        Self::apply_active_page_visibility(active_page, pages_enabled, visible);
    }

    /// Collects HWNDs & home surface positions for all spatial cards assigned to `page` for GPU slide.
    pub(crate) fn collect_page_slide_handles(page: u8) -> Vec<pager::SlideSurfaceHandle> {
        ACTIVE_SPATIAL_ZONES.with(|cell| {
            cell.try_borrow()
                .ok()
                .map(|guard| {
                    guard
                        .iter()
                        .filter(|z| z.page_index == page && !z.hwnd.is_null())
                        .map(|z| pager::SlideSurfaceHandle {
                            hwnd: z.hwnd,
                            home_x: z.layout.logical_x - z.fold_pad_x,
                            home_y: z.layout.logical_y - z.fold_pad_y,
                        })
                        .collect()
                })
                .unwrap_or_default()
        })
    }

    /// Ensures all spatial cards on `page` have fresh glass frames before sliding into view.
    pub(crate) fn prepare_page_for_reveal(page: u8) {
        ACTIVE_SPATIAL_ZONES.with(|cell| {
            if let Ok(mut guard) = cell.try_borrow_mut() {
                for z in guard.iter_mut() {
                    if z.page_index == page && !z.hwnd.is_null() {
                        let sig = z
                            .glass
                            .as_ref()
                            .map(|g| z.current_backdrop_sig(g))
                            .unwrap_or(0);
                        if z.backdrop_buf.is_empty()
                            || sig != z.last_sig
                            || z.last_fold_interactive
                        {
                            z.present_glass();
                        }
                    }
                }
            }
        });
    }

    /// Applies exact visibility for `(active_page, pages_enabled, overlays_visible)` across all
    /// `ACTIVE_SPATIAL_ZONES` entries without removing any off-page zone from the registry.
    pub(crate) fn apply_active_page_visibility(
        active_page: u8,
        pages_enabled: bool,
        overlays_visible: bool,
    ) {
        SPATIAL_OVERLAYS_VISIBLE.store(overlays_visible, Ordering::Release);
        if !overlays_visible {
            drag_ghost::hide();
            desktop_layout::hide_magnetic_seams();
            Self::set_active_drop_target(0, DropTargetHalo::None);
        }
        let actions: Vec<(HWND, bool)> = ACTIVE_SPATIAL_ZONES.with(|cell| {
            cell.try_borrow_mut()
                .ok()
                .map(|mut guard| {
                    let mut out = Vec::with_capacity(guard.len());
                    for z in guard.iter_mut() {
                        let target_vis = pager::effective_card_visibility(
                            overlays_visible,
                            z.page_index,
                            active_page,
                            false,
                            pages_enabled,
                        );
                        z.visible = target_vis;
                        if !target_vis {
                            z.dragging = false;
                            z.drag_moved = false;
                            z.resizing = false;
                            z.drag_item_pending = None;
                            z.dragging_item_idx = None;
                            z.drop_halo = DropTargetHalo::None;
                            z.zone_hovered = false;
                            z.hover_pointer_active = false;
                            z.hover_pointer_nx = 0.0;
                            z.hover_pointer_ny = 0.0;
                            z.last_hover_frame_at = None;
                            z.disarm_drag_settle_timer();
                            z.disarm_fold_anim_timer();
                            z.disarm_scroll_hide_timer();
                            z.set_canvas_drag_active(false);
                            z.set_smooth_active(false);
                        } else if !z.hwnd.is_null() {
                            let sig = z
                                .glass
                                .as_ref()
                                .map(|g| z.current_backdrop_sig(g))
                                .unwrap_or(0);
                            if z.backdrop_buf.is_empty()
                                || sig != z.last_sig
                                || z.last_fold_interactive
                            {
                                z.present_glass();
                            }
                        }
                        if !z.hwnd.is_null() {
                            out.push((z.hwnd, target_vis));
                        }
                    }
                    out
                })
                .unwrap_or_default()
        });
        for (hwnd, show) in actions {
            if show {
                ensure_window_above_desktop(hwnd);
            }
            unsafe {
                ShowWindow(hwnd, if show { SW_SHOWNOACTIVATE } else { SW_HIDE });
            }
        }
    }

    /// Staggered glass-only repaint for live wallpaper refraction ticks (zero `SetWindowPos`, zero I/O).
    pub fn repaint_glass_batch(max_count: usize) -> bool {
        let limit = max_count.max(1);
        ACTIVE_SPATIAL_ZONES.with(|cell| {
            let Ok(mut guard) = cell.try_borrow_mut() else {
                return false;
            };
            let len = guard.len();
            if len == 0 {
                REPAINT_BATCH_CURSOR.with(|c| c.set(0));
                return false;
            }
            let start = REPAINT_BATCH_CURSOR.with(|c| c.get());
            if start >= len {
                REPAINT_BATCH_CURSOR.with(|c| c.set(0));
                return false;
            }
            let end = (start + limit).min(len);
            for z in &mut guard[start..end] {
                if z.visible && !z.dragging && !z.resizing && !z.hwnd.is_null() {
                    let sig = z
                        .glass
                        .as_ref()
                        .map(|g| z.current_backdrop_sig(g))
                        .unwrap_or(0);
                    if z.backdrop_buf.is_empty() || sig != z.last_sig {
                        z.present_glass();
                    }
                }
            }
            if end < len {
                REPAINT_BATCH_CURSOR.with(|c| c.set(end));
                true
            } else {
                REPAINT_BATCH_CURSOR.with(|c| c.set(0));
                false
            }
        })
    }

    /// Restores any accidentally hidden/minimized visible spatial zones and re-pins them above the desktop layer (e.g. after `Win+D`).
    pub fn ensure_all_above_desktop() {
        let hwnds: Vec<HWND> = ACTIVE_SPATIAL_ZONES.with(|cell| {
            cell.try_borrow()
                .ok()
                .map(|guard| {
                    guard
                        .iter()
                        .filter(|z| z.visible && !z.hwnd.is_null())
                        .map(|z| z.hwnd)
                        .collect()
                })
                .unwrap_or_default()
        });
        for hwnd in hwnds {
            unsafe {
                if IsWindow(hwnd) == 0 {
                    continue;
                }
                if IsIconic(hwnd) != 0 || IsWindowVisible(hwnd) == 0 {
                    ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                }
            }
            ensure_window_above_desktop(hwnd);
        }
    }

    /// Destroys all active 3D spatial icon zone windows cleanly.
    pub fn destroy() {
        drag_ghost::destroy();
        desktop_layout::replace_kind_obstacles(SurfaceKind::SpatialZone, Vec::new());
        desktop_layout::replace_kind_obstacles(SurfaceKind::SingleTile, Vec::new());
        desktop_layout::destroy_magnetic_seams();
        ACTIVE_DROP_TARGET.with(|c| c.set((0, DropTargetHalo::None)));
        let drained: Vec<SpatialZoneInstance> = ACTIVE_SPATIAL_ZONES.with(|cell| {
            cell.try_borrow_mut()
                .ok()
                .map(|mut g| core::mem::take(&mut *g))
                .unwrap_or_default()
        });
        REPAINT_BATCH_CURSOR.with(|c| c.set(0));
        drop(drained);
    }
}
