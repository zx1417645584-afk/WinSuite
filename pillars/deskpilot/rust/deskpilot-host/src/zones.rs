//! DirectComposition GPU optical Liquid Glass desktop zone frames owned directly by `deskpilot-host`,
//! backed by pure-Rust `deskpilot-glass` + single reusable 24px optical Liquid Glass drag handle,
//! grid-snap Ghost preview, atomic `BeginDeferWindowPos`/`DeferWindowPos`/`EndDeferWindowPos`,
//! `SysListView32` icon migration (`move_desktop_icons`), and lossless `config.json` persistence.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use deskpilot_glass::{
    OverlayBitmapLayer, OverlayPrimitive, OverlayRichText, OverlayRoundedRect, OverlayTextAlign,
    PrismaticRimParams, SpatialPose,
};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::ValidateRect;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    BeginDeferWindowPos, CreateWindowExW, DeferWindowPos, DefWindowProcW, DestroyWindow,
    EndDeferWindowPos, GetClassNameW, GetCursorPos, KillTimer, LoadCursorW,
    PostMessageW, RegisterClassExW, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SetTimer, SetWindowPos, ShowWindow, WindowFromPoint,
    WM_DESTROY, WM_ERASEBKGND, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WM_SETCURSOR,
    WM_TIMER, WNDCLASSEXW, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW,
    WS_EX_TRANSPARENT, WS_POPUP, SetCursor,
};

use crate::config::{
    DesktopGridMetrics, HostConfig, ZoneConfig, ZonePixelRect, compute_single_zone_pixel_rect,
    count_icons_in_zone, find_desktop_listview,
    save_zone_grid_to_config,
};
use crate::desktop::{
    apply_desktop_overlay_guards, handle_desktop_overlay_poschanging, resolve_above_desktop_anchor,
    to_wide_z,
};
use crate::desktop_snapshot::{self, DiskDesktopItem};
use crate::glass::{DpZoneRenderSpec, NativeGlassLib, encode_zone_skin_code, parse_hex_argb};
use crate::smtc::{DesktopIconPos, NativeCoreSmtc};

const IDC_SIZEALL: *const u16 = 32646 as *const u16;
const TIMER_ZONE_PROBE_ID: usize = 0x8101;
const TIMER_ZONE_DRAG_ID: usize = 0x8102;
const ZONE_DRAG_FRAME_MS: u32 = 8;
const ZONE_SNAP_DURATION_MS: f64 = 145.0;
const WM_HOST_SYNC_OVERLAYS: u32 = 0x8000 + 0x203;
const WM_MOUSEACTIVATE: u32 = 0x0021;
const MA_NOACTIVATE: isize = 3;
const WM_SYSCOMMAND: u32 = 0x0112;
const SC_MINIMIZE: usize = 0xF020;
const WM_WINDOWPOSCHANGING: u32 = 0x0046;
const WM_CAPTURECHANGED: u32 = 0x0215;

static LAST_ZONE_HOST_HWND: AtomicUsize = AtomicUsize::new(0);

struct ActiveZoneHost {
    host_handle: *mut c_void,
    config: ZoneConfig,
    rect: ZonePixelRect,
}

#[derive(Clone)]
struct ZoneDragTarget {
    host_handle: *mut c_void,
    frame_hwnd: HWND,
    config: ZoneConfig,
    rect: ZonePixelRect,
}

/// Computes `(snapped_col, snapped_row)` clamped to valid desktop work-area grid bounds.
pub fn compute_snapped_zone_cell(
    start_col: i32,
    start_row: i32,
    cols: i32,
    rows: i32,
    dx_px: i32,
    dy_px: i32,
    metrics: &DesktopGridMetrics,
) -> (i32, i32) {
    let cw = metrics.cell_w.max(32);
    let ch = metrics.cell_h.max(32);
    let total_cols = (metrics.work_w / cw).max(1);
    let total_rows = (metrics.work_h / ch).max(1);
    let max_col = (total_cols - cols.max(1)).max(0);
    let max_row = (total_rows - rows.max(1)).max(0);
    let new_col = (start_col + ((dx_px as f64) / (cw as f64)).round() as i32).clamp(0, max_col);
    let new_row = (start_row + ((dy_px as f64) / (ch as f64)).round() as i32).clamp(0, max_row);
    (new_col, new_row)
}

fn zones_overlap_cells(c1: i32, r1: i32, w1: i32, h1: i32, c2: i32, r2: i32, w2: i32, h2: i32) -> bool {
    c1 < c2 + w2 && c1 + w1 > c2 && r1 < r2 + h2 && r1 + h1 > r2
}

fn cubic_ease_out(t: f64) -> f64 {
    let clamped = t.clamp(0.0, 1.0);
    let inv = 1.0 - clamped;
    1.0 - inv * inv * inv
}

/// Fast zero-allocation collision resolver operating on pre-cached `(start_col, start_row, cols, rows)` rects.
fn resolve_non_overlapping_from_cells(
    desired_col: i32,
    desired_row: i32,
    cols: i32,
    rows: i32,
    other_cells: &[(i32, i32, i32, i32)],
    metrics: &DesktopGridMetrics,
    _dock_reserved_bottom_px: i32,
) -> (i32, i32) {
    let cw = metrics.cell_w.max(32);
    let ch = metrics.cell_h.max(32);
    let total_cols = (metrics.work_w / cw).max(1);
    let usable_h = metrics.work_h.max(ch);
    let total_rows = (usable_h / ch).max(1);
    let w1 = cols.max(1);
    let h1 = rows.max(1);
    let max_col = (total_cols - w1).max(0);
    let max_row = (total_rows - h1).max(0);
    let dc = desired_col.clamp(0, max_col);
    let dr = desired_row.clamp(0, max_row);

    let collides = |c: i32, r: i32| -> bool {
        other_cells
            .iter()
            .any(|&(c2, r2, w2, h2)| zones_overlap_cells(c, r, w1, h1, c2, r2, w2, h2))
    };

    if !collides(dc, dr) {
        return (dc, dr);
    }
    let mut best: Option<(i32, i32, i32)> = None;
    for r in 0..=max_row {
        for c in 0..=max_col {
            if !collides(c, r) {
                let dist = (c - dc).abs() + (r - dr).abs();
                if best.is_none_or(|(_, _, bd)| dist < bd) {
                    best = Some((c, r, dist));
                }
            }
        }
    }
    best.map(|(c, r, _)| (c, r)).unwrap_or((dc, dr))
}

/// Resolves a collision-free `(col, row)` near `(desired_col, desired_row)` avoiding other zones
/// and respecting bottom Dock safe margin.
#[allow(dead_code)]
pub fn resolve_non_overlapping_zone_cell(
    moving_id: &str,
    desired_col: i32,
    desired_row: i32,
    cols: i32,
    rows: i32,
    all_zones: &[ZoneConfig],
    metrics: &DesktopGridMetrics,
    dock_reserved_bottom_px: i32,
) -> (i32, i32) {
    let other_cells: Vec<(i32, i32, i32, i32)> = all_zones
        .iter()
        .filter(|z| !z.id.eq_ignore_ascii_case(moving_id))
        .map(|z| (z.start_col, z.start_row, z.cols.max(1), z.rows.max(1)))
        .collect();
    resolve_non_overlapping_from_cells(
        desired_col,
        desired_row,
        cols,
        rows,
        &other_cells,
        metrics,
        dock_reserved_bottom_px,
    )
}

fn resolve_icon_disk_index(label: &str, disk_lookup: &HashMap<String, usize>) -> Option<usize> {
    let trimmed = label.trim();
    let lower = trimmed.to_lowercase();
    disk_lookup.get(&lower).copied().or_else(|| {
        std::path::Path::new(trimmed)
            .file_stem()
            .and_then(|s| s.to_str())
            .and_then(|st| disk_lookup.get(&st.trim().to_lowercase()).copied())
    })
}

fn is_icon_pinned_single_tile(
    label: &str,
    cfg: &HostConfig,
    disk_items: &[DiskDesktopItem],
    disk_lookup: &HashMap<String, usize>,
) -> bool {
    if cfg.pinned_single_tiles.is_empty() {
        return false;
    }
    if let Some(idx) = resolve_icon_disk_index(label, disk_lookup) {
        if cfg.is_pinned_single_tile(&disk_items[idx].full_path) {
            return true;
        }
    }
    let trimmed = label.trim();
    if trimmed.is_empty() {
        return false;
    }
    let vpath = format!("shell::virtual\\{}", trimmed);
    if cfg.is_pinned_single_tile(&vpath) {
        return true;
    }
    let direct_shell = format!("shell::{}", trimmed);
    cfg.is_pinned_single_tile(&direct_shell)
}

/// Resolves the canonical target zone index in `cfg.zones` for a desktop icon using the unified
/// disk-aware `desktop_snapshot` classifier (rules-only: `live_map = None` so arrange sorts by true rules).
fn classify_icon_target_zone(
    label: &str,
    cfg: &HostConfig,
    disk_items: &[DiskDesktopItem],
    disk_lookup: &HashMap<String, usize>,
) -> (usize, u8) {
    let trimmed = label.trim();
    let disk_opt = resolve_icon_disk_index(label, disk_lookup);

    let (target_zid, sort_kind) = if let Some(idx) = disk_opt {
        let item = &disk_items[idx];
        let zid = desktop_snapshot::classify_desktop_entry(
            &item.full_path,
            &item.file_name,
            &item.display_label,
            item.is_dir,
            &cfg.zones,
            &cfg.manual_zone_overrides,
            None,
        );
        let kind = if !item.is_dir && desktop_snapshot::is_desktop_app_ext(&item.ext) {
            0u8
        } else if item.is_dir {
            1u8
        } else {
            2u8
        };
        (zid, kind)
    } else {
        let vpath = format!("shell::virtual\\{}", trimmed);
        let zid = desktop_snapshot::classify_desktop_entry(
            &vpath,
            trimmed,
            trimmed,
            false,
            &cfg.zones,
            &cfg.manual_zone_overrides,
            None,
        );
        (zid, 0u8)
    };

    let zone_idx = cfg
        .zones
        .iter()
        .position(|z| z.id.eq_ignore_ascii_case(&target_zid))
        .or_else(|| cfg.zones.iter().position(|z| z.id.eq_ignore_ascii_case("tools")))
        .or_else(|| cfg.zones.iter().position(|z| !z.id.eq_ignore_ascii_case("system")))
        .unwrap_or(0);
    (zone_idx, sort_kind)
}

/// Pure, cross-PC adaptive planner for `arrange_icons_into_zones`:
/// - Clamps zone rects into live `metrics` work-area grid bounds (`total_cols x total_rows`)
/// - Classifies every live icon via unified `desktop_snapshot` rules (`ManualZoneOverrides` -> native system ->
///   `.lnk`/PE metadata/`.url`/folder contents -> `Keywords` -> `Extensions` -> fallback)
/// - Deterministically sorts inside each zone (apps/shortcuts -> folders -> other files, alphabetically)
/// - Gently expands `auto_size` zones in-place within screen bounds without colliding with other zones
/// - Places remaining overflow icons cleanly outside all zones & header-guard rows (avoiding Row 0 top-center band)
pub fn plan_icon_zone_arrangement(
    cfg: &HostConfig,
    metrics: &DesktopGridMetrics,
    live_icons: &[DesktopIconPos],
    disk_items: &[DiskDesktopItem],
    disk_lookup: &HashMap<String, usize>,
    only_unplaced: bool,
) -> Vec<(i32, i32, i32)> {
    if cfg.zones.is_empty() || live_icons.is_empty() || metrics.cell_w <= 0 || metrics.cell_h <= 0 {
        return Vec::new();
    }

    let cw = metrics.cell_w;
    let ch = metrics.cell_h;
    let total_cols = (metrics.work_w / cw).max(1);
    let total_rows = (metrics.work_h / ch).max(1);

    // 1. Clamp every zone cleanly into the current monitor's live grid bounds
    let mut eff_zones: Vec<(i32, i32, i32, i32)> = cfg
        .zones
        .iter()
        .map(|z| {
            let cols = z.cols.max(1).min(total_cols);
            let rows = z.rows.max(1).min(total_rows);
            let sc = z.start_col.clamp(0, (total_cols - cols).max(0));
            let sr = z.start_row.clamp(0, (total_rows - rows).max(0));
            (sc, sr, cols, rows)
        })
        .collect();

    let mut occupied: HashSet<(i32, i32)> = HashSet::new();
    let mut fixed_in_zone: Vec<usize> = vec![0; eff_zones.len()];
    let mut grouped: Vec<Vec<(&DesktopIconPos, u8)>> = vec![Vec::new(); eff_zones.len()];

    for ic in live_icons {
        let col = (((ic.x - metrics.grid_origin_x) as f32) / (cw as f32)).round() as i32;
        let row = (((ic.y - metrics.grid_origin_y) as f32) / (ch as f32)).round() as i32;
        let existing_zi = eff_zones.iter().position(|&(sc, sr, cols, rows)| {
            col >= sc && col < sc + cols && row >= sr && row < sr + rows
        });
        if is_icon_pinned_single_tile(&ic.label, cfg, disk_items, disk_lookup) {
            if (0..total_cols).contains(&col) && (0..total_rows).contains(&row) {
                if occupied.insert((col, row)) {
                    if let Some(zi) = existing_zi {
                        fixed_in_zone[zi] += 1;
                    }
                }
            }
            continue;
        }
        if only_unplaced {
            if let Some(zi) = existing_zi {
                if !occupied.contains(&(col, row)) {
                    occupied.insert((col, row));
                    fixed_in_zone[zi] += 1;
                    continue;
                }
            }
        }
        let (zi, sort_kind) = classify_icon_target_zone(&ic.label, cfg, disk_items, disk_lookup);
        grouped[zi].push((ic, sort_kind));
    }

    if grouped.iter().all(|g| g.is_empty()) {
        return Vec::new();
    }

    // 2. Deterministic ordering within every zone (apps -> folders -> other files, then alphabetical)
    for g in &mut grouped {
        g.sort_by(|(a, ka), (b, kb)| {
            ka.cmp(kb)
                .then_with(|| a.label.to_lowercase().cmp(&b.label.to_lowercase()))
                .then_with(|| a.index.cmp(&b.index))
        });
    }

    // 3. Adaptive AutoSize: gently expand auto_size zones in-place within screen bounds without colliding
    for zi in 0..eff_zones.len() {
        if !cfg.zones[zi].auto_size {
            continue;
        }
        let needed = fixed_in_zone[zi] + grouped[zi].len();
        loop {
            let (sc, sr, cols, rows) = eff_zones[zi];
            if (cols * rows) as usize >= needed {
                break;
            }
            let can_grow_row = sr + rows < total_rows
                && (0..eff_zones.len()).all(|oj| {
                    if oj == zi {
                        return true;
                    }
                    let (osc, osr, oc, or) = eff_zones[oj];
                    !zones_overlap_cells(sc, sr, cols, rows + 1, osc, osr, oc, or)
                });
            if can_grow_row {
                eff_zones[zi].3 += 1;
                continue;
            }
            let can_grow_col = sc + cols < total_cols
                && (0..eff_zones.len()).all(|oj| {
                    if oj == zi {
                        return true;
                    }
                    let (osc, osr, oc, or) = eff_zones[oj];
                    !zones_overlap_cells(sc, sr, cols + 1, rows, osc, osr, oc, or)
                });
            if can_grow_col {
                eff_zones[zi].2 += 1;
                continue;
            }
            break;
        }
    }

    // 4. Build final zone cells and header-guard cells (`start_row - 1`)
    let mut zone_cells: HashSet<(i32, i32)> = HashSet::new();
    let mut header_guard_cells: HashSet<(i32, i32)> = HashSet::new();
    for &(sc, sr, cols, rows) in &eff_zones {
        for r in sr..(sr + rows) {
            for c in sc..(sc + cols) {
                zone_cells.insert((c, r));
            }
        }
        if sr > 0 {
            for c in sc..(sc + cols) {
                header_guard_cells.insert((c, sr - 1));
            }
        }
    }

    // 5. Place icons inside their target zones (preserving cfg.zones order) and collect overflow
    let mut moves: Vec<(i32, i32, i32)> = Vec::new();
    let mut overflow: Vec<&DesktopIconPos> = Vec::new();

    for (zi, items) in grouped.into_iter().enumerate() {
        let (sc, sr, cols, rows) = eff_zones[zi];
        for (ic, _) in items {
            let mut placed = false;
            'slot: for r in sr..(sr + rows) {
                for c in sc..(sc + cols) {
                    if !occupied.contains(&(c, r)) {
                        occupied.insert((c, r));
                        let tx = (metrics.grid_origin_x + c * cw).max(0);
                        let ty = (metrics.grid_origin_y + r * ch).max(0);
                        if (ic.x - tx).abs() > 4 || (ic.y - ty).abs() > 4 {
                            moves.push((ic.index, tx, ty));
                        }
                        placed = true;
                        break 'slot;
                    }
                }
            }
            if !placed {
                overflow.push(ic);
            }
        }
    }

    // 6. Place overflow icons outside all zones & header-guard rows, preferring Rows 1..total_rows
    //    before Row 0 (avoiding top-center 30%..70% Dynamic Island / TopSystemBar band)
    if !overflow.is_empty() {
        let center_l = ((total_cols as f32) * 0.30).floor() as i32;
        let center_r = ((total_cols as f32) * 0.70).ceil() as i32;
        let mut free_slots: VecDeque<(i32, i32)> = VecDeque::new();
        let mut queued: HashSet<(i32, i32)> = HashSet::new();
        let mut enqueue = |c: i32, r: i32| {
            if !occupied.contains(&(c, r)) && queued.insert((c, r)) {
                free_slots.push_back((c, r));
            }
        };

        // Tier 1: Rows 1..total_rows outside zones & header guards
        for r in 1..total_rows {
            for c in 0..total_cols {
                if !zone_cells.contains(&(c, r)) && !header_guard_cells.contains(&(c, r)) {
                    enqueue(c, r);
                }
            }
        }
        // Tier 2: Row 0 sides (outside top-center 30%..70% band), outside zones & header guards
        for c in 0..total_cols {
            if (c < center_l || c >= center_r)
                && !zone_cells.contains(&(c, 0))
                && !header_guard_cells.contains(&(c, 0))
            {
                enqueue(c, 0);
            }
        }
        // Tier 3: Row 0 center band outside zones
        for c in center_l.max(0)..center_r.min(total_cols) {
            if !zone_cells.contains(&(c, 0)) {
                enqueue(c, 0);
            }
        }
        // Tier 4: Extreme fallback — any remaining unoccupied cell in grid
        for r in 0..total_rows {
            for c in 0..total_cols {
                enqueue(c, r);
            }
        }

        for ic in overflow {
            let Some((c, r)) = free_slots.pop_front() else {
                break;
            };
            occupied.insert((c, r));
            let tx = (metrics.grid_origin_x + c * cw).max(0);
            let ty = (metrics.grid_origin_y + r * ch).max(0);
            if (ic.x - tx).abs() > 4 || (ic.y - ty).abs() > 4 {
                moves.push((ic.index, tx, ty));
            }
        }
    }

    moves
}

/// Aligns desktop `SysListView32` icons cleanly inside their matching zones.
/// When `only_unplaced == true`, icons already sitting inside any valid zone cell remain untouched.
pub fn arrange_icons_into_zones(
    cfg: &HostConfig,
    metrics: &DesktopGridMetrics,
    smtc: &NativeCoreSmtc,
    only_unplaced: bool,
) -> usize {
    if cfg.zones.is_empty() || metrics.cell_w <= 0 || metrics.cell_h <= 0 {
        return 0;
    }
    let lv = find_desktop_listview();
    if lv.is_null() {
        return 0;
    }
    let live_icons = smtc.read_desktop_icons(lv as *mut _);
    if live_icons.is_empty() {
        return 0;
    }

    let disk_items = desktop_snapshot::scan_visible_desktop_items();
    let disk_lookup = desktop_snapshot::build_disk_item_lookup(&disk_items, true);
    let moves = plan_icon_zone_arrangement(
        cfg,
        metrics,
        &live_icons,
        &disk_items,
        &disk_lookup,
        only_unplaced,
    );
    if moves.is_empty() {
        return 0;
    }
    let moved = smtc.move_desktop_icons(lv as *mut _, &moves);
    if moved > 0 {
        crate::organizer::OrganizerManager::invalidate_scan();
        let host_hwnd = LAST_ZONE_HOST_HWND.load(Ordering::Relaxed);
        if host_hwnd != 0 {
            unsafe {
                PostMessageW(host_hwnd as HWND, WM_HOST_SYNC_OVERLAYS, 0, 0);
            }
        }
    }
    moved
}

/// Collects `(index, new_x, new_y)` for all `SysListView32` icons residing in `zone` before drag.
pub fn collect_zone_icon_moves(
    zone: &ZoneConfig,
    delta_col: i32,
    delta_row: i32,
    metrics: &DesktopGridMetrics,
    live_icons: &[DesktopIconPos],
) -> Vec<(i32, i32, i32)> {
    if (delta_col == 0 && delta_row == 0)
        || live_icons.is_empty()
        || metrics.cell_w <= 0
        || metrics.cell_h <= 0
    {
        return Vec::new();
    }
    let min_c = zone.start_col;
    let max_c = zone.start_col + zone.cols.max(1) - 1;
    let min_r = zone.start_row;
    let max_r = zone.start_row + zone.rows.max(1) - 1;
    let dx_px = delta_col * metrics.cell_w;
    let dy_px = delta_row * metrics.cell_h;
    let mut moves = Vec::new();
    for ic in live_icons {
        let col = (((ic.x - metrics.grid_origin_x) as f32) / (metrics.cell_w as f32)).round() as i32;
        let row = (((ic.y - metrics.grid_origin_y) as f32) / (metrics.cell_h as f32)).round() as i32;
        if col >= min_c && col <= max_c && row >= min_r && row <= max_r {
            moves.push((ic.index, ic.x + dx_px, ic.y + dy_px));
        }
    }
    moves
}

fn header_rect_for_zone(r: &ZonePixelRect) -> (i32, i32, i32, i32) {
    let top = if r.header_at_bottom {
        r.frame_top + r.frame_height - r.header_height
    } else {
        r.frame_top
    };
    (r.frame_left, top, r.frame_width.max(48), r.header_height.max(20))
}

fn is_desktop_or_zone_surface_at_point(
    pt: POINT,
    targets: &[ZoneDragTarget],
    handle_hwnd: HWND,
) -> bool {
    let w = unsafe { WindowFromPoint(pt) };
    if w.is_null() {
        return false;
    }
    if w == handle_hwnd || targets.iter().any(|t| t.frame_hwnd == w) {
        return true;
    }
    let mut cls_buf = [0u16; 64];
    let n = unsafe { GetClassNameW(w, cls_buf.as_mut_ptr(), cls_buf.len() as i32) } as usize;
    let cls = String::from_utf16_lossy(&cls_buf[..n]);
    matches!(
        cls.as_str(),
        "SysListView32" | "SHELLDLL_DefView" | "Progman" | "WorkerW"
    )
}

struct ZoneDragCommitPayload {
    old_zone: ZoneConfig,
    zone_id: String,
    new_col: i32,
    new_row: i32,
    delta_col: i32,
    delta_row: i32,
    metrics: DesktopGridMetrics,
    smtc: Option<Arc<NativeCoreSmtc>>,
    host_hwnd: usize,
}

struct ZoneSnapAnim {
    host_handle: *mut c_void,
    frame_hwnd: HWND,
    accent_argb: u32,
    handle_w: i32,
    handle_h: i32,
    from_frame_x: i32,
    from_frame_y: i32,
    to_frame_x: i32,
    to_frame_y: i32,
    from_handle_x: i32,
    from_handle_y: i32,
    to_handle_x: i32,
    to_handle_y: i32,
    started_at: Instant,
    duration_ms: f64,
    pending_commit: Option<ZoneDragCommitPayload>,
}

struct ZoneCommitQueueState {
    queue: VecDeque<ZoneDragCommitPayload>,
    worker_running: bool,
}

static ZONE_COMMIT_QUEUE: OnceLock<Mutex<ZoneCommitQueueState>> = OnceLock::new();

fn execute_zone_drag_commit(payload: ZoneDragCommitPayload) {
    if let Some(smtc) = payload.smtc.as_ref() {
        let lv = find_desktop_listview();
        if !lv.is_null() {
            let live_icons = smtc.read_desktop_icons(lv);
            let moves = collect_zone_icon_moves(
                &payload.old_zone,
                payload.delta_col,
                payload.delta_row,
                &payload.metrics,
                &live_icons,
            );
            if !moves.is_empty() {
                let _ = smtc.move_desktop_icons(lv, &moves);
            }
        }
    }

    let _ = save_zone_grid_to_config(None, &payload.zone_id, payload.new_col, payload.new_row);
    crate::organizer::OrganizerManager::invalidate_scan();
    crate::ipc::notify_console_child("RefreshTab", "0");
    if payload.host_hwnd != 0 {
        unsafe {
            PostMessageW(payload.host_hwnd as HWND, WM_HOST_SYNC_OVERLAYS, 0, 0);
        }
    }
}

/// Serializes cross-process `SysListView32` icon moves, `config.json` writes, and console IPC
/// notifications on an on-demand FIFO background worker thread (0 UI stalls, 0 idle threads).
fn spawn_zone_drag_commit(payload: ZoneDragCommitPayload) {
    if payload.delta_col == 0 && payload.delta_row == 0 {
        return;
    }
    let lock = ZONE_COMMIT_QUEUE.get_or_init(|| {
        Mutex::new(ZoneCommitQueueState {
            queue: VecDeque::new(),
            worker_running: false,
        })
    });
    let should_spawn = {
        let Ok(mut st) = lock.lock() else {
            return;
        };
        st.queue.push_back(payload);
        if st.worker_running {
            false
        } else {
            st.worker_running = true;
            true
        }
    };
    if should_spawn {
        if std::thread::Builder::new()
            .name("deskpilot-zone-commit".into())
            .spawn(move || loop {
                let next = {
                    let Ok(mut st) = lock.lock() else {
                        break;
                    };
                    match st.queue.pop_front() {
                        Some(item) => Some(item),
                        None => {
                            st.worker_running = false;
                            None
                        }
                    }
                };
                let Some(item) = next else {
                    break;
                };
                execute_zone_drag_commit(item);
            })
            .is_err()
        {
            if let Ok(mut st) = lock.lock() {
                st.worker_running = false;
            }
        }
    }
}

struct SharedDragHandle {
    handle_hwnd: HWND,
    handle_dcomp: *mut c_void,
    ghost_hwnd: HWND,
    ghost_dcomp: *mut c_void,
    glass: Arc<NativeGlassLib>,
    smtc: Option<Arc<NativeCoreSmtc>>,
    host_hwnd: usize,
    metrics: DesktopGridMetrics,
    dock_reserved_bottom_px: i32,
    skin_name: String,
    targets: Vec<ZoneDragTarget>,
    visible: bool,

    bound_idx: Option<usize>,
    handle_visible: bool,
    mouse_down: bool,
    dragging: bool,
    drag_dirty: bool,
    smooth_active: bool,
    drag_timer_active: bool,
    cached_other_zones: Vec<(i32, i32, i32, i32)>,
    snap_anim: Option<ZoneSnapAnim>,
    start_cursor: POINT,
    latest_cursor: POINT,
    start_col: i32,
    start_row: i32,
    preview_col: i32,
    preview_row: i32,
    start_frame_x: i32,
    start_frame_y: i32,
    start_handle_x: i32,
    start_handle_y: i32,
    cur_frame_x: i32,
    cur_frame_y: i32,
    cur_handle_x: i32,
    cur_handle_y: i32,

    last_probe_pt: POINT,
    handle_buf: Vec<u8>,
    ghost_buf: Vec<u8>,
}

impl SharedDragHandle {
    fn ensure_handle_window(
        glass: &Arc<NativeGlassLib>,
        smtc: Option<&Arc<NativeCoreSmtc>>,
        host_hwnd: usize,
        metrics: &DesktopGridMetrics,
        dock_reserved_bottom_px: i32,
        skin_name: &str,
        targets: Vec<ZoneDragTarget>,
        visible: bool,
    ) {
        let mut need_release_capture = false;
        let updated = ACTIVE_DRAG.with(|cell| {
            let Ok(mut slot) = cell.try_borrow_mut() else {
                return true;
            };
            if let Some(st) = slot.as_mut() {
                st.glass = Arc::clone(glass);
                st.smtc = smtc.cloned();
                st.host_hwnd = host_hwnd;
                st.metrics = *metrics;
                st.dock_reserved_bottom_px = dock_reserved_bottom_px;
                st.skin_name = skin_name.to_string();
                st.targets = targets.clone();
                st.visible = visible;
                if !visible || st.targets.is_empty() {
                    need_release_capture = st.abort_all_interactions();
                    st.hide_handle();
                } else {
                    if st.snap_anim.is_some() {
                        st.finish_snap_anim(false);
                    }
                    if !st.dragging && !st.mouse_down {
                        st.bound_idx = None;
                        st.last_probe_pt = POINT {
                            x: i32::MIN,
                            y: i32::MIN,
                        };
                    }
                }
                return true;
            }
            false
        });
        if need_release_capture {
            unsafe { ReleaseCapture() };
        }
        if updated || !visible || targets.is_empty() {
            return;
        }
        unsafe {
            let hinst = GetModuleHandleW(null());
            let cls = to_wide_z("DeskPilot.RustHost.ZoneDragHandle");
            let wc = WNDCLASSEXW {
                cbSize: core::mem::size_of::<WNDCLASSEXW>() as u32,
                style: 0,
                lpfnWndProc: Some(zone_handle_wnd_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinst,
                hIcon: null_mut(),
                hCursor: LoadCursorW(null_mut(), IDC_SIZEALL),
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
                -32000,
                -32000,
                160,
                24,
                null_mut(),
                null_mut(),
                hinst,
                null(),
            );
            if hwnd.is_null() {
                return;
            }
            apply_desktop_overlay_guards(hwnd);
            let dcomp = glass.create_dcomp_host(hwnd);
            if dcomp.is_null() {
                DestroyWindow(hwnd);
                return;
            }
            SetTimer(hwnd, TIMER_ZONE_PROBE_ID, 75, None);
            let new_handle = Self {
                handle_hwnd: hwnd,
                handle_dcomp: dcomp,
                ghost_hwnd: null_mut(),
                ghost_dcomp: null_mut(),
                glass: Arc::clone(glass),
                smtc: smtc.cloned(),
                host_hwnd,
                metrics: *metrics,
                dock_reserved_bottom_px,
                skin_name: skin_name.to_string(),
                targets,
                visible,
                bound_idx: None,
                handle_visible: false,
                mouse_down: false,
                dragging: false,
                drag_dirty: false,
                smooth_active: false,
                drag_timer_active: false,
                cached_other_zones: Vec::new(),
                snap_anim: None,
                start_cursor: POINT { x: 0, y: 0 },
                latest_cursor: POINT { x: 0, y: 0 },
                start_col: 0,
                start_row: 0,
                preview_col: 0,
                preview_row: 0,
                start_frame_x: 0,
                start_frame_y: 0,
                start_handle_x: 0,
                start_handle_y: 0,
                cur_frame_x: 0,
                cur_frame_y: 0,
                cur_handle_x: 0,
                cur_handle_y: 0,
                last_probe_pt: POINT { x: i32::MIN, y: i32::MIN },
                handle_buf: Vec::new(),
                ghost_buf: Vec::new(),
            };
            let prev = ACTIVE_DRAG.with(|cell| {
                cell.try_borrow_mut()
                    .ok()
                    .and_then(|mut slot| slot.replace(new_handle))
            });
            drop(prev);
        }
    }

    fn render_handle(&mut self, left: i32, top: i32, w: i32, h: i32, accent_argb: u32) {
        if self.handle_dcomp.is_null() || w <= 8 || h <= 8 {
            return;
        }
        let needed = (w as usize) * (h as usize) * 4;
        if self.handle_buf.len() != needed {
            self.handle_buf.resize(needed, 0);
        }
        let skin_code = encode_zone_skin_code(&self.skin_name);
        let rad = (h as f32 * 0.42).min(9.0);
        let _ = self.glass.render_overlay_glass_plate(
            left,
            top,
            w,
            h,
            rad,
            skin_code,
            true,
            &mut self.handle_buf,
        );

        let fw = w as f32;
        let fh = h as f32;
        let border_col = if self.dragging {
            0xE07D_D3FC
        } else {
            (accent_argb & 0x00FF_FFFF) | 0xA800_0000
        };
        let fill_col = if self.dragging { 0x3C0E_7490 } else { 0x1CFF_FFFF };
        let label = if self.dragging {
            format!("⋮⋮ 释放吸附至 ({}, {})", self.preview_col, self.preview_row)
        } else {
            "⋮⋮ 拖动调整分区".to_string()
        };
        let prims = [
            OverlayPrimitive::Bitmap(OverlayBitmapLayer {
                pbgra: &self.handle_buf,
                src_w: w as u32,
                src_h: h as u32,
                src_rect: None,
                dst_left: 0.0,
                dst_top: 0.0,
                dst_right: fw,
                dst_bottom: fh,
                opacity: 1.0,
            }),
            OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left: 0.5,
                top: 0.5,
                right: fw - 0.5,
                bottom: fh - 0.5,
                radius: rad,
                fill_argb: fill_col,
                border_argb: border_col,
                border_width: 1.2,
            }),
            OverlayPrimitive::Text(OverlayRichText {
                text: label,
                left: 8.0,
                top: 0.0,
                right: (fw - 8.0).max(20.0),
                bottom: fh,
                font_size: 11.0,
                bold: true,
                color_argb: 0xF4FF_FFFF,
                align: OverlayTextAlign::Center,
                valign_top: false,
                wrap: false,
                ellipsis: true,
            }),
        ];
        let _ = self
            .glass
            .dcomp_present_primitives(self.handle_dcomp, w, h, rad, &prims);
    }

    fn ensure_snap_ghost(&mut self, rect: &ZonePixelRect, accent_argb: u32) {
        unsafe {
            if self.ghost_hwnd.is_null() {
                let hinst = GetModuleHandleW(null());
                let cls = to_wide_z("DeskPilot.RustHost.ZoneSnapGhost");
                let wc = WNDCLASSEXW {
                    cbSize: core::mem::size_of::<WNDCLASSEXW>() as u32,
                    style: 0,
                    lpfnWndProc: Some(DefWindowProcW),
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
                    WS_EX_NOREDIRECTIONBITMAP
                        | WS_EX_TOOLWINDOW
                        | WS_EX_NOACTIVATE
                        | WS_EX_TRANSPARENT,
                    cls.as_ptr(),
                    cls.as_ptr(),
                    WS_POPUP,
                    rect.frame_left,
                    rect.frame_top,
                    rect.frame_width,
                    rect.frame_height,
                    null_mut(),
                    null_mut(),
                    hinst,
                    null(),
                );
                if hwnd.is_null() {
                    return;
                }
                let dcomp = self.glass.create_dcomp_host(hwnd);
                if dcomp.is_null() {
                    DestroyWindow(hwnd);
                    return;
                }
                self.ghost_hwnd = hwnd;
                self.ghost_dcomp = dcomp;
                apply_desktop_overlay_guards(hwnd);
                let anchor = resolve_above_desktop_anchor(hwnd);
                SetWindowPos(
                    hwnd,
                    anchor,
                    rect.frame_left,
                    rect.frame_top,
                    rect.frame_width,
                    rect.frame_height,
                    SWP_NOACTIVATE,
                );
                self.render_snap_ghost(rect, accent_argb);
                ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            } else {
                self.render_snap_ghost(rect, accent_argb);
            }
        }
    }

    fn render_snap_ghost(&mut self, rect: &ZonePixelRect, accent_argb: u32) {
        if self.ghost_dcomp.is_null() || rect.frame_width <= 8 || rect.frame_height <= 8 {
            return;
        }
        let w = rect.frame_width;
        let h = rect.frame_height;
        let needed = (w as usize) * (h as usize) * 4;
        if self.ghost_buf.len() != needed {
            self.ghost_buf.resize(needed, 0);
        }
        let skin_code = encode_zone_skin_code(&self.skin_name);
        let rad = 14.0f32;
        let _ = self.glass.render_overlay_glass_plate(
            rect.frame_left,
            rect.frame_top,
            w,
            h,
            rad,
            skin_code,
            false,
            &mut self.ghost_buf,
        );
        let fill = (accent_argb & 0x00FF_FFFF) | 0x2600_0000;
        let border = (accent_argb & 0x00FF_FFFF) | 0xE200_0000;
        let prims = [
            OverlayPrimitive::Bitmap(OverlayBitmapLayer {
                pbgra: &self.ghost_buf,
                src_w: w as u32,
                src_h: h as u32,
                src_rect: None,
                dst_left: 0.0,
                dst_top: 0.0,
                dst_right: w as f32,
                dst_bottom: h as f32,
                opacity: 0.55,
            }),
            OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left: 1.0,
                top: 1.0,
                right: w as f32 - 1.0,
                bottom: h as f32 - 1.0,
                radius: rad,
                fill_argb: fill,
                border_argb: border,
                border_width: 2.0,
            }),
        ];
        let _ = self
            .glass
            .dcomp_present_primitives(self.ghost_dcomp, w, h, rad, &prims);
    }

    fn close_snap_ghost(&mut self) {
        if !self.ghost_dcomp.is_null() {
            self.glass.destroy_dcomp_host(self.ghost_dcomp);
            self.ghost_dcomp = null_mut();
        }
        if !self.ghost_hwnd.is_null() {
            unsafe { DestroyWindow(self.ghost_hwnd) };
            self.ghost_hwnd = null_mut();
        }
    }

    fn set_smooth_active(&mut self, active: bool) {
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

    fn start_drag_timer(&mut self) {
        if !self.drag_timer_active && !self.handle_hwnd.is_null() {
            unsafe { SetTimer(self.handle_hwnd, TIMER_ZONE_DRAG_ID, ZONE_DRAG_FRAME_MS, None) };
            self.drag_timer_active = true;
        }
    }

    fn stop_drag_timer(&mut self) {
        if self.drag_timer_active && !self.handle_hwnd.is_null() {
            unsafe { KillTimer(self.handle_hwnd, TIMER_ZONE_DRAG_ID) };
            self.drag_timer_active = false;
        }
    }

    fn begin_drag(&mut self) {
        let Some(idx) = self.bound_idx else {
            return;
        };
        let Some(target) = self.targets.get(idx).cloned() else {
            return;
        };
        self.dragging = true;
        self.drag_dirty = true;
        self.cached_other_zones.clear();
        for (i, t) in self.targets.iter().enumerate() {
            if i != idx && !t.config.id.eq_ignore_ascii_case(&target.config.id) {
                self.cached_other_zones.push((
                    t.config.start_col,
                    t.config.start_row,
                    t.config.cols.max(1),
                    t.config.rows.max(1),
                ));
            }
        }
        let accent = parse_hex_argb(&target.config.accent_hex, 0xFF38_BDF8);
        self.ensure_snap_ghost(&target.rect, accent);
        let (_, _, hw, hh) = header_rect_for_zone(&target.rect);
        self.render_handle(self.cur_handle_x, self.cur_handle_y, hw, hh, accent);
        self.set_smooth_active(true);
        self.start_drag_timer();
    }

    fn step_drag_frame(&mut self) {
        if !self.dragging || !self.drag_dirty {
            return;
        }
        self.drag_dirty = false;
        let Some(idx) = self.bound_idx else {
            return;
        };
        let Some(target) = self.targets.get(idx).cloned() else {
            return;
        };

        let dx = self.latest_cursor.x - self.start_cursor.x;
        let dy = self.latest_cursor.y - self.start_cursor.y;
        let next_frame_x = self.start_frame_x + dx;
        let next_frame_y = self.start_frame_y + dy;
        let next_handle_x = self.start_handle_x + dx;
        let next_handle_y = self.start_handle_y + dy;

        let pos_changed = next_frame_x != self.cur_frame_x
            || next_frame_y != self.cur_frame_y
            || next_handle_x != self.cur_handle_x
            || next_handle_y != self.cur_handle_y;

        self.cur_frame_x = next_frame_x;
        self.cur_frame_y = next_frame_y;
        self.cur_handle_x = next_handle_x;
        self.cur_handle_y = next_handle_y;

        let (raw_col, raw_row) = compute_snapped_zone_cell(
            self.start_col,
            self.start_row,
            target.config.cols,
            target.config.rows,
            dx,
            dy,
            &self.metrics,
        );
        let (new_col, new_row) = resolve_non_overlapping_from_cells(
            raw_col,
            raw_row,
            target.config.cols,
            target.config.rows,
            &self.cached_other_zones,
            &self.metrics,
            self.dock_reserved_bottom_px,
        );
        let cell_changed = new_col != self.preview_col || new_row != self.preview_row;
        self.preview_col = new_col;
        self.preview_row = new_row;

        let mut ghost_rect_opt = None;
        if cell_changed {
            let mut preview_z = target.config.clone();
            preview_z.start_col = new_col;
            preview_z.start_row = new_row;
            let gr = compute_single_zone_pixel_rect(&preview_z, &self.metrics);
            let accent = parse_hex_argb(&target.config.accent_hex, 0xFF38_BDF8);
            self.render_snap_ghost(&gr, accent);
            ghost_rect_opt = Some(gr);
        }

        if pos_changed || ghost_rect_opt.is_some() {
            self.move_windows_atomic(
                target.frame_hwnd,
                self.cur_frame_x,
                self.cur_frame_y,
                self.cur_handle_x,
                self.cur_handle_y,
                ghost_rect_opt.as_ref(),
            );
            self.glass.zone_sync_tracked_position(
                target.host_handle,
                self.cur_frame_x,
                self.cur_frame_y,
            );
        }

        if cell_changed {
            let (_, _, hw, hh) = header_rect_for_zone(&target.rect);
            let accent = parse_hex_argb(&target.config.accent_hex, 0xFF38_BDF8);
            self.render_handle(self.cur_handle_x, self.cur_handle_y, hw, hh, accent);
        }
    }

    fn hide_handle(&mut self) {
        if self.dragging || self.mouse_down || self.snap_anim.is_some() {
            return;
        }
        self.bound_idx = None;
        if self.handle_visible && !self.handle_hwnd.is_null() {
            self.handle_visible = false;
            unsafe { ShowWindow(self.handle_hwnd, SW_HIDE) };
        }
        self.stop_drag_timer();
        self.set_smooth_active(false);
    }

    fn move_windows_atomic(
        &self,
        frame_hwnd: HWND,
        fx: i32,
        fy: i32,
        hx: i32,
        hy: i32,
        ghost_rect: Option<&ZonePixelRect>,
    ) {
        if frame_hwnd.is_null() || self.handle_hwnd.is_null() {
            return;
        }
        unsafe {
            let count = if ghost_rect.is_some() && !self.ghost_hwnd.is_null() {
                3
            } else {
                2
            };
            let hdwp = BeginDeferWindowPos(count);
            if !hdwp.is_null() {
                let mut h = DeferWindowPos(
                    hdwp,
                    frame_hwnd,
                    null_mut(),
                    fx,
                    fy,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
                if !h.is_null() {
                    h = DeferWindowPos(
                        h,
                        self.handle_hwnd,
                        null_mut(),
                        hx,
                        hy,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
                if !h.is_null() {
                    if let Some(gr) = ghost_rect {
                        if !self.ghost_hwnd.is_null() {
                            h = DeferWindowPos(
                                h,
                                self.ghost_hwnd,
                                null_mut(),
                                gr.frame_left,
                                gr.frame_top,
                                gr.frame_width,
                                gr.frame_height,
                                SWP_NOZORDER | SWP_NOACTIVATE,
                            );
                        }
                    }
                }
                if !h.is_null() {
                    EndDeferWindowPos(h);
                    return;
                }
            }
            SetWindowPos(
                frame_hwnd,
                null_mut(),
                fx,
                fy,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
            SetWindowPos(
                self.handle_hwnd,
                null_mut(),
                hx,
                hy,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }

    fn step_snap_frame(&mut self) {
        let Some(anim) = self.snap_anim.as_ref() else {
            self.stop_drag_timer();
            self.set_smooth_active(false);
            return;
        };
        let elapsed_ms = anim.started_at.elapsed().as_secs_f64() * 1000.0;
        let progress = if anim.duration_ms <= 0.0 {
            1.0
        } else {
            (elapsed_ms / anim.duration_ms).clamp(0.0, 1.0)
        };
        if progress >= 1.0 {
            self.finish_snap_anim(true);
            return;
        }
        let ease = cubic_ease_out(progress);
        let fx = (anim.from_frame_x as f64 + (anim.to_frame_x - anim.from_frame_x) as f64 * ease)
            .round() as i32;
        let fy = (anim.from_frame_y as f64 + (anim.to_frame_y - anim.from_frame_y) as f64 * ease)
            .round() as i32;
        let hx = (anim.from_handle_x as f64 + (anim.to_handle_x - anim.from_handle_x) as f64 * ease)
            .round() as i32;
        let hy = (anim.from_handle_y as f64 + (anim.to_handle_y - anim.from_handle_y) as f64 * ease)
            .round() as i32;

        if fx != self.cur_frame_x
            || fy != self.cur_frame_y
            || hx != self.cur_handle_x
            || hy != self.cur_handle_y
        {
            let frame_hwnd = anim.frame_hwnd;
            let host_handle = anim.host_handle;
            self.cur_frame_x = fx;
            self.cur_frame_y = fy;
            self.cur_handle_x = hx;
            self.cur_handle_y = hy;
            self.move_windows_atomic(frame_hwnd, fx, fy, hx, hy, None);
            self.glass.zone_sync_tracked_position(host_handle, fx, fy);
        }
    }

    fn finish_snap_anim(&mut self, repaint_visuals: bool) {
        let Some(anim) = self.snap_anim.take() else {
            self.stop_drag_timer();
            self.set_smooth_active(false);
            return;
        };
        self.stop_drag_timer();
        self.set_smooth_active(false);

        self.cur_frame_x = anim.to_frame_x;
        self.cur_frame_y = anim.to_frame_y;
        self.cur_handle_x = anim.to_handle_x;
        self.cur_handle_y = anim.to_handle_y;

        if repaint_visuals {
            self.move_windows_atomic(
                anim.frame_hwnd,
                anim.to_frame_x,
                anim.to_frame_y,
                anim.to_handle_x,
                anim.to_handle_y,
                None,
            );
            self.glass
                .zone_sync_tracked_position(anim.host_handle, anim.to_frame_x, anim.to_frame_y);
            let _ = self.glass.zone_update_position(
                anim.host_handle,
                anim.to_frame_x,
                anim.to_frame_y,
                true,
            );
            if self.handle_visible {
                self.render_handle(
                    anim.to_handle_x,
                    anim.to_handle_y,
                    anim.handle_w,
                    anim.handle_h,
                    anim.accent_argb,
                );
            }
        }

        if let Some(payload) = anim.pending_commit {
            spawn_zone_drag_commit(payload);
        }
    }

    fn cancel_active_drag(&mut self, restore_visuals: bool) {
        let was_dragging = self.dragging;
        self.mouse_down = false;
        self.dragging = false;
        self.drag_dirty = false;
        self.cached_other_zones.clear();
        self.stop_drag_timer();
        self.set_smooth_active(false);
        self.close_snap_ghost();

        if restore_visuals && was_dragging {
            if let Some(idx) = self.bound_idx {
                if let Some(target) = self.targets.get(idx).cloned() {
                    let (hl, ht, hw, hh) = header_rect_for_zone(&target.rect);
                    self.cur_frame_x = target.rect.frame_left;
                    self.cur_frame_y = target.rect.frame_top;
                    self.cur_handle_x = hl;
                    self.cur_handle_y = ht;
                    self.move_windows_atomic(
                        target.frame_hwnd,
                        target.rect.frame_left,
                        target.rect.frame_top,
                        hl,
                        ht,
                        None,
                    );
                    self.glass.zone_sync_tracked_position(
                        target.host_handle,
                        target.rect.frame_left,
                        target.rect.frame_top,
                    );
                    let _ = self.glass.zone_repaint_glass_only(target.host_handle);
                    if self.handle_visible {
                        let accent = parse_hex_argb(&target.config.accent_hex, 0xFF38_BDF8);
                        self.render_handle(hl, ht, hw, hh, accent);
                    }
                }
            }
        }
    }

    fn abort_all_interactions(&mut self) -> bool {
        let had_capture = self.mouse_down || self.dragging;
        if self.snap_anim.is_some() {
            self.finish_snap_anim(false);
        }
        if had_capture {
            self.cancel_active_drag(false);
        } else {
            self.stop_drag_timer();
            self.set_smooth_active(false);
            self.close_snap_ghost();
        }
        had_capture
    }

    fn probe_hover(&mut self) {
        if !self.visible
            || self.targets.is_empty()
            || self.dragging
            || self.mouse_down
            || self.snap_anim.is_some()
        {
            return;
        }
        let mut pt = POINT { x: 0, y: 0 };
        if unsafe { GetCursorPos(&mut pt) } == 0 {
            return;
        }
        if pt.x == self.last_probe_pt.x && pt.y == self.last_probe_pt.y {
            return;
        }
        self.last_probe_pt = pt;

        if !is_desktop_or_zone_surface_at_point(pt, &self.targets, self.handle_hwnd) {
            self.hide_handle();
            return;
        }

        let mut hit_idx: Option<usize> = None;
        for (i, t) in self.targets.iter().enumerate() {
            let (hl, ht, hw, hh) = header_rect_for_zone(&t.rect);
            if pt.x >= hl && pt.x < hl + hw && pt.y >= ht && pt.y < ht + hh {
                hit_idx = Some(i);
                break;
            }
        }
        let Some(idx) = hit_idx else {
            self.hide_handle();
            return;
        };

        let changed = self.bound_idx != Some(idx) || !self.handle_visible;
        if !changed {
            return;
        }

        let target = self.targets[idx].clone();
        let (hl, ht, hw, hh) = header_rect_for_zone(&target.rect);
        let accent = parse_hex_argb(&target.config.accent_hex, 0xFF38_BDF8);
        self.bound_idx = Some(idx);
        self.render_handle(hl, ht, hw, hh, accent);
        let anchor = resolve_above_desktop_anchor(self.handle_hwnd);
        unsafe {
            SetWindowPos(
                self.handle_hwnd,
                anchor,
                hl,
                ht,
                hw,
                hh,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            if !target.frame_hwnd.is_null() {
                // Place frame immediately AFTER handle in Z-order so handle sits cleanly on top of frame!
                SetWindowPos(
                    target.frame_hwnd,
                    self.handle_hwnd,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
            ShowWindow(self.handle_hwnd, SW_SHOWNOACTIVATE);
            self.handle_visible = true;
        }
    }
}

impl Drop for SharedDragHandle {
    fn drop(&mut self) {
        if self.snap_anim.is_some() {
            self.finish_snap_anim(false);
        }
        self.mouse_down = false;
        self.dragging = false;
        self.drag_dirty = false;
        self.cached_other_zones.clear();
        self.stop_drag_timer();
        self.set_smooth_active(false);
        self.close_snap_ghost();
        if !self.handle_hwnd.is_null() {
            unsafe { KillTimer(self.handle_hwnd, TIMER_ZONE_PROBE_ID) };
        }
        if !self.handle_dcomp.is_null() {
            self.glass.destroy_dcomp_host(self.handle_dcomp);
            self.handle_dcomp = null_mut();
        }
        if !self.handle_hwnd.is_null() {
            unsafe { DestroyWindow(self.handle_hwnd) };
            self.handle_hwnd = null_mut();
        }
    }
}

thread_local! {
    static ACTIVE_DRAG: RefCell<Option<SharedDragHandle>> = const { RefCell::new(None) };
}

unsafe extern "system" fn zone_handle_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => MA_NOACTIVATE,
        WM_SYSCOMMAND if (wparam & 0xFFF0) == SC_MINIMIZE => 0,
        WM_WINDOWPOSCHANGING => {
            handle_desktop_overlay_poschanging(hwnd, lparam, true);
            0
        }
        WM_DESTROY => {
            ACTIVE_DRAG.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(st) = guard.as_mut() {
                        st.abort_all_interactions();
                    }
                }
            });
            0
        }
        WM_CAPTURECHANGED => {
            ACTIVE_DRAG.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(st) = guard.as_mut() {
                        if st.mouse_down || st.dragging {
                            st.cancel_active_drag(true);
                        }
                    }
                }
            });
            0
        }
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            unsafe { ValidateRect(hwnd, null()) };
            0
        }
        WM_SETCURSOR => {
            unsafe { SetCursor(LoadCursorW(null_mut(), IDC_SIZEALL)) };
            1
        }
        WM_TIMER => {
            ACTIVE_DRAG.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(st) = guard.as_mut() {
                        if wparam == TIMER_ZONE_PROBE_ID {
                            st.probe_hover();
                        } else if wparam == TIMER_ZONE_DRAG_ID {
                            if st.dragging {
                                st.step_drag_frame();
                            } else if st.snap_anim.is_some() {
                                st.step_snap_frame();
                            } else {
                                st.stop_drag_timer();
                                st.set_smooth_active(false);
                            }
                        }
                    }
                }
            });
            0
        }
        WM_LBUTTONDOWN => {
            let mut started = false;
            ACTIVE_DRAG.with(|cell| {
                let Ok(mut guard) = cell.try_borrow_mut() else {
                    return;
                };
                if let Some(st) = guard.as_mut() {
                    if st.snap_anim.is_some() {
                        st.finish_snap_anim(true);
                    }
                    let Some(idx) = st.bound_idx else {
                        return;
                    };
                    let Some(target) = st.targets.get(idx).cloned() else {
                        return;
                    };
                    let mut pt = POINT { x: 0, y: 0 };
                    if unsafe { GetCursorPos(&mut pt) } == 0 {
                        return;
                    }
                    let (hl, ht, _, _) = header_rect_for_zone(&target.rect);
                    st.mouse_down = true;
                    st.dragging = false;
                    st.drag_dirty = false;
                    st.start_cursor = pt;
                    st.latest_cursor = pt;
                    st.start_col = target.config.start_col;
                    st.start_row = target.config.start_row;
                    st.preview_col = target.config.start_col;
                    st.preview_row = target.config.start_row;
                    st.start_frame_x = target.rect.frame_left;
                    st.start_frame_y = target.rect.frame_top;
                    st.start_handle_x = hl;
                    st.start_handle_y = ht;
                    st.cur_frame_x = st.start_frame_x;
                    st.cur_frame_y = st.start_frame_y;
                    st.cur_handle_x = st.start_handle_x;
                    st.cur_handle_y = st.start_handle_y;
                    started = true;
                }
            });
            if started {
                unsafe { SetCapture(hwnd) };
            }
            0
        }
        WM_MOUSEMOVE => {
            ACTIVE_DRAG.with(|cell| {
                let Ok(mut guard) = cell.try_borrow_mut() else {
                    return;
                };
                if let Some(st) = guard.as_mut() {
                    if !st.mouse_down {
                        return;
                    }
                    let mut pt = POINT { x: 0, y: 0 };
                    if unsafe { GetCursorPos(&mut pt) } == 0 {
                        return;
                    }
                    st.latest_cursor = pt;
                    if !st.dragging {
                        let dx = pt.x - st.start_cursor.x;
                        let dy = pt.y - st.start_cursor.y;
                        if dx.abs() < 4 && dy.abs() < 4 {
                            return;
                        }
                        st.begin_drag();
                    } else {
                        st.drag_dirty = true;
                        st.set_smooth_active(true);
                        st.start_drag_timer();
                    }
                }
            });
            0
        }
        WM_LBUTTONUP => {
            let mut immediate_commit: Option<ZoneDragCommitPayload> = None;
            let mut was_down = false;
            ACTIVE_DRAG.with(|cell| {
                let Ok(mut guard) = cell.try_borrow_mut() else {
                    return;
                };
                if let Some(st) = guard.as_mut() {
                    if !st.mouse_down {
                        return;
                    }
                    was_down = true;
                    let was_dragging = st.dragging;
                    st.mouse_down = false;
                    st.dragging = false;
                    st.drag_dirty = false;
                    st.close_snap_ghost();

                    if !was_dragging {
                        st.cached_other_zones.clear();
                        st.stop_drag_timer();
                        st.set_smooth_active(false);
                        return;
                    }
                    let Some(idx) = st.bound_idx else {
                        st.cached_other_zones.clear();
                        st.stop_drag_timer();
                        st.set_smooth_active(false);
                        return;
                    };
                    let mut pt = POINT { x: 0, y: 0 };
                    if unsafe { GetCursorPos(&mut pt) } != 0 {
                        st.latest_cursor = pt;
                    }
                    let dx = st.latest_cursor.x - st.start_cursor.x;
                    let dy = st.latest_cursor.y - st.start_cursor.y;

                    let Some((cols, rows)) = st
                        .targets
                        .get(idx)
                        .map(|t| (t.config.cols, t.config.rows))
                    else {
                        st.cached_other_zones.clear();
                        st.stop_drag_timer();
                        st.set_smooth_active(false);
                        return;
                    };
                    let (raw_col, raw_row) = compute_snapped_zone_cell(
                        st.start_col,
                        st.start_row,
                        cols,
                        rows,
                        dx,
                        dy,
                        &st.metrics,
                    );
                    let (new_col, new_row) = resolve_non_overlapping_from_cells(
                        raw_col,
                        raw_row,
                        cols,
                        rows,
                        &st.cached_other_zones,
                        &st.metrics,
                        st.dock_reserved_bottom_px,
                    );
                    st.cached_other_zones.clear();
                    st.preview_col = new_col;
                    st.preview_row = new_row;

                    let delta_col = new_col - st.start_col;
                    let delta_row = new_row - st.start_row;
                    let metrics = st.metrics;
                    let Some(target) = st.targets.get_mut(idx) else {
                        st.stop_drag_timer();
                        st.set_smooth_active(false);
                        return;
                    };
                    let mut old_zone = target.config.clone();
                    old_zone.start_col = st.start_col;
                    old_zone.start_row = st.start_row;

                    target.config.start_col = new_col;
                    target.config.start_row = new_row;
                    let snapped_rect = compute_single_zone_pixel_rect(&target.config, &metrics);
                    target.rect = snapped_rect;

                    let (hl, ht, hw, hh) = header_rect_for_zone(&snapped_rect);
                    let accent = parse_hex_argb(&target.config.accent_hex, 0xFF38_BDF8);
                    let zone_id = target.config.id.clone();
                    let target_host = target.host_handle;
                    let target_frame = target.frame_hwnd;

                    let payload = if delta_col != 0 || delta_row != 0 {
                        Some(ZoneDragCommitPayload {
                            old_zone,
                            zone_id,
                            new_col,
                            new_row,
                            delta_col,
                            delta_row,
                            metrics,
                            smtc: st.smtc.clone(),
                            host_hwnd: st.host_hwnd,
                        })
                    } else {
                        None
                    };

                    let already_at_target = st.cur_frame_x == snapped_rect.frame_left
                        && st.cur_frame_y == snapped_rect.frame_top
                        && st.cur_handle_x == hl
                        && st.cur_handle_y == ht;
                    if already_at_target {
                        st.stop_drag_timer();
                        st.set_smooth_active(false);
                        st.move_windows_atomic(
                            target_frame,
                            snapped_rect.frame_left,
                            snapped_rect.frame_top,
                            hl,
                            ht,
                            None,
                        );
                        st.glass.zone_sync_tracked_position(
                            target_host,
                            snapped_rect.frame_left,
                            snapped_rect.frame_top,
                        );
                        let _ = st.glass.zone_repaint_glass_only(target_host);
                        if st.handle_visible {
                            st.render_handle(hl, ht, hw, hh, accent);
                        }
                        immediate_commit = payload;
                    } else {
                        st.snap_anim = Some(ZoneSnapAnim {
                            host_handle: target_host,
                            frame_hwnd: target_frame,
                            accent_argb: accent,
                            handle_w: hw,
                            handle_h: hh,
                            from_frame_x: st.cur_frame_x,
                            from_frame_y: st.cur_frame_y,
                            to_frame_x: snapped_rect.frame_left,
                            to_frame_y: snapped_rect.frame_top,
                            from_handle_x: st.cur_handle_x,
                            from_handle_y: st.cur_handle_y,
                            to_handle_x: hl,
                            to_handle_y: ht,
                            started_at: Instant::now(),
                            duration_ms: ZONE_SNAP_DURATION_MS,
                            pending_commit: payload,
                        });
                        st.set_smooth_active(true);
                        st.start_drag_timer();
                    }
                }
            });
            if was_down {
                unsafe { ReleaseCapture() };
            }
            if let Some(payload) = immediate_commit {
                spawn_zone_drag_commit(payload);
            }
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

pub struct ZoneFrameManager {
    glass: Arc<NativeGlassLib>,
    zones: HashMap<String, ActiveZoneHost>,
    visible: bool,
}

impl ZoneFrameManager {
    pub fn new(glass: Arc<NativeGlassLib>) -> Self {
        Self {
            glass,
            zones: HashMap::new(),
            visible: true,
        }
    }

    pub fn sync_from_config(
        &mut self,
        cfg: &HostConfig,
        metrics: &DesktopGridMetrics,
        live_icons: &[DesktopIconPos],
        smtc: Option<&Arc<NativeCoreSmtc>>,
        host_hwnd: usize,
    ) {
        if host_hwnd != 0 {
            LAST_ZONE_HOST_HWND.store(host_hwnd, Ordering::Relaxed);
        }
        if !cfg.show_zone_frames {
            self.clear_all();
            return;
        }

        if !self.glass.has_wallpaper_frame() {
            let _ = self
                .glass
                .refresh_wallpaper_for_desktop(metrics.screen_w, metrics.screen_h, true);
        }
        let has_wp = if self.glass.has_wallpaper_frame() { 1 } else { 0 };
        let skin_code = encode_zone_skin_code(&cfg.zone_frame_style);
        let fold_cfg = cfg.spatial_fold_config();
        let work_cx = metrics.work_left as f32 + metrics.work_w as f32 * 0.5;
        let work_cy = metrics.work_top as f32 + metrics.work_h as f32 * 0.5;
        let half_w = (metrics.work_w as f32 * 0.5).max(1.0);
        let half_h = (metrics.work_h as f32 * 0.5).max(1.0);

        let mut keep_ids = Vec::with_capacity(cfg.zones.len());
        let mut drag_targets = Vec::with_capacity(cfg.zones.len());

        for z in &cfg.zones {
            // Match C# behavior: when top system capsule hides native icons, skip empty "system" zone frame
            if z.id.eq_ignore_ascii_case("system")
                && cfg.top_system_bar_enabled
                && cfg.top_system_bar_hide_native_icons
            {
                continue;
            }
            keep_ids.push(z.id.clone());

            let rect = compute_single_zone_pixel_rect(z, metrics);
            let live_count = count_icons_in_zone(z, metrics, live_icons);
            let spec = DpZoneRenderSpec {
                frame_left_px: rect.frame_left,
                frame_top_px: rect.frame_top,
                frame_width_px: rect.frame_width,
                frame_height_px: rect.frame_height,
                header_height_px: rect.header_height,
                header_at_bottom: if rect.header_at_bottom { 1 } else { 0 },
                item_count: live_count,
                skin_code,
                accent_argb: parse_hex_argb(&z.accent_hex, 0xFF38_BDF8),
                dpi_scale_x: metrics.dpi_scale_x,
                dpi_scale_y: metrics.dpi_scale_y,
                has_wallpaper_tex: has_wp,
            };

            let host_ptr = if let Some(existing) = self.zones.get_mut(&z.id) {
                existing.config = z.clone();
                existing.rect = rect;
                existing.host_handle
            } else {
                let h = self.glass.create_zone_host();
                if h.is_null() {
                    continue;
                }
                self.zones.insert(
                    z.id.clone(),
                    ActiveZoneHost {
                        host_handle: h,
                        config: z.clone(),
                        rect,
                    },
                );
                h
            };

            let _ = self.glass.zone_update(host_ptr, &spec, &z.name);
            let rim = if fold_cfg.prismatic_rim_intensity > 0.01 {
                let cx = rect.frame_left as f32 + rect.frame_width as f32 * 0.5;
                let cy = rect.frame_top as f32 + rect.frame_height as f32 * 0.5;
                let flat_pose = SpatialPose {
                    yaw_deg: 0.0,
                    pitch_deg: 0.0,
                    norm_x: ((cx - work_cx) / half_w).clamp(-1.0, 1.0),
                    norm_y: ((cy - work_cy) / half_h).clamp(-1.0, 1.0),
                    hover_t: 0.0,
                    tilt_factor: 0.0,
                };
                PrismaticRimParams::from_pose(flat_pose, &fold_cfg)
            } else {
                PrismaticRimParams::disabled()
            };
            let _ = self.glass.zone_set_spatial_visuals(host_ptr, None, 0, 0, rim);
            let _ = self.glass.zone_set_visible(host_ptr, self.visible);
            let hwnd: HWND = self.glass.zone_get_hwnd(host_ptr);
            drag_targets.push(ZoneDragTarget {
                host_handle: host_ptr,
                frame_hwnd: hwnd,
                config: z.clone(),
                rect,
            });
        }

        // Destroy removed zones (aborting any drag/snap referencing stale host handles first)
        let stale_ids: Vec<String> = self
            .zones
            .keys()
            .filter(|id| !keep_ids.iter().any(|k| k == *id))
            .cloned()
            .collect();
        if !stale_ids.is_empty() {
            let stale_ptrs: Vec<*mut c_void> = stale_ids
                .iter()
                .filter_map(|id| self.zones.get(id).map(|z| z.host_handle))
                .collect();
            let mut need_release_capture = false;
            ACTIVE_DRAG.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(st) = guard.as_mut() {
                        let snap_hits_stale = st
                            .snap_anim
                            .as_ref()
                            .is_some_and(|a| stale_ptrs.contains(&a.host_handle));
                        let drag_hits_stale = st
                            .bound_idx
                            .and_then(|i| st.targets.get(i))
                            .is_some_and(|t| stale_ptrs.contains(&t.host_handle));
                        if snap_hits_stale || drag_hits_stale {
                            need_release_capture = st.abort_all_interactions();
                            st.bound_idx = None;
                        }
                    }
                }
            });
            if need_release_capture {
                unsafe { ReleaseCapture() };
            }
            for id in stale_ids {
                if let Some(removed) = self.zones.remove(&id) {
                    self.glass.destroy_zone_host(removed.host_handle);
                }
            }
        }

        // Horizontal floating Dock is excluded locally via its precise `SystemReserved` capsule rect;
        // never deduct full-width bottom margin across the entire screen.
        let dock_reserved_px = 0;
        SharedDragHandle::ensure_handle_window(
            &self.glass,
            smtc,
            host_hwnd,
            metrics,
            dock_reserved_px,
            &cfg.zone_frame_style,
            drag_targets,
            self.visible,
        );
    }

    /// Desktop zone frames render 100% deterministic hardware DComp translucent Liquid Glass
    /// (zero live-wallpaper bitmap stamping), so background live-wallpaper ticks NEVER need to
    /// clear or repaint healthy zone surfaces. Kept as a no-op hook for API symmetry.
    #[allow(dead_code)]
    pub fn repaint_glass_batch(&mut self, _max_count: usize) -> bool {
        false
    }

    #[allow(dead_code)]
    pub fn repaint_glass_only(&mut self) {
        while self.repaint_glass_batch(usize::MAX) {}
    }

    pub fn set_all_visible(&mut self, visible: bool) {
        self.visible = visible;
        for z in self.zones.values() {
            let _ = self.glass.zone_set_visible(z.host_handle, visible);
        }
        let mut need_release_capture = false;
        ACTIVE_DRAG.with(|cell| {
            if let Ok(mut guard) = cell.try_borrow_mut() {
                if let Some(st) = guard.as_mut() {
                    st.visible = visible;
                    if !visible {
                        need_release_capture = st.abort_all_interactions();
                        st.hide_handle();
                    }
                }
            }
        });
        if need_release_capture {
            unsafe { ReleaseCapture() };
        }
    }

    pub fn clear_all(&mut self) {
        let old_drag = ACTIVE_DRAG.with(|cell| {
            cell.try_borrow_mut().ok().and_then(|mut g| g.take())
        });
        drop(old_drag);
        for (_, z) in self.zones.drain() {
            self.glass.destroy_zone_host(z.host_handle);
        }
    }
}

impl Drop for ZoneFrameManager {
    fn drop(&mut self) {
        self.clear_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_metrics() -> DesktopGridMetrics {
        DesktopGridMetrics {
            screen_w: 1920,
            screen_h: 1080,
            work_left: 0,
            work_top: 40,
            work_w: 1920,
            work_h: 1040,
            dpi_scale_x: 1.0,
            dpi_scale_y: 1.0,
            cell_w: 80,
            cell_h: 100,
            grid_origin_x: 16,
            grid_origin_y: 42,
            icon_bounds_offset_x: -14,
            icon_bounds_offset_y: 3,
            icon_bounds_w: 80,
            icon_bounds_h: 90,
            listview_screen_origin_x: 0,
            listview_screen_origin_y: 0,
            top_external_bar_bottom: 40,
        }
    }

    #[test]
    fn snapped_zone_cell_clamps_to_work_area_grid() {
        let m = test_metrics();
        assert_eq!(compute_snapped_zone_cell(1, 1, 3, 3, 165, 210, &m), (3, 3));
        assert_eq!(compute_snapped_zone_cell(1, 1, 3, 3, -500, -500, &m), (0, 0));
        assert_eq!(compute_snapped_zone_cell(1, 1, 3, 3, 5000, 5000, &m), (21, 7));
    }

    #[test]
    fn collect_zone_icon_moves_shifts_only_zone_members() {
        let m = test_metrics();
        let z = ZoneConfig {
            id: "work".into(),
            name: "办公".into(),
            accent_hex: "#38BDF8".into(),
            start_col: 1,
            start_row: 1,
            cols: 2,
            rows: 2,
            auto_size: true,
            custom_position: false,
            keywords: Vec::new(),
            extensions: Vec::new(),
            ..Default::default()
        };
        let icons = vec![
            DesktopIconPos {
                index: 0,
                x: 16 + 80,
                y: 42 + 100,
                label: "In1".into(),
            },
            DesktopIconPos {
                index: 1,
                x: 16 + 2 * 80,
                y: 42 + 2 * 100,
                label: "In2".into(),
            },
            DesktopIconPos {
                index: 2,
                x: 16 + 5 * 80,
                y: 42 + 100,
                label: "Out".into(),
            },
        ];
        let moves = collect_zone_icon_moves(&z, 2, -1, &m, &icons);
        assert_eq!(moves.len(), 2);
        assert_eq!(moves[0], (0, 16 + 3 * 80, 42));
        assert_eq!(moves[1], (1, 16 + 4 * 80, 42 + 100));
    }

    #[test]
    fn resolve_non_overlapping_zone_cell_avoids_other_zone_and_dock_margin() {
        let m = DesktopGridMetrics {
            screen_w: 1920,
            screen_h: 1080,
            work_left: 0,
            work_top: 0,
            work_w: 1920,
            work_h: 1040,
            dpi_scale_x: 1.0,
            dpi_scale_y: 1.0,
            cell_w: 100,
            cell_h: 100,
            grid_origin_x: 20,
            grid_origin_y: 20,
            icon_bounds_offset_x: 0,
            icon_bounds_offset_y: 0,
            icon_bounds_w: 76,
            icon_bounds_h: 88,
            listview_screen_origin_x: 0,
            listview_screen_origin_y: 0,
            top_external_bar_bottom: 0,
        };
        let zones = vec![
            ZoneConfig {
                id: "a".into(),
                name: "A".into(),
                accent_hex: "#38BDF8".into(),
                start_col: 0,
                start_row: 0,
                cols: 3,
                rows: 3,
                auto_size: true,
                custom_position: false,
                keywords: Vec::new(),
                extensions: Vec::new(),
                ..Default::default()
            },
            ZoneConfig {
                id: "b".into(),
                name: "B".into(),
                accent_hex: "#10B981".into(),
                start_col: 5,
                start_row: 0,
                cols: 3,
                rows: 3,
                auto_size: true,
                custom_position: false,
                keywords: Vec::new(),
                extensions: Vec::new(),
                ..Default::default()
            },
        ];
        let (c, r) = resolve_non_overlapping_zone_cell("b", 0, 0, 3, 3, &zones, &m, 200);
        assert!(!zones_overlap_cells(c, r, 3, 3, 0, 0, 3, 3));
        assert!((r + 3) * 100 <= 1040 - 200);
    }

    #[test]
    fn cubic_ease_out_is_monotonic_and_clamped() {
        assert_eq!(cubic_ease_out(-0.5), 0.0);
        assert_eq!(cubic_ease_out(0.0), 0.0);
        assert!((cubic_ease_out(0.5) - 0.875).abs() < 1e-9);
        assert_eq!(cubic_ease_out(1.0), 1.0);
        assert_eq!(cubic_ease_out(2.0), 1.0);
        let mut prev = 0.0;
        for step in 1..=20 {
            let v = cubic_ease_out(step as f64 / 20.0);
            assert!(v >= prev);
            prev = v;
        }
    }

    #[test]
    fn arrange_planner_classifies_all_domains_clamps_small_screens_and_places_overflow() {
        let mut cfg = HostConfig::default();
        cfg.zones = vec![
            ZoneConfig {
                id: "ecommerce".into(),
                name: "跨境电商".into(),
                accent_hex: "#F59E0B".into(),
                start_col: 0,
                start_row: 1,
                cols: 2,
                rows: 1,
                auto_size: false, // fixed 2-slot capacity to test overflow placement
                custom_position: false,
                keywords: vec!["紫鸟".into(), "amazon".into()],
                extensions: vec![".xlsx".into()],
                ..Default::default()
            },
            ZoneConfig {
                id: "design".into(),
                name: "视觉设计".into(),
                accent_hex: "#EC4899".into(),
                start_col: 3,
                start_row: 1,
                cols: 2,
                rows: 2,
                auto_size: true,
                custom_position: false,
                keywords: vec!["upscayl".into(), "美图".into()],
                extensions: vec![".png".into()],
                ..Default::default()
            },
            ZoneConfig {
                id: "dev".into(),
                name: "开发 & AI".into(),
                accent_hex: "#38BDF8".into(),
                start_col: 6,
                start_row: 1,
                cols: 2,
                rows: 2,
                auto_size: true,
                custom_position: false,
                keywords: vec!["git".into(), "visual studio code".into()],
                extensions: vec![".rs".into()],
                ..Default::default()
            },
            ZoneConfig {
                id: "social".into(),
                name: "社交娱乐".into(),
                accent_hex: "#A855F7".into(),
                start_col: 9,
                start_row: 1,
                cols: 2,
                rows: 2,
                auto_size: true,
                custom_position: false,
                keywords: vec!["qq".into(), "steam".into()],
                extensions: vec![".mp3".into()],
                ..Default::default()
            },
            ZoneConfig {
                id: "tools".into(),
                name: "效率工具".into(),
                accent_hex: "#10B981".into(),
                start_col: 30, // intentionally out-of-bounds to verify multi-screen clamping!
                start_row: 20,
                cols: 2,
                rows: 2,
                auto_size: true,
                custom_position: false,
                keywords: vec!["chrome".into(), "todesk".into()],
                extensions: vec![".rdp".into()],
                ..Default::default()
            },
        ];

        let m = DesktopGridMetrics {
            screen_w: 1280,
            screen_h: 720,
            work_left: 0,
            work_top: 0,
            work_w: 1280,
            work_h: 680,
            dpi_scale_x: 1.0,
            dpi_scale_y: 1.0,
            cell_w: 80,  // 16 cols
            cell_h: 100, // 6 rows
            grid_origin_x: 16,
            grid_origin_y: 12,
            icon_bounds_offset_x: 0,
            icon_bounds_offset_y: 0,
            icon_bounds_w: 80,
            icon_bounds_h: 90,
            listview_screen_origin_x: 0,
            listview_screen_origin_y: 0,
            top_external_bar_bottom: 0,
        };

        let disk_items = vec![
            DiskDesktopItem { full_path: r"C:\D\紫鸟.lnk".into(), file_name: "紫鸟.lnk".into(), display_label: "紫鸟".into(), ext: "lnk".into(), is_dir: false },
            DiskDesktopItem { full_path: r"C:\D\Amazon报表.xlsx".into(), file_name: "Amazon报表.xlsx".into(), display_label: "Amazon报表.xlsx".into(), ext: "xlsx".into(), is_dir: false },
            DiskDesktopItem { full_path: r"C:\D\Amazon备份.xlsx".into(), file_name: "Amazon备份.xlsx".into(), display_label: "Amazon备份.xlsx".into(), ext: "xlsx".into(), is_dir: false },
            DiskDesktopItem { full_path: r"C:\D\Upscayl.lnk".into(), file_name: "Upscayl.lnk".into(), display_label: "Upscayl".into(), ext: "lnk".into(), is_dir: false },
            DiskDesktopItem { full_path: r"C:\D\Git Bash.lnk".into(), file_name: "Git Bash.lnk".into(), display_label: "Git Bash".into(), ext: "lnk".into(), is_dir: false },
            DiskDesktopItem { full_path: r"C:\D\Visual Studio Code.lnk".into(), file_name: "Visual Studio Code.lnk".into(), display_label: "Visual Studio Code".into(), ext: "lnk".into(), is_dir: false },
            DiskDesktopItem { full_path: r"C:\D\QQ.lnk".into(), file_name: "QQ.lnk".into(), display_label: "QQ".into(), ext: "lnk".into(), is_dir: false },
            DiskDesktopItem { full_path: r"C:\D\Steam.lnk".into(), file_name: "Steam.lnk".into(), display_label: "Steam".into(), ext: "lnk".into(), is_dir: false },
            DiskDesktopItem { full_path: r"C:\D\Google Chrome.lnk".into(), file_name: "Google Chrome.lnk".into(), display_label: "Google Chrome".into(), ext: "lnk".into(), is_dir: false },
            DiskDesktopItem { full_path: r"C:\D\Default.rdp".into(), file_name: "Default.rdp".into(), display_label: "Default.rdp".into(), ext: "rdp".into(), is_dir: false },
        ];
        let lookup = desktop_snapshot::build_disk_item_lookup(&disk_items, false);

        // Start all icons piled at (0, 0)
        let live_icons: Vec<DesktopIconPos> = disk_items
            .iter()
            .enumerate()
            .map(|(i, it)| DesktopIconPos {
                index: i as i32,
                x: 0,
                y: 0,
                label: it.display_label.clone(),
            })
            .collect();

        let moves = plan_icon_zone_arrangement(&cfg, &m, &live_icons, &disk_items, &lookup, false);
        assert_eq!(moves.len(), disk_items.len(), "every icon including overflow must be placed");

        let by_idx: HashMap<i32, (i32, i32)> = moves
            .iter()
            .map(|&(idx, x, y)| (idx, ((x - 16) / 80, (y - 12) / 100)))
            .collect();

        // Check every cell is unique and inside the 16x6 screen bounds
        let unique_cells: HashSet<(i32, i32)> = by_idx.values().copied().collect();
        assert_eq!(unique_cells.len(), disk_items.len());
        for &(c, r) in &unique_cells {
            assert!((0..16).contains(&c) && (0..6).contains(&r), "off-screen cell ({c}, {r})");
        }

        // 紫鸟 (idx 0, app) takes first ecommerce slot (0, 1); one spreadsheet takes (1, 1), the other overflows cleanly to Row >= 1
        assert_eq!(by_idx[&0], (0, 1));
        let (in_ec, ov_cell) = if by_idx[&1] == (1, 1) {
            (by_idx[&1], by_idx[&2])
        } else {
            (by_idx[&2], by_idx[&1])
        };
        assert_eq!(in_ec, (1, 1));
        assert!(ov_cell.1 >= 1, "overflow should prefer Row >= 1, got {:?}", ov_cell);
        assert!(!(ov_cell.0 < 2 && ov_cell.1 == 1), "overflow must not overlap ecommerce");
        // Upscayl (idx 3) in design (cols 3..5, rows 1..3)
        assert!((3..5).contains(&by_idx[&3].0) && (1..3).contains(&by_idx[&3].1));
        // Git Bash (idx 4) & VS Code (idx 5) in dev (cols 6..8, rows 1..3)
        assert!((6..8).contains(&by_idx[&4].0) && (1..3).contains(&by_idx[&4].1));
        assert!((6..8).contains(&by_idx[&5].0) && (1..3).contains(&by_idx[&5].1));
        // QQ (idx 6) & Steam (idx 7) in social (cols 9..11, rows 1..3)
        assert!((9..11).contains(&by_idx[&6].0) && (1..3).contains(&by_idx[&6].1));
        assert!((9..11).contains(&by_idx[&7].0) && (1..3).contains(&by_idx[&7].1));
        // Chrome (idx 8) & Default.rdp (idx 9) in clamped tools zone (cols 14..16, rows 4..6)
        assert!((14..16).contains(&by_idx[&8].0) && (4..6).contains(&by_idx[&8].1));
        assert!((14..16).contains(&by_idx[&9].0) && (4..6).contains(&by_idx[&9].1));
    }

    #[test]
    fn plan_icon_zone_arrangement_shields_pinned_single_tiles_and_preserves_cells() {
        use crate::config::PinnedSingleTileConfig;

        let mut cfg = HostConfig::default();
        cfg.zones = vec![ZoneConfig {
            id: "dev".into(),
            name: "开发".into(),
            accent_hex: "#38BDF8".into(),
            start_col: 0,
            start_row: 1,
            cols: 2,
            rows: 2,
            auto_size: true,
            custom_position: false,
            keywords: vec!["git".into(), "code".into()],
            extensions: vec![".rs".into()],
            ..Default::default()
        }];
        cfg.pinned_single_tiles = vec![
            PinnedSingleTileConfig {
                id: "tile_vscode".into(),
                path: r"c:/d/Visual Studio Code.lnk".into(), // forward slashes + mixed case
                wing: "right".into(),
                col: 1,
                row: 0,
                ..Default::default()
            },
            PinnedSingleTileConfig {
                id: "tile_recycle".into(),
                path: r"shell::virtual\回收站".into(),
                wing: "left".into(),
                col: 0,
                row: 1,
                ..Default::default()
            },
        ];

        let m = test_metrics();
        let disk_items = vec![
            DiskDesktopItem {
                full_path: r"C:\D\Visual Studio Code.lnk".into(),
                file_name: "Visual Studio Code.lnk".into(),
                display_label: "Visual Studio Code".into(),
                ext: "lnk".into(),
                is_dir: false,
            },
            DiskDesktopItem {
                full_path: r"C:\D\Git Bash.lnk".into(),
                file_name: "Git Bash.lnk".into(),
                display_label: "Git Bash".into(),
                ext: "lnk".into(),
                is_dir: false,
            },
        ];
        let lookup = desktop_snapshot::build_disk_item_lookup(&disk_items, false);

        // Place pinned VS Code at cell (0, 1) inside dev zone, pinned virtual Recycle Bin at (5, 2) outside zone,
        // and unpinned Git Bash at (8, 4).
        let live_icons = vec![
            DesktopIconPos {
                index: 0,
                x: m.grid_origin_x,
                y: m.grid_origin_y + m.cell_h,
                label: "Visual Studio Code".into(),
            },
            DesktopIconPos {
                index: 1,
                x: m.grid_origin_x + 5 * m.cell_w,
                y: m.grid_origin_y + 2 * m.cell_h,
                label: "回收站".into(),
            },
            DesktopIconPos {
                index: 2,
                x: m.grid_origin_x + 8 * m.cell_w,
                y: m.grid_origin_y + 4 * m.cell_h,
                label: "Git Bash".into(),
            },
        ];

        // Even during full arrange (`only_unplaced = false`), pinned single tiles must NEVER move
        // and Git Bash must NOT overwrite pinned VS Code's occupied cell (0, 1).
        let moves = plan_icon_zone_arrangement(&cfg, &m, &live_icons, &disk_items, &lookup, false);
        assert_eq!(moves.len(), 1, "only unpinned Git Bash should move");
        assert_eq!(moves[0].0, 2);
        let moved_col = (moves[0].1 - m.grid_origin_x) / m.cell_w;
        let moved_row = (moves[0].2 - m.grid_origin_y) / m.cell_h;
        assert_eq!(
            (moved_col, moved_row),
            (1, 1),
            "Git Bash must skip (0, 1) occupied by pinned tile and take (1, 1)"
        );

        // Incremental arrange (`only_unplaced = true`) also leaves pinned single tiles untouched.
        let inc_moves =
            plan_icon_zone_arrangement(&cfg, &m, &live_icons, &disk_items, &lookup, true);
        assert_eq!(inc_moves.len(), 1);
        assert_eq!(inc_moves[0].0, 2);
    }
}
