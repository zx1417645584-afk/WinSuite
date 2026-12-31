//! Dual-Wing 4-Column Bento Magnetic Grid, Golden Smart Auto-Arranger, and card hit-testing.

use std::collections::HashMap;

use deskpilot_glass::{SpatialFoldConfig, compute_wing_fold_padding, unproject_point_2d};
use windows_numerics::Matrix4x4;

use crate::config::{
    DesktopGridMetrics, HostConfig, PinnedSingleTileConfig, ZoneConfig,
    compute_single_zone_pixel_rect,
};
use crate::desktop_layout::{
    DesktopObstacle, DesktopSurfaceGrid, RectF, SURFACE_BOTTOM_MARGIN_Y_LOGICAL,
    SURFACE_OUTER_MARGIN_X_LOGICAL, SURFACE_TOP_MARGIN_Y_LOGICAL, SurfaceKind,
    compute_surface_cell_logical_px, compute_unified_coplanar_pose,
    resolve_non_overlapping_rect_tight, set_dock_reserved_bottom_px, snapshot_obstacles,
};

use super::types::{
    BentoBoxSpec, BentoCardKind, BentoCardSource, BentoGridMetrics, BentoViewMode,
    CardIconGridMetrics, CompactZoneLayout, ResizeEdge, SpatialHitTarget, SpatialZoneItem,
    ZoneContentStats, ZoneWing, resolve_effective_icon_size, resolve_effective_show_header,
};

/// Fixed column count of each Bento wing (Left wing = 4 cols, Right wing = 4 cols).
pub const BENTO_WING_COLS: i32 = 4;

/// Output entry of [`compute_bento_layout`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BentoPlacedItem {
    pub source: BentoCardSource,
    pub spec: BentoBoxSpec,
    pub layout: CompactZoneLayout,
}

/// Returns `0` because the centered floating DeskPilot Dock is registered as a precise
/// `SurfaceKind::SystemReserved` capsule (`"system:floating_dock"`) in `desktop_layout`,
/// so only the center Dock capsule is locally excluded while bottom-left and bottom-right
/// desktop corners remain 100% usable.
pub fn compute_dock_reserved_bottom_px(cfg: &HostConfig, metrics: &DesktopGridMetrics) -> i32 {
    let _ = (cfg, metrics);
    0
}

/// Computes DPI-aware Dual-Wing 4-Column Bento Magnetic Grid metrics.
///
/// Guarantees:
/// - `wing_w = 4 * cell_w + 3 * gap_x <= 306 * dpi_x` (default `68*dpi` cell + `10*dpi` gap = `302*dpi`).
/// - Ultra-narrow monitors proportionally scale `cell_w`/`gap_x` to protect the center lane.
/// - `usable_bottom = work_top + work_h - compute_dock_reserved_bottom_px - 14 * dpi_y`.
pub fn compute_bento_grid_metrics(
    cfg: &HostConfig,
    metrics: &DesktopGridMetrics,
) -> BentoGridMetrics {
    let dock_reserved = compute_dock_reserved_bottom_px(cfg, metrics);
    compute_bento_grid_metrics_from_params(
        cfg.bento_icon_size,
        cfg.bento_magnetic_gap_px,
        dock_reserved,
        metrics,
    )
}

pub(crate) fn compute_bento_grid_metrics_from_params(
    bento_icon_size: i32,
    bento_magnetic_gap_px: i32,
    dock_reserved: i32,
    metrics: &DesktopGridMetrics,
) -> BentoGridMetrics {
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

    let work_left = metrics.work_left;
    let work_top = metrics.work_top;
    let work_w = metrics.work_w.max(320);
    let work_h = metrics.work_h.max(240);

    let safe_dock_reserved = dock_reserved.max(0);
    set_dock_reserved_bottom_px(safe_dock_reserved as f32);

    let outer_margin_x = (SURFACE_OUTER_MARGIN_X_LOGICAL * dpi_x).round() as i32;
    let top_margin_y = (SURFACE_TOP_MARGIN_Y_LOGICAL * dpi_y).round() as i32;
    let bottom_margin_y = (SURFACE_BOTTOM_MARGIN_Y_LOGICAL * dpi_y).round() as i32;

    let cfg_gap_px = if bento_magnetic_gap_px <= 0 {
        10
    } else {
        bento_magnetic_gap_px.clamp(4, 24)
    } as f32;
    let base_cell = compute_surface_cell_logical_px(bento_icon_size);
    let target_wing_w =
        BENTO_WING_COLS as f32 * base_cell + (BENTO_WING_COLS - 1) as f32 * cfg_gap_px;

    // Scale each 4-column wing dynamically with `base_cell` (56..=86px) while protecting the
    // center wallpaper corridor on narrow monitors.
    let max_wing_w = (((target_wing_w + 4.0) * dpi_x).round() as i32)
        .min((((work_w - outer_margin_x * 2) as f32 * 0.34).floor() as i32).max(160));
    let mut gap_x = (cfg_gap_px * dpi_x).round().max(4.0) as i32;
    let mut cell_w = (base_cell * dpi_x).round().max(36.0) as i32;
    while BENTO_WING_COLS * cell_w + (BENTO_WING_COLS - 1) * gap_x > max_wing_w {
        if cell_w > 36 {
            cell_w -= 1;
        } else if gap_x > 4 {
            gap_x -= 1;
        } else {
            break;
        }
    }
    let wing_w = BENTO_WING_COLS * cell_w + (BENTO_WING_COLS - 1) * gap_x;

    let gap_y = (cfg_gap_px * dpi_y).round().max(4.0) as i32;
    let cell_h = (base_cell * dpi_y).round().max(44.0) as i32;

    let step_x = (cell_w + gap_x).max(1);
    let side_margin = outer_margin_x as f32;
    let total_cols = (((work_w as f32 - 2.0 * side_margin + gap_x as f32) / step_x as f32)
        .floor()
        .clamp(8.0, 48.0)) as i32;
    // Strictly mirror Left & Right wings to outer work-area margins; any column rounding remainder
    // stays in the center lane rather than pushing the right wing inward.
    let left_origin_x = work_left + outer_margin_x;
    let right_origin_x = (work_left + work_w - outer_margin_x - wing_w).max(left_origin_x);
    let grid_origin_x = left_origin_x as f32;

    let usable_top = work_top + top_margin_y;
    let usable_bottom =
        (work_top + work_h - safe_dock_reserved - bottom_margin_y).max(usable_top + cell_h);
    let usable_h = (usable_bottom - usable_top).max(cell_h);
    let max_rows = ((usable_h + gap_y) / (cell_h + gap_y)).max(1);

    BentoGridMetrics {
        work_left,
        work_top,
        work_w,
        work_h,
        dpi_x,
        dpi_y,
        outer_margin_x,
        top_margin_y,
        bottom_margin_y,
        total_cols,
        grid_origin_x,
        left_origin_x,
        right_origin_x,
        wing_w,
        usable_top,
        usable_bottom,
        usable_h,
        cell_w,
        cell_h,
        gap_x,
        gap_y,
        max_rows,
        dock_reserved_bottom_px: safe_dock_reserved,
    }
}

impl BentoGridMetrics {
    /// Converts a wing-relative (or full-desktop `Free`) column index into a global column index
    /// in `0..self.total_cols`.
    pub fn wing_col_to_global_col(&self, wing: ZoneWing, col: i32) -> i32 {
        let tc = self.total_cols.max(BENTO_WING_COLS);
        match wing {
            ZoneWing::Left => col.clamp(0, BENTO_WING_COLS - 1),
            ZoneWing::Right => {
                (tc - BENTO_WING_COLS + col.clamp(0, BENTO_WING_COLS - 1)).clamp(0, tc - 1)
            }
            ZoneWing::Free | ZoneWing::Center => col.clamp(0, tc - 1),
        }
    }

    /// Converts a global full-desktop column index into its exact left `x` coordinate,
    /// anchoring right-wing columns flush to `right_origin_x` so left/right wings mirror identically.
    pub fn global_col_to_x(&self, global_col: i32) -> f32 {
        let tc = self.total_cols.max(BENTO_WING_COLS);
        let right_start = (tc - BENTO_WING_COLS).max(BENTO_WING_COLS);
        let step_x = (self.cell_w + self.gap_x) as f32;
        if global_col >= right_start {
            self.right_origin_x as f32 + (global_col - right_start) as f32 * step_x
        } else {
            self.left_origin_x as f32 + global_col.max(0) as f32 * step_x
        }
    }

    /// Converts `(wing, col, cols)` into its exact screen-space left `x` coordinate,
    /// guaranteeing exact outer-margin symmetry for Left/Right wings and safe clamping for wide Free cards.
    pub fn wing_col_to_x(&self, wing: ZoneWing, col: i32, cols: i32) -> f32 {
        let step_x = (self.cell_w + self.gap_x) as f32;
        match wing {
            ZoneWing::Left | ZoneWing::Center => {
                self.left_origin_x as f32 + col.clamp(0, BENTO_WING_COLS - 1) as f32 * step_x
            }
            ZoneWing::Right => {
                self.right_origin_x as f32 + col.clamp(0, BENTO_WING_COLS - 1) as f32 * step_x
            }
            ZoneWing::Free => {
                let tc = self.total_cols.max(BENTO_WING_COLS);
                let right_start = (tc - BENTO_WING_COLS).max(BENTO_WING_COLS);
                let safe_cols = cols.max(1);
                let gc = col.clamp(0, (tc - safe_cols).max(0));
                if gc >= right_start {
                    self.right_origin_x as f32 + (gc - right_start) as f32 * step_x
                } else {
                    let x = self.left_origin_x as f32 + gc as f32 * step_x;
                    let w = (safe_cols * self.cell_w + (safe_cols - 1).max(0) * self.gap_x) as f32;
                    let max_x = (self.work_left + self.work_w - self.outer_margin_x) as f32 - w;
                    x.min(max_x.max(self.left_origin_x as f32))
                }
            }
        }
    }

    /// Returns the pixel-space bounding rectangle of a `(global_col, row, cols, rows)` cell span.
    pub fn cell_rect(&self, global_col: i32, row: i32, cols: i32, rows: i32) -> RectF {
        let x = self.global_col_to_x(global_col);
        let y = self.usable_top as f32 + row as f32 * (self.cell_h + self.gap_y) as f32;
        let w = (cols * self.cell_w + (cols - 1).max(0) * self.gap_x).max(self.cell_w) as f32;
        let h = (rows * self.cell_h + (rows - 1).max(0) * self.gap_y).max(self.cell_h) as f32;
        RectF::new(x, y, w, h)
    }
}

/// Snaps a dragged resize span `(cols_f, rows_f)` to any valid integer grid span `(1..=24, 1..=16)`.
///
/// `1×1` is reserved exclusively for `SingleTile` cards; zone cards allow arbitrary `(cols, rows)`
/// up to `(24, 16)` without any 4×4 whitelist restriction.
pub fn snap_bento_resize_shape(cols_f: f32, rows_f: f32, is_single_tile: bool) -> (i32, i32) {
    if is_single_tile {
        return (1, 1);
    }
    let c = cols_f.round().clamp(1.0, 24.0) as i32;
    let r = rows_f.round().clamp(1.0, 16.0) as i32;
    if c == 1 && r == 1 {
        if cols_f >= rows_f {
            (2, 1)
        } else {
            (1, 2)
        }
    } else {
        (c, r)
    }
}

/// Resolves the concrete rendering view mode (`Icons` or `Grid`) for a Bento card.
/// Legacy `List` configs are normalized to standard icon grid so desktop cards never shrink to 18px rows.
pub fn resolve_effective_view_mode(
    cols: i32,
    rows: i32,
    requested: BentoViewMode,
    card_kind: BentoCardKind,
    _is_doc_heavy: bool,
) -> BentoViewMode {
    if card_kind == BentoCardKind::SingleTile {
        return BentoViewMode::Icons;
    }
    if cols <= 1 || rows <= 1 {
        return BentoViewMode::Icons;
    }
    match requested {
        BentoViewMode::Icons => BentoViewMode::Icons,
        BentoViewMode::Grid | BentoViewMode::List | BentoViewMode::Auto => BentoViewMode::Grid,
    }
}

/// Maps ANY screen-space cursor coordinate across the full desktop work area to
/// `(ZoneWing::Free, global_col, row)` (`None` only when outside vertical/horizontal grid bounds).
#[allow(dead_code)]
pub fn screen_point_to_bento_cell(
    screen_x: f32,
    screen_y: f32,
    metrics: &BentoGridMetrics,
) -> Option<(ZoneWing, i32, i32)> {
    let step_x = (metrics.cell_w + metrics.gap_x).max(1) as f32;
    let step_y = (metrics.cell_h + metrics.gap_y).max(1) as f32;
    let tol_x = metrics.gap_x as f32 * 0.5;
    let tol_y = metrics.gap_y as f32;
    let total_cols = metrics.total_cols.max(BENTO_WING_COLS);
    let right_start = (total_cols - BENTO_WING_COLS).max(BENTO_WING_COLS);
    let left_x = metrics.left_origin_x as f32;
    let right_x = metrics.right_origin_x as f32;
    let right_end = right_x + metrics.wing_w as f32;

    if screen_y < metrics.usable_top as f32 - tol_y
        || screen_y > metrics.usable_bottom as f32 + tol_y
    {
        return None;
    }
    if screen_x < left_x - tol_x || screen_x > right_end + tol_x {
        return None;
    }

    let global_col = if screen_x >= right_x - tol_x {
        let rel = ((screen_x - right_x) / step_x)
            .floor()
            .clamp(0.0, (BENTO_WING_COLS - 1) as f32) as i32;
        (right_start + rel).clamp(0, total_cols - 1)
    } else {
        ((screen_x - left_x) / step_x)
            .floor()
            .clamp(0.0, (right_start - 1).max(0) as f32) as i32
    };
    let row = ((screen_y - metrics.usable_top as f32) / step_y)
        .floor()
        .clamp(0.0, (metrics.max_rows - 1).max(0) as f32) as i32;
    Some((ZoneWing::Free, global_col, row))
}

/// Maps ANY dropped box top-left `(screen_x, screen_y)` across the desktop work area to the
/// nearest Bento cell using `.round()`. Only drops flush to the outermost Left edge
/// (`global_col == 0`) or outermost Right edge (`global_col == total_cols - cols`) anchor as
/// `ZoneWing::Left` / `ZoneWing::Right`; every other position saves as `ZoneWing::Free` with its
/// exact `global_col` so near-edge drops never jump.
pub fn snap_screen_point_to_nearest_bento_cell(
    screen_x: f32,
    screen_y: f32,
    cols: i32,
    rows: i32,
    metrics: &BentoGridMetrics,
) -> (ZoneWing, i32, i32) {
    let safe_cols = cols.max(1);
    let safe_rows = rows.max(1);
    let total_cols = metrics.total_cols.max(BENTO_WING_COLS);
    let right_start = (total_cols - BENTO_WING_COLS).max(BENTO_WING_COLS);
    let max_c = (total_cols - safe_cols).max(0);
    let max_r = (metrics.max_rows - safe_rows).max(0);
    let step_x = (metrics.cell_w + metrics.gap_x).max(1) as f32;
    let step_y = (metrics.cell_h + metrics.gap_y).max(1) as f32;
    let row = (((screen_y - metrics.usable_top as f32) / step_y).round() as i32).clamp(0, max_r);

    let left_x = metrics.left_origin_x as f32;
    let right_x = metrics.right_origin_x as f32;

    // Evaluate both the left/center grid candidate and the right-wing (`right_origin_x`-anchored)
    // candidate and pick whichever actual rendered column is closer to `screen_x`. This eliminates
    // the non-monotonic `step_x + rem_x` boundary jump when crossing into the right wing.
    let global_col = if safe_cols <= BENTO_WING_COLS && right_start <= max_c {
        let left_max_c = (right_start - 1).clamp(0, max_c);
        let left_gc = (((screen_x - left_x) / step_x).round() as i32).clamp(0, left_max_c);
        let left_cand_x = metrics.global_col_to_x(left_gc);
        let left_dist = (screen_x - left_cand_x).abs();

        let rel_r = (((screen_x - right_x) / step_x).round() as i32)
            .clamp(0, (max_c - right_start).max(0));
        let right_gc = (right_start + rel_r).clamp(right_start, max_c);
        let right_cand_x = metrics.global_col_to_x(right_gc);
        let right_dist = (screen_x - right_cand_x).abs();

        if right_dist <= left_dist {
            right_gc
        } else {
            left_gc
        }
    } else {
        (((screen_x - left_x) / step_x).round() as i32).clamp(0, max_c)
    };

    if safe_cols <= BENTO_WING_COLS {
        if global_col == 0 {
            return (ZoneWing::Left, 0, row);
        }
        if global_col == max_c {
            let max_wing_col = (BENTO_WING_COLS - safe_cols).max(0);
            let rel_r = (global_col - right_start).clamp(0, max_wing_col);
            return (ZoneWing::Right, rel_r, row);
        }
    }

    (ZoneWing::Free, global_col, row)
}

/// Formats a compact Chinese shape badge displayed during live Bento resize dragging.
pub fn format_bento_shape_badge(cols: i32, rows: i32, view_mode: BentoViewMode) -> String {
    match (cols, rows, view_mode) {
        (1, 1, _) => "1×1 晶块".to_string(),
        (4, 1, _) => "4×1 横条".to_string(),
        (2, 1, _) => "2×1 短条".to_string(),
        (1, 4, _) => "1×4 竖条".to_string(),
        (2, 2, BentoViewMode::List) => "2×2 列表".to_string(),
        (2, 2, _) => "2×2 方盒".to_string(),
        (4, 2, BentoViewMode::List) => "4×2 列表".to_string(),
        (4, 2, _) => "4×2 网格".to_string(),
        (4, 3, BentoViewMode::List) => "4×3 列表".to_string(),
        (4, 3, _) => "4×3 网格".to_string(),
        (4, 4, BentoViewMode::List) => "4×4 列表".to_string(),
        (4, 4, _) => "4×4 大网格".to_string(),
        (2, 3, BentoViewMode::List) => "2×3 列表".to_string(),
        (2, 3, _) => "2×3 竖盒".to_string(),
        (2, 4, BentoViewMode::List) => "2×4 列表".to_string(),
        (2, 4, _) => "2×4 高盒".to_string(),
        _ => format!("{cols}×{rows}"),
    }
}

fn global_col_to_preferred_wing_col(
    global_col: i32,
    total_cols: i32,
    cols: i32,
    prefer_wings: bool,
) -> (ZoneWing, i32) {
    if prefer_wings {
        if global_col >= 0 && global_col + cols <= BENTO_WING_COLS {
            return (ZoneWing::Left, global_col);
        }
        let right_start = (total_cols - BENTO_WING_COLS).max(BENTO_WING_COLS);
        if global_col >= right_start && global_col + cols <= total_cols {
            return (ZoneWing::Right, global_col - right_start);
        }
    }
    (ZoneWing::Free, global_col)
}

/// Finds the first unoccupied `1×1` cell across the desktop Bento grid (preferring `preferred_wing`).
pub fn find_first_free_single_cell(
    occupied: &[(ZoneWing, i32, i32, i32, i32)],
    max_rows: i32,
    preferred_wing: ZoneWing,
) -> (ZoneWing, i32, i32) {
    let tc = occupied
        .iter()
        .map(|&(w, c, _, cs, _)| {
            if w == ZoneWing::Free {
                c + cs.max(1)
            } else {
                0
            }
        })
        .max()
        .unwrap_or(0)
        .max(24);
    let mut occ = DesktopBentoGrid::new(tc, max_rows);
    let right_start = occ.total_cols() - BENTO_WING_COLS;
    for &(wing, col, row, cols, rows) in occupied {
        let gc = match wing {
            ZoneWing::Left | ZoneWing::Center => col.clamp(0, BENTO_WING_COLS - 1),
            ZoneWing::Right => right_start + col.clamp(0, BENTO_WING_COLS - 1),
            ZoneWing::Free => col.clamp(0, occ.total_cols() - 1),
        };
        occ.occupy(gc, row, cols, rows);
    }
    match preferred_wing {
        ZoneWing::Right => {
            if let Some((c, r)) = occ.find_top_free_in_range(1, 1, right_start, occ.total_cols()) {
                return (ZoneWing::Right, c - right_start, r);
            }
            if let Some((c, r)) = occ.find_top_free_in_range(1, 1, 0, BENTO_WING_COLS) {
                return (ZoneWing::Left, c, r);
            }
            if let Some((c, r)) = occ.find_top_free_in_range(1, 1, 0, occ.total_cols()) {
                return (ZoneWing::Free, c, r);
            }
            (ZoneWing::Right, 0, 0)
        }
        ZoneWing::Free => {
            if let Some((c, r)) = occ.find_top_free_in_range(1, 1, 0, occ.total_cols()) {
                return (ZoneWing::Free, c, r);
            }
            (ZoneWing::Free, 0, 0)
        }
        ZoneWing::Left | ZoneWing::Center => {
            if let Some((c, r)) = occ.find_top_free_in_range(1, 1, 0, BENTO_WING_COLS) {
                return (ZoneWing::Left, c, r);
            }
            if let Some((c, r)) = occ.find_top_free_in_range(1, 1, right_start, occ.total_cols()) {
                return (ZoneWing::Right, c - right_start, r);
            }
            if let Some((c, r)) = occ.find_top_free_in_range(1, 1, 0, occ.total_cols()) {
                return (ZoneWing::Free, c, r);
            }
            (ZoneWing::Left, 0, 0)
        }
    }
}

/// Finds the nearest unoccupied `1×1` cell to `(pref_col, pref_row)` on `preferred_wing`
/// (supporting full-desktop `ZoneWing::Free` as well as Left/Right wings).
#[cfg(test)]
pub fn find_nearest_free_single_cell(
    occupied: &[(ZoneWing, i32, i32, i32, i32)],
    max_rows: i32,
    preferred_wing: ZoneWing,
    pref_col: i32,
    pref_row: i32,
) -> (ZoneWing, i32, i32) {
    let tc = occupied
        .iter()
        .map(|&(w, c, _, cs, _)| {
            if w == ZoneWing::Free {
                c + cs.max(1)
            } else {
                0
            }
        })
        .max()
        .unwrap_or(0)
        .max(if preferred_wing == ZoneWing::Free {
            pref_col + 1
        } else {
            0
        })
        .max(24);
    let mut occ = DesktopBentoGrid::new(tc, max_rows);
    let right_start = occ.total_cols() - BENTO_WING_COLS;
    for &(wing, col, row, cols, rows) in occupied {
        let gc = match wing {
            ZoneWing::Left | ZoneWing::Center => col.clamp(0, BENTO_WING_COLS - 1),
            ZoneWing::Right => right_start + col.clamp(0, BENTO_WING_COLS - 1),
            ZoneWing::Free => col.clamp(0, occ.total_cols() - 1),
        };
        occ.occupy(gc, row, cols, rows);
    }
    let clamped_r = pref_row.clamp(0, (occ.max_rows() - 1).max(0));
    match preferred_wing {
        ZoneWing::Free => {
            let clamped_c = pref_col.clamp(0, occ.total_cols() - 1);
            if let Some((c, r)) = occ.find_nearest_free(clamped_c, clamped_r, 1, 1) {
                return (ZoneWing::Free, c, r);
            }
            (ZoneWing::Free, clamped_c, clamped_r)
        }
        ZoneWing::Right => {
            let clamped_c = pref_col.clamp(0, BENTO_WING_COLS - 1);
            if let Some((c, r)) = occ.find_nearest_free_in_range(
                right_start + clamped_c,
                clamped_r,
                1,
                1,
                right_start,
                occ.total_cols(),
            ) {
                return (ZoneWing::Right, c - right_start, r);
            }
            if let Some((c, r)) = occ.find_nearest_free(right_start + clamped_c, clamped_r, 1, 1) {
                let (w, lc) = global_col_to_preferred_wing_col(c, occ.total_cols(), 1, true);
                return (w, lc, r);
            }
            (ZoneWing::Right, clamped_c, clamped_r)
        }
        ZoneWing::Left | ZoneWing::Center => {
            let clamped_c = pref_col.clamp(0, BENTO_WING_COLS - 1);
            if let Some((c, r)) =
                occ.find_nearest_free_in_range(clamped_c, clamped_r, 1, 1, 0, BENTO_WING_COLS)
            {
                return (ZoneWing::Left, c, r);
            }
            if let Some((c, r)) = occ.find_nearest_free(clamped_c, clamped_r, 1, 1) {
                let (w, lc) = global_col_to_preferred_wing_col(c, occ.total_cols(), 1, true);
                return (w, lc, r);
            }
            (ZoneWing::Left, clamped_c, clamped_r)
        }
    }
}

/// Full-desktop grid variant of `find_nearest_free_single_cell` that also avoids live
/// external desktop obstacles (system bars & widgets).
pub(crate) fn find_nearest_free_single_cell_in_grid(
    occupied: &[(ZoneWing, i32, i32, i32, i32)],
    grid: &BentoGridMetrics,
    external_obstacles: &[DesktopObstacle],
    preferred_wing: ZoneWing,
    pref_col: i32,
    pref_row: i32,
) -> (ZoneWing, i32, i32) {
    let mut occ = DesktopBentoGrid::new(grid.total_cols, grid.max_rows);
    occ.occupy_external_obstacles(grid, external_obstacles);
    for &(wing, col, row, cols, rows) in occupied {
        let gc = grid.wing_col_to_global_col(wing, col);
        occ.occupy(gc, row, cols, rows);
    }
    let pref_gc = grid.wing_col_to_global_col(preferred_wing, pref_col);
    let clamped_r = pref_row.clamp(0, (occ.max_rows() - 1).max(0));
    let total_cols = grid.total_cols.max(BENTO_WING_COLS);
    let right_start = (total_cols - BENTO_WING_COLS).max(BENTO_WING_COLS);
    let encode_single = |gc: i32, r: i32| -> (ZoneWing, i32, i32) {
        if gc == 0 {
            (ZoneWing::Left, 0, r)
        } else if gc == total_cols - 1 {
            (ZoneWing::Right, (gc - right_start).clamp(0, BENTO_WING_COLS - 1), r)
        } else {
            (ZoneWing::Free, gc, r)
        }
    };
    if let Some((c, r)) = occ.find_nearest_free(pref_gc, clamped_r, 1, 1) {
        encode_single(c, r)
    } else {
        encode_single(pref_gc, clamped_r)
    }
}

/// Unified Full-Desktop Bento occupancy matrix (`total_cols × max_rows`) with pre-marked
/// external desktop obstacles (`SystemReserved`, `BuiltinWidget`, `CustomWidget`).
pub(crate) struct DesktopBentoGrid {
    total_cols: i32,
    max_rows: i32,
    cells: Vec<bool>,
}

impl DesktopBentoGrid {
    pub(crate) fn new(total_cols: i32, max_rows: i32) -> Self {
        let tc = total_cols.max(BENTO_WING_COLS * 2);
        let mr = max_rows.max(1);
        Self {
            total_cols: tc,
            max_rows: mr,
            cells: vec![false; (tc as usize) * (mr as usize)],
        }
    }

    #[inline]
    pub(crate) fn total_cols(&self) -> i32 {
        self.total_cols
    }

    #[inline]
    pub(crate) fn max_rows(&self) -> i32 {
        self.max_rows
    }

    pub(crate) fn is_free(&self, global_col: i32, row: i32, cols: i32, rows: i32) -> bool {
        if global_col < 0 || row < 0 || cols <= 0 || rows <= 0 {
            return false;
        }
        if global_col + cols > self.total_cols || row + rows > self.max_rows {
            return false;
        }
        let tc = self.total_cols as usize;
        for r in row..(row + rows) {
            let base = r as usize * tc;
            for c in global_col..(global_col + cols) {
                if self.cells[base + c as usize] {
                    return false;
                }
            }
        }
        true
    }

    pub(crate) fn occupy(&mut self, global_col: i32, row: i32, cols: i32, rows: i32) {
        let max_r = (row + rows).min(self.max_rows);
        let max_c = (global_col + cols).min(self.total_cols);
        let tc = self.total_cols as usize;
        for r in row.max(0)..max_r {
            let base = r as usize * tc;
            for c in global_col.max(0)..max_c {
                self.cells[base + c as usize] = true;
            }
        }
    }

    pub(crate) fn occupy_rect_obstacle(&mut self, grid: &BentoGridMetrics, rect: RectF, min_gap: f32) {
        let tc = self.total_cols as usize;
        for r in 0..self.max_rows {
            let base = r as usize * tc;
            for c in 0..self.total_cols {
                if self.cells[base + c as usize] {
                    continue;
                }
                if grid.cell_rect(c, r, 1, 1).intersects_with_gap(rect, min_gap) {
                    self.cells[base + c as usize] = true;
                }
            }
        }
    }

    pub(crate) fn occupy_external_obstacles(
        &mut self,
        grid: &BentoGridMetrics,
        external_obstacles: &[DesktopObstacle],
    ) {
        if external_obstacles.is_empty() {
            return;
        }
        let dpi = grid.dpi_x.clamp(0.5, 4.0);
        let tc = self.total_cols as usize;
        for obs in external_obstacles {
            let min_gap = match obs.kind {
                SurfaceKind::SystemReserved => 4.0 * dpi,
                SurfaceKind::BuiltinWidget | SurfaceKind::CustomWidget => 6.0 * dpi,
                SurfaceKind::SpatialZone | SurfaceKind::SingleTile => continue,
            };
            for r in 0..self.max_rows {
                let base = r as usize * tc;
                for c in 0..self.total_cols {
                    if self.cells[base + c as usize] {
                        continue;
                    }
                    if grid.cell_rect(c, r, 1, 1).intersects_with_gap(obs.rect, min_gap) {
                        self.cells[base + c as usize] = true;
                    }
                }
            }
        }
    }

    pub(crate) fn occupied_count_in_cols(&self, col_start: i32, col_end: i32) -> i32 {
        let c0 = col_start.clamp(0, self.total_cols);
        let c1 = col_end.clamp(c0, self.total_cols);
        let tc = self.total_cols as usize;
        let mut count = 0i32;
        for r in 0..self.max_rows {
            let base = r as usize * tc;
            for c in c0..c1 {
                if self.cells[base + c as usize] {
                    count += 1;
                }
            }
        }
        count
    }

    pub(crate) fn free_count_in_cols(&self, col_start: i32, col_end: i32) -> i32 {
        let c0 = col_start.clamp(0, self.total_cols);
        let c1 = col_end.clamp(c0, self.total_cols);
        let total = (c1 - c0) * self.max_rows;
        (total - self.occupied_count_in_cols(c0, c1)).max(0)
    }

    pub(crate) fn find_nearest_free_in_range(
        &self,
        pref_col: i32,
        pref_row: i32,
        cols: i32,
        rows: i32,
        col_min: i32,
        col_max_excl: i32,
    ) -> Option<(i32, i32)> {
        let c_lo = col_min.max(0);
        let c_hi = col_max_excl.min(self.total_cols) - cols;
        let r_hi = self.max_rows - rows;
        if c_lo > c_hi || r_hi < 0 {
            return None;
        }
        let clamped_pc = pref_col.clamp(c_lo, c_hi);
        let clamped_pr = pref_row.clamp(0, r_hi);
        if self.is_free(clamped_pc, clamped_pr, cols, rows) {
            return Some((clamped_pc, clamped_pr));
        }
        let mut best: Option<(i32, i32, i32)> = None;
        for r in 0..=r_hi {
            for c in c_lo..=c_hi {
                if !self.is_free(c, r, cols, rows) {
                    continue;
                }
                let dc = c - pref_col;
                let dr = r - pref_row;
                let dist = dr * dr * 10 + dc * dc * 10;
                if best.is_none_or(|b| dist < b.0 || (dist == b.0 && (r, c) < (b.1, b.2))) {
                    best = Some((dist, r, c));
                }
            }
        }
        best.map(|(_, r, c)| (c, r))
    }

    pub(crate) fn find_nearest_free(
        &self,
        pref_col: i32,
        pref_row: i32,
        cols: i32,
        rows: i32,
    ) -> Option<(i32, i32)> {
        self.find_nearest_free_in_range(pref_col, pref_row, cols, rows, 0, self.total_cols)
    }

    pub(crate) fn find_top_free_in_range(
        &self,
        cols: i32,
        rows: i32,
        col_min: i32,
        col_max_excl: i32,
    ) -> Option<(i32, i32)> {
        let c_lo = col_min.max(0);
        let c_hi = col_max_excl.min(self.total_cols) - cols;
        let r_hi = self.max_rows - rows;
        if c_lo > c_hi || r_hi < 0 {
            return None;
        }
        for r in 0..=r_hi {
            for c in c_lo..=c_hi {
                if self.is_free(c, r, cols, rows) {
                    return Some((c, r));
                }
            }
        }
        None
    }
}

fn is_doc_heavy_zone(zone: &ZoneConfig, stats: ZoneContentStats) -> bool {
    let id = zone.id.to_ascii_lowercase();
    matches!(id.as_str(), "docs" | "files" | "archive" | "documents")
        || (stats.item_count >= 3 && stats.non_app_ratio() >= 0.60)
}

pub(crate) fn is_zone_doc_heavy_from_items(zone: &ZoneConfig, items: &[SpatialZoneItem]) -> bool {
    let mut non_app_count = 0usize;
    for item in items {
        let lower = item.full_path.to_ascii_lowercase();
        let is_app_shortcut = lower.ends_with(".lnk")
            || lower.ends_with(".exe")
            || lower.ends_with(".url")
            || item.sys_id.is_some();
        if !is_app_shortcut {
            non_app_count += 1;
        }
    }
    is_doc_heavy_zone(
        zone,
        ZoneContentStats {
            item_count: items.len(),
            non_app_count,
        },
    )
}

fn infer_preferred_wing(zone: &ZoneConfig, metrics: &DesktopGridMetrics) -> Option<ZoneWing> {
    if let Some(explicit) = ZoneWing::parse_wing(&zone.bento_wing) {
        return Some(explicit);
    }
    let work_w = metrics.work_w.max(320);
    let work_cx = metrics.work_left as f32 + work_w as f32 * 0.5;
    let cw = metrics.cell_w.max(32);
    let total_cols = (work_w / cw).max(1) as f32;

    let raw_rect = compute_single_zone_pixel_rect(zone, metrics);
    let raw_cx = raw_rect.frame_left as f32 + raw_rect.frame_width as f32 * 0.5;
    let norm_x = (raw_cx - work_cx) / (work_w as f32 * 0.5).max(1.0);
    let col_center_ratio = (zone.start_col as f32 + zone.cols.max(1) as f32 * 0.5) / total_cols;
    let in_center_clearance = norm_x.abs() < 0.38 || (0.32..=0.68).contains(&col_center_ratio);
    if in_center_clearance {
        None
    } else if norm_x < 0.0 {
        Some(ZoneWing::Left)
    } else {
        Some(ZoneWing::Right)
    }
}

/// Shared dynamic inner icon-grid metric calculator used identically by renderer, scroller, and hit-tester.
#[allow(clippy::too_many_arguments)]
pub fn compute_card_icon_grid_layout(
    body_w: f32,
    body_h: f32,
    eff_icon_px: i32,
    label_font_pt: f32,
    dpi_x: f32,
    dpi_y: f32,
    is_strip: bool,
) -> CardIconGridMetrics {
    let eff_icon = eff_icon_px.clamp(22, 52) as f32;
    let safe_font = if label_font_pt.is_finite() {
        label_font_pt.clamp(8.0, 14.0)
    } else {
        10.0
    };
    let mut label_font_px = if is_strip {
        (safe_font - 0.5).max(7.5) * dpi_y
    } else {
        safe_font * dpi_y
    };
    let mut label_reserve = (safe_font * 1.40 + 8.0) * dpi_y;
    let bound_cell = compute_surface_cell_logical_px(eff_icon as i32);
    let min_slot_w = (bound_cell - 5.5).max(eff_icon + 18.0) * dpi_x;
    let cols = ((body_w.max(1.0) / min_slot_w.max(1.0)).floor() as i32).max(1);
    let cell_w = (body_w.max(1.0) / cols as f32).max(24.0 * dpi_x);
    let mut icon_draw = (eff_icon * dpi_x).min((cell_w - 6.0 * dpi_x).max(18.0 * dpi_x));
    let mut row_h = eff_icon * dpi_y + label_reserve + 6.0 * dpi_y;
    // Dynamically compact icon + label reserve when card body height is tighter than 1 full row
    // (e.g. manual 4x1 strip or ultra-short display) so PushClip never clips bottom text.
    if body_h > 1.0 && row_h > body_h {
        label_font_px = label_font_px.min(8.5 * dpi_y).max(7.2 * dpi_y);
        label_reserve =
            (label_font_px * 1.25 + 2.0 * dpi_y).min((body_h * 0.42).max(10.0 * dpi_y));
        let max_icon_h = (body_h - label_reserve - 5.0 * dpi_y).max(14.0 * dpi_y);
        icon_draw = icon_draw
            .min(max_icon_h)
            .max(14.0 * dpi_x.min(dpi_y));
        row_h = (icon_draw + label_reserve + 5.0 * dpi_y)
            .min(body_h)
            .max(20.0 * dpi_y);
    }
    CardIconGridMetrics {
        cols,
        cell_w,
        row_h,
        icon_draw,
        label_font_px,
        label_reserve,
        wrap_label: false,
    }
}

/// Recomputes a card's internal header height, dynamic column count, and row height **in-place**
/// without modifying `logical_x`/`logical_y`/`logical_w`/`logical_h` (zero window shift).
pub fn apply_card_inner_layout_metrics(
    layout: &mut CompactZoneLayout,
    show_header: bool,
    eff_icon_px: i32,
    label_font_pt: f32,
    dpi_x: f32,
    dpi_y: f32,
) {
    if layout.card_kind == BentoCardKind::SingleTile {
        layout.header_h = 0;
        layout.compact_cols = 1;
        layout.cell_w = layout.logical_w.max(1);
        layout.cell_h = layout.logical_h.max(1);
        return;
    }

    let is_strip = (layout.view_mode == BentoViewMode::Icons && layout.bento_rows == 1)
        || layout.logical_h < (92.0 * dpi_y).round() as i32;
    let is_vcol = layout.view_mode == BentoViewMode::Icons && layout.bento_cols == 1;

    layout.header_h = if !show_header {
        0
    } else if layout.view_mode == BentoViewMode::List {
        (30.0 * dpi_y).round() as i32
    } else if is_strip {
        (22.0 * dpi_y).round() as i32
    } else if is_vcol {
        (24.0 * dpi_y).round() as i32
    } else {
        (32.0 * dpi_y).round() as i32
    };

    let (pad_x, body_top, body_bottom) = compute_card_body_bounds(layout, dpi_x, dpi_y);
    let body_w = (layout.logical_w as f32 - pad_x * 2.0).max(24.0 * dpi_x);
    let body_h = (body_bottom - body_top).max(24.0 * dpi_y);

    if layout.view_mode == BentoViewMode::List {
        let cc = if layout.bento_cols >= 4 {
            (layout.bento_cols / 2).clamp(2, 6)
        } else {
            1
        };
        let icon_scale = eff_icon_px.clamp(22, 52) as f32 / 34.0;
        let row_h = ((18.0 * icon_scale + 8.0).max(24.0) * dpi_y).round() as i32;
        layout.compact_cols = cc;
        layout.cell_w = ((body_w / cc as f32).round() as i32).max(36);
        layout.cell_h = row_h.max(20);
        return;
    }

    let grid_m = compute_card_icon_grid_layout(
        body_w,
        body_h,
        eff_icon_px,
        label_font_pt,
        dpi_x,
        dpi_y,
        is_strip,
    );
    layout.compact_cols = grid_m.cols;
    layout.cell_w = grid_m.cell_w.round().max(24.0) as i32;
    layout.cell_h = grid_m.row_h.round().max(24.0) as i32;
}

pub(crate) fn build_compact_layout_from_spec(
    spec: BentoBoxSpec,
    card_kind: BentoCardKind,
    grid: &BentoGridMetrics,
) -> CompactZoneLayout {
    let step_y = grid.cell_h + grid.gap_y;
    let logical_x = grid.wing_col_to_x(spec.wing, spec.col, spec.cols).round() as i32;
    let raw_y = grid.usable_top + spec.row * step_y;
    let logical_w = (spec.cols * grid.cell_w + (spec.cols - 1).max(0) * grid.gap_x).max(grid.cell_w);
    let raw_h = (spec.rows * grid.cell_h + (spec.rows - 1).max(0) * grid.gap_y).max(grid.cell_h);
    // Never shift `logical_y` upward over cards in earlier rows when a spec exceeds `usable_bottom`;
    // anchor at `raw_y` (clamped inside usable band) and trim height cleanly to stay within bounds.
    let max_y = (grid.usable_bottom - grid.cell_h).max(grid.usable_top);
    let logical_y = raw_y.clamp(grid.usable_top, max_y);
    let max_h_below = (grid.usable_bottom - logical_y).max(1);
    let logical_h = raw_h.min(max_h_below).max(1);

    let mut layout = CompactZoneLayout {
        logical_x,
        logical_y,
        logical_w,
        logical_h,
        header_h: 0,
        compact_cols: spec.cols.clamp(1, 24),
        cell_w: grid.cell_w,
        cell_h: grid.cell_h,
        wing: spec.wing,
        card_kind,
        bento_col: spec.col,
        bento_row: spec.row,
        bento_cols: spec.cols,
        bento_rows: spec.rows,
        view_mode: spec.view_mode,
    };
    apply_card_inner_layout_metrics(&mut layout, true, 34, 10.0, grid.dpi_x, grid.dpi_y);
    layout
}

/// Runs the 3-Pass Collision-Free Full-Desktop Bento Magnetic Grid & Golden Smart Auto-Arranger
/// using live external desktop obstacles (`SystemReserved`, `BuiltinWidget`, `CustomWidget`).
pub fn compute_bento_layout(
    zones: &[ZoneConfig],
    pinned_tiles: &[PinnedSingleTileConfig],
    zone_stats: Option<&HashMap<String, ZoneContentStats>>,
    cfg: &HostConfig,
    metrics: &DesktopGridMetrics,
) -> (BentoGridMetrics, Vec<BentoPlacedItem>) {
    let external = snapshot_obstacles(None);
    compute_bento_layout_with_obstacles(zones, pinned_tiles, zone_stats, cfg, metrics, &external)
}

/// Deterministic 3-Pass Full-Desktop Bento layout solver taking explicit `external_obstacles`.
pub fn compute_bento_layout_with_obstacles(
    zones: &[ZoneConfig],
    pinned_tiles: &[PinnedSingleTileConfig],
    zone_stats: Option<&HashMap<String, ZoneContentStats>>,
    cfg: &HostConfig,
    metrics: &DesktopGridMetrics,
    external_obstacles: &[DesktopObstacle],
) -> (BentoGridMetrics, Vec<BentoPlacedItem>) {
    let grid = compute_bento_grid_metrics(cfg, metrics);
    let mut occ = DesktopBentoGrid::new(grid.total_cols, grid.max_rows);
    occ.occupy_external_obstacles(&grid, external_obstacles);
    let right_start = (grid.total_cols - BENTO_WING_COLS).max(BENTO_WING_COLS);
    let mut placed: Vec<BentoPlacedItem> = Vec::with_capacity(zones.len() + pinned_tiles.len());

    let skip_system = cfg.top_system_bar_enabled && cfg.top_system_bar_hide_native_icons;

    // Pass 0 (Free-Canvas): cards with explicit `FreeX/FreeY` render at exact DPI-scaled
    // work-area pixel coordinates (never quantized back to 78px Bento cells) with tight
    // zero-overlap against external obstacles and earlier free cards.
    let work_area = RectF::new(
        grid.work_left as f32,
        grid.work_top as f32,
        grid.work_w as f32,
        grid.work_h as f32,
    );
    let surface_grid = DesktopSurfaceGrid::from_work_area(
        work_area,
        grid.dpi_x,
        grid.dpi_y,
        cfg.bento_magnetic_gap_px as f32,
        grid.dock_reserved_bottom_px as f32,
    );
    let safe = surface_grid.safe_work_area();
    let avg_dpi = 0.5 * (grid.dpi_x + grid.dpi_y);
    let tight_gap = surface_grid.gap_x.min(surface_grid.gap_y).max(4.0 * avg_dpi);
    let mut free_obstacles: Vec<DesktopObstacle> = external_obstacles
        .iter()
        .filter(|o| {
            matches!(
                o.kind,
                SurfaceKind::SystemReserved
                    | SurfaceKind::BuiltinWidget
                    | SurfaceKind::CustomWidget
            )
        })
        .cloned()
        .collect();

    let stats_for_zone = |z: &ZoneConfig| -> ZoneContentStats {
        if let Some(map) = zone_stats {
            map.get(&z.id.to_ascii_lowercase()).copied().unwrap_or_default()
        } else {
            // Legacy layout call without desktop scan: derive count hint from legacy rows
            let est = if z.rows >= 3 {
                9
            } else if z.rows == 2 {
                6
            } else {
                3
            };
            ZoneContentStats {
                item_count: est,
                non_app_count: 0,
            }
        }
    };

    // Pass 0a: Free-positioned PinnedSingleTiles
    for (tile_idx, tile) in pinned_tiles.iter().enumerate() {
        let (Some(fx), Some(fy)) = (
            tile.free_x.filter(|v| v.is_finite()),
            tile.free_y.filter(|v| v.is_finite()),
        ) else {
            continue;
        };
        let px_x = grid.work_left as f32 + fx as f32 * grid.dpi_x;
        let px_y = grid.work_top as f32 + fy as f32 * grid.dpi_y;
        let px_w = grid.cell_w.max(36) as f32;
        let px_h = grid.cell_h.max(36) as f32;
        let clamped = surface_grid.clamp_rect_to_safe(RectF::new(px_x, px_y, px_w, px_h));
        let resolved = resolve_non_overlapping_rect_tight(clamped, &free_obstacles, safe, tight_gap);
        let (fb_wing, fb_col, fb_row) =
            snap_screen_point_to_nearest_bento_cell(resolved.x, resolved.y, 1, 1, &grid);
        let spec = BentoBoxSpec {
            wing: fb_wing,
            col: fb_col,
            row: fb_row,
            cols: 1,
            rows: 1,
            view_mode: BentoViewMode::Icons,
        };
        let layout = CompactZoneLayout {
            logical_x: resolved.x.round() as i32,
            logical_y: resolved.y.round() as i32,
            logical_w: resolved.w.round().max(36.0) as i32,
            logical_h: resolved.h.round().max(36.0) as i32,
            header_h: 0,
            compact_cols: 1,
            cell_w: resolved.w.round().max(36.0) as i32,
            cell_h: resolved.h.round().max(36.0) as i32,
            wing: ZoneWing::Free,
            card_kind: BentoCardKind::SingleTile,
            bento_col: fb_col,
            bento_row: fb_row,
            bento_cols: 1,
            bento_rows: 1,
            view_mode: BentoViewMode::Icons,
        };
        free_obstacles.push(DesktopObstacle {
            id: format!("free::tile::{tile_idx}"),
            kind: SurfaceKind::SingleTile,
            rect: resolved,
        });
        occ.occupy_rect_obstacle(&grid, resolved, 4.0 * avg_dpi);
        placed.push(BentoPlacedItem {
            source: BentoCardSource::SingleTile(tile_idx),
            spec,
            layout,
        });
    }

    // Pass 0b: Free-positioned ZoneConfig cards
    let min_zone_w = (grid.cell_w as f32).max(68.0 * grid.dpi_x);
    let min_zone_h = (grid.cell_h as f32).max(68.0 * grid.dpi_y);
    let step_x_f = (grid.cell_w + grid.gap_x).max(1) as f32;
    let step_y_f = (grid.cell_h + grid.gap_y).max(1) as f32;
    for (idx, z) in zones.iter().enumerate() {
        if skip_system && z.id.eq_ignore_ascii_case("system") {
            continue;
        }
        let (Some(fx), Some(fy)) = (
            z.free_x.filter(|v| v.is_finite()),
            z.free_y.filter(|v| v.is_finite()),
        ) else {
            continue;
        };
        let px_x = grid.work_left as f32 + fx as f32 * grid.dpi_x;
        let px_y = grid.work_top as f32 + fy as f32 * grid.dpi_y;
        let px_w = if let Some(fw) = z.free_w.filter(|v| v.is_finite() && *v > 1.0) {
            (fw as f32 * grid.dpi_x).clamp(min_zone_w, safe.w.max(min_zone_w))
        } else {
            let est_c = if z.bento_cols > 0 {
                z.bento_cols.clamp(1, 24)
            } else {
                z.cols.clamp(2, BENTO_WING_COLS)
            };
            ((est_c * grid.cell_w + (est_c - 1).max(0) * grid.gap_x) as f32)
                .clamp(min_zone_w, safe.w.max(min_zone_w))
        };
        let px_h = if let Some(fh) = z.free_h.filter(|v| v.is_finite() && *v > 1.0) {
            (fh as f32 * grid.dpi_y).clamp(min_zone_h, safe.h.max(min_zone_h))
        } else {
            let est_r = if z.bento_rows > 0 {
                z.bento_rows.clamp(1, 16)
            } else {
                z.rows.clamp(1, 3)
            };
            ((est_r * grid.cell_h + (est_r - 1).max(0) * grid.gap_y) as f32)
                .clamp(min_zone_h, safe.h.max(min_zone_h))
        };
        let clamped = surface_grid.clamp_rect_to_safe(RectF::new(px_x, px_y, px_w, px_h));
        let resolved = resolve_non_overlapping_rect_tight(clamped, &free_obstacles, safe, tight_gap);

        let approx_cols = (((resolved.w + grid.gap_x as f32) / step_x_f).round() as i32).clamp(1, 24);
        let approx_rows = (((resolved.h + grid.gap_y as f32) / step_y_f).round() as i32).clamp(1, 16);
        let (fb_wing, fb_col, fb_row) = snap_screen_point_to_nearest_bento_cell(
            resolved.x,
            resolved.y,
            approx_cols,
            approx_rows,
            &grid,
        );
        let is_manual_group = z.bento_group_kind.eq_ignore_ascii_case("manual_group");
        let card_kind = if is_manual_group {
            BentoCardKind::ManualGroup
        } else {
            BentoCardKind::AutoGroup
        };
        let stats = stats_for_zone(z);
        let doc_heavy = is_doc_heavy_zone(z, stats);
        let requested_mode = BentoViewMode::parse_from_str(&z.bento_view_mode);
        let view_mode =
            resolve_effective_view_mode(approx_cols, approx_rows, requested_mode, card_kind, doc_heavy);
        let spec = BentoBoxSpec {
            wing: fb_wing,
            col: fb_col,
            row: fb_row,
            cols: approx_cols,
            rows: approx_rows,
            view_mode,
        };
        let mut layout = CompactZoneLayout {
            logical_x: resolved.x.round() as i32,
            logical_y: resolved.y.round() as i32,
            logical_w: resolved.w.round().max(min_zone_w) as i32,
            logical_h: resolved.h.round().max(min_zone_h) as i32,
            header_h: 0,
            compact_cols: approx_cols.clamp(1, 24),
            cell_w: grid.cell_w,
            cell_h: grid.cell_h,
            wing: ZoneWing::Free,
            card_kind,
            bento_col: fb_col,
            bento_row: fb_row,
            bento_cols: approx_cols,
            bento_rows: approx_rows,
            view_mode,
        };
        let eff_icon = resolve_effective_icon_size(cfg.bento_icon_size, z.bento_icon_size);
        let show_hdr =
            resolve_effective_show_header(cfg.bento_show_card_headers, &z.bento_header_mode);
        apply_card_inner_layout_metrics(
            &mut layout,
            show_hdr,
            eff_icon,
            cfg.bento_label_font_size as f32,
            grid.dpi_x,
            grid.dpi_y,
        );
        free_obstacles.push(DesktopObstacle {
            id: format!("free::zone::{idx}"),
            kind: SurfaceKind::SpatialZone,
            rect: resolved,
        });
        occ.occupy_rect_obstacle(&grid, resolved, 4.0 * avg_dpi);
        placed.push(BentoPlacedItem {
            source: BentoCardSource::Zone(idx),
            spec,
            layout,
        });
    }

    // Pass 1: Legacy PinnedSingleTiles (without FreeX/FreeY) claim exact saved cells first; supports left/right/free.
    for (tile_idx, tile) in pinned_tiles.iter().enumerate() {
        if tile.free_x.filter(|v| v.is_finite()).is_some()
            && tile.free_y.filter(|v| v.is_finite()).is_some()
        {
            continue;
        }
        let pref_wing = ZoneWing::parse_wing(&tile.wing).unwrap_or(ZoneWing::Left);
        let pref_gc = grid.wing_col_to_global_col(pref_wing, tile.col);
        let pref_row = tile.row.clamp(0, (grid.max_rows - 1).max(0));

        let found = if occ.is_free(pref_gc, pref_row, 1, 1) {
            occ.occupy(pref_gc, pref_row, 1, 1);
            let out_col = match pref_wing {
                ZoneWing::Right => pref_gc - right_start,
                ZoneWing::Left | ZoneWing::Center | ZoneWing::Free => pref_gc,
            };
            Some((pref_wing, out_col, pref_row))
        } else {
            let hit = match pref_wing {
                ZoneWing::Free => occ.find_nearest_free(pref_gc, pref_row, 1, 1),
                ZoneWing::Right => occ
                    .find_nearest_free_in_range(pref_gc, pref_row, 1, 1, right_start, grid.total_cols)
                    .or_else(|| occ.find_nearest_free(pref_gc, pref_row, 1, 1)),
                ZoneWing::Left | ZoneWing::Center => occ
                    .find_nearest_free_in_range(pref_gc, pref_row, 1, 1, 0, BENTO_WING_COLS)
                    .or_else(|| occ.find_nearest_free(pref_gc, pref_row, 1, 1)),
            };
            hit.map(|(gc, r)| {
                occ.occupy(gc, r, 1, 1);
                let (w, lc) = global_col_to_preferred_wing_col(
                    gc,
                    grid.total_cols,
                    1,
                    pref_wing != ZoneWing::Free,
                );
                (w, lc, r)
            })
        };

        if let Some((wing, col, row)) = found {
            let spec = BentoBoxSpec {
                wing,
                col,
                row,
                cols: 1,
                rows: 1,
                view_mode: BentoViewMode::Icons,
            };
            let layout = build_compact_layout_from_spec(spec, BentoCardKind::SingleTile, &grid);
            placed.push(BentoPlacedItem {
                source: BentoCardSource::SingleTile(tile_idx),
                spec,
                layout,
            });
        }
    }

    let mut pass2_manual_indices: Vec<usize> = Vec::new();
    let mut pass2_auto_indices: Vec<usize> = Vec::new();
    let mut pass3_indices: Vec<usize> = Vec::new();

    for (idx, z) in zones.iter().enumerate() {
        if skip_system && z.id.eq_ignore_ascii_case("system") {
            continue;
        }
        if z.free_x.filter(|v| v.is_finite()).is_some()
            && z.free_y.filter(|v| v.is_finite()).is_some()
        {
            continue;
        }
        let is_manual_group = z.bento_group_kind.eq_ignore_ascii_case("manual_group");
        let has_explicit_bento_meta = z.bento_cols > 0 || !z.bento_wing.trim().is_empty();
        if z.custom_position && z.bento_cols > 0 {
            pass2_manual_indices.push(idx);
        } else if is_manual_group || has_explicit_bento_meta || !cfg.auto_adapt_layout {
            pass2_auto_indices.push(idx);
        } else {
            pass3_indices.push(idx);
        }
    }
    let mut pass2_indices: Vec<usize> = Vec::with_capacity(pass2_manual_indices.len() + pass2_auto_indices.len());
    pass2_indices.extend(pass2_manual_indices);
    pass2_indices.extend(pass2_auto_indices);

    // Pass 2: ManualGroup, explicit Bento metadata, or preserved saved positions (`!auto_adapt_layout`)
    for idx in pass2_indices {
        let z = &zones[idx];
        let stats = stats_for_zone(z);
        let doc_heavy = is_doc_heavy_zone(z, stats);
        let is_manual_group = z.bento_group_kind.eq_ignore_ascii_case("manual_group");
        let card_kind = if is_manual_group {
            BentoCardKind::ManualGroup
        } else {
            BentoCardKind::AutoGroup
        };
        let max_c = grid.total_cols.clamp(1, 24);
        let max_r = grid.max_rows.clamp(1, 16);
        let (mut cols, mut rows) = if z.bento_cols > 0 && z.bento_rows > 0 {
            let (c, r) = snap_bento_resize_shape(z.bento_cols as f32, z.bento_rows as f32, false);
            (c.clamp(1, max_c), r.clamp(1, max_r))
        } else if z.bento_cols > 0 {
            let (c, r) = snap_bento_resize_shape(z.bento_cols as f32, z.rows.clamp(1, max_r) as f32, false);
            (c.clamp(1, max_c), r.clamp(1, max_r))
        } else if is_manual_group {
            let (c, r) = snap_bento_resize_shape(z.cols.clamp(2, max_c) as f32, z.rows.clamp(1, max_r) as f32, false);
            (c.clamp(1, max_c), r.clamp(1, max_r))
        } else {
            (BENTO_WING_COLS.min(max_c), z.rows.clamp(2, 3).min(max_r))
        };
        rows = rows.min(max_r);

        let left_free = occ.free_count_in_cols(0, BENTO_WING_COLS);
        let right_free = occ.free_count_in_cols(right_start, grid.total_cols);
        let mut pref_wing = if !cfg.auto_adapt_layout && z.bento_wing.trim().is_empty() {
            infer_preferred_wing(z, metrics).unwrap_or(ZoneWing::Free)
        } else {
            infer_preferred_wing(z, metrics).unwrap_or_else(|| {
                if left_free >= right_free {
                    ZoneWing::Left
                } else {
                    ZoneWing::Right
                }
            })
        };
        let orig_wing = pref_wing;
        if cols > BENTO_WING_COLS {
            pref_wing = ZoneWing::Free;
        }
        let pref_gc = match pref_wing {
            ZoneWing::Free => {
                let raw = if orig_wing == ZoneWing::Right && z.bento_col < BENTO_WING_COLS {
                    (grid.total_cols - cols).max(0)
                } else if z.bento_col >= 0 {
                    z.bento_col
                } else {
                    z.start_col
                };
                raw.clamp(0, (grid.total_cols - cols).max(0))
            }
            ZoneWing::Right => {
                let rel = if orig_wing == ZoneWing::Right
                    && z.bento_col >= 0
                    && z.bento_col < BENTO_WING_COLS
                {
                    z.bento_col.clamp(0, (BENTO_WING_COLS - cols).max(0))
                } else {
                    0
                };
                right_start + rel
            }
            ZoneWing::Left | ZoneWing::Center => {
                if z.bento_col >= 0 {
                    z.bento_col.clamp(0, (BENTO_WING_COLS - cols).max(0))
                } else {
                    0
                }
            }
        };
        let pref_row = if z.bento_row >= 0 {
            z.bento_row.clamp(0, (grid.max_rows - rows).max(0))
        } else {
            z.start_row.clamp(0, (grid.max_rows - rows).max(0))
        };

        // Explicit user-dragged / manually positioned cards lock to their saved `(wing, col, row)`
        // unless doing so collides with `SystemReserved` or genuinely overlaps a widget (e.g. Calendar),
        // in which case they safely relocate via `place_zone_rect` while still tolerating <= 4px graze.
        let (wing, col, row) = if z.custom_position && z.bento_cols > 0 {
            let cand_rect = grid.cell_rect(pref_gc, pref_row, cols, rows);
            let hits_external =
                rect_collides_external_obstacles(cand_rect, external_obstacles, avg_dpi, false);
            if !hits_external {
                let (locked_wing, locked_col) = match pref_wing {
                    ZoneWing::Free => (ZoneWing::Free, pref_gc),
                    ZoneWing::Right => (
                        ZoneWing::Right,
                        (pref_gc - right_start).clamp(0, (BENTO_WING_COLS - cols).max(0)),
                    ),
                    ZoneWing::Left | ZoneWing::Center => (
                        ZoneWing::Left,
                        pref_gc.clamp(0, (BENTO_WING_COLS - cols).max(0)),
                    ),
                };
                occ.occupy(pref_gc, pref_row, cols, rows);
                (locked_wing, locked_col, pref_row)
            } else {
                let Some(pos) = place_zone_rect(
                    &mut occ,
                    &grid,
                    pref_wing,
                    Some((pref_gc, pref_row)),
                    &mut cols,
                    &mut rows,
                    2,
                ) else {
                    continue;
                };
                pos
            }
        } else {
            let Some(pos) = place_zone_rect(
                &mut occ,
                &grid,
                pref_wing,
                Some((pref_gc, pref_row)),
                &mut cols,
                &mut rows,
                2,
            ) else {
                continue;
            };
            pos
        };
        let requested_mode = BentoViewMode::parse_from_str(&z.bento_view_mode);
        let view_mode = resolve_effective_view_mode(cols, rows, requested_mode, card_kind, doc_heavy);
        let spec = BentoBoxSpec {
            wing,
            col,
            row,
            cols,
            rows,
            view_mode,
        };
        let mut layout = build_compact_layout_from_spec(spec, card_kind, &grid);
        let eff_icon = resolve_effective_icon_size(cfg.bento_icon_size, z.bento_icon_size);
        let show_hdr =
            resolve_effective_show_header(cfg.bento_show_card_headers, &z.bento_header_mode);
        apply_card_inner_layout_metrics(
            &mut layout,
            show_hdr,
            eff_icon,
            cfg.bento_label_font_size as f32,
            grid.dpi_x,
            grid.dpi_y,
        );
        placed.push(BentoPlacedItem {
            source: BentoCardSource::Zone(idx),
            spec,
            layout,
        });
    }

    // Pass 3: Golden Smart Auto-Arranger for remaining AutoGroup zones.
    // Always enforce at least 2 outer rows so cards with headers never squash into 4x1 (68*dpi)
    // and truncate labels under PushClip.
    let pass3_min_outer_rows = 2;
    // Under compact vertical budgets (e.g. 1080p @ 150% DPI with Dock enabled, max_rows <= 8),
    // converge large auto-arranged zones from 4×3 to 4×2 (cards support smooth internal scroll)
    // so 5 default zones + right-wing widgets fit cleanly inside the dual outer wings.
    let compact_vertical_budget = grid.max_rows <= 8 && pass3_indices.len() >= 3;
    for idx in pass3_indices {
        let z = &zones[idx];
        let stats = stats_for_zone(z);
        let doc_heavy = is_doc_heavy_zone(z, stats);
        let (mut cols, mut rows, golden_mode) = if stats.item_count <= 8 || compact_vertical_budget {
            (4, 2, BentoViewMode::Grid)
        } else {
            (4, 3, BentoViewMode::Grid)
        };
        rows = rows.min(grid.max_rows.max(1));

        // Balance strictly by actual remaining free wing capacity (after deducting Calendar/widgets
        // and already-placed cards), eliminating legacy `StartCol=0/19/21` single-side bias.
        let left_free = occ.free_count_in_cols(0, BENTO_WING_COLS);
        let right_free = occ.free_count_in_cols(right_start, grid.total_cols);
        let left_can_fit = occ.find_top_free_in_range(cols, rows, 0, BENTO_WING_COLS).is_some();
        let right_can_fit = occ
            .find_top_free_in_range(cols, rows, right_start, grid.total_cols)
            .is_some();
        let pref_wing = if left_can_fit && !right_can_fit {
            ZoneWing::Left
        } else if right_can_fit && !left_can_fit {
            ZoneWing::Right
        } else if left_free > right_free {
            ZoneWing::Left
        } else if right_free > left_free {
            ZoneWing::Right
        } else {
            infer_preferred_wing(z, metrics).unwrap_or(ZoneWing::Left)
        };

        let Some((wing, col, row)) = place_zone_rect(
            &mut occ,
            &grid,
            pref_wing,
            None,
            &mut cols,
            &mut rows,
            pass3_min_outer_rows,
        ) else {
            continue;
        };
        let user_mode = BentoViewMode::parse_from_str(&z.bento_view_mode);
        let requested_mode = if user_mode == BentoViewMode::Auto {
            golden_mode
        } else {
            user_mode
        };
        let view_mode = resolve_effective_view_mode(
            cols,
            rows,
            requested_mode,
            BentoCardKind::AutoGroup,
            doc_heavy,
        );
        let spec = BentoBoxSpec {
            wing,
            col,
            row,
            cols,
            rows,
            view_mode,
        };
        let mut layout = build_compact_layout_from_spec(spec, BentoCardKind::AutoGroup, &grid);
        let eff_icon = resolve_effective_icon_size(cfg.bento_icon_size, z.bento_icon_size);
        let show_hdr =
            resolve_effective_show_header(cfg.bento_show_card_headers, &z.bento_header_mode);
        apply_card_inner_layout_metrics(
            &mut layout,
            show_hdr,
            eff_icon,
            cfg.bento_label_font_size as f32,
            grid.dpi_x,
            grid.dpi_y,
        );
        placed.push(BentoPlacedItem {
            source: BentoCardSource::Zone(idx),
            spec,
            layout,
        });
    }

    enforce_zero_overlap_postpass(&mut placed, &grid, &mut occ, cfg, zones, external_obstacles);

    (grid, placed)
}

#[inline]
pub(crate) fn compact_layouts_overlap(a: &CompactZoneLayout, b: &CompactZoneLayout) -> bool {
    a.logical_x < b.logical_x + b.logical_w
        && a.logical_x + a.logical_w > b.logical_x
        && a.logical_y < b.logical_y + b.logical_h
        && a.logical_y + a.logical_h > b.logical_y
}

fn rect_collides_external_obstacles(
    rect: RectF,
    external_obstacles: &[DesktopObstacle],
    dpi: f32,
    strict_margin: bool,
) -> bool {
    if external_obstacles.is_empty() {
        return false;
    }
    let sys_gap = if strict_margin { 4.0 * dpi } else { 2.0 * dpi };
    let widget_gap = 6.0 * dpi;
    let graze_tol = 4.0 * dpi;
    for obs in external_obstacles {
        match obs.kind {
            SurfaceKind::SystemReserved => {
                if rect.intersects_with_gap(obs.rect, sys_gap) {
                    return true;
                }
            }
            SurfaceKind::BuiltinWidget | SurfaceKind::CustomWidget => {
                if strict_margin {
                    if rect.intersects_with_gap(obs.rect, widget_gap) {
                        return true;
                    }
                } else {
                    let ix =
                        (rect.right().min(obs.rect.right()) - rect.x.max(obs.rect.x)).max(0.0);
                    let iy =
                        (rect.bottom().min(obs.rect.bottom()) - rect.y.max(obs.rect.y)).max(0.0);
                    if ix > graze_tol && iy > graze_tol {
                        return true;
                    }
                }
            }
            SurfaceKind::SpatialZone | SurfaceKind::SingleTile => {}
        }
    }
    false
}

#[inline]
fn layout_to_rect(l: &CompactZoneLayout) -> RectF {
    RectF::new(
        l.logical_x as f32,
        l.logical_y as f32,
        l.logical_w as f32,
        l.logical_h as f32,
    )
}

fn has_any_card_overlap(placed: &[BentoPlacedItem]) -> bool {
    for i in 0..placed.len() {
        for j in (i + 1)..placed.len() {
            if compact_layouts_overlap(&placed[i].layout, &placed[j].layout) {
                return true;
            }
        }
    }
    false
}

/// Deterministic post-pass invariant guard guaranteeing strictly zero pixel-space overlap
/// across every pair of resolved Bento cards AND all `external_obstacles` before any window
/// is created or moved.
fn enforce_zero_overlap_postpass(
    placed: &mut Vec<BentoPlacedItem>,
    grid: &BentoGridMetrics,
    occ: &mut DesktopBentoGrid,
    cfg: &HostConfig,
    zones: &[ZoneConfig],
    external_obstacles: &[DesktopObstacle],
) {
    let dpi = 0.5 * (grid.dpi_x + grid.dpi_y);
    let is_manual_locked = |it: &BentoPlacedItem| -> bool {
        match it.source {
            BentoCardSource::SingleTile(_) => true,
            BentoCardSource::Zone(zidx) => zones.get(zidx).is_some_and(|z| {
                (z.free_x.is_some() && z.free_y.is_some())
                    || (z.custom_position && z.bento_cols > 0)
            }),
        }
    };
    let has_ext_collision = placed.iter().any(|it| {
        rect_collides_external_obstacles(
            layout_to_rect(&it.layout),
            external_obstacles,
            dpi,
            !is_manual_locked(it),
        )
    });
    if !has_ext_collision && (placed.len() <= 1 || !has_any_card_overlap(placed)) {
        return;
    }

    let tc = occ.total_cols();
    let mr = occ.max_rows();
    let right_start = (tc - BENTO_WING_COLS).max(BENTO_WING_COLS);
    let mut accepted: Vec<BentoPlacedItem> = Vec::with_capacity(placed.len());

    let overlaps_any = |cand: &CompactZoneLayout, list: &[BentoPlacedItem]| -> bool {
        list.iter().any(|other| compact_layouts_overlap(cand, &other.layout))
    };
    let overlaps_ext_strict = |cand: &CompactZoneLayout| -> bool {
        rect_collides_external_obstacles(layout_to_rect(cand), external_obstacles, dpi, true)
    };

    // Accept manually positioned cards FIRST so post-pass overlap guard locks user-placed cards
    // in place and gently nudges only colliding auto/secondary cards.
    let mut ordered = core::mem::take(placed);
    ordered.sort_by_key(|it| if is_manual_locked(it) { 0u8 } else { 1u8 });

    for mut item in ordered {
        let hits_ext = rect_collides_external_obstacles(
            layout_to_rect(&item.layout),
            external_obstacles,
            dpi,
            !is_manual_locked(&item),
        );
        if !overlaps_any(&item.layout, &accepted) && !hits_ext {
            accepted.push(item);
            continue;
        }

        let card_kind = item.layout.card_kind;
        let orig_cols = item.spec.cols.max(1);
        let orig_rows = item.spec.rows.max(1);
        let cur_gc = grid.wing_col_to_global_col(item.spec.wing, item.spec.col);
        let cur_row = item.spec.row.clamp(0, (mr - 1).max(0));
        let mut relocated: Option<(BentoBoxSpec, CompactZoneLayout)> = None;

        // Stage 1: Try grid-aligned free slots prioritizing nearest outer wing edge (Left/Right)
        // before inward/center columns so spillover never tiles into the center wallpaper lane.
        let mut col_candidates = vec![orig_cols];
        if orig_cols > 2 {
            col_candidates.push(2);
        }
        if orig_cols > 1 {
            col_candidates.push(1);
        }
        let prefer_right = item.spec.wing == ZoneWing::Right;

        'grid_search: for &try_c in &col_candidates {
            for try_r in (1..=orig_rows.min(mr)).rev() {
                let mut ranges: Vec<(i32, i32)> = Vec::with_capacity(3);
                match item.spec.wing {
                    ZoneWing::Left | ZoneWing::Center if try_c <= BENTO_WING_COLS => {
                        ranges.push((0, BENTO_WING_COLS));
                        ranges.push((right_start, tc));
                        ranges.push((0, tc));
                    }
                    ZoneWing::Right if try_c <= BENTO_WING_COLS => {
                        ranges.push((right_start, tc));
                        ranges.push((0, BENTO_WING_COLS));
                        ranges.push((0, tc));
                    }
                    _ => ranges.push((0, tc)),
                }
                for (c_lo, c_hi_excl) in ranges {
                    let lo = c_lo.max(0);
                    let hi = c_hi_excl.min(tc) - try_c;
                    let r_hi = mr - try_r;
                    if lo > hi || r_hi < 0 {
                        continue;
                    }
                    let mut slots: Vec<(i32, i32, i32, i32, i32)> = Vec::new();
                    for gr in 0..=r_hi {
                        for gc in lo..=hi {
                            if !occ.is_free(gc, gr, try_c, try_r) {
                                continue;
                            }
                            let d_left = gc.max(0);
                            let d_right = (tc - try_c - gc).max(0);
                            let edge_dist = d_left.min(d_right);
                            let wing_tie = if prefer_right { d_right } else { d_left };
                            let dc = gc - cur_gc;
                            let dr = gr - cur_row;
                            let dist_cur = dr * dr * 10 + dc * dc * 10;
                            slots.push((edge_dist, wing_tie, dist_cur, gr, gc));
                        }
                    }
                    slots.sort_unstable();
                    for (_, _, _, gr, gc) in slots {
                        let (wing, local_col) = global_col_to_preferred_wing_col(
                            gc,
                            tc,
                            try_c,
                            item.spec.wing != ZoneWing::Free,
                        );
                        let cand_spec = BentoBoxSpec {
                            wing,
                            col: local_col,
                            row: gr,
                            cols: try_c,
                            rows: try_r,
                            view_mode: item.spec.view_mode,
                        };
                        let cand_layout = build_compact_layout_from_spec(cand_spec, card_kind, grid);
                        if !overlaps_any(&cand_layout, &accepted) && !overlaps_ext_strict(&cand_layout) {
                            occ.occupy(gc, gr, try_c, try_r);
                            relocated = Some((cand_spec, cand_layout));
                            break 'grid_search;
                        }
                    }
                }
            }
        }

        // Stage 2: Pixel-space repulsion sweep fallback inside usable work area, sorted by
        // nearest outer edge (Left/Right wing) first while strictly avoiding external obstacles.
        if relocated.is_none() {
            let step_x = (grid.cell_w + grid.gap_x).max(16);
            let step_y = (grid.cell_h + grid.gap_y).max(16);
            let x_min = grid.work_left + grid.outer_margin_x;
            let x_max = (grid.work_left + grid.work_w - grid.outer_margin_x).max(x_min + grid.cell_w);
            let y_min = grid.usable_top;
            let y_max = grid.usable_bottom.max(y_min + grid.cell_h);
            let two_row_h = (grid.cell_h * 2 + grid.gap_y).min((y_max - y_min).max(grid.cell_h));

            let sizes = [
                (item.layout.logical_w, item.layout.logical_h),
                (item.layout.logical_w, two_row_h),
                (grid.cell_w * 2 + grid.gap_x, two_row_h),
                (item.layout.logical_w, grid.cell_h),
                (grid.cell_w * 2 + grid.gap_x, grid.cell_h),
                (grid.cell_w, grid.cell_h),
            ];
            'px_search: for &(try_w, try_h) in &sizes {
                let w = try_w.min((x_max - x_min).max(1)).max(1);
                let h = try_h.min((y_max - y_min).max(1)).max(1);
                let max_cand_x = (x_max - w).max(x_min);
                let mut x_candidates: Vec<i32> = Vec::new();
                let mut lx = x_min;
                while lx <= max_cand_x {
                    x_candidates.push(lx);
                    lx += step_x;
                }
                let mut rx = max_cand_x;
                while rx >= x_min {
                    x_candidates.push(rx);
                    rx -= step_x;
                }
                x_candidates.sort_unstable();
                x_candidates.dedup();
                x_candidates.sort_by_key(|&x| {
                    let d_left = (x - x_min).max(0);
                    let d_right = (max_cand_x - x).max(0);
                    let edge_dist = d_left.min(d_right);
                    let wing_tie = if prefer_right { d_right } else { d_left };
                    (edge_dist, wing_tie, (x - item.layout.logical_x).abs())
                });
                for x in x_candidates {
                    let mut y = y_min;
                    while y + h <= y_max {
                        let mut cand_layout = item.layout;
                        cand_layout.logical_x = x;
                        cand_layout.logical_y = y;
                        cand_layout.logical_w = w;
                        cand_layout.logical_h = h;
                        if !overlaps_any(&cand_layout, &accepted) && !overlaps_ext_strict(&cand_layout) {
                            relocated = Some((item.spec, cand_layout));
                            break 'px_search;
                        }
                        y += step_y;
                    }
                }
            }
        }

        if let Some((new_spec, mut new_layout)) = relocated {
            if let BentoCardSource::Zone(zidx) = item.source {
                if let Some(z) = zones.get(zidx) {
                    let eff_icon = resolve_effective_icon_size(cfg.bento_icon_size, z.bento_icon_size);
                    let show_hdr = resolve_effective_show_header(
                        cfg.bento_show_card_headers,
                        &z.bento_header_mode,
                    );
                    apply_card_inner_layout_metrics(
                        &mut new_layout,
                        show_hdr,
                        eff_icon,
                        cfg.bento_label_font_size as f32,
                        grid.dpi_x,
                        grid.dpi_y,
                    );
                }
            }
            item.spec = new_spec;
            item.layout = new_layout;
            accepted.push(item);
        }
    }

    *placed = accepted;
}

fn place_zone_rect(
    occ: &mut DesktopBentoGrid,
    grid: &BentoGridMetrics,
    pref_wing: ZoneWing,
    pref_pos: Option<(i32, i32)>,
    cols: &mut i32,
    rows: &mut i32,
    min_outer_rows_before_inward: i32,
) -> Option<(ZoneWing, i32, i32)> {
    let tc = occ.total_cols();
    let right_start = (tc - BENTO_WING_COLS).max(BENTO_WING_COLS);

    // Free wing (full desktop): honor exact (cols, rows) at requested (global_col, row)
    // or nearest free slot across the full desktop first; keep >= 2 rows before ever collapsing to 1.
    if pref_wing == ZoneWing::Free {
        let (pc, pr) = pref_pos.unwrap_or(((tc - *cols).max(0) / 2, 0));
        if let Some((gc, r)) = occ.find_nearest_free(pc, pr, *cols, *rows) {
            occ.occupy(gc, r, *cols, *rows);
            return Some((ZoneWing::Free, gc, r));
        }
        for shrink_r in (2..*rows).rev() {
            if let Some((gc, r)) = occ.find_nearest_free(pc, pr, *cols, shrink_r) {
                occ.occupy(gc, r, *cols, shrink_r);
                *rows = shrink_r;
                return Some((ZoneWing::Free, gc, r));
            }
        }
        if *cols > 2 {
            for shrink_r in (2..=*rows).rev() {
                if let Some((gc, r)) = occ.find_nearest_free(pc, pr, 2, shrink_r) {
                    occ.occupy(gc, r, 2, shrink_r);
                    *cols = 2;
                    *rows = shrink_r;
                    return Some((ZoneWing::Free, gc, r));
                }
            }
        }
        // Absolute last resort: 1-row slot only when no >= 2-row slot exists anywhere.
        if *rows > 1 {
            if let Some((gc, r)) = occ.find_nearest_free(pc, pr, *cols, 1) {
                occ.occupy(gc, r, *cols, 1);
                *rows = 1;
                return Some((ZoneWing::Free, gc, r));
            }
        }
        if *cols > 2 {
            if let Some((gc, r)) = occ.find_nearest_free(pc, pr, 2, 1) {
                occ.occupy(gc, r, 2, 1);
                *cols = 2;
                *rows = 1;
                return Some((ZoneWing::Free, gc, r));
            }
        }
        return None;
    }

    let try_band = |occ: &mut DesktopBentoGrid,
                    c: i32,
                    r: i32,
                    col_min: i32,
                    col_max_excl: i32,
                    use_pref: bool| -> Option<(i32, i32)> {
        let hit = if use_pref {
            if let Some((pc, pr)) = pref_pos {
                occ.find_nearest_free_in_range(pc, pr, c, r, col_min, col_max_excl)
            } else {
                occ.find_top_free_in_range(c, r, col_min, col_max_excl)
            }
        } else {
            occ.find_top_free_in_range(c, r, col_min, col_max_excl)
        };
        if let Some((gc, gr)) = hit {
            occ.occupy(gc, gr, c, r);
            Some((gc, gr))
        } else {
            None
        }
    };

    let want_right = pref_wing == ZoneWing::Right;
    let outer_bands: [(ZoneWing, i32, i32, bool); 2] = if want_right {
        [
            (ZoneWing::Right, right_start, tc, true),
            (ZoneWing::Left, 0, BENTO_WING_COLS, false),
        ]
    } else {
        [
            (ZoneWing::Left, 0, BENTO_WING_COLS, true),
            (ZoneWing::Right, right_start, tc, false),
        ]
    };

    // 1. Exact (cols, rows) on preferred outer wing, then opposite outer wing.
    for &(band_wing, c0, c1, use_pref) in &outer_bands {
        if let Some((gc, gr)) = try_band(occ, *cols, *rows, c0, c1, use_pref) {
            let out_col = if band_wing == ZoneWing::Right {
                gc - right_start
            } else {
                gc
            };
            return Some((band_wing, out_col, gr));
        }
    }

    // 1b. Protect the center wallpaper showcase: fit compactly on outer Left/Right wings
    // (shrinking rows down to `min_outer_rows_before_inward`, e.g. 4×3 -> 4×2 with internal scroll)
    // BEFORE ever spilling wing-anchored or auto-arranged cards into the center lane!
    let min_r = min_outer_rows_before_inward.max(1);
    if *rows > min_r {
        for shrink_r in (min_r..*rows).rev() {
            for &(band_wing, c0, c1, use_pref) in &outer_bands {
                if let Some((gc, gr)) = try_band(occ, *cols, shrink_r, c0, c1, use_pref) {
                    *rows = shrink_r;
                    let out_col = if band_wing == ZoneWing::Right {
                        gc - right_start
                    } else {
                        gc
                    };
                    return Some((band_wing, out_col, gr));
                }
            }
        }
    }

    // 2. Only when outer wings are genuinely saturated, overflow cleanly into adjacent inward bands
    // while protecting the golden center corridor `[work_left + 0.35 * work_w, work_left + 0.65 * work_w]`.
    let center_lo = grid.work_left as f32 + 0.35 * grid.work_w as f32;
    let center_hi = grid.work_left as f32 + 0.65 * grid.work_w as f32;
    let invades_center = |gc: i32, c: i32| -> bool {
        let rect = grid.cell_rect(gc, 0, c, 1);
        rect.x < center_hi && rect.right() > center_lo
    };
    let try_inward_band = |occ: &mut DesktopBentoGrid,
                           c: i32,
                           r: i32,
                           col_min: i32,
                           col_max_excl: i32,
                           avoid_center: bool| -> Option<(i32, i32)> {
        let c_lo = col_min.max(0);
        let c_hi = col_max_excl.min(occ.total_cols()) - c;
        let r_hi = occ.max_rows() - r;
        if c_lo > c_hi || r_hi < 0 {
            return None;
        }
        for gr in 0..=r_hi {
            for gc in c_lo..=c_hi {
                if avoid_center && invades_center(gc, c) {
                    continue;
                }
                if occ.is_free(gc, gr, c, r) {
                    occ.occupy(gc, gr, c, r);
                    return Some((gc, gr));
                }
            }
        }
        None
    };

    let mut inward_bands: Vec<(i32, i32)> = Vec::new();
    let mut l_start = BENTO_WING_COLS;
    let mut r_end = right_start;
    while l_start < r_end {
        let l_band = (l_start, (l_start + BENTO_WING_COLS).min(r_end));
        let r_start = (r_end - BENTO_WING_COLS).max(l_start);
        let r_band = (r_start, r_end);
        if want_right {
            if r_band.1 - r_band.0 >= 2 {
                inward_bands.push(r_band);
            }
            if l_band.0 < r_band.0 && l_band.1 - l_band.0 >= 2 {
                inward_bands.push(l_band);
            }
        } else {
            if l_band.1 - l_band.0 >= 2 {
                inward_bands.push(l_band);
            }
            if r_band.0 >= l_band.1 && r_band.1 - r_band.0 >= 2 {
                inward_bands.push(r_band);
            }
        }
        l_start += BENTO_WING_COLS;
        r_end -= BENTO_WING_COLS;
    }

    for avoid_center in [true, false] {
        for &(c0, c1) in &inward_bands {
            if let Some((gc, gr)) = try_inward_band(occ, *cols, *rows, c0, c1, avoid_center) {
                return Some((ZoneWing::Free, gc, gr));
            }
        }
    }

    // 3. Exact (cols, rows) anywhere on full desktop grid before considering any shrink.
    if let Some((gc, gr)) = try_band(occ, *cols, *rows, 0, tc, false) {
        let (w, lc) = global_col_to_preferred_wing_col(gc, tc, *cols, true);
        return Some((w, lc, gr));
    }

    // 4a. Shrink rows down to 2 (keeping full width) across outer -> inward -> full grid,
    // avoiding 1-row squashing that truncates card headers/labels.
    for shrink_r in (2..*rows).rev() {
        for &(band_wing, c0, c1, use_pref) in &outer_bands {
            if let Some((gc, gr)) = try_band(occ, *cols, shrink_r, c0, c1, use_pref) {
                *rows = shrink_r;
                let out_col = if band_wing == ZoneWing::Right {
                    gc - right_start
                } else {
                    gc
                };
                return Some((band_wing, out_col, gr));
            }
        }
        for avoid_center in [true, false] {
            for &(c0, c1) in &inward_bands {
                if let Some((gc, gr)) = try_inward_band(occ, *cols, shrink_r, c0, c1, avoid_center)
                {
                    *rows = shrink_r;
                    return Some((ZoneWing::Free, gc, gr));
                }
            }
        }
        if let Some((gc, gr)) = try_band(occ, *cols, shrink_r, 0, tc, false) {
            *rows = shrink_r;
            let (w, lc) = global_col_to_preferred_wing_col(gc, tc, *cols, true);
            return Some((w, lc, gr));
        }
    }

    // 4b. Narrow width (4 -> 2 cols) while preserving >= 2 rows BEFORE ever collapsing to 1 row.
    if *cols > 2 {
        for shrink_r in (2..=*rows).rev() {
            for &(band_wing, c0, c1, use_pref) in &outer_bands {
                if let Some((gc, gr)) = try_band(occ, 2, shrink_r, c0, c1, use_pref) {
                    *cols = 2;
                    *rows = shrink_r;
                    let out_col = if band_wing == ZoneWing::Right {
                        gc - right_start
                    } else {
                        gc
                    };
                    return Some((band_wing, out_col, gr));
                }
            }
            for avoid_center in [true, false] {
                for &(c0, c1) in &inward_bands {
                    if let Some((gc, gr)) =
                        try_inward_band(occ, 2, shrink_r, c0, c1, avoid_center)
                    {
                        *cols = 2;
                        *rows = shrink_r;
                        return Some((ZoneWing::Free, gc, gr));
                    }
                }
            }
            if let Some((gc, gr)) = try_band(occ, 2, shrink_r, 0, tc, false) {
                *cols = 2;
                *rows = shrink_r;
                let (w, lc) = global_col_to_preferred_wing_col(gc, tc, 2, true);
                return Some((w, lc, gr));
            }
        }
    }

    // 5. Absolute last resort (e.g. ultra-short 1-row screen): allow 1-row placement.
    for try_c in [*cols, 2] {
        if try_c > *cols {
            continue;
        }
        for &(band_wing, c0, c1, use_pref) in &outer_bands {
            if let Some((gc, gr)) = try_band(occ, try_c, 1, c0, c1, use_pref) {
                *cols = try_c;
                *rows = 1;
                let out_col = if band_wing == ZoneWing::Right {
                    gc - right_start
                } else {
                    gc
                };
                return Some((band_wing, out_col, gr));
            }
        }
        for avoid_center in [true, false] {
            for &(c0, c1) in &inward_bands {
                if let Some((gc, gr)) = try_inward_band(occ, try_c, 1, c0, c1, avoid_center) {
                    *cols = try_c;
                    *rows = 1;
                    return Some((ZoneWing::Free, gc, gr));
                }
            }
        }
        if let Some((gc, gr)) = try_band(occ, try_c, 1, 0, tc, false) {
            *cols = try_c;
            *rows = 1;
            let (w, lc) = global_col_to_preferred_wing_col(gc, tc, try_c, true);
            return Some((w, lc, gr));
        }
    }

    None
}

/// Compatibility helper returning compact Bento layouts for `zones` in original index order.
#[allow(dead_code)]
pub fn compute_compact_zone_layouts(
    zones: &[ZoneConfig],
    cfg: &HostConfig,
    metrics: &DesktopGridMetrics,
) -> Vec<(usize, CompactZoneLayout)> {
    let (_, placed) = compute_bento_layout(zones, &[], None, cfg, metrics);
    let mut out: Vec<(usize, CompactZoneLayout)> = placed
        .into_iter()
        .filter_map(|p| match p.source {
            BentoCardSource::Zone(idx) => Some((idx, p.layout)),
            BentoCardSource::SingleTile(_) => None,
        })
        .collect();
    out.sort_by_key(|(idx, _)| *idx);
    out
}

/// Computes `DComp` fold padding around a logical zone card for its 3D wing perspective matrix.
pub fn compute_zone_fold_padding(
    logical_x: i32,
    logical_y: i32,
    logical_w: i32,
    logical_h: i32,
    metrics: &DesktopGridMetrics,
    fold_cfg: &SpatialFoldConfig,
) -> (i32, i32) {
    if !fold_cfg.enabled || fold_cfg.max_angle_deg <= 0.05 || logical_w <= 0 || logical_h <= 0 {
        return (0, 0);
    }
    let work_l = metrics.work_left as f32;
    let work_t = metrics.work_top as f32;
    let work_w = metrics.work_w as f32;
    let work_h = metrics.work_h as f32;
    let cx = logical_x as f32 + logical_w as f32 * 0.5;
    let pose = compute_unified_coplanar_pose(*fold_cfg, cx, work_l, work_w, 0.0);
    compute_wing_fold_padding(
        logical_x as f32,
        logical_y as f32,
        logical_w as f32,
        logical_h as f32,
        work_l,
        work_t,
        work_w,
        work_h,
        pose.yaw_deg,
    )
}

/// Maps a client-space cursor point into logical card-space via inverse homography (`unproject_point_2d`).
pub fn map_client_to_card_with_matrix(
    client_x: f32,
    client_y: f32,
    fold_pad_x: i32,
    fold_pad_y: i32,
    active_matrix: Option<&Matrix4x4>,
) -> (f32, f32) {
    let (ux, uy) = if let Some(mat) = active_matrix {
        unproject_point_2d(mat, client_x, client_y).unwrap_or((client_x, client_y))
    } else {
        (client_x, client_y)
    };
    (ux - fold_pad_x as f32, uy - fold_pad_y as f32)
}

/// Shared card body geometry `(pad_x, body_top, body_bottom)` used identically by renderer and hit-tester.
pub(crate) fn compute_card_body_bounds(
    layout: &CompactZoneLayout,
    dpi_x: f32,
    dpi_y: f32,
) -> (f32, f32, f32) {
    let hf = layout.logical_h as f32;
    let hh = layout.header_h as f32;
    if layout.card_kind == BentoCardKind::SingleTile {
        return (0.0, 0.0, hf);
    }
    if hh <= 0.5 {
        let pad_x = if layout.view_mode == BentoViewMode::Icons && layout.bento_cols == 1 {
            6.0 * dpi_x
        } else if layout.view_mode == BentoViewMode::Icons && layout.bento_rows == 1 {
            8.0 * dpi_x
        } else {
            10.0 * dpi_x
        };
        let pad_y = if layout.view_mode == BentoViewMode::Icons && layout.bento_rows == 1 {
            5.0 * dpi_y
        } else {
            9.0 * dpi_y
        };
        let top = pad_y;
        let bot = (hf - pad_y).max(top + 1.0);
        return (pad_x, top, bot);
    }
    if layout.view_mode == BentoViewMode::Icons && layout.bento_rows == 1 {
        let pad_x = 8.0 * dpi_x;
        let top = hh + 2.0 * dpi_y;
        let bot = (hf - 3.0 * dpi_y).max(top + 1.0);
        return (pad_x, top, bot);
    }
    if layout.view_mode == BentoViewMode::Icons && layout.bento_cols == 1 {
        let pad_x = 6.0 * dpi_x;
        let top = hh + 4.0 * dpi_y;
        let bot = (hf - 8.0 * dpi_y).max(top + 1.0);
        return (pad_x, top, bot);
    }
    let pad_x = 10.0 * dpi_x;
    let top = hh + 6.0 * dpi_y;
    let bot = (hf - 10.0 * dpi_y).max(top + 1.0);
    (pad_x, top, bot)
}

/// Computes maximum vertical scroll offset (`px`) for a card's item list.
pub fn compute_max_scroll_y(layout: &CompactZoneLayout, dpi_y: f32, item_count: usize) -> f32 {
    if layout.card_kind == BentoCardKind::SingleTile || item_count == 0 {
        return 0.0;
    }
    let (_, body_top, body_bottom) = compute_card_body_bounds(layout, dpi_y, dpi_y);
    let cols = layout.compact_cols.max(1) as usize;
    let rows_count = item_count.div_ceil(cols);
    let content_h = rows_count as f32 * layout.cell_h as f32;
    let view_h = (body_bottom - body_top).max(1.0);
    let raw_max = (content_h - view_h).max(0.0);
    // Avoid phantom 2..5px scrollbar caused by the intentional anti-peek row pitch margin
    // when all items already fit inside the card's nominal visible Bento rows.
    if layout.view_mode != BentoViewMode::List
        && rows_count <= layout.bento_rows.max(1) as usize
        && raw_max <= 6.0 * dpi_y
    {
        return 0.0;
    }
    raw_max
}

/// Pure hit-testing in logical card coordinates `(0..logical_w, 0..logical_h)`.
///
/// Supports `1×1` `SingleTile`, `4×1`/`2×1` strip, `1×4` vertical column, `2×2`/`4×2`/`4×3`/`4×4` Grid,
/// `4×2` List rows, and 8-way edge/corner `ResizeEdge` bands (`8*dpi` edges, `16*dpi` corners)
/// strictly when `edit_mode == true` and `card_kind != SingleTile`.
#[allow(clippy::too_many_arguments)]
pub fn hit_test_card_point(
    card_x: f32,
    card_y: f32,
    layout: &CompactZoneLayout,
    dpi_x: f32,
    dpi_y: f32,
    scroll_y: f32,
    item_count: usize,
    edit_mode: bool,
) -> Option<SpatialHitTarget> {
    let wf = layout.logical_w as f32;
    let hf = layout.logical_h as f32;
    if card_x < 0.0 || card_y < 0.0 || card_x > wf || card_y > hf {
        return None;
    }

    // Eight-way edge/corner resize handles are strictly gated behind Alt+E edit mode
    // so normal-mode edge clicks fall through cleanly to header/items/body.
    if edit_mode && layout.card_kind != BentoCardKind::SingleTile {
        let corner_w = (16.0 * dpi_x).min(wf * 0.35);
        let corner_h = (16.0 * dpi_y).min(hf * 0.35);
        let edge_w = (8.0 * dpi_x).min(wf * 0.25);
        let edge_h = (8.0 * dpi_y).min(hf * 0.25);

        let near_l = card_x <= corner_w;
        let near_r = card_x >= wf - corner_w;
        let near_t = card_y <= corner_h;
        let near_b = card_y >= hf - corner_h;

        if near_l && near_t {
            return Some(SpatialHitTarget::ResizeEdge(ResizeEdge::NW));
        }
        if near_r && near_t {
            return Some(SpatialHitTarget::ResizeEdge(ResizeEdge::NE));
        }
        if near_l && near_b {
            return Some(SpatialHitTarget::ResizeEdge(ResizeEdge::SW));
        }
        if near_r && near_b {
            return Some(SpatialHitTarget::ResizeEdge(ResizeEdge::SE));
        }
        if card_y <= edge_h {
            return Some(SpatialHitTarget::ResizeEdge(ResizeEdge::N));
        }
        if card_y >= hf - edge_h {
            return Some(SpatialHitTarget::ResizeEdge(ResizeEdge::S));
        }
        if card_x <= edge_w {
            return Some(SpatialHitTarget::ResizeEdge(ResizeEdge::W));
        }
        if card_x >= wf - edge_w {
            return Some(SpatialHitTarget::ResizeEdge(ResizeEdge::E));
        }
    }

    if layout.card_kind == BentoCardKind::SingleTile {
        return if item_count > 0 {
            Some(SpatialHitTarget::Item(0))
        } else {
            Some(SpatialHitTarget::BodyEmpty)
        };
    }

    if layout.header_h > 0 && card_y < layout.header_h as f32 {
        return Some(SpatialHitTarget::Header);
    }

    let (pad_x, body_top, body_bottom) = compute_card_body_bounds(layout, dpi_x, dpi_y);
    if card_y < body_top || card_y > body_bottom {
        return Some(SpatialHitTarget::BodyEmpty);
    }
    let rel_x = card_x - pad_x;
    let rel_y = card_y - body_top + scroll_y;
    let body_w = (wf - pad_x * 2.0).max(1.0);
    let cols = layout.compact_cols.max(1);
    let cell_w_f = (body_w / cols as f32).max(1.0);
    if rel_x < 0.0 || rel_y < 0.0 || layout.cell_h <= 0 {
        return Some(SpatialHitTarget::BodyEmpty);
    }
    let col = (rel_x / cell_w_f).floor() as i32;
    let row = (rel_y / layout.cell_h as f32).floor() as i32;
    if col < 0 || col >= cols || row < 0 {
        return Some(SpatialHitTarget::BodyEmpty);
    }
    let idx = (row as usize)
        .saturating_mul(layout.compact_cols as usize)
        .saturating_add(col as usize);
    if idx < item_count {
        Some(SpatialHitTarget::Item(idx))
    } else {
        Some(SpatialHitTarget::BodyEmpty)
    }
}

/// Computes the smoothly resized rectangle for an 8-way edge/corner drag while keeping
/// opposite edges anchored and clamping within `safe` and `[min_w, min_h]`.
pub fn compute_eight_way_resized_rect(
    start: RectF,
    edge: ResizeEdge,
    dx: f32,
    dy: f32,
    min_w: f32,
    min_h: f32,
    safe: RectF,
) -> RectF {
    let eff_min_w = min_w.max(1.0).min(safe.w.max(1.0));
    let eff_min_h = min_h.max(1.0).min(safe.h.max(1.0));
    let mut left = start.x;
    let mut top = start.y;
    let mut right = start.right();
    let mut bottom = start.bottom();

    if matches!(edge, ResizeEdge::W | ResizeEdge::NW | ResizeEdge::SW) {
        let max_left = (right - eff_min_w).max(safe.x);
        left = (start.x + dx).clamp(safe.x, max_left);
    }
    if matches!(edge, ResizeEdge::E | ResizeEdge::NE | ResizeEdge::SE) {
        let min_right = (left + eff_min_w).min(safe.right());
        right = (start.right() + dx).clamp(min_right, safe.right());
    }
    if matches!(edge, ResizeEdge::N | ResizeEdge::NW | ResizeEdge::NE) {
        let max_top = (bottom - eff_min_h).max(safe.y);
        top = (start.y + dy).clamp(safe.y, max_top);
    }
    if matches!(edge, ResizeEdge::S | ResizeEdge::SW | ResizeEdge::SE) {
        let min_bottom = (top + eff_min_h).min(safe.bottom());
        bottom = (start.bottom() + dy).clamp(min_bottom, safe.bottom());
    }

    RectF::new(
        left,
        top,
        (right - left).max(eff_min_w),
        (bottom - top).max(eff_min_h),
    )
}

/// Clamps the actively dragged edge(s) of a resized rectangle against sibling/system obstacles
/// so resizing stops cleanly at `gap` clearance instead of overlapping or jumping.
pub fn clamp_resized_rect_against_obstacles(
    rect: RectF,
    start: RectF,
    edge: ResizeEdge,
    obstacles: &[DesktopObstacle],
    min_w: f32,
    min_h: f32,
    gap: f32,
) -> RectF {
    let mut r = rect;
    let push_gap = gap.max(0.0);
    let hit_gap = (push_gap - 0.5).max(0.0);
    let eff_min_w = min_w.max(1.0);
    let eff_min_h = min_h.max(1.0);

    for obs in obstacles {
        if !r.intersects_with_gap(obs.rect, hit_gap) {
            continue;
        }
        let o = obs.rect;
        if matches!(edge, ResizeEdge::E | ResizeEdge::NE | ResizeEdge::SE)
            && start.right() <= o.x + 0.5
        {
            let max_w = (o.x - push_gap - r.x).max(eff_min_w);
            if max_w < r.w {
                r.w = max_w;
            }
        }
        if matches!(edge, ResizeEdge::W | ResizeEdge::NW | ResizeEdge::SW)
            && start.x >= o.right() - 0.5
        {
            let right = r.right();
            let min_left = (o.right() + push_gap).min(right - eff_min_w);
            if min_left > r.x {
                r.x = min_left;
                r.w = (right - min_left).max(eff_min_w);
            }
        }
        if matches!(edge, ResizeEdge::S | ResizeEdge::SE | ResizeEdge::SW)
            && start.bottom() <= o.y + 0.5
        {
            let max_h = (o.y - push_gap - r.y).max(eff_min_h);
            if max_h < r.h {
                r.h = max_h;
            }
        }
        if matches!(edge, ResizeEdge::N | ResizeEdge::NE | ResizeEdge::NW)
            && start.y >= o.bottom() - 0.5
        {
            let bottom = r.bottom();
            let min_top = (o.bottom() + push_gap).min(bottom - eff_min_h);
            if min_top > r.y {
                r.y = min_top;
                r.h = (bottom - min_top).max(eff_min_h);
            }
        }
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_metrics(work_w: i32, work_h: i32, dpi: f32) -> DesktopGridMetrics {
        DesktopGridMetrics {
            screen_w: work_w,
            screen_h: work_h + (40.0 * dpi).round() as i32,
            work_left: 0,
            work_top: 0,
            work_w,
            work_h,
            dpi_scale_x: dpi,
            dpi_scale_y: dpi,
            cell_w: (84.0 * dpi).round() as i32,
            cell_h: (100.0 * dpi).round() as i32,
            grid_origin_x: (16.0 * dpi).round() as i32,
            grid_origin_y: (16.0 * dpi).round() as i32,
            icon_bounds_offset_x: (-14.0 * dpi).round() as i32,
            icon_bounds_offset_y: (3.0 * dpi).round() as i32,
            icon_bounds_w: (80.0 * dpi).round() as i32,
            icon_bounds_h: (90.0 * dpi).round() as i32,
            listview_screen_origin_x: 0,
            listview_screen_origin_y: 0,
            top_external_bar_bottom: 0,
        }
    }

    fn make_auto_zone(id: &str) -> ZoneConfig {
        ZoneConfig {
            id: id.to_string(),
            name: id.to_string(),
            accent_hex: "#38BDF8".to_string(),
            start_col: 0,
            start_row: 0,
            cols: 4,
            rows: 3,
            auto_size: true,
            custom_position: false,
            keywords: Vec::new(),
            extensions: Vec::new(),
            ..Default::default()
        }
    }

    #[test]
    fn high_dpi_1080p_with_dock_keeps_five_zones_and_widget_in_wings() {
        let metrics = make_metrics(1920, 1020, 1.5);
        let mut cfg = HostConfig::default();
        cfg.dock.enabled = true;
        cfg.dock.orientation = "horizontal".to_string();
        cfg.dock.icon_size = 48;
        cfg.dock.bottom_margin_px = 10;

        let zones = vec![
            make_auto_zone("apps"),
            make_auto_zone("docs"),
            make_auto_zone("tools"),
            make_auto_zone("media"),
            make_auto_zone("games"),
        ];
        let mut stats = HashMap::new();
        for z in &zones {
            stats.insert(
                z.id.clone(),
                ZoneContentStats {
                    item_count: 12,
                    non_app_count: if z.id == "docs" { 10 } else { 0 },
                },
            );
        }

        let pre_grid = compute_bento_grid_metrics(&cfg, &metrics);
        assert!(
            pre_grid.max_rows <= 8,
            "expected compact vertical budget on 1080p @ 150% with Dock, got max_rows={}",
            pre_grid.max_rows
        );
        assert!(
            (crate::desktop_layout::current_dock_reserved_bottom_px()
                - pre_grid.dock_reserved_bottom_px as f32)
                .abs()
                < 0.5
        );

        let right_start = (pre_grid.total_cols - BENTO_WING_COLS).max(BENTO_WING_COLS);
        let widget_rect = pre_grid.cell_rect(right_start, 0, 4, 2);
        let obstacles = vec![DesktopObstacle {
            id: "widget:clock".to_string(),
            kind: SurfaceKind::BuiltinWidget,
            rect: widget_rect,
        }];

        let (grid, placed) = compute_bento_layout_with_obstacles(
            &zones,
            &[],
            Some(&stats),
            &cfg,
            &metrics,
            &obstacles,
        );
        assert_eq!(placed.len(), 5, "all 5 default auto zones must be placed");

        let center_lo = grid.work_left as f32 + 0.38 * grid.work_w as f32;
        let center_hi = grid.work_left as f32 + 0.62 * grid.work_w as f32;

        for i in 0..placed.len() {
            let lay = placed[i].layout;
            assert!(
                matches!(placed[i].spec.wing, ZoneWing::Left | ZoneWing::Right),
                "zone {} must stay on Left or Right wing, got {:?}",
                i,
                placed[i].spec.wing
            );
            let card_rect = RectF::new(
                lay.logical_x as f32,
                lay.logical_y as f32,
                lay.logical_w as f32,
                lay.logical_h as f32,
            );
            assert!(
                !card_rect.intersects_with_gap(widget_rect, 0.0),
                "zone {} overlaps right-wing 4x2 widget",
                i
            );
            assert!(
                card_rect.right() <= center_lo || card_rect.x >= center_hi,
                "zone {} invaded center corridor [{center_lo}..{center_hi}]: {:?}",
                i,
                card_rect
            );
            for j in (i + 1)..placed.len() {
                assert!(
                    !compact_layouts_overlap(&lay, &placed[j].layout),
                    "zones {} and {} overlap",
                    i,
                    j
                );
            }
        }
    }

    #[test]
    fn snap_screen_point_near_right_wing_boundary_is_continuous_without_rem_x_jump() {
        for (work_w, work_h, dpi) in [(1920, 1020, 1.5_f32), (1960, 1040, 1.0_f32)] {
            let metrics = make_metrics(work_w, work_h, dpi);
            let grid = compute_bento_grid_metrics_from_params(34, 10, 0, &metrics);
            let step_x = (grid.cell_w + grid.gap_x) as f32;
            let right_x = grid.right_origin_x as f32;
            let y = grid.usable_top as f32;

            for cols in [1, 2, 4] {
                let max_drag_x = right_x + (BENTO_WING_COLS - cols).max(0) as f32 * step_x;
                let start_x = ((right_x - 2.0 * step_x).floor() as i32).max(grid.left_origin_x);
                let end_x = (max_drag_x + 0.4 * step_x).floor() as i32;
                let mut prev_gc: Option<i32> = None;

                for sx in start_x..=end_x {
                    let (wing, col, _row) =
                        snap_screen_point_to_nearest_bento_cell(sx as f32, y, cols, 2, &grid);
                    let gc = grid.wing_col_to_global_col(wing, col);
                    let snapped_x = grid.wing_col_to_x(wing, col, cols);

                    assert!(
                        (snapped_x - sx as f32).abs() < step_x,
                        "snap error {} >= step_x {} at sx={} (cols={}, work_w={}, dpi={})",
                        (snapped_x - sx as f32).abs(),
                        step_x,
                        sx,
                        cols,
                        work_w,
                        dpi
                    );

                    if let Some(pgc) = prev_gc {
                        assert!(
                            gc >= pgc && gc - pgc <= 1,
                            "non-continuous col jump {} -> {} at sx={} (cols={}, work_w={}, dpi={})",
                            pgc,
                            gc,
                            sx,
                            cols,
                            work_w,
                            dpi
                        );
                    }
                    prev_gc = Some(gc);
                }
            }
        }
    }

    #[test]
    fn horizontal_dock_capsule_only_excludes_center_bottom_and_keeps_corners_usable() {
        let metrics = make_metrics(1920, 1040, 1.0);
        let mut cfg = HostConfig::default();
        cfg.dock.enabled = true;
        cfg.dock.orientation = "horizontal".to_string();
        cfg.dock.icon_size = 48;
        cfg.dock.bottom_margin_px = 10;

        assert_eq!(compute_dock_reserved_bottom_px(&cfg, &metrics), 0);
        let grid = compute_bento_grid_metrics(&cfg, &metrics);
        assert_eq!(grid.dock_reserved_bottom_px, 0);

        let dock_rect = RectF::new(660.0, 962.0, 600.0, 68.0);
        let obstacles = vec![DesktopObstacle {
            id: "system:floating_dock".to_string(),
            kind: SurfaceKind::SystemReserved,
            rect: dock_rect,
        }];

        let mut occ = DesktopBentoGrid::new(grid.total_cols, grid.max_rows);
        occ.occupy_external_obstacles(&grid, &obstacles);

        let last_row = grid.max_rows - 1;
        let right_start = (grid.total_cols - BENTO_WING_COLS).max(BENTO_WING_COLS);
        let mid_col = grid.total_cols / 2;
        assert!(
            occ.is_free(0, last_row, BENTO_WING_COLS, 1),
            "bottom-left wing row {} must remain free when centered Dock is active",
            last_row
        );
        assert!(
            occ.is_free(right_start, last_row, BENTO_WING_COLS, 1),
            "bottom-right wing row {} must remain free when centered Dock is active",
            last_row
        );
        assert!(
            !occ.is_free(mid_col, last_row, 1, 1),
            "center bottom cell ({}, {}) overlapped by Dock capsule must be excluded",
            mid_col,
            last_row
        );

        let mut z_left = make_auto_zone("bottom_left");
        z_left.bento_wing = "left".to_string();
        z_left.bento_col = 0;
        z_left.bento_row = (last_row - 1).max(0);
        z_left.bento_cols = 4;
        z_left.bento_rows = 2;

        let mut z_right = make_auto_zone("bottom_right");
        z_right.bento_wing = "right".to_string();
        z_right.bento_col = 0;
        z_right.bento_row = (last_row - 1).max(0);
        z_right.bento_cols = 4;
        z_right.bento_rows = 2;

        let mut z_center = make_auto_zone("center_dock_clash");
        z_center.bento_wing = "free".to_string();
        z_center.bento_col = (mid_col - 2).max(0);
        z_center.bento_row = (last_row - 1).max(0);
        z_center.bento_cols = 4;
        z_center.bento_rows = 2;

        let zones = vec![z_left, z_right, z_center];
        let (_, placed) = compute_bento_layout_with_obstacles(
            &zones,
            &[],
            None,
            &cfg,
            &metrics,
            &obstacles,
        );
        assert_eq!(placed.len(), 3);
        let bl = placed
            .iter()
            .find(|p| p.source == BentoCardSource::Zone(0))
            .expect("bottom-left card placed");
        let br = placed
            .iter()
            .find(|p| p.source == BentoCardSource::Zone(1))
            .expect("bottom-right card placed");
        let center = placed
            .iter()
            .find(|p| p.source == BentoCardSource::Zone(2))
            .expect("center card placed");

        assert_eq!(bl.spec.wing, ZoneWing::Left);
        assert_eq!(bl.spec.row + bl.spec.rows - 1, last_row);
        assert_eq!(br.spec.wing, ZoneWing::Right);
        assert_eq!(br.spec.row + br.spec.rows - 1, last_row);

        let center_rect = RectF::new(
            center.layout.logical_x as f32,
            center.layout.logical_y as f32,
            center.layout.logical_w as f32,
            center.layout.logical_h as f32,
        );
        assert!(
            !center_rect.intersects_with_gap(dock_rect, 0.0),
            "center card must avoid centered Dock capsule, got {:?}",
            center_rect
        );
    }

    #[test]
    fn auto_view_mode_keeps_icon_grid_even_for_100_percent_doc_heavy_zone() {
        assert_eq!(
            resolve_effective_view_mode(4, 2, BentoViewMode::Auto, BentoCardKind::AutoGroup, true),
            BentoViewMode::Grid
        );
        assert_eq!(
            resolve_effective_view_mode(4, 3, BentoViewMode::Auto, BentoCardKind::ManualGroup, true),
            BentoViewMode::Grid
        );
        assert_eq!(
            resolve_effective_view_mode(4, 2, BentoViewMode::List, BentoCardKind::AutoGroup, true),
            BentoViewMode::Grid
        );

        let metrics = make_metrics(1920, 1040, 1.0);
        let cfg = HostConfig::default();
        let mut z = make_auto_zone("ecommerce");
        z.name = "电商运营 & 采集".to_string();
        z.bento_view_mode = "auto".to_string();

        let mut stats = HashMap::new();
        stats.insert(
            "ecommerce".to_string(),
            ZoneContentStats {
                item_count: 12,
                non_app_count: 12,
            },
        );

        let (_, placed) = compute_bento_layout_with_obstacles(
            &[z],
            &[],
            Some(&stats),
            &cfg,
            &metrics,
            &[],
        );
        assert_eq!(placed.len(), 1);
        assert_eq!(
            placed[0].spec.view_mode,
            BentoViewMode::Grid,
            "100% doc/folder-heavy zone in Auto mode must stay Grid rather than shrinking to List"
        );
    }

    #[test]
    fn bento_cell_and_inner_columns_stay_1_to_1_across_all_icon_sizes() {
        let metrics = make_metrics(1920, 1040, 1.0);
        for icon_size in [22, 28, 34, 40, 46, 52] {
            let mut cfg = HostConfig::default();
            cfg.bento_icon_size = icon_size;
            cfg.bento_magnetic_gap_px = 10;

            let expected_cell = compute_surface_cell_logical_px(icon_size).round() as i32;
            let mut z = make_auto_zone("apps");
            z.bento_wing = "left".to_string();
            z.bento_col = 0;
            z.bento_row = 0;
            z.bento_cols = 4;
            z.bento_rows = 2;

            let (grid, placed) =
                compute_bento_layout_with_obstacles(&[z], &[], None, &cfg, &metrics, &[]);
            assert_eq!(grid.cell_w, expected_cell, "icon_size={icon_size}");
            assert_eq!(grid.cell_h, expected_cell, "icon_size={icon_size}");
            assert_eq!(placed.len(), 1);

            let lay = placed[0].layout;
            assert_eq!(
                lay.logical_w,
                4 * expected_cell + 3 * grid.gap_x,
                "4x2 card outer width must scale 1:1 with bound cell for icon_size={icon_size}"
            );
            assert_eq!(
                lay.logical_h,
                2 * expected_cell + grid.gap_y,
                "4x2 card outer height must scale 1:1 with bound cell for icon_size={icon_size}"
            );
            assert_eq!(
                lay.compact_cols, 4,
                "4x2 card inner icon columns must stay 4 for icon_size={icon_size}"
            );

            for bento_cols in [2, 3, 4, 5] {
                let outer_w = bento_cols as f32 * expected_cell as f32
                    + (bento_cols - 1) as f32 * 10.0;
                let body_w = outer_w - 20.0;
                let gm = compute_card_icon_grid_layout(
                    body_w,
                    (2 * expected_cell + 10) as f32,
                    icon_size,
                    10.0,
                    1.0,
                    1.0,
                    false,
                );
                assert_eq!(
                    gm.cols, bento_cols,
                    "bento_cols={bento_cols}, icon_size={icon_size} must stay 1:1"
                );
                assert!(
                    (gm.icon_draw - icon_size as f32).abs() < 0.01,
                    "icon must not truncate at bento_cols={bento_cols}, icon_size={icon_size}: draw={}",
                    gm.icon_draw
                );
            }
        }
    }
}
