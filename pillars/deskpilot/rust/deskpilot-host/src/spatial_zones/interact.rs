//! Win32 message loop, inverse-homography hit interaction, Bento Edit Mode resize/drag-split/merge,
//! context menus, and launch helpers.

use std::fs;
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use windows_sys::Win32::Foundation::{GlobalFree, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{ScreenToClient, ValidateRect};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyState, ReleaseCapture, SetCapture, SetFocus, TME_LEAVE,
    TRACKMOUSEEVENT, TrackMouseEvent, VK_CONTROL, VK_ESCAPE, VK_F5, VK_MENU, VK_RETURN, VK_SHIFT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreatePopupMenu, DefWindowProcW, DestroyMenu, GetCursorPos, HTCLIENT, HTTRANSPARENT,
    KillTimer, LoadCursorW, PostMessageW, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SetCursor,
    SetForegroundWindow, SetTimer, SetWindowPos, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenuEx,
    WM_CAPTURECHANGED, WM_DESTROY, WM_ERASEBKGND, WM_KILLFOCUS, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCHITTEST, WM_PAINT, WM_RBUTTONUP, WM_SETCURSOR,
    WM_SYSKEYDOWN, WM_TIMER,
};

use crate::config::{
    DesktopGridMetrics, HostConfig, PinnedSingleTileConfig, SpatialVisualPatch, ZoneConfig,
    default_config_path, hash_debug_sig, normalize_bento_header_mode, parse_host_config_json,
    remove_zone_in_config_json, save_pinned_tile_icon_size, save_spatial_visual_settings,
    save_zone_bento_header_mode, save_zone_bento_icon_size, save_zone_bento_spec_to_config,
    save_zone_free_rect_to_config, update_manual_zone_override_in_config_json,
    update_pinned_single_tiles_in_config_json, update_zone_bento_spec_in_config_json,
    upsert_manual_bento_zone_to_config, upsert_zone_in_config_json, write_config_atomic,
};
use crate::desktop::{handle_desktop_overlay_poschanging, to_wide_z};
use crate::desktop_layout::{self, RectF, SurfaceKind};
use crate::glass::{NativeGlassLib, encode_zone_skin_code, parse_hex_argb};
use crate::glass_menu::{GlassMenuItem, show_glass_context_menu};
use crate::ipc::LiveSpatialUpdate;
use crate::launcher;
use crate::topbar_capsule;

use super::bento_grid::{
    BENTO_WING_COLS, DesktopBentoGrid, clamp_resized_rect_against_obstacles, compute_bento_layout,
    compute_eight_way_resized_rect, compute_max_scroll_y, compute_zone_fold_padding,
    is_zone_doc_heavy_from_items, resolve_effective_view_mode,
    snap_screen_point_to_nearest_bento_cell,
};
use super::drag_ghost::{self, DragGhostMode};
use super::types::{
    BentoBoxSpec, BentoCardKind, BentoCardSource, BentoDragItemSource, BentoDropTarget,
    BentoGridMetrics, BentoViewMode, CTX_CARD_HEADER_HIDE, CTX_CARD_HEADER_INHERIT,
    CTX_CARD_HEADER_SHOW, CTX_CARD_ICON_26, CTX_CARD_ICON_34, CTX_CARD_ICON_40, CTX_CARD_ICON_46,
    CTX_CARD_ICON_AUTO, CTX_CORNER_ROUNDED, CTX_CORNER_SHARP, CTX_CORNER_SOFT, CTX_FOLD_ANGLE_0,
    CTX_FOLD_ANGLE_8, CTX_FOLD_ANGLE_10, CTX_FOLD_ANGLE_14, CTX_FOLD_ANGLE_18, CTX_GLOBAL_ICON_26, CTX_GLOBAL_ICON_34, CTX_GLOBAL_ICON_40,
    CTX_GLOBAL_ICON_46, CTX_GLOBAL_SHOW_HEADERS, CTX_ITEM_DELETE, CTX_ITEM_NATIVE_MENU,
    CTX_ITEM_OPEN, CTX_ITEM_PROPERTIES, CTX_ITEM_REFRESH, CTX_ITEM_REVEAL, CTX_ITEM_TEAR_OFF,
    CTX_MORPH_1X4, CTX_MORPH_2X2, CTX_MORPH_4X1, CTX_MORPH_4X2_LIST, CTX_MORPH_4X3_GRID,
    CTX_MORPH_AUTO_RESET, CTX_MOVE_TO_PAGE_BASE, CTX_OPEN_VISUAL_TUNER, CTX_TILE_UNPIN,
    CTX_TOGGLE_BENTO_EDIT,
    CTX_ZONE_REFRESH, CTX_ZONE_SETTINGS, DropTargetHalo, IDC_ARROW, IDC_HAND, IDC_SIZEALL,
    IDC_SIZENESW, IDC_SIZENS, IDC_SIZENWSE, IDC_SIZEWE, MA_NOACTIVATE, MK_CONTROL_MASK,
    MK_SHIFT_MASK, ResizeEdge, SC_MINIMIZE, SPATIAL_ZONE_DRAG_SETTLE_MS,
    SPATIAL_ZONE_SCROLL_HIDE_MS, SpatialHitTarget, SpatialZoneItem,
    TIMER_SPATIAL_ZONE_DRAG_SETTLE_ID, TIMER_SPATIAL_ZONE_FOLD_ANIM_ID,
    TIMER_SPATIAL_ZONE_SCROLL_HIDE_ID, VK_DELETE_KEY, WM_HOST_SYNC_OVERLAYS,
    WM_HOST_TOGGLE_BENTO_EDIT, WM_KEYDOWN_MSG, WM_MOUSEACTIVATE, WM_MOUSELEAVE, WM_SYSCOMMAND,
    WM_WINDOWPOSCHANGING, ZoneWing,
};
use super::{
    SpatialZoneManager, clear_all_other_selections, find_drop_target_at_screen_point,
    find_first_free_bento_cell, find_live_drop_hover_at_screen_point, is_edit_mode, set_edit_mode,
    toggle_edit_mode, with_spatial_zone, with_spatial_zone_ref,
};

const CTX_ITEM_COPY: u32 = 3153;
const CTX_ITEM_CUT: u32 = 3154;
const CTX_ITEM_PASTE_DESKTOP: u32 = 3155;
const CTX_ITEM_DELETE_PERMANENT: u32 = 3156;
const CF_HDROP_FMT: u32 = 15;
const DROPEFFECT_COPY: u32 = 1;
const DROPEFFECT_MOVE: u32 = 2;

static SPATIAL_ZONE_SAVE_LOCK: Mutex<()> = Mutex::new(());
static GLOBAL_VISUAL_SAVE_SEQ: AtomicU64 = AtomicU64::new(0);
static CARD_ICON_SAVE_SEQ: AtomicU64 = AtomicU64::new(0);

const TIMER_WHEEL_ICON_COALESCE_ID: usize = 0x5213;
const WHEEL_ICON_COALESCE_MS: u32 = 16;

thread_local! {
    static LAST_WHEEL_ICON_APPLY_AT: std::cell::Cell<Option<std::time::Instant>> =
        const { std::cell::Cell::new(None) };
    static PENDING_WHEEL_ICON_SIZE: std::cell::Cell<Option<i32>> =
        const { std::cell::Cell::new(None) };
}

#[inline]
pub(crate) fn step_bento_icon_size_from_wheel(
    current_effective: i32,
    delta: i16,
    edit_mode: bool,
    ctrl_down: bool,
) -> Option<i32> {
    if !edit_mode || !ctrl_down || delta == 0 {
        return None;
    }
    let detents = if delta >= 120 || delta <= -120 {
        (delta / 120) as i32
    } else if delta > 0 {
        1
    } else {
        -1
    };
    let step_px = detents * 2;
    let base = if current_effective <= 0 {
        34
    } else {
        current_effective.clamp(22, 52)
    };
    Some((base + step_px).clamp(22, 52))
}

fn normalize_bento_item_path(path: &str) -> String {
    path.trim().replace('/', "\\").to_ascii_lowercase()
}

fn clean_windows_path(path: &str) -> String {
    path.trim().replace('/', "\\")
}

fn generate_tile_id(path: &str) -> String {
    let norm = normalize_bento_item_path(path);
    format!("tile_{:012x}", hash_debug_sig(&norm) & 0xFFFF_FFFF_FFFF)
}

fn generate_manual_group_id(
    cfg: &HostConfig,
    path_a: &str,
    path_b: &str,
    wing: ZoneWing,
    col: i32,
    row: i32,
) -> String {
    let na = normalize_bento_item_path(path_a);
    let nb = normalize_bento_item_path(path_b);
    let (first, second) = if na <= nb { (na, nb) } else { (nb, na) };
    let base_hash = hash_debug_sig(&(first, second, wing.as_config_str(), col, row))
        & 0xFFFF_FFFF_FFFF;
    let base_id = format!("bento_group_{base_hash:012x}");
    if !cfg
        .zones
        .iter()
        .any(|z| z.id.eq_ignore_ascii_case(&base_id))
    {
        return base_id;
    }
    for n in 1u32..1000 {
        let candidate = format!("{base_id}_{n}");
        if !cfg
            .zones
            .iter()
            .any(|z| z.id.eq_ignore_ascii_case(&candidate))
        {
            return candidate;
        }
    }
    base_id
}

fn should_dissolve_manual_group(cfg_after: &HostConfig, source: &BentoDragItemSource) -> bool {
    if source.source_card_kind != BentoCardKind::ManualGroup {
        return false;
    }
    let Some(src_zone) = cfg_after
        .zones
        .iter()
        .find(|z| z.id.eq_ignore_ascii_case(&source.source_id))
    else {
        return false;
    };
    if !src_zone.bento_group_kind.eq_ignore_ascii_case("manual_group") {
        return false;
    }
    if source.source_remaining_items > 0 {
        return false;
    }
    !cfg_after
        .manual_zone_overrides
        .values()
        .any(|zid| zid.eq_ignore_ascii_case(&source.source_id))
}

/// Pure, lossless JSON state-transition engine for Bento item drag-drop actions:
/// - **Case A**: Tear-off multi-box item to `1×1` `SingleTile` on `EmptyCell` (auto-dissolves empty `ManualGroup`).
/// - **Case B**: Merge `SingleTile` or multi-box item onto another `SingleTile` into a new `2×2` `ManualGroup`.
/// - **Case C**: Absorb `SingleTile` or multi-box item into an existing `MultiBox` (auto-dissolves empty `ManualGroup`).
/// - **Case D**: Move `SingleTile` to another `EmptyCell`.
pub fn apply_bento_item_drop_to_config_json(
    json: &str,
    source: &BentoDragItemSource,
    target: &BentoDropTarget,
) -> Option<String> {
    let clean_src_path = clean_windows_path(&source.item_path);
    let norm_src = normalize_bento_item_path(&clean_src_path);
    if norm_src.is_empty() {
        return None;
    }

    let cfg = parse_host_config_json(json);
    let mut cur = json.to_string();

    match target {
        BentoDropTarget::EmptyCell { wing, col, row } => {
            let clamped_col = if *wing == ZoneWing::Free {
                (*col).clamp(0, 47)
            } else {
                (*col).clamp(0, BENTO_WING_COLS - 1)
            };
            let clamped_row = (*row).clamp(0, 23);
            let wing_str = wing.as_config_str().to_string();

            if source.source_card_kind == BentoCardKind::SingleTile {
                // Case D: Move SingleTile to EmptyCell
                let mut tiles = cfg.pinned_single_tiles;
                let mut updated = false;
                for t in &mut tiles {
                    if t.id.eq_ignore_ascii_case(&source.source_id)
                        || normalize_bento_item_path(&t.path) == norm_src
                    {
                        t.wing = wing_str.clone();
                        t.col = clamped_col;
                        t.row = clamped_row;
                        updated = true;
                        break;
                    }
                }
                if !updated {
                    tiles.push(PinnedSingleTileConfig {
                        id: if source.source_id.trim().is_empty() {
                            generate_tile_id(&clean_src_path)
                        } else {
                            source.source_id.clone()
                        },
                        path: clean_src_path,
                        wing: wing_str,
                        col: clamped_col,
                        row: clamped_row,
                        ..Default::default()
                    });
                }
                cur = update_pinned_single_tiles_in_config_json(&cur, &tiles)?;
                return Some(cur);
            }

            // Case A: Tear-off item from AutoGroup or ManualGroup to 1×1 SingleTile
            let mut tiles = cfg.pinned_single_tiles;
            tiles.retain(|t| normalize_bento_item_path(&t.path) != norm_src);
            tiles.push(PinnedSingleTileConfig {
                id: generate_tile_id(&clean_src_path),
                path: clean_src_path.clone(),
                wing: wing_str,
                col: clamped_col,
                row: clamped_row,
                ..Default::default()
            });
            cur = update_pinned_single_tiles_in_config_json(&cur, &tiles)?;
            cur = update_manual_zone_override_in_config_json(&cur, &clean_src_path, None)?;

            let cfg_after = parse_host_config_json(&cur);
            if should_dissolve_manual_group(&cfg_after, source) {
                cur = remove_zone_in_config_json(&cur, &source.source_id)?;
            }
            Some(cur)
        }
        BentoDropTarget::SingleTile {
            tile_id,
            path: target_path,
            wing,
            col,
            row,
        } => {
            // Case B: Merge two icons into a new 2×2 ManualGroup box
            let clean_tgt_path = clean_windows_path(target_path);
            let norm_tgt = normalize_bento_item_path(&clean_tgt_path);
            if norm_tgt.is_empty()
                || norm_src == norm_tgt
                || (source.source_card_kind == BentoCardKind::SingleTile
                    && source.source_id.eq_ignore_ascii_case(tile_id))
            {
                return Some(cur);
            }

            let snap_col = if *wing == ZoneWing::Free {
                (*col).clamp(0, 46)
            } else {
                (*col).clamp(0, BENTO_WING_COLS - 2)
            };
            let snap_row = (*row).clamp(0, 23);
            let new_zone_id =
                generate_manual_group_id(&cfg, &clean_src_path, &clean_tgt_path, *wing, snap_col, snap_row);
            let new_zone = ZoneConfig {
                id: new_zone_id.clone(),
                name: "自由组合".to_string(),
                accent_hex: "#38BDF8".to_string(),
                start_col: snap_col,
                start_row: snap_row,
                cols: 2,
                rows: 2,
                auto_size: false,
                custom_position: true,
                keywords: Vec::new(),
                extensions: Vec::new(),
                bento_wing: wing.as_config_str().to_string(),
                bento_col: snap_col,
                bento_row: snap_row,
                bento_cols: 2,
                bento_rows: 2,
                bento_view_mode: "grid".to_string(),
                bento_group_kind: "manual_group".to_string(),
                bento_icon_size: 0,
                bento_header_mode: "inherit".to_string(),
                ..Default::default()
            };
            cur = upsert_zone_in_config_json(&cur, &new_zone)?;

            let mut tiles = cfg.pinned_single_tiles;
            tiles.retain(|t| {
                let nt = normalize_bento_item_path(&t.path);
                let is_src_tile = source.source_card_kind == BentoCardKind::SingleTile
                    && t.id.eq_ignore_ascii_case(&source.source_id);
                let is_tgt_tile = t.id.eq_ignore_ascii_case(tile_id);
                !is_src_tile && !is_tgt_tile && nt != norm_src && nt != norm_tgt
            });
            cur = update_pinned_single_tiles_in_config_json(&cur, &tiles)?;
            cur = update_manual_zone_override_in_config_json(
                &cur,
                &clean_src_path,
                Some(&new_zone_id),
            )?;
            cur = update_manual_zone_override_in_config_json(
                &cur,
                &clean_tgt_path,
                Some(&new_zone_id),
            )?;

            let cfg_after = parse_host_config_json(&cur);
            if should_dissolve_manual_group(&cfg_after, source) {
                cur = remove_zone_in_config_json(&cur, &source.source_id)?;
            }
            Some(cur)
        }
        BentoDropTarget::MultiBox { zone_id } => {
            // Case C: Absorb SingleTile or multi-box item into an existing multi-icon box
            let target_zone_id = zone_id.trim();
            if target_zone_id.is_empty() {
                return Some(cur);
            }
            if source.source_card_kind != BentoCardKind::SingleTile
                && source.source_id.eq_ignore_ascii_case(target_zone_id)
            {
                return Some(cur);
            }

            let mut tiles = cfg.pinned_single_tiles;
            let before_len = tiles.len();
            tiles.retain(|t| {
                let is_src_tile = source.source_card_kind == BentoCardKind::SingleTile
                    && t.id.eq_ignore_ascii_case(&source.source_id);
                !is_src_tile && normalize_bento_item_path(&t.path) != norm_src
            });
            if tiles.len() != before_len {
                cur = update_pinned_single_tiles_in_config_json(&cur, &tiles)?;
            }
            cur = update_manual_zone_override_in_config_json(
                &cur,
                &clean_src_path,
                Some(target_zone_id),
            )?;

            let cfg_after = parse_host_config_json(&cur);
            if should_dissolve_manual_group(&cfg_after, source) {
                cur = remove_zone_in_config_json(&cur, &source.source_id)?;
            }
            Some(cur)
        }
    }
}

/// Pure, lossless JSON transition removing a `SingleTile` ("移回自动分类") so auto-classification
/// manages the desktop item again.
pub fn apply_unpin_single_tile_to_config_json(
    json: &str,
    tile_id: &str,
    item_path: &str,
) -> Option<String> {
    let cfg = parse_host_config_json(json);
    let norm_path = normalize_bento_item_path(item_path);
    let mut tiles = cfg.pinned_single_tiles;
    tiles.retain(|t| {
        let id_match = !tile_id.trim().is_empty() && t.id.eq_ignore_ascii_case(tile_id);
        let path_match = !norm_path.is_empty() && normalize_bento_item_path(&t.path) == norm_path;
        !id_match && !path_match
    });
    let mut cur = update_pinned_single_tiles_in_config_json(json, &tiles)?;
    if !norm_path.is_empty() {
        cur = update_manual_zone_override_in_config_json(&cur, item_path, None)?;
    }
    Some(cur)
}

/// Atomically persists a Bento item drop transition to `config.json`.
pub fn persist_bento_item_drop(
    path: Option<&Path>,
    source: &BentoDragItemSource,
    target: &BentoDropTarget,
) -> bool {
    let owned_default = default_config_path();
    let Some(target_path) = path.or(owned_default.as_deref()) else {
        return false;
    };
    let Ok(raw) = fs::read_to_string(target_path) else {
        return false;
    };
    let Some(updated) = apply_bento_item_drop_to_config_json(&raw, source, target) else {
        return false;
    };
    if updated == raw {
        return true;
    }
    write_config_atomic(target_path, &updated).is_ok()
}

#[allow(clippy::too_many_arguments)]
fn bento_rects_overlap_global(
    grid: &BentoGridMetrics,
    wing_a: ZoneWing,
    col_a: i32,
    row_a: i32,
    cols_a: i32,
    rows_a: i32,
    wing_b: ZoneWing,
    col_b: i32,
    row_b: i32,
    cols_b: i32,
    rows_b: i32,
) -> bool {
    let ga = grid.wing_col_to_global_col(wing_a, col_a);
    let gb = grid.wing_col_to_global_col(wing_b, col_b);
    ga < gb + cols_b
        && ga + cols_a > gb
        && row_a < row_b + rows_b
        && row_a + rows_a > row_b
}

fn desktop_metrics_from_bento_grid(grid: &BentoGridMetrics) -> DesktopGridMetrics {
    let dpi_x = if grid.dpi_x > 0.1 { grid.dpi_x } else { 1.0 };
    let dpi_y = if grid.dpi_y > 0.1 { grid.dpi_y } else { 1.0 };
    DesktopGridMetrics {
        screen_w: grid.work_w,
        screen_h: grid.work_h,
        work_left: grid.work_left,
        work_top: grid.work_top,
        work_w: grid.work_w,
        work_h: grid.work_h,
        dpi_scale_x: dpi_x,
        dpi_scale_y: dpi_y,
        cell_w: (84.0 * dpi_x).round() as i32,
        cell_h: (100.0 * dpi_y).round() as i32,
        grid_origin_x: (16.0 * dpi_x).round() as i32,
        grid_origin_y: (16.0 * dpi_y).round() as i32,
        icon_bounds_offset_x: (-14.0 * dpi_x).round() as i32,
        icon_bounds_offset_y: (3.0 * dpi_y).round() as i32,
        icon_bounds_w: (80.0 * dpi_x).round() as i32,
        icon_bounds_h: (90.0 * dpi_y).round() as i32,
        listview_screen_origin_x: grid.work_left,
        listview_screen_origin_y: grid.work_top,
        top_external_bar_bottom: 0,
    }
}

/// Pure, lossless JSON transition for moving/resizing a Bento zone box with automatic
/// swap/push collision resolution so Pass-2 placement never bounces a dragged zone back.
#[allow(clippy::too_many_arguments)]
pub fn apply_bento_box_move_to_config_json(
    json: &str,
    cfg: &HostConfig,
    moved_zone_id: &str,
    target_wing: ZoneWing,
    target_col: i32,
    target_row: i32,
    cols: i32,
    rows: i32,
    view_mode: BentoViewMode,
    metrics: &BentoGridMetrics,
) -> Result<String, String> {
    let max_rows = metrics.max_rows.clamp(4, 16);
    let total_cols = metrics.total_cols.max(BENTO_WING_COLS * 2);
    let max_cols = total_cols.min(24);
    let right_start = (total_cols - BENTO_WING_COLS).max(BENTO_WING_COLS);
    let clamped_cols = cols.clamp(1, max_cols);
    let clamped_rows = rows.clamp(1, max_rows);
    let raw_wing = match target_wing {
        ZoneWing::Free => ZoneWing::Free,
        ZoneWing::Right => ZoneWing::Right,
        ZoneWing::Left | ZoneWing::Center => ZoneWing::Left,
    };
    let (dst_wing, clamped_col) = if clamped_cols > BENTO_WING_COLS {
        let gc = metrics
            .wing_col_to_global_col(raw_wing, target_col)
            .clamp(0, (total_cols - clamped_cols).max(0));
        (ZoneWing::Free, gc)
    } else {
        let max_col_for_wing = if raw_wing == ZoneWing::Free {
            (total_cols - clamped_cols).max(0)
        } else {
            (BENTO_WING_COLS - clamped_cols).max(0)
        };
        (raw_wing, target_col.clamp(0, max_col_for_wing))
    };
    let clamped_row = target_row.clamp(0, (max_rows - clamped_rows).max(0));
    let dst_gc = metrics.wing_col_to_global_col(dst_wing, clamped_col);

    let dm = desktop_metrics_from_bento_grid(metrics);
    let (_, placed) = compute_bento_layout(&cfg.zones, &cfg.pinned_single_tiles, None, cfg, &dm);

    let mut occ = DesktopBentoGrid::new(total_cols, max_rows);
    let ext_obs: Vec<_> = desktop_layout::snapshot_obstacles(None)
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
    occ.occupy_external_obstacles(metrics, &ext_obs);

    let mut old_pos: Option<(ZoneWing, i32, i32)> = None;
    let mut colliding: Vec<(usize, BentoBoxSpec)> = Vec::new();
    let mut non_colliding_zones: Vec<BentoBoxSpec> = Vec::new();

    for item in &placed {
        match item.source {
            BentoCardSource::SingleTile(_) => {
                let gc = metrics.wing_col_to_global_col(item.spec.wing, item.spec.col);
                occ.occupy(gc, item.spec.row, item.spec.cols, item.spec.rows);
            }
            BentoCardSource::Zone(zidx) => {
                let z = &cfg.zones[zidx];
                if z.id.eq_ignore_ascii_case(moved_zone_id) {
                    old_pos = Some((item.spec.wing, item.spec.col, item.spec.row));
                } else if bento_rects_overlap_global(
                    metrics,
                    item.spec.wing,
                    item.spec.col,
                    item.spec.row,
                    item.spec.cols,
                    item.spec.rows,
                    dst_wing,
                    clamped_col,
                    clamped_row,
                    clamped_cols,
                    clamped_rows,
                ) {
                    colliding.push((zidx, item.spec));
                } else {
                    non_colliding_zones.push(item.spec);
                }
            }
        }
    }

    occ.occupy(dst_gc, clamped_row, clamped_cols, clamped_rows);
    for spec in non_colliding_zones {
        let gc = metrics.wing_col_to_global_col(spec.wing, spec.col);
        occ.occupy(gc, spec.row, spec.cols, spec.rows);
    }

    let mut cur = update_zone_bento_spec_in_config_json(
        json,
        moved_zone_id,
        dst_wing.as_config_str(),
        clamped_col,
        clamped_row,
        clamped_cols,
        clamped_rows,
        view_mode.as_config_str(),
    )
    .ok_or_else(|| format!("failed to update moved zone '{moved_zone_id}'"))?;

    let fallback_row = (clamped_row + clamped_rows).min((max_rows - 1).max(0));
    for (zidx, spec) in colliding {
        let cz = &cfg.zones[zidx];
        let cz_cols = spec.cols.clamp(1, max_cols);
        let cz_rows = spec.rows.clamp(1, max_rows);
        let encode_wing_col = |gc: i32, keep_free: bool| -> (ZoneWing, i32) {
            if !keep_free && cz_cols <= BENTO_WING_COLS {
                if gc == 0 {
                    return (ZoneWing::Left, 0);
                }
                if gc == (total_cols - cz_cols).max(0) {
                    return (ZoneWing::Right, (gc - right_start).clamp(0, (BENTO_WING_COLS - cz_cols).max(0)));
                }
            }
            (ZoneWing::Free, gc)
        };

        let mut relocated: Option<(ZoneWing, i32, i32)> = None;
        let cur_gc = metrics
            .wing_col_to_global_col(spec.wing, spec.col)
            .clamp(0, (total_cols - cz_cols).max(0));
        let keep_in_wing = spec.wing != ZoneWing::Free && cz_cols <= BENTO_WING_COLS;
        let (wing_c_lo, wing_c_hi_excl) = if keep_in_wing {
            if spec.wing == ZoneWing::Right {
                (right_start, total_cols)
            } else {
                (0, BENTO_WING_COLS)
            }
        } else {
            (0, total_cols)
        };
        // 1. Prefer gentle 1~2 cell local nudge; wing-anchored siblings ONLY nudge vertically
        // within their own wing so dragging a wing card never shoves siblings into the center lane.
        let mut gentle_best: Option<(i32, i32, i32)> = None;
        for step in 1..=2 {
            let vertical_probes = [
                (cur_gc, spec.row + step),
                (cur_gc, spec.row - step),
                (cur_gc, (clamped_row + clamped_rows).min((max_rows - cz_rows).max(0))),
                (cur_gc, (clamped_row - cz_rows).max(0)),
            ];
            let horiz_probes = [
                (cur_gc + step, spec.row),
                (cur_gc - step, spec.row),
            ];
            let probe_iter = vertical_probes.into_iter().chain(
                if keep_in_wing {
                    None
                } else {
                    Some(horiz_probes.into_iter())
                }
                .into_iter()
                .flatten(),
            );
            for (pc, pr) in probe_iter {
                if pc < wing_c_lo
                    || pr < 0
                    || pc + cz_cols > wing_c_hi_excl
                    || pr + cz_rows > max_rows
                    || !occ.is_free(pc, pr, cz_cols, cz_rows)
                {
                    continue;
                }
                let dc = pc - cur_gc;
                let dr = pr - spec.row;
                let d = dc * dc + dr * dr;
                if gentle_best.is_none_or(|(bd, _, _)| d < bd) {
                    gentle_best = Some((d, pc, pr));
                }
            }
        }
        if let Some((_, fc, fr)) = gentle_best {
            occ.occupy(fc, fr, cz_cols, cz_rows);
            let (nw, nc) = encode_wing_col(fc, spec.wing == ZoneWing::Free);
            relocated = Some((nw, nc, fr));
        }

        // 2. Otherwise try direct swap into moved card's previous slot
        if relocated.is_none() {
            if let Some((old_wing, old_col, old_row)) = old_pos {
                let old_gc = metrics
                    .wing_col_to_global_col(old_wing, old_col)
                    .clamp(0, (total_cols - cz_cols).max(0));
                let swap_row = old_row.clamp(0, (max_rows - cz_rows).max(0));
                if occ.is_free(old_gc, swap_row, cz_cols, cz_rows) {
                    occ.occupy(old_gc, swap_row, cz_cols, cz_rows);
                    let (nw, nc) = encode_wing_col(old_gc, old_wing == ZoneWing::Free);
                    relocated = Some((nw, nc, swap_row));
                }
            }
        }

        // 3. Strictly same-side local fallback (NEVER fling a colliding sibling to the opposite wing).
        if relocated.is_none() {
            let pref_row = fallback_row.clamp(0, (max_rows - cz_rows).max(0));
            let found = match spec.wing {
                ZoneWing::Left | ZoneWing::Center if cz_cols <= BENTO_WING_COLS => occ
                    .find_nearest_free_in_range(cur_gc, pref_row, cz_cols, cz_rows, 0, BENTO_WING_COLS)
                    .or_else(|| {
                        let local_hi = right_start.min(BENTO_WING_COLS + cz_cols + 2).max(BENTO_WING_COLS);
                        occ.find_nearest_free_in_range(cur_gc, pref_row, cz_cols, cz_rows, 0, local_hi)
                    }),
                ZoneWing::Right if cz_cols <= BENTO_WING_COLS => occ
                    .find_nearest_free_in_range(cur_gc, pref_row, cz_cols, cz_rows, right_start, total_cols)
                    .or_else(|| {
                        let local_lo = BENTO_WING_COLS.max(right_start - cz_cols - 2).min(right_start);
                        occ.find_nearest_free_in_range(cur_gc, pref_row, cz_cols, cz_rows, local_lo, total_cols)
                    }),
                _ => {
                    let local_lo = (cur_gc - 3).max(0);
                    let local_hi = (cur_gc + cz_cols + 3).min(total_cols);
                    occ.find_nearest_free_in_range(cur_gc, pref_row, cz_cols, cz_rows, local_lo, local_hi)
                }
            };
            if let Some((fc, fr)) = found {
                occ.occupy(fc, fr, cz_cols, cz_rows);
                let (nw, nc) = encode_wing_col(fc, spec.wing == ZoneWing::Free);
                relocated = Some((nw, nc, fr));
            }
        }

        if let Some((new_wing, new_col, new_row)) = relocated {
            let orig_cz_mode = cz.bento_view_mode.trim();
            let cz_mode = if orig_cz_mode.is_empty()
                || orig_cz_mode.eq_ignore_ascii_case("auto")
            {
                "auto"
            } else {
                orig_cz_mode
            };
            cur = update_zone_bento_spec_in_config_json(
                &cur,
                &cz.id,
                new_wing.as_config_str(),
                new_col,
                new_row,
                cz_cols,
                cz_rows,
                cz_mode,
            )
            .ok_or_else(|| format!("failed to relocate colliding zone '{}'", cz.id))?;
        }
    }

    Ok(cur)
}

/// Atomically persists a Bento box move/resize (including colliding box swap/push) to `config.json`.
#[allow(dead_code, clippy::too_many_arguments)]
pub fn persist_bento_box_move(
    path: Option<&Path>,
    moved_zone_id: &str,
    target_wing: ZoneWing,
    target_col: i32,
    target_row: i32,
    cols: i32,
    rows: i32,
    view_mode: BentoViewMode,
    metrics: &BentoGridMetrics,
) -> bool {
    let owned_default = default_config_path();
    let Some(target_path) = path.or(owned_default.as_deref()) else {
        return false;
    };
    let Ok(raw) = fs::read_to_string(target_path) else {
        return false;
    };
    let cfg = parse_host_config_json(&raw);
    let Ok(updated) = apply_bento_box_move_to_config_json(
        &raw,
        &cfg,
        moved_zone_id,
        target_wing,
        target_col,
        target_row,
        cols,
        rows,
        view_mode,
        metrics,
    ) else {
        return false;
    };
    if updated == raw {
        return true;
    }
    write_config_atomic(target_path, &updated).is_ok()
}

pub(crate) fn persist_unpin_single_tile(
    path: Option<&Path>,
    tile_id: &str,
    item_path: &str,
) -> bool {
    let owned_default = default_config_path();
    let Some(target_path) = path.or(owned_default.as_deref()) else {
        return false;
    };
    let Ok(raw) = fs::read_to_string(target_path) else {
        return false;
    };
    let Some(updated) = apply_unpin_single_tile_to_config_json(&raw, tile_id, item_path) else {
        return false;
    };
    if updated == raw {
        return true;
    }
    write_config_atomic(target_path, &updated).is_ok()
}

pub(crate) fn launch_spatial_item(item: &SpatialZoneItem) {
    if let Some(sys_id) = item.sys_id.as_deref() {
        let wx = topbar_capsule::find_winrust_explorer_exe()
            .map(|p| p.to_string_lossy().into_owned());
        let (kind, payload) = topbar_capsule::resolve_capsule_command(sys_id, wx.as_deref());
        match kind {
            "winrust" => {
                if let Some((exe, arg)) = payload.split_once('|') {
                    launcher::launch_detached(exe, Some(arg), None);
                    return;
                }
            }
            "control" => {
                launcher::launch_detached("control.exe", None, None);
                return;
            }
            _ => {
                launcher::launch_detached("explorer.exe", Some(&payload), None);
                return;
            }
        }
    }
    if item.is_dir {
        if let Some(wx) = topbar_capsule::find_winrust_explorer_exe() {
            launcher::launch_detached(
                &wx.to_string_lossy(),
                Some(&format!("\"{}\"", item.full_path)),
                None,
            );
        } else {
            launcher::launch_detached(
                "explorer.exe",
                Some(&format!("\"{}\"", item.full_path)),
                None,
            );
        }
        return;
    }
    launcher::launch_detached(&item.full_path, None, None);
}

pub(crate) fn reveal_spatial_item(item: &SpatialZoneItem) {
    if item.sys_id.is_some() {
        launch_spatial_item(item);
        return;
    }
    launcher::launch_detached(
        "explorer.exe",
        Some(&format!("/select,\"{}\"", item.full_path)),
        None,
    );
}

#[inline]
fn is_real_filesystem_item(item: &SpatialZoneItem) -> bool {
    let trimmed = item.full_path.trim().trim_matches('"');
    item.sys_id.is_none()
        && !trimmed.is_empty()
        && !trimmed.to_ascii_lowercase().starts_with("shell:")
}

fn spawn_delete_item_impl(
    owner_hwnd: HWND,
    item: SpatialZoneItem,
    is_single_tile: bool,
    tile_id: String,
    host_hwnd: usize,
    permanent: bool,
) {
    if !is_real_filesystem_item(&item) {
        return;
    }
    let clean = item.full_path.trim().trim_matches('"').to_string();
    let owner_raw = owner_hwnd as usize;
    thread::spawn(move || {
        use windows_sys::Win32::UI::Shell::{
            FO_DELETE, FOF_ALLOWUNDO, SHFILEOPSTRUCTW, SHFileOperationW,
        };

        let _com = crate::icons::ComGuard::init_sta();
        let mut wide: Vec<u16> = clean.encode_utf16().collect();
        wide.push(0);
        wide.push(0); // double null-terminated as required by SHFILEOPSTRUCTW

        let mut op: SHFILEOPSTRUCTW = unsafe { core::mem::zeroed() };
        op.hwnd = owner_raw as HWND;
        op.wFunc = FO_DELETE;
        op.pFrom = wide.as_ptr();
        // Keep Windows native confirmation dialog; omit FOF_ALLOWUNDO for Shift+Delete permanent delete
        op.fFlags = if permanent { 0 } else { FOF_ALLOWUNDO as u16 };
        let rc = unsafe { SHFileOperationW(&mut op) };
        if rc == 0 && op.fAnyOperationsAborted == 0 {
            if is_single_tile && !Path::new(&clean).exists() {
                let _guard = SPATIAL_ZONE_SAVE_LOCK.lock();
                let _ = persist_unpin_single_tile(None, &tile_id, &clean);
            }
            SpatialZoneManager::invalidate_scan();
            crate::organizer::OrganizerManager::invalidate_scan();
            crate::ipc::notify_console_host_refresh("zones");
            if host_hwnd != 0 {
                unsafe {
                    PostMessageW(host_hwnd as HWND, WM_HOST_SYNC_OVERLAYS, 0, 0);
                }
            }
        }
    });
}

fn spawn_delete_item_to_recycle_bin(
    owner_hwnd: HWND,
    item: SpatialZoneItem,
    is_single_tile: bool,
    tile_id: String,
    host_hwnd: usize,
) {
    spawn_delete_item_impl(owner_hwnd, item, is_single_tile, tile_id, host_hwnd, false);
}

fn spawn_delete_item_permanently(
    owner_hwnd: HWND,
    item: SpatialZoneItem,
    is_single_tile: bool,
    tile_id: String,
    host_hwnd: usize,
) {
    spawn_delete_item_impl(owner_hwnd, item, is_single_tile, tile_id, host_hwnd, true);
}

fn build_cf_hdrop_single_path(path: &str) -> Vec<u8> {
    let trimmed = path.trim();
    let mut out = Vec::with_capacity(20 + (trimmed.len() + 2) * 2);
    // Standard 20-byte Win32 DROPFILES header (pFiles=20, pt=(0,0), fNC=0, fWide=1)
    out.extend_from_slice(&20u32.to_le_bytes());
    out.extend_from_slice(&0i32.to_le_bytes());
    out.extend_from_slice(&0i32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes());
    for u in trimmed.encode_utf16() {
        out.extend_from_slice(&u.to_le_bytes());
    }
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

unsafe fn set_clipboard_hglobal(fmt: u32, bytes: &[u8]) -> bool {
    use windows_sys::Win32::System::DataExchange::SetClipboardData;
    use windows_sys::Win32::System::Memory::{
        GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock,
    };

    let hmem = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes.len()) };
    if hmem.is_null() {
        return false;
    }
    let ptr = unsafe { GlobalLock(hmem) as *mut u8 };
    if ptr.is_null() {
        unsafe {
            GlobalFree(hmem);
        }
        return false;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
        GlobalUnlock(hmem);
        if SetClipboardData(fmt, hmem).is_null() {
            GlobalFree(hmem);
            return false;
        }
    }
    true
}

fn copy_or_cut_spatial_item_to_clipboard(item: &SpatialZoneItem, is_cut: bool) -> bool {
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, RegisterClipboardFormatW,
    };

    if !is_real_filesystem_item(item) {
        return false;
    }
    let clean = item.full_path.trim().trim_matches('"');
    if clean.is_empty() {
        return false;
    }
    let hdrop_bytes = build_cf_hdrop_single_path(clean);
    let drop_effect_fmt_name = to_wide_z("Preferred DropEffect");
    let drop_effect = if is_cut {
        DROPEFFECT_MOVE
    } else {
        DROPEFFECT_COPY
    };
    let drop_effect_bytes = drop_effect.to_le_bytes();

    unsafe {
        if OpenClipboard(null_mut()) == 0 {
            return false;
        }
        EmptyClipboard();
        let ok = set_clipboard_hglobal(CF_HDROP_FMT, &hdrop_bytes);
        if ok {
            let fmt_drop_effect = RegisterClipboardFormatW(drop_effect_fmt_name.as_ptr());
            if fmt_drop_effect != 0 {
                let _ = set_clipboard_hglobal(fmt_drop_effect, &drop_effect_bytes);
            }
        }
        CloseClipboard();
        ok
    }
}

fn spawn_paste_clipboard_files_to_desktop(owner_hwnd: HWND, host_hwnd: usize) {
    let owner_raw = owner_hwnd as usize;
    thread::spawn(move || {
        use windows_sys::Win32::System::DataExchange::{
            CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard,
            RegisterClipboardFormatW,
        };
        use windows_sys::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
        use windows_sys::Win32::UI::Shell::{
            DragQueryFileW, FO_COPY, FO_MOVE, FOF_ALLOWUNDO, FOF_RENAMEONCOLLISION, HDROP,
            SHFILEOPSTRUCTW, SHFileOperationW,
        };

        let mut paths: Vec<String> = Vec::new();
        let mut is_move = false;

        unsafe {
            if OpenClipboard(null_mut()) == 0 {
                return;
            }
            let h = GetClipboardData(CF_HDROP_FMT);
            if !h.is_null() {
                let hdrop = h as HDROP;
                let count = DragQueryFileW(hdrop, u32::MAX, null_mut(), 0).min(256);
                for i in 0..count {
                    let len = DragQueryFileW(hdrop, i, null_mut(), 0);
                    if len > 0 && len < 4096 {
                        let mut buf = vec![0u16; len as usize + 1];
                        let got = DragQueryFileW(hdrop, i, buf.as_mut_ptr(), buf.len() as u32);
                        if got > 0 {
                            let p = String::from_utf16_lossy(&buf[..got as usize]);
                            if !p.trim().is_empty() {
                                paths.push(p);
                            }
                        }
                    }
                }
            }
            let fmt_name = to_wide_z("Preferred DropEffect");
            let fmt_drop_effect = RegisterClipboardFormatW(fmt_name.as_ptr());
            if fmt_drop_effect != 0 {
                let h_eff = GetClipboardData(fmt_drop_effect);
                if !h_eff.is_null() && GlobalSize(h_eff) >= 4 {
                    let ptr = GlobalLock(h_eff) as *const u8;
                    if !ptr.is_null() {
                        let bytes = core::slice::from_raw_parts(ptr, 4);
                        let effect = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
                        is_move = (effect & DROPEFFECT_MOVE) != 0;
                        GlobalUnlock(h_eff);
                    }
                }
            }
            CloseClipboard();
        }

        if paths.is_empty() {
            return;
        }
        let (user_desktop, _) = crate::watcher::resolve_desktop_dirs();
        let Some(desktop_dir) = user_desktop else {
            return;
        };
        let desktop_str = desktop_dir.to_string_lossy().into_owned();
        if desktop_str.trim().is_empty() {
            return;
        }

        let mut from_wide: Vec<u16> = Vec::new();
        for p in &paths {
            from_wide.extend(p.encode_utf16());
            from_wide.push(0);
        }
        from_wide.push(0);

        let mut to_wide: Vec<u16> = desktop_str.encode_utf16().collect();
        to_wide.push(0);
        to_wide.push(0);

        let _com = crate::icons::ComGuard::init_sta();
        let mut op: SHFILEOPSTRUCTW = unsafe { core::mem::zeroed() };
        op.hwnd = owner_raw as HWND;
        op.wFunc = if is_move { FO_MOVE } else { FO_COPY };
        op.pFrom = from_wide.as_ptr();
        op.pTo = to_wide.as_ptr();
        op.fFlags = (FOF_ALLOWUNDO | FOF_RENAMEONCOLLISION) as u16;
        let rc = unsafe { SHFileOperationW(&mut op) };
        if rc == 0 && op.fAnyOperationsAborted == 0 {
            if is_move {
                unsafe {
                    if OpenClipboard(null_mut()) != 0 {
                        EmptyClipboard();
                        CloseClipboard();
                    }
                }
            }
            SpatialZoneManager::invalidate_scan();
            crate::organizer::OrganizerManager::invalidate_scan();
            crate::ipc::notify_console_host_refresh("zones");
            if host_hwnd != 0 {
                unsafe {
                    PostMessageW(host_hwnd as HWND, WM_HOST_SYNC_OVERLAYS, 0, 0);
                }
            }
        }
    });
}

fn open_spatial_item_properties(owner_hwnd: HWND, item: &SpatialZoneItem) {
    if !is_real_filesystem_item(item) {
        return;
    }
    use windows_sys::Win32::UI::Shell::{
        SEE_MASK_INVOKEIDLIST, SHELLEXECUTEINFOW, ShellExecuteExW,
    };

    let clean = item.full_path.trim().trim_matches('"');
    let verb_w = to_wide_z("properties");
    let file_w = to_wide_z(clean);
    unsafe {
        let _com = crate::icons::ComGuard::init_sta();
        let mut sei: SHELLEXECUTEINFOW = core::mem::zeroed();
        sei.cbSize = core::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        sei.fMask = SEE_MASK_INVOKEIDLIST;
        sei.hwnd = owner_hwnd;
        sei.lpVerb = verb_w.as_ptr();
        sei.lpFile = file_w.as_ptr();
        sei.nShow = 5; // SW_SHOW
        let _ = ShellExecuteExW(&mut sei);
    }
}

fn show_windows_native_context_menu(
    owner_hwnd: HWND,
    item: &SpatialZoneItem,
    is_single_tile: bool,
    tile_id: String,
    host_hwnd: usize,
) {
    if !is_real_filesystem_item(item) {
        return;
    }
    use windows::Win32::Foundation::HWND as WinHwnd;
    use windows::Win32::UI::Shell::{
        BHID_SFUIObject, CMF_EXPLORE, CMF_NORMAL, CMINVOKECOMMANDINFO, IContextMenu, IShellItem,
        SHCreateItemFromParsingName,
    };
    use windows::Win32::UI::WindowsAndMessaging::HMENU as WinHMenu;
    use windows::core::{PCSTR, PCWSTR};

    let clean = item.full_path.trim().trim_matches('"').to_string();
    let wide = to_wide_z(&clean);
    let _com = crate::icons::ComGuard::init_sta();

    let mut invoked = false;
    unsafe {
        if let Ok(shell_item) =
            SHCreateItemFromParsingName::<_, _, IShellItem>(PCWSTR(wide.as_ptr()), None)
        {
            if let Ok(ctx_menu) = shell_item.BindToHandler::<_, IContextMenu>(None, &BHID_SFUIObject)
            {
                let hmenu = CreatePopupMenu();
                if !hmenu.is_null() {
                    let q_res = ctx_menu.QueryContextMenu(
                        WinHMenu(hmenu),
                        0,
                        1,
                        0x7FFF,
                        CMF_NORMAL | CMF_EXPLORE,
                    );
                    if q_res.is_ok() {
                        let mut pt = POINT { x: 0, y: 0 };
                        GetCursorPos(&mut pt);
                        SetForegroundWindow(owner_hwnd);
                        let cmd = TrackPopupMenuEx(
                            hmenu,
                            TPM_RIGHTBUTTON | TPM_RETURNCMD,
                            pt.x,
                            pt.y,
                            owner_hwnd,
                            null(),
                        ) as u32;
                        if cmd >= 1 {
                            let ici = CMINVOKECOMMANDINFO {
                                cbSize: core::mem::size_of::<CMINVOKECOMMANDINFO>() as u32,
                                fMask: 0,
                                hwnd: WinHwnd(owner_hwnd),
                                lpVerb: PCSTR((cmd - 1) as usize as *const u8),
                                lpParameters: PCSTR::null(),
                                lpDirectory: PCSTR::null(),
                                nShow: 1, // SW_SHOWNORMAL
                                dwHotKey: 0,
                                hIcon: Default::default(),
                            };
                            if ctx_menu.InvokeCommand(&ici).is_ok() {
                                invoked = true;
                            }
                        }
                    }
                    DestroyMenu(hmenu);
                }
            }
        }
    }

    if invoked {
        SpatialZoneManager::invalidate_scan();
        crate::organizer::OrganizerManager::invalidate_scan();
        if host_hwnd != 0 {
            unsafe {
                PostMessageW(host_hwnd as HWND, WM_HOST_SYNC_OVERLAYS, 0, 0);
            }
        }
        // Delayed follow-up sync catches asynchronous Explorer operations (Delete / Rename / Cut)
        thread::spawn(move || {
            thread::sleep(std::time::Duration::from_millis(650));
            if is_single_tile && !Path::new(&clean).exists() {
                let _guard = SPATIAL_ZONE_SAVE_LOCK.lock();
                let _ = persist_unpin_single_tile(None, &tile_id, &clean);
            }
            SpatialZoneManager::invalidate_scan();
            crate::organizer::OrganizerManager::invalidate_scan();
            crate::ipc::notify_console_host_refresh("zones");
            if host_hwnd != 0 {
                unsafe {
                    PostMessageW(host_hwnd as HWND, WM_HOST_SYNC_OVERLAYS, 0, 0);
                }
            }
        });
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ContextMenuKind {
    SingleTile,
    BoxItem,
    BoxChrome,
}

#[derive(Debug, Clone)]
struct ContextMenuVisualState {
    is_single_tile: bool,
    has_real_file_item: bool,
    card_icon_override: i32,
    global_icon_size: i32,
    fold_angle_deg: f32,
    card_header_mode: String,
    global_show_headers: bool,
    card_corner_radius: i32,
    pages_enabled: bool,
    page_count: u8,
    current_page: u8,
    page_names: Vec<String>,
}

fn build_edit_mode_menu_item() -> GlassMenuItem {
    if is_edit_mode() {
        GlassMenuItem::action_shortcut(CTX_TOGGLE_BENTO_EDIT, "退出编辑态", "Esc")
    } else {
        GlassMenuItem::action_shortcut(CTX_OPEN_VISUAL_TUNER, "空间外观微调", "Alt+E")
    }
}

fn append_appearance_menu_items(items: &mut Vec<GlassMenuItem>, vis: &ContextMenuVisualState) {
    let card_icon_items = vec![
        GlassMenuItem::action_checked(
            CTX_CARD_ICON_AUTO,
            "跟随全局 (默认)",
            vis.card_icon_override <= 0,
        ),
        GlassMenuItem::action_checked(
            CTX_CARD_ICON_26,
            "紧凑 (26px)",
            vis.card_icon_override == 26,
        ),
        GlassMenuItem::action_checked(
            CTX_CARD_ICON_34,
            "标准 (34px)",
            vis.card_icon_override == 34,
        ),
        GlassMenuItem::action_checked(
            CTX_CARD_ICON_40,
            "适中 (40px)",
            vis.card_icon_override == 40,
        ),
        GlassMenuItem::action_checked(
            CTX_CARD_ICON_46,
            "大图标 (46px)",
            vis.card_icon_override == 46,
        ),
    ];
    items.push(GlassMenuItem::submenu(
        if vis.is_single_tile {
            "此晶块图标大小"
        } else {
            "此盒图标大小"
        },
        card_icon_items,
    ));

    let global_icon_items = vec![
        GlassMenuItem::action_checked(
            CTX_GLOBAL_ICON_26,
            "紧凑 (26px)",
            vis.global_icon_size == 26,
        ),
        GlassMenuItem::action_checked(
            CTX_GLOBAL_ICON_34,
            "标准 (34px)",
            vis.global_icon_size == 34,
        ),
        GlassMenuItem::action_checked(
            CTX_GLOBAL_ICON_40,
            "适中 (40px)",
            vis.global_icon_size == 40,
        ),
        GlassMenuItem::action_checked(
            CTX_GLOBAL_ICON_46,
            "大图标 (46px)",
            vis.global_icon_size == 46,
        ),
    ];
    items.push(GlassMenuItem::submenu("全局图标大小", global_icon_items));

    const ANGLES: [(u32, f32, &str); 5] = [
        (CTX_FOLD_ANGLE_0, 0.0, "0° 平面"),
        (CTX_FOLD_ANGLE_8, 8.0, "8° 轻折"),
        (CTX_FOLD_ANGLE_10, 10.0, "10° 标准"),
        (CTX_FOLD_ANGLE_14, 14.0, "14° 立体"),
        (CTX_FOLD_ANGLE_18, 18.0, "18° 深折"),
    ];
    let cur_angle = vis.fold_angle_deg.clamp(0.0, 22.0);
    let mut best_idx = 0usize;
    let mut best_diff = f32::MAX;
    for (idx, &(_, ang, _)) in ANGLES.iter().enumerate() {
        let d = (cur_angle - ang).abs();
        if d < best_diff {
            best_diff = d;
            best_idx = idx;
        }
    }
    let angle_items = ANGLES
        .iter()
        .enumerate()
        .map(|(idx, &(cmd_id, _, label))| {
            GlassMenuItem::action_checked(cmd_id, label, idx == best_idx)
        })
        .collect();
    items.push(GlassMenuItem::submenu("3D 镜面倾角", angle_items));

    if !vis.is_single_tile {
        let norm_hdr = normalize_bento_header_mode(&vis.card_header_mode);
        let hdr_items = vec![
            GlassMenuItem::action_checked(
                CTX_CARD_HEADER_INHERIT,
                "跟随全局",
                norm_hdr == "inherit",
            ),
            GlassMenuItem::action_checked(CTX_CARD_HEADER_SHOW, "显示标题", norm_hdr == "show"),
            GlassMenuItem::action_checked(
                CTX_CARD_HEADER_HIDE,
                "隐藏标题 (极简纯图标)",
                norm_hdr == "hide",
            ),
        ];
        items.push(GlassMenuItem::submenu("此卡标题栏", hdr_items));
    }

    let corner_items = vec![
        GlassMenuItem::action_checked(
            CTX_CORNER_ROUNDED,
            "圆润 (18px)",
            vis.card_corner_radius >= 13,
        ),
        GlassMenuItem::action_checked(
            CTX_CORNER_SOFT,
            "微圆 (8px)",
            (1..=12).contains(&vis.card_corner_radius),
        ),
        GlassMenuItem::action_checked(
            CTX_CORNER_SHARP,
            "直角 (0px)",
            vis.card_corner_radius == 0,
        ),
    ];
    items.push(GlassMenuItem::submenu("卡片边角风格", corner_items));

    items.push(GlassMenuItem::action_checked(
        CTX_GLOBAL_SHOW_HEADERS,
        "全局显示卡片标题栏",
        vis.global_show_headers,
    ));

    if vis.pages_enabled && vis.page_count > 1 {
        let count = vis.page_count.min(super::pager::MAX_DESKTOP_PAGES);
        let page_items: Vec<GlassMenuItem> = (0..count)
            .map(|p| {
                let name = vis
                    .page_names
                    .get(p as usize)
                    .map(String::as_str)
                    .unwrap_or("");
                let label = if name.is_empty() {
                    format!("移至第 {} 页", p + 1)
                } else {
                    format!("移至第 {} 页 · {name}", p + 1)
                };
                GlassMenuItem::action_checked(
                    CTX_MOVE_TO_PAGE_BASE + p as u32,
                    label,
                    p == vis.current_page,
                )
            })
            .collect();
        items.push(GlassMenuItem::submenu("桌面分页", page_items));
    }
}

fn build_spatial_zone_menu_items(
    kind: ContextMenuKind,
    vis: &ContextMenuVisualState,
) -> Vec<GlassMenuItem> {
    let mut items = Vec::with_capacity(24);
    match kind {
        ContextMenuKind::SingleTile => {
            items.push(GlassMenuItem::action_shortcut(CTX_ITEM_OPEN, "打开", "Enter"));
            items.push(GlassMenuItem::action(CTX_ITEM_REVEAL, "在资源管理器中显示"));
            if vis.has_real_file_item {
                items.push(GlassMenuItem::separator());
                items.push(GlassMenuItem::action_shortcut(CTX_ITEM_COPY, "复制", "Ctrl+C"));
                items.push(GlassMenuItem::action_shortcut(CTX_ITEM_CUT, "剪切", "Ctrl+X"));
                items.push(GlassMenuItem::action_shortcut(
                    CTX_ITEM_PASTE_DESKTOP,
                    "粘贴到桌面",
                    "Ctrl+V",
                ));
                items.push(GlassMenuItem::separator());
                items.push(GlassMenuItem::action_danger(
                    CTX_ITEM_DELETE,
                    "删除 (移至回收站)",
                    Some("Del"),
                ));
                items.push(GlassMenuItem::action_danger(
                    CTX_ITEM_DELETE_PERMANENT,
                    "永久删除",
                    Some("Shift+Del"),
                ));
                items.push(GlassMenuItem::action_shortcut(
                    CTX_ITEM_PROPERTIES,
                    "属性",
                    "Alt+Enter",
                ));
                items.push(GlassMenuItem::action(
                    CTX_ITEM_NATIVE_MENU,
                    "Windows 原生右键菜单…",
                ));
            }
            items.push(GlassMenuItem::separator());
            items.push(GlassMenuItem::action(CTX_TILE_UNPIN, "移回自动分类"));
            items.push(GlassMenuItem::separator());
            items.push(build_edit_mode_menu_item());
            append_appearance_menu_items(&mut items, vis);
            items.push(GlassMenuItem::separator());
            items.push(GlassMenuItem::action_shortcut(
                CTX_ZONE_REFRESH,
                "刷新桌面分区",
                "F5",
            ));
            items.push(GlassMenuItem::action(CTX_ZONE_SETTINGS, "打开分区设置"));
        }
        ContextMenuKind::BoxItem => {
            items.push(GlassMenuItem::action_shortcut(CTX_ITEM_OPEN, "打开", "Enter"));
            items.push(GlassMenuItem::action(CTX_ITEM_REVEAL, "在资源管理器中显示"));
            if vis.has_real_file_item {
                items.push(GlassMenuItem::separator());
                items.push(GlassMenuItem::action_shortcut(CTX_ITEM_COPY, "复制", "Ctrl+C"));
                items.push(GlassMenuItem::action_shortcut(CTX_ITEM_CUT, "剪切", "Ctrl+X"));
                items.push(GlassMenuItem::action_shortcut(
                    CTX_ITEM_PASTE_DESKTOP,
                    "粘贴到桌面",
                    "Ctrl+V",
                ));
                items.push(GlassMenuItem::separator());
                items.push(GlassMenuItem::action_danger(
                    CTX_ITEM_DELETE,
                    "删除 (移至回收站)",
                    Some("Del"),
                ));
                items.push(GlassMenuItem::action_danger(
                    CTX_ITEM_DELETE_PERMANENT,
                    "永久删除",
                    Some("Shift+Del"),
                ));
                items.push(GlassMenuItem::action_shortcut(
                    CTX_ITEM_PROPERTIES,
                    "属性",
                    "Alt+Enter",
                ));
                items.push(GlassMenuItem::action(
                    CTX_ITEM_NATIVE_MENU,
                    "Windows 原生右键菜单…",
                ));
            }
            items.push(GlassMenuItem::separator());
            items.push(GlassMenuItem::action(
                CTX_ITEM_TEAR_OFF,
                "独立为桌面单图标",
            ));
            items.push(GlassMenuItem::separator());
            items.push(build_edit_mode_menu_item());
            append_appearance_menu_items(&mut items, vis);
            items.push(GlassMenuItem::separator());
            items.push(GlassMenuItem::action_shortcut(
                CTX_ITEM_REFRESH,
                "刷新桌面分区",
                "F5",
            ));
            items.push(GlassMenuItem::action(CTX_ZONE_SETTINGS, "打开分区设置"));
        }
        ContextMenuKind::BoxChrome => {
            items.push(build_edit_mode_menu_item());
            items.push(GlassMenuItem::separator());
            items.push(GlassMenuItem::action_shortcut(
                CTX_ITEM_PASTE_DESKTOP,
                "粘贴到桌面",
                "Ctrl+V",
            ));
            items.push(GlassMenuItem::separator());
            items.push(GlassMenuItem::submenu(
                "卡片形态",
                vec![
                    GlassMenuItem::action(CTX_MORPH_4X1, "4×1 横条"),
                    GlassMenuItem::action(CTX_MORPH_2X2, "2×2 方盒"),
                    GlassMenuItem::action(CTX_MORPH_1X4, "1×4 竖条"),
                    GlassMenuItem::action(CTX_MORPH_4X2_LIST, "4×2 文档列表"),
                    GlassMenuItem::action(CTX_MORPH_4X3_GRID, "4×3 图标网格"),
                ],
            ));
            items.push(GlassMenuItem::action(CTX_MORPH_AUTO_RESET, "恢复自动排布"));
            items.push(GlassMenuItem::separator());
            append_appearance_menu_items(&mut items, vis);
            items.push(GlassMenuItem::separator());
            items.push(GlassMenuItem::action_shortcut(
                CTX_ZONE_REFRESH,
                "刷新桌面分区",
                "F5",
            ));
            items.push(GlassMenuItem::action(CTX_ZONE_SETTINGS, "打开分区设置"));
        }
    }
    items
}

fn show_spatial_zone_context_menu(
    glass: &Arc<NativeGlassLib>,
    skin_code: u32,
    kind: ContextMenuKind,
    vis: &ContextMenuVisualState,
) -> u32 {
    let items = build_spatial_zone_menu_items(kind, vis);
    let mut pt = POINT { x: 0, y: 0 };
    unsafe {
        GetCursorPos(&mut pt);
    }
    show_glass_context_menu(
        glass,
        skin_code,
        vis.card_corner_radius,
        pt.x,
        pt.y,
        &items,
    )
    .unwrap_or(0)
}

fn spawn_async_card_header_mode_save(zone_id: String, mode: String) {
    thread::spawn(move || {
        let _guard = SPATIAL_ZONE_SAVE_LOCK.lock();
        let _ = save_zone_bento_header_mode(&zone_id, &mode);
        crate::ipc::notify_console_host_refresh("zones");
    });
}

fn spawn_async_card_icon_size_save(
    is_single_tile: bool,
    target_id: String,
    fallback_path: String,
    icon_size: i32,
) {
    let seq = CARD_ICON_SAVE_SEQ.fetch_add(1, Ordering::AcqRel) + 1;
    thread::spawn(move || {
        let _guard = SPATIAL_ZONE_SAVE_LOCK.lock();
        if CARD_ICON_SAVE_SEQ.load(Ordering::Acquire) != seq {
            return;
        }
        if is_single_tile {
            let key = if !target_id.trim().is_empty() {
                target_id.as_str()
            } else {
                fallback_path.as_str()
            };
            if save_pinned_tile_icon_size(key, icon_size).is_err() && !fallback_path.trim().is_empty()
            {
                let _ = save_pinned_tile_icon_size(&fallback_path, icon_size);
            }
        } else {
            let _ = save_zone_bento_icon_size(&target_id, icon_size);
        }
        crate::ipc::notify_console_host_refresh("zones");
    });
}

fn spawn_async_spatial_visual_patch(patch: SpatialVisualPatch, host_hwnd: usize) {
    let seq = GLOBAL_VISUAL_SAVE_SEQ.fetch_add(1, Ordering::AcqRel) + 1;
    let should_sync_overlays = patch.bento_icon_size.is_some();
    thread::spawn(move || {
        // 300ms trailing debounce: rapid wheel/slider adjustments exit without touching disk;
        // only the final settled value writes config.json atomically and syncs overlays.
        thread::sleep(std::time::Duration::from_millis(300));
        if GLOBAL_VISUAL_SAVE_SEQ.load(Ordering::Acquire) != seq {
            return;
        }
        let _guard = SPATIAL_ZONE_SAVE_LOCK.lock();
        if GLOBAL_VISUAL_SAVE_SEQ.load(Ordering::Acquire) != seq {
            return;
        }
        let _ = save_spatial_visual_settings(&patch);
        crate::ipc::notify_console_host_refresh("zones");
        if should_sync_overlays && host_hwnd != 0 {
            unsafe {
                PostMessageW(host_hwnd as HWND, WM_HOST_SYNC_OVERLAYS, 0, 0);
            }
        }
    });
}

fn spawn_async_bento_item_drop(
    source: BentoDragItemSource,
    target: BentoDropTarget,
    host_hwnd: usize,
) {
    thread::spawn(move || {
        let _guard = SPATIAL_ZONE_SAVE_LOCK.lock();
        let _ = persist_bento_item_drop(None, &source, &target);
        SpatialZoneManager::invalidate_scan();
        crate::ipc::notify_console_host_refresh("zones");
        if host_hwnd != 0 {
            unsafe {
                PostMessageW(host_hwnd as HWND, WM_HOST_SYNC_OVERLAYS, 0, 0);
            }
        }
    });
}

#[allow(dead_code, clippy::too_many_arguments)]
fn spawn_async_bento_box_move(
    zone_id: String,
    wing: ZoneWing,
    col: i32,
    row: i32,
    cols: i32,
    rows: i32,
    view_mode: BentoViewMode,
    metrics: BentoGridMetrics,
    host_hwnd: usize,
) {
    thread::spawn(move || {
        let _guard = SPATIAL_ZONE_SAVE_LOCK.lock();
        let _ = persist_bento_box_move(
            None,
            &zone_id,
            wing,
            col,
            row,
            cols,
            rows,
            view_mode,
            &metrics,
        );
        crate::ipc::notify_console_host_refresh("zones");
        if host_hwnd != 0 {
            unsafe {
                PostMessageW(host_hwnd as HWND, WM_HOST_SYNC_OVERLAYS, 0, 0);
            }
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn spawn_async_zone_free_rect_save(
    zone_id: String,
    free_x: f64,
    free_y: f64,
    free_w: f64,
    free_h: f64,
    fallback_bento: (ZoneWing, i32, i32, i32, i32),
    host_hwnd: usize,
) {
    thread::spawn(move || {
        let _guard = SPATIAL_ZONE_SAVE_LOCK.lock();
        if let Some(cfg_path) = default_config_path() {
            let _ = save_zone_free_rect_to_config(
                &cfg_path,
                &zone_id,
                Some(free_x),
                Some(free_y),
                Some(free_w),
                Some(free_h),
                Some((
                    fallback_bento.0.as_config_str(),
                    fallback_bento.1,
                    fallback_bento.2,
                    fallback_bento.3,
                    fallback_bento.4,
                )),
            );
        }
        crate::ipc::notify_console_host_refresh("zones");
        if host_hwnd != 0 {
            unsafe {
                PostMessageW(host_hwnd as HWND, WM_HOST_SYNC_OVERLAYS, 0, 0);
            }
        }
    });
}

fn spawn_async_pinned_tile_free_pos_save(
    tile_id: String,
    item_path: String,
    free_x: f64,
    free_y: f64,
    fallback: (ZoneWing, i32, i32),
    host_hwnd: usize,
) {
    thread::spawn(move || {
        let _guard = SPATIAL_ZONE_SAVE_LOCK.lock();
        if let Some(cfg_path) = default_config_path()
            && let Ok(raw) = fs::read_to_string(&cfg_path)
        {
            let cfg = parse_host_config_json(&raw);
            let norm_path = normalize_bento_item_path(&item_path);
            let mut tiles = cfg.pinned_single_tiles;
            let mut updated = false;
            for t in &mut tiles {
                if (!tile_id.is_empty() && t.id.eq_ignore_ascii_case(&tile_id))
                    || (!norm_path.is_empty() && normalize_bento_item_path(&t.path) == norm_path)
                {
                    t.free_x = Some(free_x);
                    t.free_y = Some(free_y);
                    t.wing = fallback.0.as_config_str().to_string();
                    t.col = fallback.1;
                    t.row = fallback.2;
                    updated = true;
                    break;
                }
            }
            if updated
                && let Some(next_json) = update_pinned_single_tiles_in_config_json(&raw, &tiles)
            {
                let _ = write_config_atomic(&cfg_path, &next_json);
            }
        }
        crate::ipc::notify_console_host_refresh("zones");
        if host_hwnd != 0 {
            unsafe {
                PostMessageW(host_hwnd as HWND, WM_HOST_SYNC_OVERLAYS, 0, 0);
            }
        }
    });
}

#[inline]
fn cursor_for_resize_edge(edge: ResizeEdge) -> *const u16 {
    match edge {
        ResizeEdge::N | ResizeEdge::S => IDC_SIZENS,
        ResizeEdge::E | ResizeEdge::W => IDC_SIZEWE,
        ResizeEdge::NW | ResizeEdge::SE => IDC_SIZENWSE,
        ResizeEdge::NE | ResizeEdge::SW => IDC_SIZENESW,
    }
}

fn spawn_async_zone_bento_spec_save(
    zone_id: String,
    wing: ZoneWing,
    col: i32,
    row: i32,
    cols: i32,
    rows: i32,
    view_mode: &'static str,
    host_hwnd: usize,
) {
    thread::spawn(move || {
        let _guard = SPATIAL_ZONE_SAVE_LOCK.lock();
        let _ = save_zone_bento_spec_to_config(
            None,
            &zone_id,
            wing.as_config_str(),
            col,
            row,
            cols,
            rows,
            view_mode,
        );
        crate::ipc::notify_console_host_refresh("zones");
        if host_hwnd != 0 {
            unsafe {
                PostMessageW(host_hwnd as HWND, WM_HOST_SYNC_OVERLAYS, 0, 0);
            }
        }
    });
}

struct LiveDragGhostRequest {
    screen_x: i32,
    screen_y: i32,
    dpi: f32,
    item_idx: usize,
    label: String,
    accent_rgb: (u8, u8, u8),
    is_single_tile: bool,
}

fn accent_rgb_from_hex(hex: &str) -> (u8, u8, u8) {
    let argb = parse_hex_argb(hex, 0xFF38_BDF8);
    (
        ((argb >> 16) & 0xFF) as u8,
        ((argb >> 8) & 0xFF) as u8,
        (argb & 0xFF) as u8,
    )
}

fn update_live_drag_ghost_and_halo(source_hwnd: HWND, req: LiveDragGhostRequest) {
    let (target_hwnd, halo, target_name) =
        find_live_drop_hover_at_screen_point(req.screen_x, req.screen_y, source_hwnd);
    SpatialZoneManager::set_active_drop_target(target_hwnd, halo);
    let mode = match halo {
        DropTargetHalo::MergeSingle => DragGhostMode::MergeIntoNewBox,
        DropTargetHalo::AbsorbBox => {
            DragGhostMode::AbsorbIntoBox(target_name.unwrap_or_default())
        }
        DropTargetHalo::None => {
            if req.is_single_tile {
                DragGhostMode::MoveSingle
            } else {
                DragGhostMode::TearOffSingle
            }
        }
    };
    if drag_ghost::fast_track_if_unchanged(req.screen_x, req.screen_y, req.dpi, &req.label, &mode) {
        return;
    }
    let presented = with_spatial_zone_ref(source_hwnd, |z| {
        let sprite = z.items.get(req.item_idx).and_then(|it| it.sprite.as_ref());
        drag_ghost::show_or_update(
            req.screen_x,
            req.screen_y,
            req.dpi,
            &req.label,
            sprite,
            req.accent_rgb,
            &mode,
        );
    });
    if presented.is_none() {
        drag_ghost::show_or_update(
            req.screen_x,
            req.screen_y,
            req.dpi,
            &req.label,
            None,
            req.accent_rgb,
            &mode,
        );
    }
}

/// Pre-reserves maximum `fold_pad_x / fold_pad_y` across the full work area at drag start
/// (`WM_LBUTTONDOWN`) so subsequent `WM_MOUSEMOVE` events use pure `SWP_NOSIZE` translation
/// without mid-drag surface resize jumps.
fn reserve_max_fold_padding_for_drag(hwnd: HWND, z: &mut super::SpatialZoneInstance) {
    if !z.fold_cfg.enabled || z.fold_cfg.max_angle_deg <= 0.05 {
        return;
    }
    let right_x = (z.metrics.work_left + z.metrics.work_w - z.layout.logical_w)
        .max(z.metrics.work_left);
    let bot_y = (z.metrics.work_top + z.metrics.work_h - z.layout.logical_h)
        .max(z.metrics.work_top);
    let (lt_px, lt_py) = compute_zone_fold_padding(
        z.metrics.work_left,
        z.metrics.work_top,
        z.layout.logical_w,
        z.layout.logical_h,
        &z.metrics,
        &z.fold_cfg,
    );
    let (rb_px, rb_py) = compute_zone_fold_padding(
        right_x,
        bot_y,
        z.layout.logical_w,
        z.layout.logical_h,
        &z.metrics,
        &z.fold_cfg,
    );
    let max_px = z.fold_pad_x.max(lt_px).max(rb_px);
    let max_py = z.fold_pad_y.max(lt_py).max(rb_py);
    if max_px > z.fold_pad_x || max_py > z.fold_pad_y {
        z.fold_pad_x = max_px;
        z.fold_pad_y = max_py;
        unsafe {
            SetWindowPos(
                hwnd,
                null_mut(),
                z.layout.logical_x - z.fold_pad_x,
                z.layout.logical_y - z.fold_pad_y,
                z.layout.logical_w + z.fold_pad_x * 2,
                z.layout.logical_h + z.fold_pad_y * 2,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }
}

pub(crate) unsafe extern "system" fn spatial_zone_wnd_proc(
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
        WM_SYSCOMMAND => {
            if (wparam & 0xFFF0) == SC_MINIMIZE {
                return 0;
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_WINDOWPOSCHANGING => {
            handle_desktop_overlay_poschanging(hwnd, lparam, true);
            0
        }
        WM_NCHITTEST => {
            let sx = (lparam & 0xFFFF) as i16 as i32;
            let sy = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let mut pt = POINT { x: sx, y: sy };
            unsafe {
                ScreenToClient(hwnd, &mut pt);
            }
            let is_transparent = with_spatial_zone(hwnd, |z| {
                if z.dragging
                    || z.resizing
                    || z.dragging_item_idx.is_some()
                    || z.drag_item_pending.is_some()
                {
                    return false;
                }
                let (card_x, card_y) = z.map_client_to_card(pt.x as f32, pt.y as f32);
                card_x < -2.0
                    || card_y < -2.0
                    || card_x > z.layout.logical_w as f32 + 2.0
                    || card_y > z.layout.logical_h as f32 + 2.0
            })
            .unwrap_or(false);
            if is_transparent {
                HTTRANSPARENT as LRESULT
            } else {
                HTCLIENT as LRESULT
            }
        }
        WM_SETCURSOR => {
            let edit_now = is_edit_mode();
            let cursor_id = with_spatial_zone(hwnd, |z| {
                if !edit_now {
                    if (z.layout.card_kind == BentoCardKind::SingleTile
                        && z.hovered_target.is_some())
                        || matches!(z.hovered_target, Some(SpatialHitTarget::Item(_)))
                    {
                        IDC_HAND
                    } else {
                        IDC_ARROW
                    }
                } else if z.resizing {
                    cursor_for_resize_edge(z.resize_edge)
                } else if let Some(edge) = z.hovered_target.and_then(SpatialHitTarget::resize_edge) {
                    cursor_for_resize_edge(edge)
                } else if z.dragging_item_idx.is_some() {
                    if z.drag_moved { IDC_SIZEALL } else { IDC_HAND }
                } else if z.dragging
                    || matches!(
                        z.hovered_target,
                        Some(SpatialHitTarget::Header | SpatialHitTarget::BodyEmpty)
                    )
                {
                    IDC_SIZEALL
                } else if matches!(z.hovered_target, Some(SpatialHitTarget::Item(_))) {
                    IDC_HAND
                } else {
                    IDC_ARROW
                }
            })
            .unwrap_or(IDC_ARROW);
            unsafe {
                let hcur = LoadCursorW(null_mut(), cursor_id);
                if !hcur.is_null() {
                    SetCursor(hcur);
                }
            }
            1
        }
        WM_TIMER => {
            if wparam == TIMER_SPATIAL_ZONE_FOLD_ANIM_ID {
                let _ = with_spatial_zone(hwnd, |z| z.step_fold_animation());
            } else if wparam == TIMER_SPATIAL_ZONE_DRAG_SETTLE_ID {
                let _ = with_spatial_zone(hwnd, |z| {
                    z.disarm_drag_settle_timer();
                    z.present_glass();
                });
            } else if wparam == TIMER_SPATIAL_ZONE_SCROLL_HIDE_ID {
                let _ = with_spatial_zone(hwnd, |z| {
                    z.disarm_scroll_hide_timer();
                    z.present_glass();
                });
            } else if wparam == TIMER_WHEEL_ICON_COALESCE_ID {
                unsafe {
                    KillTimer(hwnd, TIMER_WHEEL_ICON_COALESCE_ID);
                }
                if let Some(sz) = PENDING_WHEEL_ICON_SIZE.with(|c| c.take()) {
                    LAST_WHEEL_ICON_APPLY_AT.with(|c| c.set(Some(std::time::Instant::now())));
                    SpatialZoneManager::apply_live_spatial_update(&LiveSpatialUpdate::IconSize(sz));
                }
            }
            0
        }
        WM_MOUSEMOVE => {
            let lx = (lparam & 0xFFFF) as i16 as f32;
            let ly = ((lparam >> 16) & 0xFFFF) as i16 as f32;
            let mut magnetic_seams_to_show: Option<(Vec<desktop_layout::MagneticSeam>, f32)> = None;
            let edit_now = is_edit_mode();
            let ghost_req: Option<LiveDragGhostRequest> = with_spatial_zone(hwnd, |z| {
                // 1. Live Bento Edit Mode 8-way smooth free-canvas resize drag
                if edit_now && z.resizing {
                    let now = std::time::Instant::now();
                    if z.last_drag_move_at.is_some_and(|t| {
                        now.duration_since(t) < std::time::Duration::from_millis(16)
                    }) {
                        return None;
                    }
                    z.last_drag_move_at = Some(now);
                    let mut cur = POINT { x: 0, y: 0 };
                    unsafe {
                        GetCursorPos(&mut cur);
                    }
                    let dx_px = (cur.x - z.resize_start_cursor.x) as f32;
                    let dy_px = (cur.y - z.resize_start_cursor.y) as f32;
                    let work_area = RectF::new(
                        z.metrics.work_left as f32,
                        z.metrics.work_top as f32,
                        z.metrics.work_w as f32,
                        z.metrics.work_h as f32,
                    );
                    let surface_grid = desktop_layout::DesktopSurfaceGrid::from_work_area(
                        work_area,
                        z.dpi_x(),
                        z.dpi_y(),
                        desktop_layout::current_magnetic_gap_px() as f32,
                        z.dock_reserved_bottom_px.max(0) as f32,
                    );
                    let safe = surface_grid.safe_work_area();
                    let min_w = (z.grid_metrics.cell_w as f32).max(68.0 * z.dpi_x());
                    let min_h = (z.grid_metrics.cell_h as f32).max(68.0 * z.dpi_y());
                    let start_rect = RectF::new(
                        z.resize_start_layout.logical_x as f32,
                        z.resize_start_layout.logical_y as f32,
                        z.resize_start_layout.logical_w as f32,
                        z.resize_start_layout.logical_h as f32,
                    );
                    let raw_rect = compute_eight_way_resized_rect(
                        start_rect,
                        z.resize_edge,
                        dx_px,
                        dy_px,
                        min_w,
                        min_h,
                        safe,
                    );
                    let self_obs_id = z.obstacle_id();
                    let obstacles = desktop_layout::snapshot_obstacles(Some(&self_obs_id));
                    let avg_dpi = 0.5 * (z.dpi_x() + z.dpi_y());
                    let tight_gap = surface_grid.gap_x.min(surface_grid.gap_y).max(4.0 * avg_dpi);
                    let final_rect = clamp_resized_rect_against_obstacles(
                        raw_rect,
                        start_rect,
                        z.resize_edge,
                        &obstacles,
                        min_w,
                        min_h,
                        tight_gap,
                    );
                    let nx = final_rect.x.round() as i32;
                    let ny = final_rect.y.round() as i32;
                    let nw = final_rect.w.round().max(min_w) as i32;
                    let nh = final_rect.h.round().max(min_h) as i32;
                    if (nx, ny, nw, nh)
                        != (
                            z.layout.logical_x,
                            z.layout.logical_y,
                            z.layout.logical_w,
                            z.layout.logical_h,
                        )
                    {
                        let step_x = (z.grid_metrics.cell_w + z.grid_metrics.gap_x).max(1) as f32;
                        let step_y = (z.grid_metrics.cell_h + z.grid_metrics.gap_y).max(1) as f32;
                        let approx_cols =
                            (((nw as f32 + z.grid_metrics.gap_x as f32) / step_x).round() as i32)
                                .clamp(1, 24);
                        let approx_rows =
                            (((nh as f32 + z.grid_metrics.gap_y as f32) / step_y).round() as i32)
                                .clamp(1, 16);
                        let doc_heavy = is_zone_doc_heavy_from_items(&z.zone, &z.items);
                        let requested_mode = BentoViewMode::parse_from_str(&z.zone.bento_view_mode);
                        let effective_mode = resolve_effective_view_mode(
                            approx_cols,
                            approx_rows,
                            requested_mode,
                            z.layout.card_kind,
                            doc_heavy,
                        );
                        z.layout.logical_x = nx;
                        z.layout.logical_y = ny;
                        z.layout.logical_w = nw;
                        z.layout.logical_h = nh;
                        z.layout.wing = ZoneWing::Free;
                        z.layout.bento_cols = approx_cols;
                        z.layout.bento_rows = approx_rows;
                        z.layout.view_mode = effective_mode;
                        z.refresh_inner_layout_in_place();
                        z.sync_sig = 0;
                        let (pad_x, pad_y) = compute_zone_fold_padding(
                            nx,
                            ny,
                            nw,
                            nh,
                            &z.metrics,
                            &z.fold_cfg,
                        );
                        z.fold_pad_x = pad_x;
                        z.fold_pad_y = pad_y;
                        z.clamp_scroll();
                        unsafe {
                            SetWindowPos(
                                hwnd,
                                null_mut(),
                                nx - pad_x,
                                ny - pad_y,
                                nw + pad_x * 2,
                                nh + pad_y * 2,
                                SWP_NOZORDER | SWP_NOACTIVATE,
                            );
                        }
                        z.present_glass();
                    }
                    return None;
                }

                // 2. Pending icon tear-off/merge drag from a multi-icon box
                if edit_now && let Some(pending_idx) = z.drag_item_pending {
                    let mut cur = POINT { x: 0, y: 0 };
                    unsafe {
                        GetCursorPos(&mut cur);
                    }
                    let thresh = (12.0 * z.dpi_x()).round().max(10.0) as i32;
                    if (cur.x - z.drag_start_cursor.x).abs() > thresh
                        || (cur.y - z.drag_start_cursor.y).abs() > thresh
                    {
                        z.drag_item_pending = None;
                        z.dragging_item_idx = Some(pending_idx);
                        z.drag_moved = true;
                        z.set_smooth_active(true);
                        z.present_glass();
                        unsafe {
                            let hcur = LoadCursorW(null_mut(), IDC_SIZEALL);
                            if !hcur.is_null() {
                                SetCursor(hcur);
                            }
                        }
                        if let Some(item) = z.items.get(pending_idx) {
                            return Some(LiveDragGhostRequest {
                                screen_x: cur.x,
                                screen_y: cur.y,
                                dpi: z.dpi_x(),
                                item_idx: pending_idx,
                                label: item.label.clone(),
                                accent_rgb: accent_rgb_from_hex(&z.zone.accent_hex),
                                is_single_tile: false,
                            });
                        }
                    }
                    return None;
                }

                // 3. Active icon drag out of multi-icon box (keep parent box anchored)
                if edit_now
                    && let Some(drag_idx) = z.dragging_item_idx
                    && !z.dragging
                {
                    let mut cur = POINT { x: 0, y: 0 };
                    unsafe {
                        GetCursorPos(&mut cur);
                        let hcur = LoadCursorW(null_mut(), IDC_SIZEALL);
                        if !hcur.is_null() {
                            SetCursor(hcur);
                        }
                    }
                    return z.items.get(drag_idx).map(|item| LiveDragGhostRequest {
                        screen_x: cur.x,
                        screen_y: cur.y,
                        dpi: z.dpi_x(),
                        item_idx: drag_idx,
                        label: item.label.clone(),
                        accent_rgb: accent_rgb_from_hex(&z.zone.accent_hex),
                        is_single_tile: false,
                    });
                }

                // 4. Normal hover tracking when not dragging a card window (or outside edit mode)
                if !edit_now || !z.dragging {
                    if !z.mouse_tracked {
                        let mut tme = TRACKMOUSEEVENT {
                            cbSize: core::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        };
                        if unsafe { TrackMouseEvent(&mut tme) } != 0 {
                            z.mouse_tracked = true;
                        }
                    }
                    let (card_x, card_y) = z.map_client_to_card(lx, ly);
                    let next_hit = z.hit_test_client(lx, ly);
                    let inside = next_hit.is_some();
                    let hit_changed = next_hit != z.hovered_target;
                    if hit_changed {
                        z.hovered_target = next_hit;
                    }
                    let prev_hovered = z.zone_hovered;
                    if inside {
                        let lw = z.layout.logical_w.max(1) as f32;
                        let lh = z.layout.logical_h.max(1) as f32;
                        let nx = ((card_x / lw) * 2.0 - 1.0).clamp(-1.0, 1.0);
                        let ny = ((card_y / lh) * 2.0 - 1.0).clamp(-1.0, 1.0);
                        let now = std::time::Instant::now();
                        let moved_enough = !z.hover_pointer_active
                            || (nx - z.hover_pointer_nx).abs() > 0.025
                            || (ny - z.hover_pointer_ny).abs() > 0.025;
                        let throttle_ready = z.last_hover_frame_at.is_none_or(|t| {
                            now.duration_since(t) >= std::time::Duration::from_millis(16)
                        });
                        if hit_changed || (moved_enough && throttle_ready) {
                            z.hover_pointer_nx = nx;
                            z.hover_pointer_ny = ny;
                            z.hover_pointer_active = true;
                            z.last_hover_frame_at = Some(now);
                            z.set_zone_hovered(true);
                            if prev_hovered {
                                z.present_glass();
                            }
                        } else {
                            z.set_zone_hovered(true);
                        }
                    } else {
                        let had_ptr = z.hover_pointer_active;
                        z.hover_pointer_active = false;
                        z.hover_pointer_nx = 0.0;
                        z.hover_pointer_ny = 0.0;
                        z.last_hover_frame_at = None;
                        z.set_zone_hovered(false);
                        if (hit_changed || had_ptr) && !prev_hovered {
                            z.present_glass();
                        }
                    }
                    return None;
                }

                // 5. Active direct card move (MultiBox header/empty drag OR 1×1 SingleTile drag)
                let mut cur = POINT { x: 0, y: 0 };
                unsafe {
                    GetCursorPos(&mut cur);
                }
                let dx_px = cur.x - z.drag_start_cursor.x;
                let dy_px = cur.y - z.drag_start_cursor.y;
                let move_thresh = if z.layout.card_kind == BentoCardKind::SingleTile {
                    (8.0 * z.dpi_x()).round().max(6.0) as i32
                } else {
                    4
                };
                if !z.drag_moved && (dx_px.abs() > move_thresh || dy_px.abs() > move_thresh) {
                    z.drag_moved = true;
                    z.set_smooth_active(true);
                    z.set_canvas_drag_active(true);
                }
                if !z.drag_moved {
                    return None;
                }
                let now = std::time::Instant::now();
                if z.last_drag_move_at
                    .is_some_and(|t| now.duration_since(t) < std::time::Duration::from_millis(16))
                {
                    return None;
                }
                z.last_drag_move_at = Some(now);
                let work_area = RectF::new(
                    z.metrics.work_left as f32,
                    z.metrics.work_top as f32,
                    z.metrics.work_w as f32,
                    z.metrics.work_h as f32,
                );
                let surface_grid = desktop_layout::DesktopSurfaceGrid::from_work_area(
                    work_area,
                    z.dpi_x(),
                    z.dpi_y(),
                    desktop_layout::current_magnetic_gap_px() as f32,
                    z.dock_reserved_bottom_px.max(0) as f32,
                );
                let free_mode = unsafe { (GetAsyncKeyState(VK_MENU as i32) as u16 & 0x8000) != 0 };
                let candidate = RectF::new(
                    (z.drag_start_logical.0 + dx_px) as f32,
                    (z.drag_start_logical.1 + dy_px) as f32,
                    z.layout.logical_w as f32,
                    z.layout.logical_h as f32,
                );
                let self_obs_id = z.obstacle_id();
                let obstacles = desktop_layout::snapshot_obstacles(Some(&self_obs_id));
                let snap = desktop_layout::snap_drag_rect_unified(
                    candidate,
                    &obstacles,
                    &surface_grid,
                    free_mode,
                );
                let work_r = z.metrics.work_left + z.metrics.work_w;
                let work_b = z.metrics.work_top + z.metrics.work_h - z.dock_reserved_bottom_px.max(0);
                z.layout.logical_x = (snap.x.round() as i32).clamp(
                    z.metrics.work_left,
                    (work_r - z.layout.logical_w).max(z.metrics.work_left),
                );
                z.layout.logical_y = (snap.y.round() as i32).clamp(
                    z.metrics.work_top,
                    (work_b - z.layout.logical_h).max(z.metrics.work_top),
                );
                z.sync_sig = 0;
                z.docked_edges = snap.docked_edges;
                magnetic_seams_to_show = Some((snap.seams, z.dpi_x()));

                // Pure translation (`SWP_NOSIZE`): fold padding was pre-reserved on WM_LBUTTONDOWN
                // so dragging never triggers mid-flight surface resizing or visual jumps.
                unsafe {
                    SetWindowPos(
                        hwnd,
                        null_mut(),
                        z.layout.logical_x - z.fold_pad_x,
                        z.layout.logical_y - z.fold_pad_y,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                    SetTimer(
                        hwnd,
                        TIMER_SPATIAL_ZONE_DRAG_SETTLE_ID,
                        SPATIAL_ZONE_DRAG_SETTLE_MS,
                        None,
                    );
                }
                let pose = z.compute_current_pose(0.0);
                if let Some(glass) = z.glass.clone() {
                    z.apply_spatial_fold_matrix_with_pose(&glass, pose);
                }
                if z.layout.card_kind == BentoCardKind::SingleTile {
                    z.items.first().map(|item| LiveDragGhostRequest {
                        screen_x: cur.x,
                        screen_y: cur.y,
                        dpi: z.dpi_x(),
                        item_idx: 0,
                        label: item.label.clone(),
                        accent_rgb: accent_rgb_from_hex(&z.zone.accent_hex),
                        is_single_tile: true,
                    })
                } else {
                    None
                }
            })
            .flatten();
            if let Some((seams, dpi)) = magnetic_seams_to_show {
                desktop_layout::show_magnetic_seams(&seams, dpi);
            }
            if let Some(req) = ghost_req {
                update_live_drag_ghost_and_halo(hwnd, req);
            }
            0
        }
        WM_MOUSELEAVE => {
            let _ = with_spatial_zone(hwnd, |z| {
                z.mouse_tracked = false;
                let had_hit = z.hovered_target.take().is_some();
                let had_ptr = z.hover_pointer_active;
                z.hover_pointer_active = false;
                z.hover_pointer_nx = 0.0;
                z.hover_pointer_ny = 0.0;
                z.last_hover_frame_at = None;
                let was_hovered = z.zone_hovered;
                z.set_zone_hovered(false);
                if (had_hit || had_ptr) && !was_hovered {
                    z.present_glass();
                }
            });
            0
        }
        WM_KILLFOCUS => {
            let _ = with_spatial_zone(hwnd, |z| {
                if z.selected_item.take().is_some() {
                    z.present_glass();
                }
            });
            0
        }
        WM_LBUTTONDOWN => {
            let lx = (lparam & 0xFFFF) as i16 as f32;
            let ly = ((lparam >> 16) & 0xFFFF) as i16 as f32;
            let edit_now = is_edit_mode();
            let (clear_others, focus_card) = with_spatial_zone(hwnd, |z| {
                let hit = z.hit_test_client(lx, ly);

                // Strictly gate ALL drag/resize/tear-off behind Alt+E edit mode:
                // normal mode supports ONLY item select/double-click launch, hover, wheel, right-click.
                if !edit_now {
                    return match hit {
                        Some(SpatialHitTarget::Item(idx)) => {
                            if z.selected_item != Some(idx) {
                                z.selected_item = Some(idx);
                                z.present_glass();
                            }
                            (true, true)
                        }
                        Some(SpatialHitTarget::BodyEmpty) => {
                            if z.selected_item.take().is_some() {
                                z.present_glass();
                            }
                            (true, true)
                        }
                        _ => (false, false),
                    };
                }

                // Edit mode: 1×1 SingleTile drag/merge (8*dpi threshold preserves single/double-click launch)
                if z.layout.card_kind == BentoCardKind::SingleTile {
                    if hit.is_some() {
                        if !z.items.is_empty() {
                            z.selected_item = Some(0);
                            z.dragging_item_idx = Some(0);
                        }
                        let mut cur = POINT { x: 0, y: 0 };
                        unsafe {
                            GetCursorPos(&mut cur);
                            SetCapture(hwnd);
                        }
                        reserve_max_fold_padding_for_drag(hwnd, z);
                        z.hover_pointer_active = false;
                        z.hover_pointer_nx = 0.0;
                        z.hover_pointer_ny = 0.0;
                        z.last_hover_frame_at = None;
                        z.dragging = true;
                        z.drag_moved = false;
                        z.last_drag_move_at = None;
                        z.drag_start_cursor = cur;
                        z.drag_start_logical = (z.layout.logical_x, z.layout.logical_y);
                        z.disarm_drag_settle_timer();
                        z.disarm_fold_anim_timer();
                        z.present_glass();
                        return (!z.items.is_empty(), false);
                    }
                    return (false, false);
                }

                match hit {
                    Some(SpatialHitTarget::ResizeEdge(_)) | Some(SpatialHitTarget::ResizeHandle) => {
                        let edge = hit
                            .and_then(SpatialHitTarget::resize_edge)
                            .unwrap_or(ResizeEdge::SE);
                        let mut cur = POINT { x: 0, y: 0 };
                        unsafe {
                            GetCursorPos(&mut cur);
                            SetCapture(hwnd);
                        }
                        z.hover_pointer_active = false;
                        z.hover_pointer_nx = 0.0;
                        z.hover_pointer_ny = 0.0;
                        z.last_hover_frame_at = None;
                        z.resizing = true;
                        z.resize_edge = edge;
                        z.resize_start_cursor = cur;
                        z.resize_start_cols = z.layout.bento_cols.max(1);
                        z.resize_start_rows = z.layout.bento_rows.max(1);
                        z.resize_start_layout = z.layout;
                        z.last_drag_move_at = None;
                        z.selected_item = None;
                        z.disarm_drag_settle_timer();
                        z.disarm_fold_anim_timer();
                        z.set_smooth_active(true);
                        z.set_canvas_drag_active(true);
                        z.present_glass();
                        (false, false)
                    }
                    Some(SpatialHitTarget::Header | SpatialHitTarget::BodyEmpty) => {
                        let mut cur = POINT { x: 0, y: 0 };
                        unsafe {
                            GetCursorPos(&mut cur);
                            SetCapture(hwnd);
                        }
                        if hit == Some(SpatialHitTarget::BodyEmpty) {
                            z.selected_item = None;
                        }
                        reserve_max_fold_padding_for_drag(hwnd, z);
                        z.hover_pointer_active = false;
                        z.hover_pointer_nx = 0.0;
                        z.hover_pointer_ny = 0.0;
                        z.last_hover_frame_at = None;
                        z.dragging = true;
                        z.drag_moved = false;
                        z.last_drag_move_at = None;
                        z.drag_start_cursor = cur;
                        z.drag_start_logical = (z.layout.logical_x, z.layout.logical_y);
                        z.disarm_drag_settle_timer();
                        z.disarm_fold_anim_timer();
                        z.present_glass();
                        (false, false)
                    }
                    Some(SpatialHitTarget::Item(idx)) => {
                        let mut cur = POINT { x: 0, y: 0 };
                        unsafe {
                            GetCursorPos(&mut cur);
                            SetCapture(hwnd);
                        }
                        z.hover_pointer_active = false;
                        z.hover_pointer_nx = 0.0;
                        z.hover_pointer_ny = 0.0;
                        z.last_hover_frame_at = None;
                        z.selected_item = Some(idx);
                        z.drag_item_pending = Some(idx);
                        z.dragging_item_idx = None;
                        z.drag_moved = false;
                        z.drag_start_cursor = cur;
                        z.present_glass();
                        (true, false)
                    }
                    None => (false, false),
                }
            })
            .unwrap_or((false, false));
            if clear_others {
                clear_all_other_selections(hwnd);
            }
            if focus_card {
                unsafe {
                    SetForegroundWindow(hwnd);
                    SetFocus(hwnd);
                }
            }
            0
        }
        WM_LBUTTONDBLCLK => {
            let lx = (lparam & 0xFFFF) as i16 as f32;
            let ly = ((lparam >> 16) & 0xFFFF) as i16 as f32;
            let launch_item = with_spatial_zone(hwnd, |z| {
                if let Some(SpatialHitTarget::Item(idx)) = z.hit_test_client(lx, ly) {
                    z.selected_item = Some(idx);
                    z.items.get(idx).cloned()
                } else {
                    None
                }
            })
            .flatten();
            if let Some(item) = launch_item {
                launch_spatial_item(&item);
            }
            0
        }
        WM_LBUTTONUP => {
            enum LButtonUpAction {
                None,
                CommitZoneFreeRect {
                    zone_id: String,
                    free_x: f64,
                    free_y: f64,
                    free_w: f64,
                    free_h: f64,
                    fallback_bento: (ZoneWing, i32, i32, i32, i32),
                    host_hwnd: usize,
                },
                CommitItemDrop {
                    source: BentoDragItemSource,
                    exclude_self: bool,
                    card_origin: Option<(i32, i32)>,
                    tile_free_pos: Option<(f64, f64, (ZoneWing, i32, i32))>,
                    host_hwnd: usize,
                },
            }

            let action = with_spatial_zone(hwnd, |z| {
                if z.resizing {
                    z.resizing = false;
                    z.last_drag_move_at = None;
                    z.sync_sig = 0;
                    z.set_canvas_drag_active(false);
                    z.set_smooth_active(false);
                    let changed = z.layout.logical_x != z.resize_start_layout.logical_x
                        || z.layout.logical_y != z.resize_start_layout.logical_y
                        || z.layout.logical_w != z.resize_start_layout.logical_w
                        || z.layout.logical_h != z.resize_start_layout.logical_h;
                    let dx = z.dpi_x() as f64;
                    let dy = z.dpi_y() as f64;
                    let free_x = ((z.layout.logical_x - z.metrics.work_left) as f64) / dx;
                    let free_y = ((z.layout.logical_y - z.metrics.work_top) as f64) / dy;
                    let free_w = (z.layout.logical_w as f64) / dx;
                    let free_h = (z.layout.logical_h as f64) / dy;
                    let (fb_wing, fb_col, fb_row) = snap_screen_point_to_nearest_bento_cell(
                        z.layout.logical_x as f32,
                        z.layout.logical_y as f32,
                        z.layout.bento_cols.max(1),
                        z.layout.bento_rows.max(1),
                        &z.grid_metrics,
                    );
                    z.zone.free_x = Some(free_x);
                    z.zone.free_y = Some(free_y);
                    z.zone.free_w = Some(free_w);
                    z.zone.free_h = Some(free_h);
                    z.zone.bento_wing = fb_wing.as_config_str().to_string();
                    z.zone.bento_col = fb_col;
                    z.zone.bento_row = fb_row;
                    z.zone.bento_cols = z.layout.bento_cols.max(1);
                    z.zone.bento_rows = z.layout.bento_rows.max(1);
                    z.zone.custom_position = true;
                    desktop_layout::upsert_obstacle_for_page(
                        &z.obstacle_id(),
                        SurfaceKind::SpatialZone,
                        RectF::new(
                            z.layout.logical_x as f32,
                            z.layout.logical_y as f32,
                            z.layout.logical_w as f32,
                            z.layout.logical_h as f32,
                        ),
                        Some(z.page_index),
                    );
                    z.present_glass();
                    if changed {
                        return LButtonUpAction::CommitZoneFreeRect {
                            zone_id: z.zone.id.clone(),
                            free_x,
                            free_y,
                            free_w,
                            free_h,
                            fallback_bento: (
                                fb_wing,
                                fb_col,
                                fb_row,
                                z.layout.bento_cols.max(1),
                                z.layout.bento_rows.max(1),
                            ),
                            host_hwnd: z.host_hwnd,
                        };
                    }
                    return LButtonUpAction::None;
                }

                if z.drag_item_pending.take().is_some() {
                    z.drag_moved = false;
                    z.set_canvas_drag_active(false);
                    return LButtonUpAction::None;
                }

                if let Some(idx) = z.dragging_item_idx.take() {
                    let is_single_tile = z.layout.card_kind == BentoCardKind::SingleTile;
                    let moved = z.drag_moved;
                    z.dragging = false;
                    z.drag_moved = false;
                    z.last_drag_move_at = None;
                    if moved {
                        z.sync_sig = 0;
                    }
                    z.disarm_drag_settle_timer();
                    z.set_canvas_drag_active(false);
                    z.set_smooth_active(false);
                    if !moved {
                        z.present_glass();
                        return LButtonUpAction::None;
                    }
                    let mut tile_free_pos = None;
                    if is_single_tile {
                        let work_area = RectF::new(
                            z.metrics.work_left as f32,
                            z.metrics.work_top as f32,
                            z.metrics.work_w as f32,
                            z.metrics.work_h as f32,
                        );
                        let surface_grid = desktop_layout::DesktopSurfaceGrid::from_work_area(
                            work_area,
                            z.dpi_x(),
                            z.dpi_y(),
                            desktop_layout::current_magnetic_gap_px() as f32,
                            z.dock_reserved_bottom_px.max(0) as f32,
                        );
                        let safe = surface_grid.safe_work_area();
                        let self_obs_id = z.obstacle_id();
                        let obstacles = desktop_layout::snapshot_obstacles(Some(&self_obs_id));
                        let avg_dpi = 0.5 * (z.dpi_x() + z.dpi_y());
                        let tight_gap = surface_grid.gap_x.min(surface_grid.gap_y).max(4.0 * avg_dpi);
                        let cur_rect = RectF::new(
                            z.layout.logical_x as f32,
                            z.layout.logical_y as f32,
                            z.layout.logical_w as f32,
                            z.layout.logical_h as f32,
                        );
                        let resolved = desktop_layout::resolve_non_overlapping_rect_tight(
                            cur_rect,
                            &obstacles,
                            safe,
                            tight_gap,
                        );
                        z.layout.logical_x = resolved.x.round() as i32;
                        z.layout.logical_y = resolved.y.round() as i32;
                        z.layout.wing = ZoneWing::Free;
                        z.docked_edges =
                            desktop_layout::collect_seams_and_docked(resolved, &obstacles, avg_dpi)
                                .1;
                        let fx = ((z.layout.logical_x - z.metrics.work_left) as f64)
                            / (z.dpi_x() as f64);
                        let fy = ((z.layout.logical_y - z.metrics.work_top) as f64)
                            / (z.dpi_y() as f64);
                        let fb = snap_screen_point_to_nearest_bento_cell(
                            z.layout.logical_x as f32,
                            z.layout.logical_y as f32,
                            1,
                            1,
                            &z.grid_metrics,
                        );
                        z.zone.free_x = Some(fx);
                        z.zone.free_y = Some(fy);
                        desktop_layout::upsert_obstacle_for_page(
                            &z.obstacle_id(),
                            SurfaceKind::SingleTile,
                            RectF::new(
                                z.layout.logical_x as f32,
                                z.layout.logical_y as f32,
                                z.layout.logical_w as f32,
                                z.layout.logical_h as f32,
                            ),
                            Some(z.page_index),
                        );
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
                        z.fold_matrix_applied = false;
                        unsafe {
                            SetWindowPos(
                                hwnd,
                                null_mut(),
                                z.layout.logical_x - pad_x,
                                z.layout.logical_y - pad_y,
                                z.layout.logical_w + pad_x * 2,
                                z.layout.logical_h + pad_y * 2,
                                SWP_NOZORDER | SWP_NOACTIVATE,
                            );
                        }
                        tile_free_pos = Some((fx, fy, fb));
                    }
                    z.present_glass();
                    if let Some(item) = z.items.get(idx) {
                        return LButtonUpAction::CommitItemDrop {
                            source: BentoDragItemSource {
                                item_path: item.full_path.clone(),
                                item_label: item.label.clone(),
                                source_card_kind: z.layout.card_kind,
                                source_id: z.zone.id.clone(),
                                source_remaining_items: z.items.len().saturating_sub(1),
                            },
                            exclude_self: is_single_tile,
                            card_origin: if is_single_tile {
                                Some((z.layout.logical_x, z.layout.logical_y))
                            } else {
                                None
                            },
                            tile_free_pos,
                            host_hwnd: z.host_hwnd,
                        };
                    }
                    return LButtonUpAction::None;
                }

                if !z.dragging {
                    return LButtonUpAction::None;
                }
                let moved = z.drag_moved;
                z.dragging = false;
                z.drag_moved = false;
                z.last_drag_move_at = None;
                z.disarm_drag_settle_timer();
                z.set_canvas_drag_active(false);
                z.set_smooth_active(false);
                if !moved {
                    z.present_glass();
                    return LButtonUpAction::None;
                }
                z.sync_sig = 0;

                // Free-canvas drop: enforce tight zero-overlap at the user's exact drop position
                // without quantizing or jumping back to 78px coarse Bento cells.
                let work_area = RectF::new(
                    z.metrics.work_left as f32,
                    z.metrics.work_top as f32,
                    z.metrics.work_w as f32,
                    z.metrics.work_h as f32,
                );
                let surface_grid = desktop_layout::DesktopSurfaceGrid::from_work_area(
                    work_area,
                    z.dpi_x(),
                    z.dpi_y(),
                    desktop_layout::current_magnetic_gap_px() as f32,
                    z.dock_reserved_bottom_px.max(0) as f32,
                );
                let safe = surface_grid.safe_work_area();
                let self_obs_id = z.obstacle_id();
                let obstacles = desktop_layout::snapshot_obstacles(Some(&self_obs_id));
                let avg_dpi = 0.5 * (z.dpi_x() + z.dpi_y());
                let tight_gap = surface_grid.gap_x.min(surface_grid.gap_y).max(4.0 * avg_dpi);
                let cur_rect = RectF::new(
                    z.layout.logical_x as f32,
                    z.layout.logical_y as f32,
                    z.layout.logical_w as f32,
                    z.layout.logical_h as f32,
                );
                let resolved = desktop_layout::resolve_non_overlapping_rect_tight(
                    cur_rect,
                    &obstacles,
                    safe,
                    tight_gap,
                );
                z.layout.logical_x = resolved.x.round() as i32;
                z.layout.logical_y = resolved.y.round() as i32;
                z.layout.wing = ZoneWing::Free;
                z.docked_edges =
                    desktop_layout::collect_seams_and_docked(resolved, &obstacles, avg_dpi).1;
                z.refresh_inner_layout_in_place();

                let dx = z.dpi_x() as f64;
                let dy = z.dpi_y() as f64;
                let free_x = ((z.layout.logical_x - z.metrics.work_left) as f64) / dx;
                let free_y = ((z.layout.logical_y - z.metrics.work_top) as f64) / dy;
                let free_w = (z.layout.logical_w as f64) / dx;
                let free_h = (z.layout.logical_h as f64) / dy;
                let (fb_wing, fb_col, fb_row) = snap_screen_point_to_nearest_bento_cell(
                    z.layout.logical_x as f32,
                    z.layout.logical_y as f32,
                    z.layout.bento_cols.max(1),
                    z.layout.bento_rows.max(1),
                    &z.grid_metrics,
                );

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
                z.fold_matrix_applied = false;
                z.zone.free_x = Some(free_x);
                z.zone.free_y = Some(free_y);
                z.zone.free_w = Some(free_w);
                z.zone.free_h = Some(free_h);
                z.zone.bento_wing = fb_wing.as_config_str().to_string();
                z.zone.bento_col = fb_col;
                z.zone.bento_row = fb_row;
                z.zone.bento_cols = z.layout.bento_cols.max(1);
                z.zone.bento_rows = z.layout.bento_rows.max(1);
                z.zone.custom_position = true;
                let obs_kind = if z.layout.card_kind == BentoCardKind::SingleTile {
                    SurfaceKind::SingleTile
                } else {
                    SurfaceKind::SpatialZone
                };
                desktop_layout::upsert_obstacle_for_page(
                    &z.obstacle_id(),
                    obs_kind,
                    RectF::new(
                        z.layout.logical_x as f32,
                        z.layout.logical_y as f32,
                        z.layout.logical_w as f32,
                        z.layout.logical_h as f32,
                    ),
                    Some(z.page_index),
                );
                unsafe {
                    SetWindowPos(
                        hwnd,
                        null_mut(),
                        z.layout.logical_x - pad_x,
                        z.layout.logical_y - pad_y,
                        z.layout.logical_w + pad_x * 2,
                        z.layout.logical_h + pad_y * 2,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
                z.present_glass();
                LButtonUpAction::CommitZoneFreeRect {
                    zone_id: z.zone.id.clone(),
                    free_x,
                    free_y,
                    free_w,
                    free_h,
                    fallback_bento: (
                        fb_wing,
                        fb_col,
                        fb_row,
                        z.layout.bento_cols.max(1),
                        z.layout.bento_rows.max(1),
                    ),
                    host_hwnd: z.host_hwnd,
                }
            })
            .unwrap_or(LButtonUpAction::None);

            unsafe {
                ReleaseCapture();
            }
            drag_ghost::hide();
            desktop_layout::hide_magnetic_seams();
            SpatialZoneManager::set_active_drop_target(0, DropTargetHalo::None);

            match action {
                LButtonUpAction::None => {}
                LButtonUpAction::CommitZoneFreeRect {
                    zone_id,
                    free_x,
                    free_y,
                    free_w,
                    free_h,
                    fallback_bento,
                    host_hwnd,
                } => {
                    spawn_async_zone_free_rect_save(
                        zone_id,
                        free_x,
                        free_y,
                        free_w,
                        free_h,
                        fallback_bento,
                        host_hwnd,
                    );
                }
                LButtonUpAction::CommitItemDrop {
                    source,
                    exclude_self,
                    card_origin,
                    tile_free_pos,
                    host_hwnd,
                } => {
                    let mut cur = POINT { x: 0, y: 0 };
                    unsafe {
                        GetCursorPos(&mut cur);
                    }
                    let exclude_hwnd = if exclude_self { hwnd } else { null_mut() };
                    let target =
                        find_drop_target_at_screen_point(cur.x, cur.y, card_origin, exclude_hwnd);
                    if exclude_self
                        && !matches!(
                            target,
                            Some(BentoDropTarget::SingleTile { .. } | BentoDropTarget::MultiBox { .. })
                        )
                        && let Some((fx, fy, fb)) = tile_free_pos
                    {
                        spawn_async_pinned_tile_free_pos_save(
                            source.source_id,
                            source.item_path,
                            fx,
                            fy,
                            fb,
                            host_hwnd,
                        );
                    } else if let Some(target) = target {
                        spawn_async_bento_item_drop(source, target, host_hwnd);
                    } else if exclude_self && host_hwnd != 0 {
                        // Dropped outside wing grid: snap tile cleanly back on next sync
                        unsafe {
                            PostMessageW(host_hwnd as HWND, WM_HOST_SYNC_OVERLAYS, 0, 0);
                        }
                    }
                }
            }
            0
        }
        WM_CAPTURECHANGED => {
            let _ = with_spatial_zone(hwnd, |z| {
                let was_active = z.dragging
                    || z.resizing
                    || z.drag_item_pending.is_some()
                    || z.dragging_item_idx.is_some();
                z.dragging = false;
                z.drag_moved = false;
                z.resizing = false;
                z.last_drag_move_at = None;
                z.drag_item_pending = None;
                z.dragging_item_idx = None;
                z.disarm_drag_settle_timer();
                z.set_canvas_drag_active(false);
                z.set_smooth_active(false);
                if was_active {
                    z.sync_sig = 0;
                    z.present_glass();
                }
            });
            drag_ghost::hide();
            desktop_layout::hide_magnetic_seams();
            SpatialZoneManager::set_active_drop_target(0, DropTargetHalo::None);
            0
        }
        WM_MOUSEWHEEL => {
            let key_flags = wparam & 0xFFFF;
            let delta = ((wparam >> 16) & 0xFFFF) as i16;
            let edit_now = is_edit_mode();
            let ctrl_down = (key_flags & MK_CONTROL_MASK) != 0;
            let shift_down = (key_flags & MK_SHIFT_MASK) != 0;

            if shift_down && !ctrl_down && !edit_now {
                let host_hwnd = with_spatial_zone_ref(hwnd, |z| z.host_hwnd).unwrap_or(0);
                if super::pager::handle_shift_wheel_on_desktop(delta, host_hwnd) {
                    return 0;
                }
            }

            let current_global_icon_size = PENDING_WHEEL_ICON_SIZE
                .with(|c| c.get())
                .unwrap_or_else(|| SpatialZoneManager::current_visual().bento_icon_size);
            if let Some(stepped_size) =
                step_bento_icon_size_from_wheel(current_global_icon_size, delta, edit_now, ctrl_down)
            {
                if shift_down {
                    let save_info = with_spatial_zone(hwnd, |z| {
                        let cur_eff = z.effective_icon_size();
                        let next_size = step_bento_icon_size_from_wheel(cur_eff, delta, true, true)
                            .unwrap_or(cur_eff);
                        z.icon_size_override = next_size;
                        z.zone.bento_icon_size = next_size;
                        z.sync_sig = 0;
                        z.refresh_inner_layout_in_place();
                        z.present_glass();
                        let fallback_path = z
                            .items
                            .first()
                            .map(|it| it.full_path.clone())
                            .unwrap_or_default();
                        (
                            z.layout.card_kind == BentoCardKind::SingleTile,
                            z.zone.id.clone(),
                            fallback_path,
                            next_size,
                        )
                    });
                    if let Some((is_tile, target_id, fallback_path, next_size)) = save_info {
                        spawn_async_card_icon_size_save(is_tile, target_id, fallback_path, next_size);
                    }
                } else {
                    let host_hwnd = with_spatial_zone_ref(hwnd, |z| z.host_hwnd).unwrap_or(0);
                    let now = std::time::Instant::now();
                    let elapsed_ms = LAST_WHEEL_ICON_APPLY_AT
                        .with(|c| c.get())
                        .map(|t| now.saturating_duration_since(t).as_millis() as u64)
                        .unwrap_or(u64::MAX);
                    if elapsed_ms >= WHEEL_ICON_COALESCE_MS as u64 {
                        PENDING_WHEEL_ICON_SIZE.with(|c| c.set(None));
                        LAST_WHEEL_ICON_APPLY_AT.with(|c| c.set(Some(now)));
                        unsafe {
                            KillTimer(hwnd, TIMER_WHEEL_ICON_COALESCE_ID);
                        }
                        SpatialZoneManager::apply_live_spatial_update(
                            &LiveSpatialUpdate::IconSize(stepped_size),
                        );
                    } else {
                        let was_pending = PENDING_WHEEL_ICON_SIZE
                            .with(|c| c.replace(Some(stepped_size)).is_some());
                        if !was_pending {
                            let wait_ms = (WHEEL_ICON_COALESCE_MS as u64)
                                .saturating_sub(elapsed_ms)
                                .clamp(1, WHEEL_ICON_COALESCE_MS as u64)
                                as u32;
                            unsafe {
                                SetTimer(hwnd, TIMER_WHEEL_ICON_COALESCE_ID, wait_ms, None);
                            }
                        }
                    }
                    spawn_async_spatial_visual_patch(
                        SpatialVisualPatch {
                            bento_icon_size: Some(stepped_size),
                            ..Default::default()
                        },
                        host_hwnd,
                    );
                }
                return 0;
            }

            let _ = with_spatial_zone(hwnd, |z| {
                let max_s = compute_max_scroll_y(&z.layout, z.dpi_y(), z.items.len());
                if max_s <= 0.5 {
                    return;
                }
                let step = (z.layout.cell_h as f32 * 0.68).max(36.0);
                let next = (z.scroll_y - (delta as f32 / 120.0) * step).clamp(0.0, max_s);
                if (next - z.scroll_y).abs() > 0.25 {
                    z.scroll_y = next;
                    z.scroll_indicator_active = true;
                    unsafe {
                        SetTimer(
                            hwnd,
                            TIMER_SPATIAL_ZONE_SCROLL_HIDE_ID,
                            SPATIAL_ZONE_SCROLL_HIDE_MS,
                            None,
                        );
                    }
                    z.present_glass();
                }
            });
            0
        }
        WM_KEYDOWN_MSG => {
            let ctrl = unsafe { (GetKeyState(VK_CONTROL as i32) as u16 & 0x8000) != 0 };
            let shift = unsafe { (GetKeyState(VK_SHIFT as i32) as u16 & 0x8000) != 0 };
            let alt = unsafe { (GetKeyState(VK_MENU as i32) as u16 & 0x8000) != 0 };

            let resolve_target = || {
                with_spatial_zone(hwnd, |z| {
                    let target_idx = if z.layout.card_kind == BentoCardKind::SingleTile {
                        if z.items.is_empty() { None } else { Some(0) }
                    } else if let Some(sel) = z.selected_item {
                        Some(sel)
                    } else if let Some(SpatialHitTarget::Item(idx)) = z.hovered_target {
                        Some(idx)
                    } else {
                        None
                    };
                    let item = target_idx.and_then(|idx| z.items.get(idx).cloned())?;
                    Some((
                        item,
                        z.layout.card_kind == BentoCardKind::SingleTile,
                        z.zone.id.clone(),
                        z.host_hwnd,
                    ))
                })
                .flatten()
            };

            if wparam == VK_DELETE_KEY || (ctrl && !alt && wparam == b'D' as usize) {
                if let Some((item, is_single_tile, tile_id, host_hwnd)) = resolve_target()
                    && is_real_filesystem_item(&item)
                {
                    if shift {
                        spawn_delete_item_permanently(hwnd, item, is_single_tile, tile_id, host_hwnd);
                    } else {
                        spawn_delete_item_to_recycle_bin(
                            hwnd,
                            item,
                            is_single_tile,
                            tile_id,
                            host_hwnd,
                        );
                    }
                    return 0;
                }
            } else if ctrl && !shift && !alt && wparam == b'C' as usize {
                if let Some((item, _, _, _)) = resolve_target()
                    && is_real_filesystem_item(&item)
                {
                    let _ = copy_or_cut_spatial_item_to_clipboard(&item, false);
                    return 0;
                }
            } else if ctrl && !shift && !alt && wparam == b'X' as usize {
                if let Some((item, _, _, _)) = resolve_target()
                    && is_real_filesystem_item(&item)
                {
                    let _ = copy_or_cut_spatial_item_to_clipboard(&item, true);
                    return 0;
                }
            } else if ctrl && !shift && !alt && wparam == b'V' as usize {
                let host_hwnd = with_spatial_zone_ref(hwnd, |z| z.host_hwnd).unwrap_or(0);
                spawn_paste_clipboard_files_to_desktop(hwnd, host_hwnd);
                return 0;
            } else if !ctrl && !alt && wparam == VK_RETURN as usize {
                if let Some((item, _, _, _)) = resolve_target() {
                    launch_spatial_item(&item);
                    return 0;
                }
            } else if wparam == VK_F5 as usize {
                let host_hwnd = with_spatial_zone_ref(hwnd, |z| z.host_hwnd).unwrap_or(0);
                SpatialZoneManager::invalidate_scan();
                if host_hwnd != 0 {
                    unsafe {
                        PostMessageW(host_hwnd as HWND, WM_HOST_SYNC_OVERLAYS, 0, 0);
                    }
                }
                return 0;
            } else if wparam == VK_ESCAPE as usize {
                let _ = with_spatial_zone(hwnd, |z| {
                    if z.selected_item.take().is_some() {
                        z.present_glass();
                    }
                });
                return 0;
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_SYSKEYDOWN => {
            if wparam == VK_RETURN as usize {
                let prop_item = with_spatial_zone(hwnd, |z| {
                    let target_idx = if z.layout.card_kind == BentoCardKind::SingleTile {
                        if z.items.is_empty() { None } else { Some(0) }
                    } else if let Some(sel) = z.selected_item {
                        Some(sel)
                    } else if let Some(SpatialHitTarget::Item(idx)) = z.hovered_target {
                        Some(idx)
                    } else {
                        None
                    };
                    let item = target_idx.and_then(|idx| z.items.get(idx).cloned())?;
                    if is_real_filesystem_item(&item) {
                        Some(item)
                    } else {
                        None
                    }
                })
                .flatten();
                if let Some(item) = prop_item {
                    open_spatial_item_properties(hwnd, &item);
                    return 0;
                }
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_RBUTTONUP => {
            let lx = (lparam & 0xFFFF) as i16 as f32;
            let ly = ((lparam >> 16) & 0xFFFF) as i16 as f32;
            struct RClickCtx {
                menu_kind: ContextMenuKind,
                item_opt: Option<SpatialZoneItem>,
                zone: ZoneConfig,
                card_kind: BentoCardKind,
                wing: ZoneWing,
                bento_col: i32,
                bento_row: i32,
                total_cols: i32,
                max_rows: i32,
                remaining_after_remove: usize,
                host_hwnd: usize,
                glass: Option<Arc<NativeGlassLib>>,
                skin_code: u32,
                vis: ContextMenuVisualState,
            }
            let ctx = with_spatial_zone(hwnd, |z| {
                let hit = z.hit_test_client(lx, ly)?;
                let (menu_kind, item_opt) = if z.layout.card_kind == BentoCardKind::SingleTile {
                    let it = z.items.first().cloned();
                    if it.is_some() {
                        z.selected_item = Some(0);
                        z.present_glass();
                    }
                    (ContextMenuKind::SingleTile, it)
                } else {
                    match hit {
                        SpatialHitTarget::Item(idx) => {
                            z.selected_item = Some(idx);
                            z.present_glass();
                            (ContextMenuKind::BoxItem, z.items.get(idx).cloned())
                        }
                        SpatialHitTarget::Header
                        | SpatialHitTarget::BodyEmpty
                        | SpatialHitTarget::ResizeHandle
                        | SpatialHitTarget::ResizeEdge(_) => (ContextMenuKind::BoxChrome, None),
                    }
                };
                let has_real_file_item = item_opt.as_ref().is_some_and(is_real_filesystem_item);
                Some(RClickCtx {
                    menu_kind,
                    item_opt,
                    zone: z.zone.clone(),
                    card_kind: z.layout.card_kind,
                    wing: z.layout.wing,
                    bento_col: z.layout.bento_col,
                    bento_row: z.layout.bento_row,
                    total_cols: z.grid_metrics.total_cols.max(BENTO_WING_COLS),
                    max_rows: z.grid_metrics.max_rows.max(1),
                    remaining_after_remove: z.items.len().saturating_sub(1),
                    host_hwnd: z.host_hwnd,
                    glass: z.glass.clone(),
                    skin_code: encode_zone_skin_code(&z.zone_frame_style).max(0) as u32,
                    vis: ContextMenuVisualState {
                        is_single_tile: z.layout.card_kind == BentoCardKind::SingleTile,
                        has_real_file_item,
                        card_icon_override: z.icon_size_override,
                        global_icon_size: z.visual.bento_icon_size,
                        fold_angle_deg: if z.fold_cfg.enabled {
                            z.fold_cfg.max_angle_deg
                        } else {
                            0.0
                        },
                        card_header_mode: z.zone.bento_header_mode.clone(),
                        global_show_headers: z.visual.bento_show_card_headers,
                        card_corner_radius: z.visual.bento_card_corner_radius,
                        pages_enabled: super::pager::DesktopPagerManager::is_enabled(),
                        page_count: super::pager::DesktopPagerManager::page_count(),
                        current_page: z.page_index,
                        page_names: super::pager::DesktopPagerManager::page_names(),
                    },
                })
            })
            .flatten();

            if let Some(c) = ctx {
                if matches!(c.menu_kind, ContextMenuKind::SingleTile | ContextMenuKind::BoxItem) {
                    clear_all_other_selections(hwnd);
                }
                let glass = c
                    .glass
                    .clone()
                    .or_else(|| NativeGlassLib::try_load().map(Arc::new));
                let cmd = match glass.as_ref() {
                    Some(g) => show_spatial_zone_context_menu(g, c.skin_code, c.menu_kind, &c.vis),
                    None => 0,
                };
                match cmd {
                    CTX_TOGGLE_BENTO_EDIT => {
                        if c.host_hwnd != 0 {
                            unsafe {
                                PostMessageW(
                                    c.host_hwnd as HWND,
                                    WM_HOST_TOGGLE_BENTO_EDIT,
                                    0,
                                    0,
                                );
                            }
                        } else {
                            let _ = toggle_edit_mode();
                        }
                    }
                    CTX_OPEN_VISUAL_TUNER => {
                        if !is_edit_mode() {
                            if c.host_hwnd != 0 {
                                unsafe {
                                    PostMessageW(
                                        c.host_hwnd as HWND,
                                        WM_HOST_TOGGLE_BENTO_EDIT,
                                        0,
                                        0,
                                    );
                                }
                            } else {
                                let _ = set_edit_mode(true);
                            }
                        }
                    }
                    CTX_CARD_ICON_AUTO | CTX_CARD_ICON_26 | CTX_CARD_ICON_34
                    | CTX_CARD_ICON_40 | CTX_CARD_ICON_46 => {
                        let new_size = match cmd {
                            CTX_CARD_ICON_26 => 26,
                            CTX_CARD_ICON_34 => 34,
                            CTX_CARD_ICON_40 => 40,
                            CTX_CARD_ICON_46 => 46,
                            _ => 0,
                        };
                        let _ = with_spatial_zone(hwnd, |z| {
                            z.icon_size_override = new_size;
                            z.zone.bento_icon_size = new_size;
                            z.sync_sig = 0;
                            z.refresh_inner_layout_in_place();
                            z.present_glass();
                        });
                        let fallback_path = c
                            .item_opt
                            .as_ref()
                            .map(|it| it.full_path.clone())
                            .unwrap_or_default();
                        spawn_async_card_icon_size_save(
                            c.card_kind == BentoCardKind::SingleTile,
                            c.zone.id.clone(),
                            fallback_path,
                            new_size,
                        );
                    }
                    CTX_GLOBAL_ICON_26 | CTX_GLOBAL_ICON_34 | CTX_GLOBAL_ICON_40
                    | CTX_GLOBAL_ICON_46 => {
                        let new_size = match cmd {
                            CTX_GLOBAL_ICON_26 => 26,
                            CTX_GLOBAL_ICON_40 => 40,
                            CTX_GLOBAL_ICON_46 => 46,
                            _ => 34,
                        };
                        SpatialZoneManager::apply_live_spatial_update(
                            &LiveSpatialUpdate::IconSize(new_size),
                        );
                        spawn_async_spatial_visual_patch(
                            SpatialVisualPatch {
                                bento_icon_size: Some(new_size),
                                ..Default::default()
                            },
                            c.host_hwnd,
                        );
                    }
                    CTX_FOLD_ANGLE_0 | CTX_FOLD_ANGLE_8 | CTX_FOLD_ANGLE_10
                    | CTX_FOLD_ANGLE_14 | CTX_FOLD_ANGLE_18 => {
                        let new_angle = match cmd {
                            CTX_FOLD_ANGLE_0 => 0.0,
                            CTX_FOLD_ANGLE_8 => 8.0,
                            CTX_FOLD_ANGLE_14 => 14.0,
                            CTX_FOLD_ANGLE_18 => 18.0,
                            _ => 10.0,
                        };
                        SpatialZoneManager::apply_live_spatial_update(
                            &LiveSpatialUpdate::MaxAngle(new_angle),
                        );
                        spawn_async_spatial_visual_patch(
                            SpatialVisualPatch {
                                spatial_fold_max_angle: Some(new_angle),
                                ..Default::default()
                            },
                            c.host_hwnd,
                        );
                    }
                    CTX_CARD_HEADER_INHERIT | CTX_CARD_HEADER_SHOW | CTX_CARD_HEADER_HIDE => {
                        let new_mode = match cmd {
                            CTX_CARD_HEADER_SHOW => "show",
                            CTX_CARD_HEADER_HIDE => "hide",
                            _ => "inherit",
                        };
                        let _ = with_spatial_zone(hwnd, |z| {
                            z.zone.bento_header_mode = new_mode.to_string();
                            z.sync_sig = 0;
                            z.refresh_inner_layout_in_place();
                            z.present_glass();
                        });
                        spawn_async_card_header_mode_save(c.zone.id.clone(), new_mode.to_string());
                    }
                    CTX_GLOBAL_SHOW_HEADERS => {
                        let next_show = !c.vis.global_show_headers;
                        SpatialZoneManager::apply_live_spatial_update(
                            &LiveSpatialUpdate::ShowCardHeaders(next_show),
                        );
                        spawn_async_spatial_visual_patch(
                            SpatialVisualPatch {
                                bento_show_card_headers: Some(next_show),
                                ..Default::default()
                            },
                            c.host_hwnd,
                        );
                    }
                    CTX_CORNER_ROUNDED | CTX_CORNER_SOFT | CTX_CORNER_SHARP => {
                        let new_r = match cmd {
                            CTX_CORNER_SHARP => 0,
                            CTX_CORNER_SOFT => 8,
                            _ => 18,
                        };
                        SpatialZoneManager::apply_live_spatial_update(
                            &LiveSpatialUpdate::CornerRadius(new_r),
                        );
                        spawn_async_spatial_visual_patch(
                            SpatialVisualPatch {
                                bento_card_corner_radius: Some(new_r),
                                ..Default::default()
                            },
                            c.host_hwnd,
                        );
                    }
                    CTX_ITEM_OPEN => {
                        if let Some(it) = c.item_opt.as_ref() {
                            launch_spatial_item(it);
                        }
                    }
                    CTX_ITEM_REVEAL => {
                        if let Some(it) = c.item_opt.as_ref() {
                            reveal_spatial_item(it);
                        }
                    }
                    CTX_ITEM_COPY => {
                        if let Some(it) = c.item_opt.as_ref() {
                            let _ = copy_or_cut_spatial_item_to_clipboard(it, false);
                        }
                    }
                    CTX_ITEM_CUT => {
                        if let Some(it) = c.item_opt.as_ref() {
                            let _ = copy_or_cut_spatial_item_to_clipboard(it, true);
                        }
                    }
                    CTX_ITEM_PASTE_DESKTOP => {
                        spawn_paste_clipboard_files_to_desktop(hwnd, c.host_hwnd);
                    }
                    CTX_ITEM_DELETE => {
                        if let Some(it) = c.item_opt {
                            spawn_delete_item_to_recycle_bin(
                                hwnd,
                                it,
                                c.card_kind == BentoCardKind::SingleTile,
                                c.zone.id.clone(),
                                c.host_hwnd,
                            );
                        }
                    }
                    CTX_ITEM_DELETE_PERMANENT => {
                        if let Some(it) = c.item_opt {
                            spawn_delete_item_permanently(
                                hwnd,
                                it,
                                c.card_kind == BentoCardKind::SingleTile,
                                c.zone.id.clone(),
                                c.host_hwnd,
                            );
                        }
                    }
                    CTX_ITEM_PROPERTIES => {
                        if let Some(it) = c.item_opt.as_ref() {
                            open_spatial_item_properties(hwnd, it);
                        }
                    }
                    CTX_ITEM_NATIVE_MENU => {
                        if let Some(it) = c.item_opt.as_ref() {
                            show_windows_native_context_menu(
                                hwnd,
                                it,
                                c.card_kind == BentoCardKind::SingleTile,
                                c.zone.id.clone(),
                                c.host_hwnd,
                            );
                        }
                    }
                    CTX_TILE_UNPIN => {
                        let tile_id = c.zone.id.clone();
                        let item_path = c
                            .item_opt
                            .as_ref()
                            .map(|it| it.full_path.clone())
                            .unwrap_or_default();
                        let host_hwnd = c.host_hwnd;
                        thread::spawn(move || {
                            let _guard = SPATIAL_ZONE_SAVE_LOCK.lock();
                            let _ = persist_unpin_single_tile(None, &tile_id, &item_path);
                            SpatialZoneManager::invalidate_scan();
                            crate::ipc::notify_console_host_refresh("zones");
                            if host_hwnd != 0 {
                                unsafe {
                                    PostMessageW(host_hwnd as HWND, WM_HOST_SYNC_OVERLAYS, 0, 0);
                                }
                            }
                        });
                    }
                    CTX_ITEM_TEAR_OFF => {
                        if let Some(it) = c.item_opt {
                            let (free_wing, free_col, free_row) =
                                find_first_free_bento_cell(c.wing);
                            let source = BentoDragItemSource {
                                item_path: it.full_path,
                                item_label: it.label,
                                source_card_kind: c.card_kind,
                                source_id: c.zone.id,
                                source_remaining_items: c.remaining_after_remove,
                            };
                            spawn_async_bento_item_drop(
                                source,
                                BentoDropTarget::EmptyCell {
                                    wing: free_wing,
                                    col: free_col,
                                    row: free_row,
                                },
                                c.host_hwnd,
                            );
                        }
                    }
                    CTX_MORPH_4X1 | CTX_MORPH_2X2 | CTX_MORPH_1X4 | CTX_MORPH_4X2_LIST
                    | CTX_MORPH_4X3_GRID => {
                        let (cols, rows, view_mode) = match cmd {
                            CTX_MORPH_4X1 => (4, 1, "icons"),
                            CTX_MORPH_2X2 => (2, 2, "grid"),
                            CTX_MORPH_1X4 => (1, 4, "icons"),
                            CTX_MORPH_4X2_LIST => (4, 2, "list"),
                            _ => (4, 3, "grid"),
                        };
                        let clamped_rows = rows.min(c.max_rows);
                        let max_col = if c.wing == ZoneWing::Free {
                            (c.total_cols - cols).max(0)
                        } else {
                            (BENTO_WING_COLS - cols).max(0)
                        };
                        let col = c.bento_col.clamp(0, max_col);
                        let row = c.bento_row.clamp(0, (c.max_rows - clamped_rows).max(0));
                        spawn_async_zone_bento_spec_save(
                            c.zone.id,
                            c.wing,
                            col,
                            row,
                            cols,
                            clamped_rows,
                            view_mode,
                            c.host_hwnd,
                        );
                    }
                    CTX_MORPH_AUTO_RESET => {
                        let mut reset_zone = c.zone;
                        reset_zone.custom_position = false;
                        reset_zone.bento_wing = String::new();
                        reset_zone.bento_col = -1;
                        reset_zone.bento_row = -1;
                        reset_zone.bento_cols = 0;
                        reset_zone.bento_rows = 0;
                        reset_zone.bento_view_mode = "auto".to_string();
                        reset_zone.free_x = None;
                        reset_zone.free_y = None;
                        reset_zone.free_w = None;
                        reset_zone.free_h = None;
                        let host_hwnd = c.host_hwnd;
                        thread::spawn(move || {
                            let _guard = SPATIAL_ZONE_SAVE_LOCK.lock();
                            let _ = upsert_manual_bento_zone_to_config(None, &reset_zone);
                            crate::ipc::notify_console_host_refresh("zones");
                            if host_hwnd != 0 {
                                unsafe {
                                    PostMessageW(host_hwnd as HWND, WM_HOST_SYNC_OVERLAYS, 0, 0);
                                }
                            }
                        });
                    }
                    CTX_ITEM_REFRESH | CTX_ZONE_REFRESH => {
                        SpatialZoneManager::invalidate_scan();
                        if c.host_hwnd != 0 {
                            unsafe {
                                PostMessageW(c.host_hwnd as HWND, WM_HOST_SYNC_OVERLAYS, 0, 0);
                            }
                        }
                    }
                    CTX_ZONE_SETTINGS => {
                        crate::ipc::open_console_tab_on_demand(0);
                    }
                    cmd if (CTX_MOVE_TO_PAGE_BASE
                        ..CTX_MOVE_TO_PAGE_BASE + super::pager::MAX_DESKTOP_PAGES as u32)
                        .contains(&cmd) =>
                    {
                        let target_page = (cmd - CTX_MOVE_TO_PAGE_BASE) as u8;
                        super::pager::DesktopPagerManager::move_zone_or_tile_to_page(
                            &c.zone.id,
                            c.card_kind == BentoCardKind::SingleTile,
                            target_page,
                            c.host_hwnd,
                        );
                    }
                    _ => {}
                }
            }
            0
        }
        WM_DESTROY => {
            let _ = with_spatial_zone(hwnd, |z| {
                z.dragging = false;
                z.drag_moved = false;
                z.resizing = false;
                z.drag_item_pending = None;
                z.dragging_item_idx = None;
                z.drop_halo = DropTargetHalo::None;
                z.zone_hovered = false;
                z.disarm_drag_settle_timer();
                z.disarm_fold_anim_timer();
                z.disarm_scroll_hide_timer();
                z.set_canvas_drag_active(false);
                z.set_smooth_active(false);
            });
            drag_ghost::hide();
            desktop_layout::hide_magnetic_seams();
            SpatialZoneManager::set_active_drop_target(0, DropTargetHalo::None);
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
