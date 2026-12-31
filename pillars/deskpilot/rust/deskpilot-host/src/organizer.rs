//! Pure-Rust Collapsible Optical Liquid Glass Desktop Organizer Capsule (`DesktopOrganizerWindow.cs` 1:1 parity):
//! - Collapsed capsule (`236x46`, radius `23`) <-> Draggable & Edge-Resizable Expanded Workbench (`expanded_width x expanded_height`)
//! - Header bar: `[⊞]` toggle + `[桌面]` + `[文件]` tabs, draggable anywhere on header (`PosX` / `PosY` lossless config writeback)
//! - Expanded resizing on left / right / bottom edges & corners (`ExpandedWidth` / `ExpandedHeight` lossless config writeback)
//! - `[桌面]` tab: Zone filter pills (`[全部]` + configured `Zones` with colored dots), grouped-by-zone overview or single-zone grid
//! - `[文件]` tab: Desktop folders & loose non-executable files grid
//! - Real Windows Shell icons (`extract_file_icon_sprite` / `extract_sys_target_sprite`), off-UI-thread scan, smooth wheel scroll + 4px glass thumb scrollbar
//! - True `deskpilot-glass` Snell optical refraction + 4-stage Rolled Bevel + 3D Fresnel fallback

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use deskpilot_glass::{
    OverlayBitmapLayer, OverlayEllipse, OverlayLine, OverlayPrimitive, OverlayPrismaticRim,
    OverlayRichText, OverlayRoundedRect, OverlayTextAlign, PrismaticRimParams, SpatialFoldConfig,
    SpatialPose, SpringTransition, unproject_point_2d,
};
use windows_numerics::Matrix4x4;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{ScreenToClient, ValidateRect};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    GetCursorPos, IsIconic, IsWindow, IsWindowVisible, KillTimer, LoadCursorW, MF_STRING,
    PostMessageW, RegisterClassExW, SW_HIDE,
    SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetCursor,
    SetForegroundWindow, SetTimer, SetWindowPos, ShowWindow, TPM_BOTTOMALIGN, TPM_RIGHTBUTTON,
    TrackPopupMenu, WM_APP, WM_CAPTURECHANGED, WM_COMMAND, WM_DESTROY, WM_ERASEBKGND,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCHITTEST,
    WM_PAINT, WM_RBUTTONUP, WM_SETCURSOR, WM_TIMER, WM_WINDOWPOSCHANGING, WNDCLASSEXW,
    WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_POPUP,
};

use crate::config::{
    DesktopGridMetrics, DesktopOrganizerConfig, HostConfig, ZoneConfig, save_organizer_state,
};
use crate::desktop::to_wide_z;
use crate::desktop_layout::RectF;
use crate::desktop_snapshot;
use crate::glass::{
    DESKTOP_TEXT_MUTED, DESKTOP_TEXT_PRIMARY, DESKTOP_TEXT_SECONDARY, NativeGlassLib,
    encode_zone_skin_code, parse_hex_argb, push_desktop_glass_text,
    resolve_concentric_inner_radius_px, resolve_unified_outer_radius_px,
};
use crate::icons::{self, SpritePbgra};
use crate::ipc;
use crate::launcher;
use crate::topbar_capsule;

const COLLAPSED_W: f32 = 236.0;
const COLLAPSED_H: f32 = 46.0;
const MIN_EXPANDED_W: f32 = 320.0;
const MAX_EXPANDED_W: f32 = 760.0;
const MIN_EXPANDED_H: f32 = 320.0;
const MAX_EXPANDED_H: f32 = 820.0;

const TIMER_ORG_MORPH_ID: usize = 0x7601;
const TIMER_ORG_DRAG_SETTLE_ID: usize = 0x7602;
const ORG_MORPH_TIMER_MS: u32 = 8;
const ORG_DRAG_SETTLE_MS: u32 = 80;
const WM_ORG_SCAN_DONE: u32 = WM_APP + 0x441;
const WM_HOST_SYNC_OVERLAYS: u32 = WM_APP + 0x203;

const CMD_ORG_TOGGLE: usize = 3201;
const CMD_ORG_REFRESH: usize = 3202;
const CMD_ORG_SETTINGS: usize = 3203;
const CMD_ORG_DISABLE: usize = 3204;
const CMD_ORG_TOGGLE_EDIT: usize = 3205;
const WM_MOUSELEAVE_MSG: u32 = 0x02A3;
const WM_SYSCOMMAND: u32 = 0x0112;
const SC_MINIMIZE: usize = 0xF020;

const IDC_ARROW: *const u16 = 32512 as *const u16;
const IDC_SIZENWSE: *const u16 = 32642 as *const u16;
const IDC_SIZENESW: *const u16 = 32643 as *const u16;
const IDC_SIZEWE: *const u16 = 32644 as *const u16;
const IDC_SIZENS: *const u16 = 32645 as *const u16;
const HTCLIENT: LRESULT = 1;
const HTTRANSPARENT: LRESULT = -1;
const MA_NOACTIVATE: LRESULT = 3;

static SCAN_SEQ: AtomicU64 = AtomicU64::new(1);
static ORG_SCAN_INVALIDATE_GEN: AtomicU64 = AtomicU64::new(0);
static ORG_HOST_HWND: AtomicUsize = AtomicUsize::new(0);
static ORG_CONFIG_SAVE_LOCK: Mutex<()> = Mutex::new(());
static ACTIVE_ORG_SCREEN_RECT: Mutex<Option<RectF>> = Mutex::new(None);

fn set_active_screen_rect(rect: Option<RectF>) {
    if let Ok(mut guard) = ACTIVE_ORG_SCREEN_RECT.lock() {
        *guard = rect;
    }
}

/// Returns the live screen-space rectangle of the Desktop Organizer capsule/workbench when visible
/// so top-center overlays (such as the `Alt+E` Spatial Tuner) cleanly avoid overlapping it.
pub fn active_screen_rect() -> Option<RectF> {
    ACTIVE_ORG_SCREEN_RECT.lock().ok().and_then(|g| *g)
}

#[cfg(test)]
pub(crate) fn set_active_screen_rect_for_test(rect: Option<RectF>) {
    set_active_screen_rect(rect);
}

fn should_draw_organizer_edit_chrome(expanded: bool, edit_mode: bool) -> bool {
    expanded && edit_mode
}

fn can_interact_organizer_geometry(expanded: bool, edit_mode: bool) -> bool {
    !expanded || edit_mode
}

/// Top organizer capsule & expanded workbench stay strictly 0° flat (matching Dynamic Island & Dock),
/// so spatial 3D fold padding is always `(0, 0)`.
#[inline]
pub fn compute_organizer_fold_padding(
    _lx: i32,
    _ly: i32,
    _lw: i32,
    _lh: i32,
    _expanded: bool,
    _metrics: &DesktopGridMetrics,
    _fold_cfg: &SpatialFoldConfig,
) -> (i32, i32) {
    (0, 0)
}

#[allow(clippy::too_many_arguments)]
fn spawn_save_organizer_state(
    enabled: Option<bool>,
    expanded: Option<bool>,
    active_tab: Option<String>,
    active_zone_id: Option<String>,
    pos_x: Option<f64>,
    pos_y: Option<f64>,
    expanded_width: Option<f64>,
    expanded_height: Option<f64>,
) {
    thread::spawn(move || {
        let _guard = ORG_CONFIG_SAVE_LOCK.lock();
        let _ = save_organizer_state(
            None,
            enabled,
            expanded,
            active_tab.as_deref(),
            active_zone_id.as_deref(),
            pos_x,
            pos_y,
            expanded_width,
            expanded_height,
        );
    });
}

/// Pure decision policy for rebuilding the Organizer's optical Liquid Glass plate.
/// Never substitutes a dark flat rectangle during morph/resize: instead, intermediate 8ms/16ms
/// frames GPU-stretch the cached optical `backdrop_buf` (identical passthrough tint & liquid-mercury
/// rim) and rebuild real optical glass every >=32ms on meaningful geometry change, plus 1:1 on settle.
#[allow(clippy::too_many_arguments)]
fn should_rebuild_organizer_plate(
    fast_plate: bool,
    has_cached_plate: bool,
    exact_match: bool,
    skin_changed: bool,
    elapsed_ms: u128,
    dw: i32,
    dh: i32,
    dsx: i32,
    dsy: i32,
) -> bool {
    if !has_cached_plate || skin_changed {
        return true;
    }
    if !fast_plate {
        return !exact_match;
    }
    elapsed_ms >= 32 && (dw.abs() >= 24 || dh.abs() >= 18 || dsx.abs() >= 24 || dsy.abs() >= 18)
}

#[derive(Clone)]
pub struct OrgEntry {
    pub full_path: String,
    pub label: String,
    pub is_dir: bool,
    pub zone_id: String,
    pub sys_id: Option<String>,
    pub live_pos: Option<(i32, i32)>,
    pub sprite: Option<SpritePbgra>,
}

#[derive(Clone)]
struct OrgTileLayout {
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
    entry_idx: usize,
}

#[derive(Clone)]
struct OrgPillLayout {
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
    zone_id: String,
    short_name: String,
    accent_hex: String,
    selected: bool,
}

#[derive(Clone)]
struct OrgSectionLayout {
    title: String,
    accent_hex: String,
    count: usize,
    header_top: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResizeEdge {
    None,
    Left,
    Right,
    Bottom,
    BottomLeft,
    BottomRight,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OrgHeaderHit {
    Toggle,
    DesktopTab,
    FilesTab,
    DragBar,
}

/// 1:1 port of `DesktopOrganizerWindow.Items.cs` `ShortZonePillName`.
pub fn short_zone_pill_name(name: &str) -> String {
    let mut clean = name.trim();
    if clean.is_empty() {
        return "分区".to_string();
    }
    if let Some(amp) = clean.find('&') {
        if amp > 0 {
            clean = clean[..amp].trim();
        }
    }
    if let Some(sp) = clean.find(' ') {
        if sp > 0 {
            clean = clean[..sp].trim();
        }
    }
    let out: String = clean.chars().take(4).collect();
    if out.is_empty() {
        "分区".to_string()
    } else {
        out
    }
}

/// Computes target DIP/pixel card size and top-left screen coordinates (`anchor_right` aware).
pub fn compute_organizer_rect(
    cfg: &DesktopOrganizerConfig,
    metrics: &DesktopGridMetrics,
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
    let card_w = if cfg.expanded {
        cfg.expanded_width.clamp(MIN_EXPANDED_W as f64, MAX_EXPANDED_W as f64) as f32
    } else {
        COLLAPSED_W
    };
    let card_h = if cfg.expanded {
        cfg.expanded_height.clamp(MIN_EXPANDED_H as f64, MAX_EXPANDED_H as f64) as f32
    } else {
        COLLAPSED_H
    };
    let w = (card_w * dx).round() as i32;
    let h = (card_h * dy).round() as i32;

    let work_l = metrics.work_left;
    let work_t = metrics.work_top.max(metrics.top_external_bar_bottom);
    let work_r = metrics.work_left + metrics.work_w;
    let work_b = metrics.work_top + metrics.work_h;

    let pos_x_px = (cfg.pos_x as f32) * dx;
    let pos_y_px = (cfg.pos_y as f32) * dy;
    let invalid_pos = cfg.pos_x < -10.0
        || pos_x_px < (work_l as f32 - 20.0 * dx)
        || pos_x_px > (work_r as f32 - 40.0 * dx)
        || cfg.pos_y < -10.0
        || pos_y_px < (metrics.work_top as f32 - 20.0 * dy)
        || pos_y_px > (work_b as f32 - 40.0 * dy);

    let (x, y) = if invalid_pos {
        (
            (work_r - w - (14.0 * dx).round() as i32).max(work_l + 8),
            work_t + (14.0 * dy).round() as i32,
        )
    } else {
        (
            (pos_x_px.round() as i32).clamp(work_l + 4, (work_r - w - 4).max(work_l + 4)),
            (pos_y_px.round() as i32).clamp(work_t + 4, (work_b - h - 4).max(work_t + 4)),
        )
    };
    (x, y, w, h)
}

/// Resolves the on-screen display rectangle for the Organizer while keeping the persisted user
/// anchor (`cfg.pos_x`, `cfg.pos_y`) strictly separate from any temporary expanded-state shift
/// (right-edge expansion or obstacle avoidance against right-side Bento zones).
///
/// Returns `(display_x, display_y, w, h, has_temp_offset)`.
pub fn resolve_organizer_display_rect(
    cfg: &DesktopOrganizerConfig,
    metrics: &DesktopGridMetrics,
    obstacles: &[crate::desktop_layout::DesktopObstacle],
    avoid_obstacles_when_expanded: bool,
) -> (i32, i32, i32, i32, bool) {
    let mut collapsed_cfg = cfg.clone();
    collapsed_cfg.expanded = false;
    let (anchor_x, anchor_y, collapsed_w, collapsed_h) =
        compute_organizer_rect(&collapsed_cfg, metrics);
    if !cfg.expanded {
        return (anchor_x, anchor_y, collapsed_w, collapsed_h, false);
    }

    let (_, _, tw, th) = compute_organizer_rect(cfg, metrics);
    let work_l = metrics.work_left;
    let work_t = metrics.work_top.max(metrics.top_external_bar_bottom);
    let work_r = metrics.work_left + metrics.work_w;
    let work_b = metrics.work_top + metrics.work_h;
    let anchor_right = anchor_x + collapsed_w > work_l + (metrics.work_w * 55 / 100);
    let raw_x = if anchor_right {
        (anchor_x + collapsed_w - tw).clamp(work_l + 4, (work_r - tw - 4).max(work_l + 4))
    } else {
        anchor_x.clamp(work_l + 4, (work_r - tw - 4).max(work_l + 4))
    };
    let raw_y = anchor_y.clamp(work_t + 4, (work_b - th - 4).max(work_t + 4));

    let (tx, ty) = if avoid_obstacles_when_expanded && !obstacles.is_empty() {
        let dpi = if metrics.dpi_scale_x > 0.1 {
            metrics.dpi_scale_x
        } else {
            1.0
        };
        let work_rect = RectF::new(
            metrics.work_left as f32,
            metrics.work_top as f32,
            metrics.work_w as f32,
            metrics.work_h as f32,
        );
        let resolved = crate::desktop_layout::resolve_non_overlapping_rect(
            RectF::new(raw_x as f32, raw_y as f32, tw as f32, th as f32),
            obstacles,
            work_rect,
            dpi,
        );
        (resolved.x.round() as i32, resolved.y.round() as i32)
    } else {
        (raw_x, raw_y)
    };
    let has_temp_offset = (tx - anchor_x).abs() > 1 || (ty - anchor_y).abs() > 1;
    (tx, ty, tw, th, has_temp_offset)
}

/// Computes the `(pos_x, pos_y)` values to persist into `config.json`.
/// Returns `None` when the current display position carries a temporary expanded avoidance offset
/// or when geometry persistence is for a resize-only operation, guaranteeing zero coordinate drift.
#[inline]
pub fn resolve_persisted_organizer_pos(
    logical_x: i32,
    logical_y: i32,
    dpi: f64,
    update_pos: bool,
    expanded_temp_offset: bool,
) -> Option<(f64, f64)> {
    if !update_pos || expanded_temp_offset {
        return None;
    }
    let safe_dpi = if dpi.is_finite() && dpi > 0.1 { dpi } else { 1.0 };
    Some((((logical_x as f64) / safe_dpi).round(), ((logical_y as f64) / safe_dpi).round()))
}

pub fn hit_test_header(px: f32, py: f32, dpi: f32) -> OrgHeaderHit {
    if py > COLLAPSED_H * dpi {
        return OrgHeaderHit::DragBar;
    }
    let pad_l = 12.0 * dpi;
    let btn_sz = 28.0 * dpi;
    if px >= pad_l && px <= pad_l + btn_sz && py >= 8.0 * dpi && py <= 38.0 * dpi {
        return OrgHeaderHit::Toggle;
    }
    let t1_l = pad_l + btn_sz + 8.0 * dpi;
    let t1_r = t1_l + 54.0 * dpi;
    if px >= t1_l && px <= t1_r && py >= 8.0 * dpi && py <= 38.0 * dpi {
        return OrgHeaderHit::DesktopTab;
    }
    let t2_l = t1_r + 6.0 * dpi;
    let t2_r = t2_l + 54.0 * dpi;
    if px >= t2_l && px <= t2_r && py >= 8.0 * dpi && py <= 38.0 * dpi {
        return OrgHeaderHit::FilesTab;
    }
    OrgHeaderHit::DragBar
}

pub fn hit_test_resize_edge(px: f32, py: f32, w: f32, h: f32, dpi: f32, expanded: bool) -> ResizeEdge {
    if !expanded {
        return ResizeEdge::None;
    }
    let band = 9.0 * dpi;
    let on_left = px <= band && py > COLLAPSED_H * dpi;
    let on_right = px >= (w - band) && py > COLLAPSED_H * dpi;
    let on_bottom = py >= (h - band);
    match (on_left, on_right, on_bottom) {
        (true, _, true) => ResizeEdge::BottomLeft,
        (_, true, true) => ResizeEdge::BottomRight,
        (true, _, false) => ResizeEdge::Left,
        (_, true, false) => ResizeEdge::Right,
        (false, false, true) => ResizeEdge::Bottom,
        _ => ResizeEdge::None,
    }
}

fn scan_organizer_entries(
    desktop_apps_only: bool,
    zones: &[ZoneConfig],
    manual_overrides: &HashMap<String, String>,
) -> Vec<OrgEntry> {
    let disk_items = desktop_snapshot::scan_visible_desktop_items();
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();

    if desktop_apps_only {
        let (_, _, live_map) = desktop_snapshot::probe_live_icon_zone_map(zones);

        for item in &disk_items {
            let dedup_key = item.full_path.trim().replace('/', "\\").to_lowercase();
            if !seen.insert(dedup_key) {
                continue;
            }
            let zone_id = desktop_snapshot::classify_desktop_entry(
                &item.full_path,
                &item.file_name,
                &item.display_label,
                item.is_dir,
                zones,
                manual_overrides,
                Some(&live_map),
            );
            // Avoid duplicating a stray desktop shortcut (e.g. 此电脑.lnk) alongside the 5 built-in system entries
            if zone_id.eq_ignore_ascii_case("system")
                && desktop_snapshot::is_builtin_system_label(&item.display_label)
            {
                continue;
            }
            let live_pos = desktop_snapshot::lookup_live_placement(
                &item.full_path,
                &item.file_name,
                &item.display_label,
                &live_map,
            )
            .map(|p| (p.row, p.col));
            let sprite = icons::extract_file_icon_sprite(&item.full_path);
            out.push(OrgEntry {
                full_path: item.full_path.clone(),
                label: item.display_label.clone(),
                is_dir: item.is_dir,
                zone_id,
                sys_id: None,
                live_pos,
                sprite,
            });
        }

        for (id, label, shell_path) in [
            ("thispc", "此电脑", "shell:MyComputerFolder"),
            ("user", "用户", "shell:UsersFilesFolder"),
            ("recycle", "回收站", "shell:RecycleBinFolder"),
            ("control", "控制面板", "shell:ControlPanelFolder"),
            ("network", "网络", "shell:NetworkPlacesFolder"),
        ] {
            if seen.insert(shell_path.to_ascii_lowercase()) {
                let zone_id = desktop_snapshot::classify_desktop_entry(
                    shell_path,
                    label,
                    label,
                    false,
                    zones,
                    manual_overrides,
                    Some(&live_map),
                );
                let live_pos = desktop_snapshot::lookup_live_placement(
                    shell_path,
                    label,
                    label,
                    &live_map,
                )
                .map(|p| (p.row, p.col));
                let sprite = Some(icons::extract_sys_target_sprite(id));
                out.push(OrgEntry {
                    full_path: shell_path.to_string(),
                    label: label.to_string(),
                    is_dir: false,
                    zone_id,
                    sys_id: Some(id.to_string()),
                    live_pos,
                    sprite,
                });
            }
        }

        out.sort_by(|a, b| {
            match (a.live_pos, b.live_pos) {
                (Some(pa), Some(pb)) => pa.cmp(&pb),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => std::cmp::Ordering::Equal,
            }
            .then_with(|| b.is_dir.cmp(&a.is_dir))
            .then_with(|| a.label.to_lowercase().cmp(&b.label.to_lowercase()))
        });
    } else {
        for item in &disk_items {
            if !desktop_snapshot::is_files_tab_item(item.is_dir, &item.ext) {
                continue;
            }
            let dedup_key = item.full_path.trim().replace('/', "\\").to_lowercase();
            if !seen.insert(dedup_key) {
                continue;
            }
            let sprite = icons::extract_file_icon_sprite(&item.full_path);
            out.push(OrgEntry {
                full_path: item.full_path.clone(),
                label: item.file_name.clone(),
                is_dir: item.is_dir,
                zone_id: "files".to_string(),
                sys_id: None,
                live_pos: None,
                sprite,
            });
        }

        out.sort_by(|a, b| {
            b.is_dir
                .cmp(&a.is_dir)
                .then_with(|| a.label.to_lowercase().cmp(&b.label.to_lowercase()))
        });
    }
    out
}

fn launch_organizer_entry(entry: &OrgEntry) {
    if let Some(sys_id) = entry.sys_id.as_deref() {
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
    if entry.is_dir {
        if let Some(wx) = topbar_capsule::find_winrust_explorer_exe() {
            launcher::launch_detached(&wx.to_string_lossy(), Some(&format!("\"{}\"", entry.full_path)), None);
        } else {
            launcher::launch_detached("explorer.exe", Some(&format!("\"{}\"", entry.full_path)), None);
        }
        return;
    }
    launcher::launch_detached(&entry.full_path, None, None);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DragAction {
    None,
    Move,
    Resize(ResizeEdge),
}

struct OrganizerInner {
    hwnd: HWND,
    host_hwnd: usize,
    dcomp_host: *mut c_void,
    cfg: DesktopOrganizerConfig,
    material_style: String,
    zones: Vec<ZoneConfig>,
    manual_overrides: HashMap<String, String>,
    metrics: DesktopGridMetrics,
    glass: Option<Arc<NativeGlassLib>>,
    desktop_entries: Vec<OrgEntry>,
    file_entries: Vec<OrgEntry>,
    pills: Vec<OrgPillLayout>,
    sections: Vec<OrgSectionLayout>,
    tiles: Vec<OrgTileLayout>,
    content_height: f32,
    body_top: f32,
    scroll_y: f32,
    hover_tile_idx: Option<usize>,
    hover_pill_idx: Option<usize>,
    card_hovered: bool,
    tracking_leave: bool,
    drag_action: DragAction,
    drag_start_cursor: POINT,
    drag_start_logical: (i32, i32, i32, i32),
    drag_moved: bool,
    last_drag_paint: Option<Instant>,
    morph_w: SpringTransition,
    morph_h: SpringTransition,
    morphing: bool,
    smooth_active: bool,
    morph_start_x: i32,
    morph_start_y: i32,
    morph_start_w: i32,
    morph_target_x: i32,
    morph_target_y: i32,
    morph_target_w: i32,
    expanded_temp_offset: bool,
    fold_cfg: SpatialFoldConfig,
    card_corner_radius: i32,
    card_opacity: f32,
    fold_pad_x: i32,
    fold_pad_y: i32,
    logical_x: i32,
    logical_y: i32,
    logical_w: i32,
    logical_h: i32,
    active_fold_matrix: Option<Matrix4x4>,
    backdrop_buf: Vec<u8>,
    last_plate_sig: u64,
    last_plate_w: i32,
    last_plate_h: i32,
    last_plate_sx: i32,
    last_plate_sy: i32,
    last_plate_skin: i32,
    last_plate_rim: PrismaticRimParams,
    last_plate_rebuild: Option<Instant>,
    last_data_sig: u64,
    pending_scan: Arc<Mutex<Option<(u64, bool, Vec<OrgEntry>)>>>,
}

impl OrganizerInner {
    fn compute_fold_padding_for(&self, lx: i32, ly: i32, lw: i32, lh: i32, expanded: bool) -> (i32, i32) {
        compute_organizer_fold_padding(lx, ly, lw, lh, expanded, &self.metrics, &self.fold_cfg)
    }

    fn compute_current_pose(&self) -> SpatialPose {
        // Organizer capsule & workbench stay strictly 0° flat (matching Dynamic Island & Dock).
        SpatialPose::default()
    }

    fn apply_spatial_fold_matrix_with_pose(&mut self, glass: &NativeGlassLib, _pose: SpatialPose) {
        let _ = glass.dcomp_set_spatial_fold_3d(self.dcomp_host, None);
        self.active_fold_matrix = None;
    }

    fn sync_active_screen_rect(&self, visible: bool) {
        if visible && !self.hwnd.is_null() && self.logical_w > 0 && self.logical_h > 0 {
            set_active_screen_rect(Some(RectF::new(
                self.logical_x as f32,
                self.logical_y as f32,
                self.logical_w as f32,
                self.logical_h as f32,
            )));
        } else {
            set_active_screen_rect(None);
        }
    }

    #[allow(dead_code)]
    fn apply_live_spatial_update(&mut self, update: &crate::ipc::LiveSpatialUpdate) {
        if let crate::ipc::LiveSpatialUpdate::CardOpacity(v) = update {
            let next_op = crate::widgets::base::normalize_card_opacity(*v);
            if crate::widgets::base::set_global_card_opacity(*v) {
                crate::island::DynamicIslandManager::repaint_for_card_opacity();
            }
            if (self.card_opacity - next_op).abs() > 1e-4 {
                self.card_opacity = next_op;
                if !self.hwnd.is_null()
                    && !self.dcomp_host.is_null()
                    && unsafe { IsWindowVisible(self.hwnd) != 0 }
                {
                    self.present_glass();
                }
            }
            return;
        }
        if let crate::ipc::LiveSpatialUpdate::CornerRadius(r) = update {
            let next_r = (*r).clamp(0, 28);
            if self.card_corner_radius != next_r {
                self.card_corner_radius = next_r;
                self.last_plate_w = 0;
                if !self.hwnd.is_null()
                    && !self.dcomp_host.is_null()
                    && unsafe { IsWindowVisible(self.hwnd) != 0 }
                {
                    self.present_glass();
                }
            }
            return;
        }
        let (pose_changed, rim_changed) =
            crate::widgets::base::apply_live_spatial_update_to_fold_cfg(&mut self.fold_cfg, update);
        if !pose_changed && !rim_changed {
            return;
        }
        if self.hwnd.is_null() || self.dcomp_host.is_null() || unsafe { IsWindowVisible(self.hwnd) == 0 } {
            return;
        }
        if rim_changed {
            self.present_glass();
            return;
        }
        let pose = self.compute_current_pose();
        if let Some(glass) = self.glass.clone() {
            self.apply_spatial_fold_matrix_with_pose(&glass, pose);
        }
    }

    fn map_client_to_card(&self, client_x: f32, client_y: f32) -> (f32, f32) {
        let (ux, uy) = if let Some(mat) = self.active_fold_matrix.as_ref() {
            unproject_point_2d(mat, client_x, client_y).unwrap_or((client_x, client_y))
        } else {
            (client_x, client_y)
        };
        (ux - self.fold_pad_x as f32, uy - self.fold_pad_y as f32)
    }

    fn is_point_inside_card(&self, card_x: f32, card_y: f32) -> bool {
        card_x >= 0.0
            && card_y >= 0.0
            && card_x <= self.logical_w as f32
            && card_y <= self.logical_h as f32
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

    fn sync_smooth_active(&mut self) {
        let want = self.morphing || self.drag_action != DragAction::None;
        self.set_smooth_active(want);
    }

    fn disarm_drag_settle_timer(&self) {
        if !self.hwnd.is_null() {
            unsafe {
                KillTimer(self.hwnd, TIMER_ORG_DRAG_SETTLE_ID);
            }
        }
    }

    fn dpi(&self) -> f32 {
        if self.metrics.dpi_scale_x > 0.1 {
            self.metrics.dpi_scale_x
        } else {
            1.0
        }
    }

    fn is_desktop_tab(&self) -> bool {
        !self.cfg.active_tab.eq_ignore_ascii_case("files")
    }

    fn active_entries(&self) -> &[OrgEntry] {
        if self.is_desktop_tab() {
            &self.desktop_entries
        } else {
            &self.file_entries
        }
    }

    fn rebuild_layout(&mut self, w: f32, h: f32) {
        self.pills.clear();
        self.sections.clear();
        self.tiles.clear();
        let dpi = self.dpi();
        let header_h = COLLAPSED_H * dpi;
        if !self.cfg.expanded || h <= header_h + 24.0 * dpi {
            self.body_top = header_h;
            self.content_height = 0.0;
            self.scroll_y = 0.0;
            return;
        }

        let is_desktop = self.is_desktop_tab();
        let mut cur_y = header_h + 8.0 * dpi;

        if is_desktop {
            let bar_l = 12.0 * dpi;
            let bar_r = (w - 12.0 * dpi).max(bar_l + 60.0);
            let mut px = bar_l;
            let pill_h = 22.0 * dpi;
            let pill_gap_x = 5.0 * dpi;
            let pill_gap_y = 5.0 * dpi;

            let mut pill_specs: Vec<(String, String, String)> =
                vec![("all".to_string(), "全部".to_string(), "#FFFFFF".to_string())];
            for z in &self.zones {
                pill_specs.push((
                    z.id.clone(),
                    short_zone_pill_name(&z.name),
                    z.accent_hex.clone(),
                ));
            }

            for (zid, short_name, accent) in pill_specs {
                let char_cnt = short_name.chars().count() as f32;
                let dot_w = if zid == "all" { 0.0 } else { 10.0 * dpi };
                let pw = (18.0 * dpi + dot_w + char_cnt * 11.0 * dpi).max(40.0 * dpi);
                if px + pw > bar_r && px > bar_l {
                    px = bar_l;
                    cur_y += pill_h + pill_gap_y;
                }
                let selected = self.cfg.active_zone_id.eq_ignore_ascii_case(&zid);
                self.pills.push(OrgPillLayout {
                    left: px,
                    top: cur_y,
                    right: px + pw,
                    bottom: cur_y + pill_h,
                    zone_id: zid,
                    short_name,
                    accent_hex: accent,
                    selected,
                });
                px += pw + pill_gap_x;
            }
            cur_y += pill_h + 8.0 * dpi;
        }

        self.body_top = cur_y;
        let entries = self.active_entries();
        let list_l = 12.0 * dpi;
        let list_r = (w - 14.0 * dpi).max(list_l + 80.0);
        let avail_w = list_r - list_l;
        let tile_w = 74.0 * dpi;
        let tile_h = 76.0 * dpi;
        let cols = ((avail_w / tile_w).floor() as usize).clamp(3, 8);
        let col_step = avail_w / (cols as f32);

        let mut content_y = 4.0 * dpi;
        let push_grid = |indices: &[usize],
                         start_y: f32,
                         tiles: &mut Vec<OrgTileLayout>|
         -> f32 {
            let mut y = start_y;
            for (pos, &eidx) in indices.iter().enumerate() {
                let c = pos % cols;
                let r = pos / cols;
                let tx = list_l + (c as f32) * col_step + (col_step - tile_w) * 0.5;
                let ty = y + (r as f32) * (tile_h + 4.0 * dpi);
                tiles.push(OrgTileLayout {
                    left: tx,
                    top: ty,
                    right: tx + tile_w,
                    bottom: ty + tile_h,
                    entry_idx: eidx,
                });
            }
            let rows = (indices.len() + cols - 1) / cols;
            if rows > 0 {
                y += (rows as f32) * (tile_h + 4.0 * dpi) + 6.0 * dpi;
            }
            y
        };

        if !is_desktop {
            let all_idx: Vec<usize> = (0..entries.len().min(512)).collect();
            content_y = push_grid(&all_idx, content_y, &mut self.tiles);
        } else {
            let is_all = self.cfg.active_zone_id.is_empty()
                || self.cfg.active_zone_id.eq_ignore_ascii_case("all");
            if !is_all {
                let filtered: Vec<usize> = entries
                    .iter()
                    .enumerate()
                    .filter(|(_, e)| e.zone_id.eq_ignore_ascii_case(&self.cfg.active_zone_id))
                    .map(|(i, _)| i)
                    .take(512)
                    .collect();
                content_y = push_grid(&filtered, content_y, &mut self.tiles);
            } else {
                let mut grouped: HashMap<String, Vec<usize>> = HashMap::new();
                for (i, e) in entries.iter().enumerate() {
                    grouped
                        .entry(e.zone_id.to_ascii_lowercase())
                        .or_default()
                        .push(i);
                }
                let mut seen_z: HashSet<String> = HashSet::new();
                for z in &self.zones {
                    let key = z.id.to_ascii_lowercase();
                    if let Some(idxs) = grouped.get(&key) {
                        if !idxs.is_empty() {
                            seen_z.insert(key);
                            self.sections.push(OrgSectionLayout {
                                title: z.name.clone(),
                                accent_hex: z.accent_hex.clone(),
                                count: idxs.len(),
                                header_top: content_y,
                            });
                            content_y += 24.0 * dpi;
                            content_y = push_grid(
                                &idxs[..idxs.len().min(512)],
                                content_y,
                                &mut self.tiles,
                            );
                        }
                    }
                }
                let mut other_idxs = Vec::new();
                for (k, v) in grouped {
                    if !seen_z.contains(&k) {
                        other_idxs.extend(v);
                    }
                }
                if !other_idxs.is_empty() {
                    self.sections.push(OrgSectionLayout {
                        title: "其他项目".to_string(),
                        accent_hex: "#94A3B8".to_string(),
                        count: other_idxs.len(),
                        header_top: content_y,
                    });
                    content_y += 24.0 * dpi;
                    content_y = push_grid(
                        &other_idxs[..other_idxs.len().min(512)],
                        content_y,
                        &mut self.tiles,
                    );
                }
            }
        }

        self.content_height = content_y + 8.0 * dpi;
        let view_h = (h - self.body_top - 10.0 * dpi).max(20.0);
        let max_scroll = (self.content_height - view_h).max(0.0);
        self.scroll_y = self.scroll_y.clamp(0.0, max_scroll);
    }

    #[inline]
    fn current_backdrop_sig(&self, glass: &crate::glass::NativeGlassLib) -> u64 {
        let skin_code = encode_zone_skin_code(&self.material_style);
        let bezel_only = crate::glass::use_passthrough_glass(false, skin_code);
        glass.region_backdrop_signature(
            self.logical_x,
            self.logical_y,
            self.logical_w.max(1),
            self.logical_h.max(1),
            bezel_only,
        )
    }

    fn present_glass(&mut self) {
        self.present_glass_ex(false);
    }

    fn present_glass_ex(&mut self, fast_plate: bool) {
        let Some(glass) = self.glass.clone() else {
            return;
        };
        if self.hwnd.is_null() || self.dcomp_host.is_null() {
            return;
        }
        let w = self.logical_w.max(1);
        let h = self.logical_h.max(1);
        let sx = self.logical_x;
        let sy = self.logical_y;
        let pad_x = self.fold_pad_x.max(0);
        let pad_y = self.fold_pad_y.max(0);
        let surf_w = w + pad_x * 2;
        let surf_h = h + pad_y * 2;

        let dpi = self.dpi();
        let fw = w as f32;
        let fh = h as f32;
        self.rebuild_layout(fw, fh);

        let radius = resolve_unified_outer_radius_px(self.card_corner_radius, dpi, fw, fh);
        let needed = (w as usize) * (h as usize) * 4;
        let wp_sig = self.current_backdrop_sig(&glass);
        let skin_code = encode_zone_skin_code(&self.material_style);
        let pose = self.compute_current_pose();
        let is_light = self.material_style.to_ascii_lowercase().contains("light");
        let rim = crate::widgets::base::eval_widget_prismatic_rim(self.fold_cfg, pose, is_light);
        let cpu_rim = rim.with_vector_rim(true);

        let cached_plate_bytes = (self.last_plate_w.max(0) as usize)
            * (self.last_plate_h.max(0) as usize)
            * 4;
        let has_cached_plate = self.last_plate_w > 0
            && self.last_plate_h > 0
            && cached_plate_bytes > 0
            && self.backdrop_buf.len() >= cached_plate_bytes;
        let rim_dirty = !fast_plate
            && crate::widgets::base::cpu_backdrop_rim_changed(&self.last_plate_rim, &cpu_rim);
        let exact_match = has_cached_plate
            && self.last_plate_w == w
            && self.last_plate_h == h
            && self.last_plate_sx == sx
            && self.last_plate_sy == sy
            && self.last_plate_sig == wp_sig
            && self.last_plate_skin == skin_code
            && !rim_dirty;
        let elapsed_ms = self
            .last_plate_rebuild
            .map(|t| t.elapsed().as_millis())
            .unwrap_or(u128::MAX);
        let need_plate = should_rebuild_organizer_plate(
            fast_plate,
            has_cached_plate,
            exact_match,
            self.last_plate_skin != skin_code,
            elapsed_ms,
            w - self.last_plate_w,
            h - self.last_plate_h,
            sx - self.last_plate_sx,
            sy - self.last_plate_sy,
        );

        if need_plate {
            if self.backdrop_buf.len() < needed {
                self.backdrop_buf.resize(needed, 0);
            }
            if glass.render_overlay_glass_plate_with_rim(
                sx,
                sy,
                w,
                h,
                radius,
                skin_code,
                false,
                &cpu_rim,
                &mut self.backdrop_buf[..needed],
            ) {
                if !fast_plate && !self.morphing && self.backdrop_buf.len() > needed {
                    self.backdrop_buf.truncate(needed);
                    if self.backdrop_buf.capacity() > needed.saturating_mul(2) {
                        self.backdrop_buf.shrink_to_fit();
                    }
                }
                self.last_plate_w = w;
                self.last_plate_h = h;
                self.last_plate_sx = sx;
                self.last_plate_sy = sy;
                self.last_plate_sig = wp_sig;
                self.last_plate_skin = skin_code;
                self.last_plate_rim = cpu_rim;
                self.last_plate_rebuild = Some(Instant::now());
            }
        }

        // Apply 3D wing fold matrix BEFORE presenting primitives so 2× SSAA activates on Frame 1.
        self.apply_spatial_fold_matrix_with_pose(&glass, pose);

        let mut prims: Vec<OverlayPrimitive<'_>> = Vec::with_capacity(128);
        let plate_bytes = (self.last_plate_w.max(0) as usize)
            * (self.last_plate_h.max(0) as usize)
            * 4;
        let has_plate_buf = self.last_plate_w > 0
            && self.last_plate_h > 0
            && plate_bytes > 0
            && self.backdrop_buf.len() >= plate_bytes;
        if has_plate_buf {
            prims.push(OverlayPrimitive::Bitmap(OverlayBitmapLayer {
                pbgra: &self.backdrop_buf[..plate_bytes],
                src_w: self.last_plate_w as u32,
                src_h: self.last_plate_h as u32,
                src_rect: None,
                dst_left: 0.0,
                dst_top: 0.0,
                dst_right: fw,
                dst_bottom: fh,
                opacity: self.card_opacity.clamp(0.50, 1.0),
            }));
        }
        const PILL_FILL: u32 = 0x22FF_FFFF;
        const PILL_HOVER_FILL: u32 = 0x38FF_FFFF;
        const PILL_BORDER: u32 = 0x2AFF_FFFF;

        // Header: [⊞] [桌面] [文件]
        let pad_l = 12.0 * dpi;
        let btn_sz = 28.0 * dpi;
        let btn_y = (COLLAPSED_H * dpi - btn_sz) * 0.5;
        let btn_rad = resolve_concentric_inner_radius_px(radius, btn_y.min(pad_l), btn_sz, btn_sz);
        prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
            left: pad_l,
            top: btn_y,
            right: pad_l + btn_sz,
            bottom: btn_y + btn_sz,
            radius: btn_rad,
            fill_argb: if self.cfg.expanded {
                PILL_HOVER_FILL
            } else {
                PILL_FILL
            },
            border_argb: PILL_BORDER,
            border_width: 0.8,
        }));
        push_desktop_glass_text(
            &mut prims,
            OverlayRichText {
                text: "⊞".to_string(),
                left: pad_l,
                top: btn_y,
                right: pad_l + btn_sz,
                bottom: btn_y + btn_sz,
                font_size: 14.0 * dpi,
                bold: true,
                color_argb: DESKTOP_TEXT_PRIMARY,
                align: OverlayTextAlign::Center,
                valign_top: false,
                wrap: false,
                ellipsis: false,
            },
            dpi,
        );

        let is_desktop = self.is_desktop_tab();
        let tab1_l = pad_l + btn_sz + 8.0 * dpi;
        let tab1_r = tab1_l + 54.0 * dpi;
        let tab2_l = tab1_r + 6.0 * dpi;
        let tab2_r = tab2_l + 54.0 * dpi;
        let tab_t = 9.0 * dpi;
        let tab_b = COLLAPSED_H * dpi - 9.0 * dpi;
        let tab_rad = resolve_concentric_inner_radius_px(
            radius,
            tab_t,
            tab1_r - tab1_l,
            tab_b - tab_t,
        );
        for (l, r, lbl, active) in [
            (tab1_l, tab1_r, "桌面", is_desktop && self.cfg.expanded),
            (tab2_l, tab2_r, "文件", !is_desktop && self.cfg.expanded),
        ] {
            if active {
                prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                    left: l,
                    top: tab_t,
                    right: r,
                    bottom: tab_b,
                    radius: tab_rad,
                    fill_argb: PILL_HOVER_FILL,
                    border_argb: PILL_BORDER,
                    border_width: 0.8,
                }));
            }
            push_desktop_glass_text(
                &mut prims,
                OverlayRichText {
                    text: lbl.to_string(),
                    left: l,
                    top: tab_t,
                    right: r,
                    bottom: tab_b,
                    font_size: 12.0 * dpi,
                    bold: true,
                    color_argb: if active || !self.cfg.expanded {
                        DESKTOP_TEXT_PRIMARY
                    } else {
                        DESKTOP_TEXT_SECONDARY
                    },
                    align: OverlayTextAlign::Center,
                    valign_top: false,
                    wrap: false,
                    ellipsis: false,
                },
                dpi,
            );
        }

        if self.cfg.expanded && fh > COLLAPSED_H * dpi + 28.0 * dpi {
            // Subtle separator below header
            let header_b = COLLAPSED_H * dpi;
            prims.push(OverlayPrimitive::Line(OverlayLine {
                x1: 12.0 * dpi,
                y1: header_b,
                x2: fw - 12.0 * dpi,
                y2: header_b,
                color_argb: 0x22FF_FFFF,
                stroke_width: 0.8,
            }));

            // Zone filter pills
            for (i, pill) in self.pills.iter().enumerate() {
                let hovered = self.hover_pill_idx == Some(i);
                let fill = if pill.selected {
                    PILL_HOVER_FILL
                } else if hovered {
                    PILL_FILL
                } else {
                    0x10FF_FFFF
                };
                let pill_rad = resolve_concentric_inner_radius_px(
                    radius,
                    8.0 * dpi,
                    pill.right - pill.left,
                    pill.bottom - pill.top,
                );
                prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                    left: pill.left,
                    top: pill.top,
                    right: pill.right,
                    bottom: pill.bottom,
                    radius: pill_rad,
                    fill_argb: fill,
                    border_argb: if pill.selected { PILL_BORDER } else { 0 },
                    border_width: 0.8,
                }));
                let text_l = if pill.zone_id.eq_ignore_ascii_case("all") {
                    pill.left
                } else {
                    let dot_r = 2.6 * dpi;
                    let dot_cx = pill.left + 9.0 * dpi + dot_r;
                    let dot_cy = (pill.top + pill.bottom) * 0.5;
                    let col = parse_hex_argb(&pill.accent_hex, 0xFF60_A5FA);
                    prims.push(OverlayPrimitive::Ellipse(OverlayEllipse {
                        cx: dot_cx,
                        cy: dot_cy,
                        rx: dot_r,
                        ry: dot_r,
                        fill_argb: (col & 0x00FF_FFFF) | 0xF000_0000,
                        border_argb: 0,
                        border_width: 0.0,
                    }));
                    pill.left + 15.0 * dpi
                };
                push_desktop_glass_text(
                    &mut prims,
                    OverlayRichText {
                        text: pill.short_name.clone(),
                        left: text_l,
                        top: pill.top,
                        right: pill.right - 4.0 * dpi,
                        bottom: pill.bottom,
                        font_size: 10.8 * dpi,
                        bold: pill.selected,
                        color_argb: if pill.selected {
                            DESKTOP_TEXT_PRIMARY
                        } else {
                            DESKTOP_TEXT_SECONDARY
                        },
                        align: if pill.zone_id.eq_ignore_ascii_case("all") {
                            OverlayTextAlign::Center
                        } else {
                            OverlayTextAlign::Leading
                        },
                        valign_top: false,
                        wrap: false,
                        ellipsis: true,
                    },
                    dpi,
                );
            }

            // Clipped scrollable body
            let view_top = self.body_top;
            let view_bot = (fh - 10.0 * dpi).max(view_top + 12.0);
            prims.push(OverlayPrimitive::PushClip {
                left: 6.0 * dpi,
                top: view_top,
                right: fw - 6.0 * dpi,
                bottom: view_bot,
            });

            if self.tiles.is_empty() {
                let msg = if is_desktop {
                    "该分区下暂无桌面应用"
                } else {
                    "桌面暂无散落文件或文件夹"
                };
                push_desktop_glass_text(
                    &mut prims,
                    OverlayRichText {
                        text: msg.to_string(),
                        left: 16.0 * dpi,
                        top: view_top + 24.0 * dpi,
                        right: fw - 16.0 * dpi,
                        bottom: view_top + 60.0 * dpi,
                        font_size: 11.5 * dpi,
                        bold: false,
                        color_argb: DESKTOP_TEXT_MUTED,
                        align: OverlayTextAlign::Center,
                        valign_top: false,
                        wrap: false,
                        ellipsis: false,
                    },
                    dpi,
                );
            } else {
                for sec in &self.sections {
                    let sy_hdr = view_top + sec.header_top - self.scroll_y;
                    if sy_hdr + 22.0 * dpi < view_top || sy_hdr > view_bot {
                        continue;
                    }
                    let dot_r = 2.8 * dpi;
                    let col = parse_hex_argb(&sec.accent_hex, 0xFF60_A5FA);
                    prims.push(OverlayPrimitive::Ellipse(OverlayEllipse {
                        cx: 18.0 * dpi,
                        cy: sy_hdr + 10.0 * dpi,
                        rx: dot_r,
                        ry: dot_r,
                        fill_argb: (col & 0x00FF_FFFF) | 0xF000_0000,
                        border_argb: 0,
                        border_width: 0.0,
                    }));
                    push_desktop_glass_text(
                        &mut prims,
                        OverlayRichText {
                            text: sec.title.clone(),
                            left: 26.0 * dpi,
                            top: sy_hdr,
                            right: fw - 44.0 * dpi,
                            bottom: sy_hdr + 20.0 * dpi,
                            font_size: 10.8 * dpi,
                            bold: true,
                            color_argb: DESKTOP_TEXT_PRIMARY,
                            align: OverlayTextAlign::Leading,
                            valign_top: false,
                            wrap: false,
                            ellipsis: true,
                        },
                        dpi,
                    );
                    push_desktop_glass_text(
                        &mut prims,
                        OverlayRichText {
                            text: sec.count.to_string(),
                            left: fw - 44.0 * dpi,
                            top: sy_hdr,
                            right: fw - 16.0 * dpi,
                            bottom: sy_hdr + 20.0 * dpi,
                            font_size: 9.5 * dpi,
                            bold: false,
                            color_argb: DESKTOP_TEXT_MUTED,
                            align: OverlayTextAlign::Trailing,
                            valign_top: false,
                            wrap: false,
                            ellipsis: false,
                        },
                        dpi,
                    );
                }

                let entries = self.active_entries();
                let ico_sz = 34.0 * dpi;
                for (t_idx, tile) in self.tiles.iter().enumerate() {
                    let top = view_top + tile.top - self.scroll_y;
                    let bot = view_top + tile.bottom - self.scroll_y;
                    if bot < view_top || top > view_bot {
                        continue;
                    }
                    let Some(entry) = entries.get(tile.entry_idx) else {
                        continue;
                    };
                    if self.hover_tile_idx == Some(t_idx) {
                        let tile_rad = resolve_concentric_inner_radius_px(
                            radius,
                            8.0 * dpi,
                            tile.right - tile.left,
                            bot - top,
                        );
                        prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                            left: tile.left,
                            top,
                            right: tile.right,
                            bottom: bot,
                            radius: tile_rad,
                            fill_argb: PILL_HOVER_FILL,
                            border_argb: PILL_BORDER,
                            border_width: 0.8,
                        }));
                    }
                    let ico_l = tile.left + ((tile.right - tile.left) - ico_sz) * 0.5;
                    let ico_t = top + 6.0 * dpi;
                    if let Some(sp) = entry.sprite.as_ref() {
                        prims.push(OverlayPrimitive::Bitmap(OverlayBitmapLayer {
                            pbgra: &sp.pbgra,
                            src_w: sp.w as u32,
                            src_h: sp.h as u32,
                            src_rect: None,
                            dst_left: ico_l,
                            dst_top: ico_t,
                            dst_right: ico_l + ico_sz,
                            dst_bottom: ico_t + ico_sz,
                            opacity: 1.0,
                        }));
                    } else {
                        push_desktop_glass_text(
                            &mut prims,
                            OverlayRichText {
                                text: if entry.is_dir { "📁" } else { "📄" }.to_string(),
                                left: ico_l,
                                top: ico_t,
                                right: ico_l + ico_sz,
                                bottom: ico_t + ico_sz,
                                font_size: 20.0 * dpi,
                                bold: false,
                                color_argb: DESKTOP_TEXT_PRIMARY,
                                align: OverlayTextAlign::Center,
                                valign_top: false,
                                wrap: false,
                                ellipsis: false,
                            },
                            dpi,
                        );
                    }
                    push_desktop_glass_text(
                        &mut prims,
                        OverlayRichText {
                            text: entry.label.clone(),
                            left: tile.left + 3.0 * dpi,
                            top: ico_t + ico_sz + 4.0 * dpi,
                            right: tile.right - 3.0 * dpi,
                            bottom: bot - 3.0 * dpi,
                            font_size: 10.2 * dpi,
                            bold: false,
                            color_argb: DESKTOP_TEXT_PRIMARY,
                            align: OverlayTextAlign::Center,
                            valign_top: true,
                            wrap: false,
                            ellipsis: true,
                        },
                        dpi,
                    );
                }
            }

            prims.push(OverlayPrimitive::PopClip);

            // Sleek 4px translucent macOS glass thumb scrollbar
            let view_h = (view_bot - view_top).max(20.0);
            if self.content_height > view_h + 4.0 {
                let sb_x = fw - 8.0 * dpi;
                let ratio = (view_h / self.content_height).clamp(0.12, 1.0);
                let thumb_h = (view_h * ratio).max(26.0 * dpi);
                let max_scroll = (self.content_height - view_h).max(1.0);
                let thumb_y = view_top + (self.scroll_y / max_scroll) * (view_h - thumb_h);
                let sb_w = 4.0 * dpi;
                let sb_rad = resolve_concentric_inner_radius_px(radius, 8.0 * dpi, sb_w, thumb_h);
                prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                    left: sb_x,
                    top: thumb_y,
                    right: sb_x + sb_w,
                    bottom: thumb_y + thumb_h,
                    radius: sb_rad,
                    fill_argb: 0x55FF_FFFF,
                    border_argb: 0,
                    border_width: 0.0,
                }));
            }
        }

        // Always draw 2× SSAA D2D vector rim: rainbow prism when intensity > 0.01,
        // and adaptive silver / cool-slate hairline when intensity == 0.0 (never loses contour).
        let bg_luma = if self.last_plate_w > 0
            && self.last_plate_h > 0
            && plate_bytes > 0
            && self.backdrop_buf.len() >= plate_bytes
        {
            crate::glass::estimate_backdrop_luma_norm(
                &self.backdrop_buf[..plate_bytes],
                self.last_plate_w,
                self.last_plate_h,
            )
        } else {
            0.5
        };
        prims.push(OverlayPrimitive::PrismaticRim(OverlayPrismaticRim {
            x: 0.0,
            y: 0.0,
            w: fw,
            h: fh,
            radius,
            stroke_width: (1.55 * dpi).max(1.35),
            halo_width: (3.4 * dpi).max(2.6),
            bg_luma,
            rim: cpu_rim,
        }));

        if should_draw_organizer_edit_chrome(self.cfg.expanded, crate::spatial_zones::is_edit_mode()) {
            let active_chrome = self.card_hovered || self.drag_action != DragAction::None;
            let inset = 1.0 * dpi;
            let hairline_col = if active_chrome { 0x64FF_FFFF } else { 0x38FF_FFFF };
            let tick_col = if active_chrome { 0xE0FF_FFFF } else { 0x72FF_FFFF };
            let edit_w = (fw - inset * 2.0).max(1.0);
            let edit_h = (fh - inset * 2.0).max(1.0);
            prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left: inset,
                top: inset,
                right: (fw - inset).max(inset + 1.0),
                bottom: (fh - inset).max(inset + 1.0),
                radius: resolve_concentric_inner_radius_px(radius, inset, edit_w, edit_h),
                fill_argb: 0,
                border_argb: hairline_col,
                border_width: (1.0 * dpi).max(1.0),
            }));
            let tick_w = (1.1 * dpi).max(1.0);
            prims.push(OverlayPrimitive::Line(OverlayLine {
                x1: fw - 16.0 * dpi,
                y1: fh - 9.0 * dpi,
                x2: fw - 9.0 * dpi,
                y2: fh - 16.0 * dpi,
                color_argb: tick_col,
                stroke_width: tick_w,
            }));
            prims.push(OverlayPrimitive::Line(OverlayLine {
                x1: fw - 12.5 * dpi,
                y1: fh - 9.0 * dpi,
                x2: fw - 9.0 * dpi,
                y2: fh - 12.5 * dpi,
                color_argb: tick_col,
                stroke_width: tick_w,
            }));
        }

        if pad_x > 0 || pad_y > 0 {
            crate::glass::offset_overlay_primitives(&mut prims, pad_x as f32, pad_y as f32);
        }
        let dcomp_clip_radius = if pad_x > 0 || pad_y > 0 { 0.0 } else { radius };
        let _ = glass.dcomp_present_primitives(
            self.dcomp_host,
            surf_w,
            surf_h,
            dcomp_clip_radius,
            &prims,
        );
    }

    fn apply_layout(&mut self, visible: bool, animate: bool) {
        if self.hwnd.is_null() {
            return;
        }
        let obstacles = if self.cfg.expanded && visible {
            crate::desktop_layout::snapshot_obstacles(None)
        } else {
            Vec::new()
        };
        let (tx, ty, tw, th, temp_offset) = resolve_organizer_display_rect(
            &self.cfg,
            &self.metrics,
            &obstacles,
            self.cfg.expanded && visible,
        );
        self.expanded_temp_offset = temp_offset;
        if animate {
            self.morph_start_x = self.logical_x;
            self.morph_start_y = self.logical_y;
            self.morph_start_w = self.logical_w.max(100);
            self.morph_target_x = tx;
            self.morph_target_y = ty;
            self.morph_target_w = tw.max(100);
            let now = Instant::now();
            self.morph_w.set_target(tw as f32, now);
            self.morph_h.set_target(th as f32, now);
            if (self.morph_w.is_running(now) || self.morph_h.is_running(now)) && !self.morphing {
                self.morphing = true;
                self.sync_smooth_active();
                // Calibrate desktop-layer Z-order ONCE at morph start (eliminates per-frame EnumWindows)
                let anchor = crate::desktop::resolve_above_desktop_anchor(self.hwnd);
                unsafe {
                    SetWindowPos(
                        self.hwnd,
                        anchor,
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                    );
                    SetTimer(self.hwnd, TIMER_ORG_MORPH_ID, ORG_MORPH_TIMER_MS, None);
                }
            }
            self.step_morph(now, visible);
        } else {
            self.morphing = false;
            unsafe { KillTimer(self.hwnd, TIMER_ORG_MORPH_ID) };
            self.sync_smooth_active();
            self.morph_w = SpringTransition::with_tuning(tw as f32, 18.0, 0.78);
            self.morph_h = SpringTransition::with_tuning(th as f32, 18.0, 0.78);
            self.morph_start_x = tx;
            self.morph_start_y = ty;
            self.morph_start_w = tw;
            self.morph_target_x = tx;
            self.morph_target_y = ty;
            self.morph_target_w = tw;
            let (pad_x, pad_y) = self.compute_fold_padding_for(tx, ty, tw, th, self.cfg.expanded);
            self.logical_x = tx;
            self.logical_y = ty;
            self.logical_w = tw;
            self.logical_h = th;
            self.fold_pad_x = pad_x;
            self.fold_pad_y = pad_y;
            let anchor = crate::desktop::resolve_above_desktop_anchor(self.hwnd);
            // Position & Z-order while STILL HIDDEN, commit first DComp frame, THEN show — zero black flash.
            unsafe {
                SetWindowPos(
                    self.hwnd,
                    anchor,
                    tx - pad_x,
                    ty - pad_y,
                    tw + pad_x * 2,
                    th + pad_y * 2,
                    SWP_NOACTIVATE,
                );
            }
            self.present_glass();
            if visible {
                unsafe { ShowWindow(self.hwnd, SW_SHOWNOACTIVATE) };
            }
            self.sync_active_screen_rect(visible);
        }
    }

    fn step_morph(&mut self, now: Instant, visible: bool) {
        if self.hwnd.is_null() {
            return;
        }
        let w = self.morph_w.value_at(now).round().max(COLLAPSED_W) as i32;
        let h = self.morph_h.value_at(now).round().max(COLLAPSED_H) as i32;
        let finished =
            !self.morphing || (!self.morph_w.is_running(now) && !self.morph_h.is_running(now));
        let (x, y) = if finished {
            (self.morph_target_x, self.morph_target_y)
        } else {
            let dw = (self.morph_target_w - self.morph_start_w) as f32;
            let prog = if dw.abs() > 1.0 {
                ((w - self.morph_start_w) as f32 / dw).clamp(0.0, 1.0)
            } else {
                1.0
            };
            let ix = (self.morph_start_x as f32
                + (self.morph_target_x - self.morph_start_x) as f32 * prog)
                .round() as i32;
            let iy = (self.morph_start_y as f32
                + (self.morph_target_y - self.morph_start_y) as f32 * prog)
                .round() as i32;
            (
                ix.clamp(
                    self.metrics.work_left + 4,
                    (self.metrics.work_left + self.metrics.work_w - w - 4)
                        .max(self.metrics.work_left + 4),
                ),
                iy.clamp(
                    self.metrics.work_top + 4,
                    (self.metrics.work_top + self.metrics.work_h - h - 4)
                        .max(self.metrics.work_top + 4),
                ),
            )
        };
        let (pad_x, pad_y) = self.compute_fold_padding_for(x, y, w, h, self.cfg.expanded);
        self.logical_x = x;
        self.logical_y = y;
        self.logical_w = w;
        self.logical_h = h;
        self.fold_pad_x = pad_x;
        self.fold_pad_y = pad_y;
        if finished {
            if self.morphing {
                self.morphing = false;
                unsafe { KillTimer(self.hwnd, TIMER_ORG_MORPH_ID) };
                self.sync_smooth_active();
                // NOTE: Never overwrite `self.cfg.pos_x / pos_y` on expand/collapse morph landing!
                // Temporary right-edge expansion or expanded obstacle avoidance must not pollute the
                // persisted user anchor.
            }
            // Calibrate Z-order ONCE on landing and present full 1:1 optical refraction
            let anchor = crate::desktop::resolve_above_desktop_anchor(self.hwnd);
            unsafe {
                SetWindowPos(
                    self.hwnd,
                    anchor,
                    x - pad_x,
                    y - pad_y,
                    w + pad_x * 2,
                    h + pad_y * 2,
                    SWP_NOACTIVATE,
                );
            }
            self.present_glass_ex(false);
            if visible {
                unsafe { ShowWindow(self.hwnd, SW_SHOWNOACTIVATE) };
            }
        } else {
            // Active morph frame: pure SWP_NOZORDER move/size + zero-CPU GPU plate at 8ms cadence
            unsafe {
                SetWindowPos(
                    self.hwnd,
                    null_mut(),
                    x - pad_x,
                    y - pad_y,
                    w + pad_x * 2,
                    h + pad_y * 2,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            self.present_glass_ex(true);
            if visible {
                unsafe { ShowWindow(self.hwnd, SW_SHOWNOACTIVATE) };
            }
        }
        self.sync_active_screen_rect(visible);
    }

    fn trigger_scan(&self, desktop_apps_only: bool) {
        if self.hwnd.is_null() {
            return;
        }
        let seq = SCAN_SEQ.fetch_add(1, Ordering::Relaxed) + 1;
        let hwnd_raw = self.hwnd as usize;
        let zones = self.zones.clone();
        let overrides = self.manual_overrides.clone();
        let pending = Arc::clone(&self.pending_scan);
        thread::spawn(move || {
            let entries = scan_organizer_entries(desktop_apps_only, &zones, &overrides);
            if let Ok(mut slot) = pending.lock() {
                if slot.as_ref().is_none_or(|(prev_seq, _, _)| seq >= *prev_seq) {
                    *slot = Some((seq, desktop_apps_only, entries));
                }
            }
            unsafe {
                let _ = PostMessageW(hwnd_raw as HWND, WM_ORG_SCAN_DONE, 0, 0);
            }
        });
    }

    fn persist_geometry(&mut self, update_pos: bool) {
        if self.hwnd.is_null() {
            return;
        }
        let dpi = self.dpi() as f64;
        // Only persist user-anchored `(pos_x, pos_y)` when not shifted by expanded temporary
        // obstacle avoidance or pure resize.
        let persisted_pos = resolve_persisted_organizer_pos(
            self.logical_x,
            self.logical_y,
            dpi,
            update_pos,
            self.expanded_temp_offset,
        );
        if let Some((px, py)) = persisted_pos {
            self.cfg.pos_x = px;
            self.cfg.pos_y = py;
        }
        if self.cfg.expanded {
            self.cfg.expanded_width = ((self.logical_w as f64) / dpi)
                .clamp(MIN_EXPANDED_W as f64, MAX_EXPANDED_W as f64)
                .round();
            self.cfg.expanded_height = ((self.logical_h as f64) / dpi)
                .clamp(MIN_EXPANDED_H as f64, MAX_EXPANDED_H as f64)
                .round();
        }
        spawn_save_organizer_state(
            None,
            Some(self.cfg.expanded),
            Some(self.cfg.active_tab.clone()),
            Some(self.cfg.active_zone_id.clone()),
            persisted_pos.map(|(px, _)| px),
            persisted_pos.map(|(_, py)| py),
            Some(self.cfg.expanded_width),
            Some(self.cfg.expanded_height),
        );
    }

    fn show_context_menu_for(hwnd: HWND, expanded: bool) {
        if hwnd.is_null() {
            return;
        }
        unsafe {
            let menu = CreatePopupMenu();
            if menu.is_null() {
                return;
            }
            let toggle_lbl = if expanded {
                "▴ 折叠为胶囊"
            } else {
                "▾ 展开收纳盒"
            };
            let edit_lbl = if crate::spatial_zones::is_edit_mode() {
                "退出积木编辑态 (Alt+E)"
            } else {
                "进入积木编辑态 (Alt+E)"
            };
            for (id, lbl) in [
                (CMD_ORG_TOGGLE, toggle_lbl),
                (CMD_ORG_TOGGLE_EDIT, edit_lbl),
                (CMD_ORG_REFRESH, "↻ 刷新分区应用"),
                (CMD_ORG_SETTINGS, "⚙ 打开设置"),
                (CMD_ORG_DISABLE, "✕ 关闭桌面收纳盒"),
            ] {
                let w = to_wide_z(lbl);
                AppendMenuW(menu, MF_STRING, id, w.as_ptr());
            }
            let mut pt = POINT { x: 0, y: 0 };
            GetCursorPos(&mut pt);
            SetForegroundWindow(hwnd);
            TrackPopupMenu(menu, TPM_RIGHTBUTTON | TPM_BOTTOMALIGN, pt.x, pt.y, 0, hwnd, null());
            DestroyMenu(menu);
        }
    }
}

impl Drop for OrganizerInner {
    fn drop(&mut self) {
        if let Ok(mut slot) = self.pending_scan.lock() {
            *slot = None;
        }
        self.morphing = false;
        self.drag_action = DragAction::None;
        self.drag_moved = false;
        self.set_smooth_active(false);
        if !self.dcomp_host.is_null() {
            if let Some(g) = self.glass.as_ref() {
                g.destroy_dcomp_host(self.dcomp_host);
            }
            self.dcomp_host = null_mut();
        }
        if !self.hwnd.is_null() {
            unsafe {
                KillTimer(self.hwnd, TIMER_ORG_MORPH_ID);
                KillTimer(self.hwnd, TIMER_ORG_DRAG_SETTLE_ID);
                DestroyWindow(self.hwnd);
            }
            self.hwnd = null_mut();
        }
    }
}

thread_local! {
    static ACTIVE_ORGANIZER: RefCell<Option<OrganizerInner>> = const { RefCell::new(None) };
    static LAST_ORG_SYNC_SIG: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static ORG_EXPECTED_VISIBLE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

unsafe extern "system" fn organizer_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_NCHITTEST => {
            let sx = (lparam & 0xFFFF) as i16 as i32;
            let sy = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let mut pt = POINT { x: sx, y: sy };
            if unsafe { ScreenToClient(hwnd, &mut pt) } == 0 {
                return HTCLIENT;
            }
            ACTIVE_ORGANIZER.with(|cell| {
                let Ok(guard) = cell.try_borrow() else {
                    return HTCLIENT;
                };
                let Some(org) = guard.as_ref() else {
                    return HTCLIENT;
                };
                if org.drag_action != DragAction::None {
                    return HTCLIENT;
                }
                let (card_x, card_y) = org.map_client_to_card(pt.x as f32, pt.y as f32);
                let margin = 2.0f32;
                if card_x >= -margin
                    && card_y >= -margin
                    && card_x <= org.logical_w as f32 + margin
                    && card_y <= org.logical_h as f32 + margin
                {
                    HTCLIENT
                } else {
                    HTTRANSPARENT
                }
            })
        }
        WM_MOUSEACTIVATE => MA_NOACTIVATE,
        WM_ORG_SCAN_DONE => {
            ACTIVE_ORGANIZER.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(org) = guard.as_mut() {
                        let taken = org
                            .pending_scan
                            .lock()
                            .ok()
                            .and_then(|mut slot| slot.take());
                        if let Some((seq, is_desktop, entries)) = taken {
                            if seq == SCAN_SEQ.load(Ordering::Relaxed) {
                                if is_desktop {
                                    org.desktop_entries = entries;
                                } else {
                                    org.file_entries = entries;
                                }
                                let fast = org.morphing
                                    || matches!(org.drag_action, DragAction::Resize(_));
                                org.present_glass_ex(fast);
                            }
                        }
                    }
                }
            });
            0
        }
        WM_TIMER => {
            if wparam == TIMER_ORG_MORPH_ID {
                ACTIVE_ORGANIZER.with(|cell| {
                    if let Ok(mut guard) = cell.try_borrow_mut() {
                        if let Some(org) = guard.as_mut() {
                            org.step_morph(Instant::now(), true);
                        }
                    }
                });
            } else if wparam == TIMER_ORG_DRAG_SETTLE_ID {
                ACTIVE_ORGANIZER.with(|cell| {
                    if let Ok(mut guard) = cell.try_borrow_mut() {
                        if let Some(org) = guard.as_mut() {
                            org.disarm_drag_settle_timer();
                            if org.drag_action != DragAction::None && org.drag_moved {
                                org.present_glass_ex(false);
                            }
                        }
                    }
                });
            }
            0
        }
        WM_SETCURSOR => {
            let mut handled = false;
            let edit_mode = crate::spatial_zones::is_edit_mode();
            if can_interact_organizer_geometry(true, edit_mode) {
                ACTIVE_ORGANIZER.with(|cell| {
                    if let Ok(guard) = cell.try_borrow() {
                        if let Some(org) = guard.as_ref() {
                            if org.cfg.expanded {
                                let mut pt = POINT { x: 0, y: 0 };
                                unsafe {
                                    if GetCursorPos(&mut pt) == 0 || ScreenToClient(hwnd, &mut pt) == 0 {
                                        return;
                                    }
                                }
                                let (card_x, card_y) = org.map_client_to_card(pt.x as f32, pt.y as f32);
                                let edge = hit_test_resize_edge(
                                    card_x,
                                    card_y,
                                    org.logical_w as f32,
                                    org.logical_h as f32,
                                    org.dpi(),
                                    true,
                                );
                                let cursor_id = match edge {
                                    ResizeEdge::BottomLeft => Some(IDC_SIZENESW),
                                    ResizeEdge::BottomRight => Some(IDC_SIZENWSE),
                                    ResizeEdge::Left | ResizeEdge::Right => Some(IDC_SIZEWE),
                                    ResizeEdge::Bottom => Some(IDC_SIZENS),
                                    ResizeEdge::None => None,
                                };
                                if let Some(cid) = cursor_id {
                                    unsafe {
                                        let hc = LoadCursorW(null_mut(), cid);
                                        if !hc.is_null() {
                                            SetCursor(hc);
                                        }
                                    }
                                    handled = true;
                                }
                            }
                        }
                    }
                });
            }
            if handled {
                return 1;
            }
            unsafe {
                let hc = LoadCursorW(null_mut(), IDC_ARROW);
                if !hc.is_null() {
                    SetCursor(hc);
                }
            }
            1
        }
        WM_LBUTTONDOWN => {
            let edit_mode = crate::spatial_zones::is_edit_mode();
            let px = (lparam & 0xFFFF) as i16 as f32;
            let py = ((lparam >> 16) & 0xFFFF) as i16 as f32;
            ACTIVE_ORGANIZER.with(|cell| {
                let Ok(mut guard) = cell.try_borrow_mut() else {
                    return;
                };
                if let Some(org) = guard.as_mut() {
                    if !can_interact_organizer_geometry(org.cfg.expanded, edit_mode) {
                        return;
                    }
                    let (card_x, card_y) = org.map_client_to_card(px, py);
                    if !org.is_point_inside_card(card_x, card_y) {
                        return;
                    }
                    let w = org.logical_w as f32;
                    let h = org.logical_h as f32;
                    let dpi = org.dpi();
                    let edge = hit_test_resize_edge(card_x, card_y, w, h, dpi, org.cfg.expanded);
                    if edge != ResizeEdge::None {
                        let mut pt = POINT { x: 0, y: 0 };
                        unsafe {
                            GetCursorPos(&mut pt);
                            SetCapture(hwnd);
                        }
                        org.drag_action = DragAction::Resize(edge);
                        org.drag_start_cursor = pt;
                        org.drag_start_logical = (
                            org.logical_x,
                            org.logical_y,
                            org.logical_w,
                            org.logical_h,
                        );
                        org.drag_moved = false;
                        org.last_drag_paint = None;
                        org.disarm_drag_settle_timer();
                        org.sync_smooth_active();
                        if org.cfg.expanded {
                            org.present_glass();
                        }
                        return;
                    }
                    if card_y <= COLLAPSED_H * dpi
                        && hit_test_header(card_x, card_y, dpi) == OrgHeaderHit::DragBar
                    {
                        let mut pt = POINT { x: 0, y: 0 };
                        unsafe {
                            GetCursorPos(&mut pt);
                            SetCapture(hwnd);
                        }
                        org.drag_action = DragAction::Move;
                        org.drag_start_cursor = pt;
                        org.drag_start_logical = (
                            org.logical_x,
                            org.logical_y,
                            org.logical_w,
                            org.logical_h,
                        );
                        org.drag_moved = false;
                        org.last_drag_paint = None;
                        org.disarm_drag_settle_timer();
                        org.sync_smooth_active();
                        if org.cfg.expanded {
                            org.present_glass();
                        }
                    }
                }
            });
            0
        }
        WM_SYSCOMMAND => {
            if (wparam & 0xFFF0) == SC_MINIMIZE {
                return 0;
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_WINDOWPOSCHANGING => {
            crate::desktop::handle_desktop_overlay_poschanging(hwnd, lparam, true);
            0
        }
        WM_CAPTURECHANGED => {
            crate::desktop_layout::hide_magnetic_seams();
            ACTIVE_ORGANIZER.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(org) = guard.as_mut() {
                        let was_moved = org.drag_action != DragAction::None && org.drag_moved;
                        org.drag_action = DragAction::None;
                        org.drag_moved = false;
                        org.last_drag_paint = None;
                        org.disarm_drag_settle_timer();
                        org.sync_smooth_active();
                        if was_moved {
                            org.present_glass();
                        }
                    }
                }
            });
            0
        }
        WM_DESTROY => {
            set_active_screen_rect(None);
            crate::desktop_layout::hide_magnetic_seams();
            ACTIVE_ORGANIZER.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(org) = guard.as_mut() {
                        org.morphing = false;
                        org.drag_action = DragAction::None;
                        org.drag_moved = false;
                        org.disarm_drag_settle_timer();
                        unsafe {
                            KillTimer(hwnd, TIMER_ORG_MORPH_ID);
                        }
                        org.set_smooth_active(false);
                    }
                }
            });
            0
        }
        WM_MOUSEMOVE => {
            let px = (lparam & 0xFFFF) as i16 as f32;
            let py = ((lparam >> 16) & 0xFFFF) as i16 as f32;
            ACTIVE_ORGANIZER.with(|cell| {
                let Ok(mut guard) = cell.try_borrow_mut() else {
                    return;
                };
                if let Some(org) = guard.as_mut() {
                    match org.drag_action {
                        DragAction::Move => {
                            let mut pt = POINT { x: 0, y: 0 };
                            unsafe { GetCursorPos(&mut pt) };
                            let dx = pt.x - org.drag_start_cursor.x;
                            let dy = pt.y - org.drag_start_cursor.y;
                            if dx.abs() > 2 || dy.abs() > 2 {
                                org.drag_moved = true;
                            }
                            if !org.drag_moved {
                                return;
                            }
                            let raw_x = org.drag_start_logical.0 + dx;
                            let raw_y = org.drag_start_logical.1 + dy;
                            let (nx, ny) = if org.cfg.expanded {
                                let work_rect = RectF::new(
                                    org.metrics.work_left as f32,
                                    org.metrics.work_top as f32,
                                    org.metrics.work_w as f32,
                                    org.metrics.work_h as f32,
                                );
                                let obstacles = crate::desktop_layout::snapshot_obstacles(None);
                                let dpi = org.dpi();
                                let dock = crate::desktop_layout::snap_and_dock_rect(
                                    RectF::new(
                                        raw_x as f32,
                                        raw_y as f32,
                                        org.logical_w as f32,
                                        org.logical_h as f32,
                                    ),
                                    &obstacles,
                                    work_rect,
                                    dpi,
                                );
                                crate::desktop_layout::show_magnetic_seams(&dock.seams, dpi);
                                (dock.x.round() as i32, dock.y.round() as i32)
                            } else {
                                // Collapsed capsule can be freely repositioned within work area.
                                let work_l = org.metrics.work_left;
                                let work_t =
                                    org.metrics.work_top.max(org.metrics.top_external_bar_bottom);
                                let work_r = org.metrics.work_left + org.metrics.work_w;
                                let work_b = org.metrics.work_top + org.metrics.work_h;
                                (
                                    raw_x.clamp(work_l + 4, (work_r - org.logical_w - 4).max(work_l + 4)),
                                    raw_y.clamp(work_t + 4, (work_b - org.logical_h - 4).max(work_t + 4)),
                                )
                            };
                            org.logical_x = nx;
                            org.logical_y = ny;
                            org.sync_active_screen_rect(true);
                            let (need_px, need_py) = org.compute_fold_padding_for(
                                nx,
                                ny,
                                org.logical_w,
                                org.logical_h,
                                org.cfg.expanded,
                            );
                            if need_px > org.fold_pad_x || need_py > org.fold_pad_y {
                                org.fold_pad_x = org.fold_pad_x.max(need_px);
                                org.fold_pad_y = org.fold_pad_y.max(need_py);
                                unsafe {
                                    SetWindowPos(
                                        hwnd,
                                        null_mut(),
                                        org.logical_x - org.fold_pad_x,
                                        org.logical_y - org.fold_pad_y,
                                        org.logical_w + org.fold_pad_x * 2,
                                        org.logical_h + org.fold_pad_y * 2,
                                        SWP_NOZORDER | SWP_NOACTIVATE,
                                    );
                                }
                                org.present_glass_ex(true);
                            } else {
                                // Pure native full-framerate pan move + live GPU 3D spatial wing fold matrix update;
                                // refresh glass refraction after >=80ms pause or on mouse-up landing.
                                unsafe {
                                    SetWindowPos(
                                        hwnd,
                                        null_mut(),
                                        org.logical_x - org.fold_pad_x,
                                        org.logical_y - org.fold_pad_y,
                                        0,
                                        0,
                                        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                                    );
                                    SetTimer(
                                        hwnd,
                                        TIMER_ORG_DRAG_SETTLE_ID,
                                        ORG_DRAG_SETTLE_MS,
                                        None,
                                    );
                                }
                                let pose = org.compute_current_pose();
                                if let Some(glass) = org.glass.clone() {
                                    org.apply_spatial_fold_matrix_with_pose(&glass, pose);
                                }
                            }
                        }
                        DragAction::Resize(edge) => {
                            let mut pt = POINT { x: 0, y: 0 };
                            unsafe { GetCursorPos(&mut pt) };
                            let dx = pt.x - org.drag_start_cursor.x;
                            let dy = pt.y - org.drag_start_cursor.y;
                            if dx.abs() > 2 || dy.abs() > 2 {
                                org.drag_moved = true;
                            }
                            let dpi = org.dpi();
                            let min_w = (MIN_EXPANDED_W * dpi).round() as i32;
                            let max_w = (MAX_EXPANDED_W * dpi).round() as i32;
                            let min_h = (MIN_EXPANDED_H * dpi).round() as i32;
                            let max_h = (MAX_EXPANDED_H * dpi).round() as i32;
                            let (orig_l, orig_t, orig_w, orig_h) = org.drag_start_logical;
                            let orig_r = orig_l + orig_w;
                            let mut nl = orig_l;
                            let mut nw = orig_w;
                            let mut nh = orig_h;
                            match edge {
                                ResizeEdge::Right | ResizeEdge::BottomRight => {
                                    nw = (orig_w + dx).clamp(min_w, max_w);
                                }
                                ResizeEdge::Left | ResizeEdge::BottomLeft => {
                                    nw = (orig_w - dx).clamp(min_w, max_w);
                                    nl = orig_r - nw;
                                }
                                _ => {}
                            }
                            if matches!(
                                edge,
                                ResizeEdge::Bottom | ResizeEdge::BottomLeft | ResizeEdge::BottomRight
                            ) {
                                nh = (orig_h + dy).clamp(min_h, max_h);
                            }
                            let (pad_x, pad_y) = org.compute_fold_padding_for(
                                nl,
                                orig_t,
                                nw,
                                nh,
                                org.cfg.expanded,
                            );
                            org.logical_x = nl;
                            org.logical_y = orig_t;
                            org.logical_w = nw;
                            org.logical_h = nh;
                            org.fold_pad_x = pad_x;
                            org.fold_pad_y = pad_y;
                            unsafe {
                                SetWindowPos(
                                    hwnd,
                                    null_mut(),
                                    nl - pad_x,
                                    orig_t - pad_y,
                                    nw + pad_x * 2,
                                    nh + pad_y * 2,
                                    SWP_NOZORDER | SWP_NOACTIVATE,
                                );
                                SetTimer(
                                    hwnd,
                                    TIMER_ORG_DRAG_SETTLE_ID,
                                    ORG_DRAG_SETTLE_MS,
                                    None,
                                );
                            }
                            let now = Instant::now();
                            let should_paint = org
                                .last_drag_paint
                                .map(|t| now.saturating_duration_since(t) >= Duration::from_millis(16))
                                .unwrap_or(true);
                            if should_paint {
                                org.last_drag_paint = Some(now);
                                org.present_glass_ex(true);
                            }
                        }
                        DragAction::None => {
                            if !org.tracking_leave {
                                let mut tme = TRACKMOUSEEVENT {
                                    cbSize: core::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                                    dwFlags: TME_LEAVE,
                                    hwndTrack: hwnd,
                                    dwHoverTime: 0,
                                };
                                unsafe {
                                    let _ = TrackMouseEvent(&mut tme);
                                }
                                org.tracking_leave = true;
                            }
                            let (card_x, card_y) = org.map_client_to_card(px, py);
                            let inside = org.is_point_inside_card(card_x, card_y);
                            let new_pill = if inside {
                                org.pills.iter().position(|p| {
                                    card_x >= p.left
                                        && card_x <= p.right
                                        && card_y >= p.top
                                        && card_y <= p.bottom
                                })
                            } else {
                                None
                            };
                            let mut new_tile = None;
                            if inside && org.cfg.expanded && card_y >= org.body_top {
                                let content_y = card_y - org.body_top + org.scroll_y;
                                new_tile = org.tiles.iter().position(|t| {
                                    card_x >= t.left
                                        && card_x <= t.right
                                        && content_y >= t.top
                                        && content_y <= t.bottom
                                });
                            }
                            let hover_chrome_changed = org.card_hovered != inside
                                && should_draw_organizer_edit_chrome(
                                    org.cfg.expanded,
                                    crate::spatial_zones::is_edit_mode(),
                                );
                            org.card_hovered = inside;
                            if new_pill != org.hover_pill_idx
                                || new_tile != org.hover_tile_idx
                                || hover_chrome_changed
                            {
                                org.hover_pill_idx = new_pill;
                                org.hover_tile_idx = new_tile;
                                org.present_glass();
                            }
                        }
                    }
                }
            });
            0
        }
        WM_MOUSELEAVE_MSG => {
            ACTIVE_ORGANIZER.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(org) = guard.as_mut() {
                        org.tracking_leave = false;
                        let need_repaint = org.hover_pill_idx.is_some()
                            || org.hover_tile_idx.is_some()
                            || (org.card_hovered
                                && should_draw_organizer_edit_chrome(
                                    org.cfg.expanded,
                                    crate::spatial_zones::is_edit_mode(),
                                ));
                        org.card_hovered = false;
                        org.hover_pill_idx = None;
                        org.hover_tile_idx = None;
                        if need_repaint {
                            org.present_glass();
                        }
                    }
                }
            });
            0
        }
        WM_LBUTTONUP => {
            let px = (lparam & 0xFFFF) as i16 as f32;
            let py = ((lparam >> 16) & 0xFFFF) as i16 as f32;
            let mut launch_entry: Option<OrgEntry> = None;

            ACTIVE_ORGANIZER.with(|cell| {
                let Ok(mut guard) = cell.try_borrow_mut() else {
                    return;
                };
                if let Some(org) = guard.as_mut() {
                    if org.drag_action != DragAction::None {
                        crate::desktop_layout::hide_magnetic_seams();
                        let prev_action = org.drag_action;
                        let moved = org.drag_moved;
                        org.drag_action = DragAction::None;
                        org.drag_moved = false;
                        org.last_drag_paint = None;
                        org.disarm_drag_settle_timer();
                        org.sync_smooth_active();
                        unsafe { ReleaseCapture() };
                        if moved {
                            let mut should_update_pos = prev_action == DragAction::Move;
                            if org.cfg.expanded && prev_action == DragAction::Move {
                                let work_rect = RectF::new(
                                    org.metrics.work_left as f32,
                                    org.metrics.work_top as f32,
                                    org.metrics.work_w as f32,
                                    org.metrics.work_h as f32,
                                );
                                let obstacles = crate::desktop_layout::snapshot_obstacles(None);
                                let dpi = org.dpi();
                                let dock = crate::desktop_layout::snap_and_dock_rect(
                                    RectF::new(
                                        org.logical_x as f32,
                                        org.logical_y as f32,
                                        org.logical_w as f32,
                                        org.logical_h as f32,
                                    ),
                                    &obstacles,
                                    work_rect,
                                    dpi,
                                );
                                let placed = crate::desktop_layout::resolve_non_overlapping_rect(
                                    RectF::new(
                                        dock.x,
                                        dock.y,
                                        org.logical_w as f32,
                                        org.logical_h as f32,
                                    ),
                                    &obstacles,
                                    work_rect,
                                    dpi,
                                );
                                let px = placed.x.round() as i32;
                                let py = placed.y.round() as i32;
                                let auto_avoided = (px - dock.x.round() as i32).abs() > 2
                                    || (py - dock.y.round() as i32).abs() > 2;
                                org.logical_x = px;
                                org.logical_y = py;
                                org.expanded_temp_offset = auto_avoided;
                                if auto_avoided {
                                    should_update_pos = false;
                                }
                            } else if !org.cfg.expanded && prev_action == DragAction::Move {
                                org.expanded_temp_offset = false;
                            }
                            let (pad_x, pad_y) = org.compute_fold_padding_for(
                                org.logical_x,
                                org.logical_y,
                                org.logical_w,
                                org.logical_h,
                                org.cfg.expanded,
                            );
                            org.fold_pad_x = pad_x;
                            org.fold_pad_y = pad_y;
                            // Calibrate Z-order once on landing, immediately render crisp 1:1 refraction,
                            // and persist geometry asynchronously off the UI thread.
                            let anchor = crate::desktop::resolve_above_desktop_anchor(hwnd);
                            unsafe {
                                SetWindowPos(
                                    hwnd,
                                    anchor,
                                    org.logical_x - pad_x,
                                    org.logical_y - pad_y,
                                    org.logical_w + pad_x * 2,
                                    org.logical_h + pad_y * 2,
                                    SWP_NOACTIVATE,
                                );
                            }
                            org.sync_active_screen_rect(true);
                            org.present_glass();
                            org.persist_geometry(should_update_pos);
                            return;
                        }
                    }

                    let (card_x, card_y) = org.map_client_to_card(px, py);
                    if !org.is_point_inside_card(card_x, card_y) {
                        return;
                    }
                    let dpi = org.dpi();
                    if card_y <= COLLAPSED_H * dpi {
                        match hit_test_header(card_x, card_y, dpi) {
                            OrgHeaderHit::Toggle => {
                                org.cfg.expanded = !org.cfg.expanded;
                                org.scroll_y = 0.0;
                                if org.cfg.expanded {
                                    org.trigger_scan(org.is_desktop_tab());
                                }
                                spawn_save_organizer_state(
                                    None,
                                    Some(org.cfg.expanded),
                                    Some(org.cfg.active_tab.clone()),
                                    Some(org.cfg.active_zone_id.clone()),
                                    None,
                                    None,
                                    None,
                                    None,
                                );
                                org.apply_layout(true, true);
                                return;
                            }
                            OrgHeaderHit::DesktopTab | OrgHeaderHit::FilesTab => {
                                let target_tab =
                                    if hit_test_header(card_x, card_y, dpi) == OrgHeaderHit::DesktopTab
                                    {
                                        "desktop"
                                    } else {
                                        "files"
                                    };
                                let was_exp = org.cfg.expanded;
                                if was_exp && org.cfg.active_tab.eq_ignore_ascii_case(target_tab) {
                                    org.cfg.expanded = false;
                                } else {
                                    org.cfg.active_tab = target_tab.to_string();
                                    org.cfg.expanded = true;
                                }
                                org.scroll_y = 0.0;
                                if org.cfg.expanded {
                                    org.trigger_scan(org.is_desktop_tab());
                                }
                                spawn_save_organizer_state(
                                    None,
                                    Some(org.cfg.expanded),
                                    Some(org.cfg.active_tab.clone()),
                                    Some(org.cfg.active_zone_id.clone()),
                                    None,
                                    None,
                                    None,
                                    None,
                                );
                                if was_exp != org.cfg.expanded {
                                    org.apply_layout(true, true);
                                } else {
                                    org.present_glass();
                                }
                                return;
                            }
                            OrgHeaderHit::DragBar => {}
                        }
                    }

                    if !org.cfg.expanded {
                        return;
                    }

                    if let Some(pidx) = org.pills.iter().position(|p| {
                        card_x >= p.left && card_x <= p.right && card_y >= p.top && card_y <= p.bottom
                    }) {
                        org.cfg.active_zone_id = org.pills[pidx].zone_id.clone();
                        org.scroll_y = 0.0;
                        spawn_save_organizer_state(
                            None,
                            None,
                            None,
                            Some(org.cfg.active_zone_id.clone()),
                            None,
                            None,
                            None,
                            None,
                        );
                        org.present_glass();
                        return;
                    }

                    if card_y >= org.body_top {
                        let content_y = card_y - org.body_top + org.scroll_y;
                        if let Some(tile) = org.tiles.iter().find(|t| {
                            card_x >= t.left
                                && card_x <= t.right
                                && content_y >= t.top
                                && content_y <= t.bottom
                        }) {
                            let entries = org.active_entries();
                            if let Some(ent) = entries.get(tile.entry_idx) {
                                launch_entry = Some(ent.clone());
                            }
                        }
                    }
                }
            });

            if let Some(ent) = launch_entry {
                launch_organizer_entry(&ent);
            }
            0
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam >> 16) as i16) as f32;
            ACTIVE_ORGANIZER.with(|cell| {
                let Ok(mut guard) = cell.try_borrow_mut() else {
                    return;
                };
                if let Some(org) = guard.as_mut() {
                    if org.cfg.expanded {
                        let fh = org.logical_h as f32;
                        let view_h = (fh - org.body_top - 10.0 * org.dpi()).max(20.0);
                        let max_scroll = (org.content_height - view_h).max(0.0);
                        let step = if delta > 0.0 { -48.0 } else { 48.0 } * org.dpi();
                        let next = (org.scroll_y + step).clamp(0.0, max_scroll);
                        if (next - org.scroll_y).abs() > 0.5 {
                            org.scroll_y = next;
                            org.present_glass();
                        }
                    }
                }
            });
            0
        }
        WM_RBUTTONUP => {
            let px = (lparam & 0xFFFF) as i16 as f32;
            let py = ((lparam >> 16) & 0xFFFF) as i16 as f32;
            let menu_info = ACTIVE_ORGANIZER.with(|cell| {
                cell.try_borrow().ok().and_then(|g| {
                    g.as_ref().and_then(|org| {
                        let (card_x, card_y) = org.map_client_to_card(px, py);
                        if org.is_point_inside_card(card_x, card_y) {
                            Some((org.hwnd, org.cfg.expanded))
                        } else {
                            None
                        }
                    })
                })
            });
            if let Some((menu_hwnd, expanded)) = menu_info {
                OrganizerInner::show_context_menu_for(menu_hwnd, expanded);
            }
            0
        }
        WM_COMMAND => {
            match wparam & 0xFFFF {
                CMD_ORG_TOGGLE => {
                    ACTIVE_ORGANIZER.with(|cell| {
                        if let Ok(mut guard) = cell.try_borrow_mut() {
                            if let Some(org) = guard.as_mut() {
                                org.cfg.expanded = !org.cfg.expanded;
                                if org.cfg.expanded {
                                    org.trigger_scan(org.is_desktop_tab());
                                }
                                spawn_save_organizer_state(
                                    None,
                                    Some(org.cfg.expanded),
                                    None,
                                    None,
                                    None,
                                    None,
                                    None,
                                    None,
                                );
                                org.apply_layout(true, true);
                            }
                        }
                    });
                }
                CMD_ORG_TOGGLE_EDIT => {
                    let mut host_hwnd = ORG_HOST_HWND.load(Ordering::Acquire);
                    if host_hwnd == 0 {
                        host_hwnd = ACTIVE_ORGANIZER.with(|c| {
                            c.try_borrow()
                                .ok()
                                .and_then(|g| g.as_ref().map(|o| o.host_hwnd))
                                .unwrap_or(0)
                        });
                    }
                    if host_hwnd != 0 {
                        unsafe {
                            let _ = PostMessageW(
                                host_hwnd as HWND,
                                crate::spatial_zones::WM_HOST_TOGGLE_BENTO_EDIT,
                                0,
                                0,
                            );
                        }
                    } else {
                        let _ = crate::spatial_zones::toggle_edit_mode();
                        OrganizerManager::repaint_all_for_edit_mode();
                    }
                }
                CMD_ORG_REFRESH => {
                    ACTIVE_ORGANIZER.with(|cell| {
                        if let Ok(guard) = cell.try_borrow() {
                            if let Some(org) = guard.as_ref() {
                                org.trigger_scan(org.is_desktop_tab());
                            }
                        }
                    });
                }
                CMD_ORG_SETTINGS => {
                    let _ = ipc::open_console_tab_on_demand(4);
                }
                CMD_ORG_DISABLE => {
                    {
                        let _guard = ORG_CONFIG_SAVE_LOCK.lock();
                        let _ = save_organizer_state(
                            None,
                            Some(false),
                            None,
                            None,
                            None,
                            None,
                            None,
                            None,
                            None,
                        );
                    }
                    let host_hwnd = ACTIVE_ORGANIZER.with(|c| {
                        c.try_borrow()
                            .ok()
                            .and_then(|g| g.as_ref().map(|o| o.host_hwnd))
                            .unwrap_or(0)
                    });
                    OrganizerManager::destroy();
                    if host_hwnd != 0 {
                        unsafe { PostMessageW(host_hwnd as HWND, WM_HOST_SYNC_OVERLAYS, 0, 0) };
                    }
                }
                _ => {}
            }
            0
        }
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            unsafe { ValidateRect(hwnd, null()) };
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

pub struct OrganizerManager;

impl OrganizerManager {
    pub fn set_host_hwnd(host_hwnd: usize) {
        ORG_HOST_HWND.store(host_hwnd, Ordering::Release);
    }

    pub fn repaint_all_for_edit_mode() {
        let edit_mode = crate::spatial_zones::is_edit_mode();
        if !edit_mode {
            crate::desktop_layout::hide_magnetic_seams();
        }
        ACTIVE_ORGANIZER.with(|cell| {
            if let Ok(mut guard) = cell.try_borrow_mut() {
                if let Some(org) = guard.as_mut() {
                    if !edit_mode && org.drag_action != DragAction::None {
                        org.drag_action = DragAction::None;
                        org.drag_moved = false;
                        org.last_drag_paint = None;
                        org.disarm_drag_settle_timer();
                        org.sync_smooth_active();
                        if !org.hwnd.is_null() && unsafe { GetCapture() } == org.hwnd {
                            unsafe { ReleaseCapture() };
                        }
                    }
                    if !org.hwnd.is_null() {
                        org.present_glass();
                    }
                }
            }
        });
    }

    fn compute_data_sig(cfg: &HostConfig) -> u64 {
        let mut ov_pairs: Vec<(&String, &String)> = cfg.manual_zone_overrides.iter().collect();
        ov_pairs.sort_by(|a, b| a.0.cmp(b.0));
        let inv_gen = ORG_SCAN_INVALIDATE_GEN.load(Ordering::Relaxed);
        crate::config::hash_debug_sig(&(&cfg.zones, &ov_pairs, inv_gen))
    }

    pub fn invalidate_scan() {
        ORG_SCAN_INVALIDATE_GEN.fetch_add(1, Ordering::Relaxed);
        LAST_ORG_SYNC_SIG.with(|s| s.set(0));
        ACTIVE_ORGANIZER.with(|cell| {
            if let Ok(mut guard) = cell.try_borrow_mut() {
                if let Some(org) = guard.as_mut() {
                    org.last_data_sig = 0;
                    if org.cfg.expanded && !org.hwnd.is_null() {
                        org.trigger_scan(org.is_desktop_tab());
                    }
                }
            }
        });
    }

    pub fn sync(
        cfg: &HostConfig,
        metrics: &DesktopGridMetrics,
        glass: Option<&Arc<NativeGlassLib>>,
        host_hwnd: usize,
        visible: bool,
    ) {
        if host_hwnd != 0 {
            ORG_HOST_HWND.store(host_hwnd, Ordering::Release);
        }
        crate::desktop_layout::set_seam_glass(glass.cloned());
        if !cfg.organizer.enabled {
            Self::destroy();
            return;
        }
        ORG_EXPECTED_VISIBLE.with(|v| v.set(visible));
        let fold_cfg = cfg.spatial_fold_config();
        let card_corner_radius = cfg.bento_card_corner_radius.clamp(0, 28);
        let card_opacity = crate::widgets::base::normalize_card_opacity(cfg.bento_card_opacity);
        if crate::widgets::base::set_global_card_opacity(cfg.bento_card_opacity) {
            crate::island::DynamicIslandManager::repaint_for_card_opacity();
        }
        let data_sig = Self::compute_data_sig(cfg);
        let sync_sig = crate::config::hash_debug_sig(&(
            &cfg.organizer,
            &cfg.widgets.material_style,
            (card_corner_radius, card_opacity.to_bits()),
            fold_cfg.enabled,
            fold_cfg.mode,
            fold_cfg.max_angle_deg.to_bits(),
            fold_cfg.hover_flatten,
            fold_cfg.prismatic_rim_intensity.to_bits(),
            data_sig,
            metrics,
            visible,
            glass.map(|g| g.wallpaper_signature()),
        ));
        let already_synced = LAST_ORG_SYNC_SIG.with(|s| s.get() == sync_sig)
            && ACTIVE_ORGANIZER.with(|cell| cell.try_borrow().ok().is_some_and(|g| g.is_some()));
        if already_synced {
            return;
        }

        // Zero-flicker in-place update when Organizer HWND is already alive
        let updated_in_place = ACTIVE_ORGANIZER.with(|cell| {
            let Ok(mut guard) = cell.try_borrow_mut() else {
                return false;
            };
            let Some(org) = guard.as_mut() else {
                return false;
            };
            if org.hwnd.is_null() {
                return false;
            }
            let old_rect = compute_organizer_rect(&org.cfg, &org.metrics);
            let new_rect = compute_organizer_rect(&cfg.organizer, metrics);
            let was_expanded = org.cfg.expanded;
            let data_changed = org.last_data_sig != data_sig;
            let fold_changed = org.fold_cfg != fold_cfg;

            org.cfg = cfg.organizer.clone();
            org.material_style = cfg.widgets.material_style.clone();
            org.zones = cfg.zones.clone();
            org.manual_overrides = cfg.manual_zone_overrides.clone();
            org.metrics = *metrics;
            org.host_hwnd = host_hwnd;
            org.glass = glass.cloned();
            org.fold_cfg = fold_cfg;
            org.card_opacity = card_opacity;
            if org.card_corner_radius != card_corner_radius {
                org.card_corner_radius = card_corner_radius;
                org.last_plate_w = 0;
            }
            org.last_plate_skin = -1;
            org.last_data_sig = data_sig;

            if !visible {
                org.morphing = false;
                org.drag_action = DragAction::None;
                org.drag_moved = false;
                org.disarm_drag_settle_timer();
                unsafe { KillTimer(org.hwnd, TIMER_ORG_MORPH_ID) };
                org.set_smooth_active(false);
            }
            if new_rect != old_rect || fold_changed {
                org.apply_layout(visible, false);
            } else {
                org.present_glass();
                org.sync_active_screen_rect(visible);
            }
            if cfg.organizer.expanded && (!was_expanded || data_changed) {
                org.trigger_scan(!cfg.organizer.active_tab.eq_ignore_ascii_case("files"));
            }
            unsafe { ShowWindow(org.hwnd, if visible { SW_SHOWNOACTIVATE } else { SW_HIDE }) };
            true
        });
        if updated_in_place {
            LAST_ORG_SYNC_SIG.with(|s| s.set(sync_sig));
            return;
        }

        Self::destroy();

        unsafe {
            let hinst = GetModuleHandleW(null());
            let cls = to_wide_z("DeskPilot.RustHost.DesktopOrganizer");
            let wc = WNDCLASSEXW {
                cbSize: core::mem::size_of::<WNDCLASSEXW>() as u32,
                style: 0,
                lpfnWndProc: Some(organizer_wnd_proc),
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

            let (x, y, w, h) = compute_organizer_rect(&cfg.organizer, metrics);
            let (pad_x, pad_y) = compute_organizer_fold_padding(
                x,
                y,
                w,
                h,
                cfg.organizer.expanded,
                metrics,
                &fold_cfg,
            );
            let hwnd = CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                cls.as_ptr(),
                cls.as_ptr(),
                WS_POPUP,
                x - pad_x,
                y - pad_y,
                w + pad_x * 2,
                h + pad_y * 2,
                null_mut(),
                null_mut(),
                hinst,
                null(),
            );
            if hwnd.is_null() {
                return;
            }
            crate::desktop::apply_desktop_overlay_guards(hwnd);
            let dcomp_host = glass
                .map(|g| g.create_dcomp_host(hwnd))
                .unwrap_or(null_mut());

            let mut inner = OrganizerInner {
                hwnd,
                host_hwnd,
                dcomp_host,
                cfg: cfg.organizer.clone(),
                material_style: cfg.widgets.material_style.clone(),
                zones: cfg.zones.clone(),
                manual_overrides: cfg.manual_zone_overrides.clone(),
                metrics: *metrics,
                glass: glass.cloned(),
                desktop_entries: Vec::new(),
                file_entries: Vec::new(),
                pills: Vec::new(),
                sections: Vec::new(),
                tiles: Vec::new(),
                content_height: 0.0,
                body_top: COLLAPSED_H,
                scroll_y: 0.0,
                hover_tile_idx: None,
                hover_pill_idx: None,
                card_hovered: false,
                tracking_leave: false,
                drag_action: DragAction::None,
                drag_start_cursor: POINT { x: 0, y: 0 },
                drag_start_logical: (x, y, w, h),
                drag_moved: false,
                last_drag_paint: None,
                morph_w: SpringTransition::with_tuning(w as f32, 18.0, 0.78),
                morph_h: SpringTransition::with_tuning(h as f32, 18.0, 0.78),
                morphing: false,
                smooth_active: false,
                morph_start_x: x,
                morph_start_y: y,
                morph_start_w: w,
                morph_target_x: x,
                morph_target_y: y,
                morph_target_w: w,
                expanded_temp_offset: false,
                fold_cfg,
                card_corner_radius,
                card_opacity,
                fold_pad_x: pad_x,
                fold_pad_y: pad_y,
                logical_x: x,
                logical_y: y,
                logical_w: w,
                logical_h: h,
                active_fold_matrix: None,
                backdrop_buf: Vec::new(),
                last_plate_sig: 0,
                last_plate_w: 0,
                last_plate_h: 0,
                last_plate_sx: 0,
                last_plate_sy: 0,
                last_plate_skin: -1,
                last_plate_rim: PrismaticRimParams::disabled(),
                last_plate_rebuild: None,
                last_data_sig: data_sig,
                pending_scan: Arc::new(Mutex::new(None)),
            };
            inner.apply_layout(visible, false);
            if cfg.organizer.expanded {
                inner.trigger_scan(!cfg.organizer.active_tab.eq_ignore_ascii_case("files"));
            }
            ShowWindow(hwnd, if visible { SW_SHOWNOACTIVATE } else { SW_HIDE });

            let prev = ACTIVE_ORGANIZER.with(|cell| {
                cell.try_borrow_mut().ok().and_then(|mut g| g.replace(inner))
            });
            drop(prev);
            LAST_ORG_SYNC_SIG.with(|s| s.set(sync_sig));
        }
    }

    #[allow(dead_code)]
    pub fn set_visible(visible: bool) {
        ORG_EXPECTED_VISIBLE.with(|v| v.set(visible));
        let hwnd = ACTIVE_ORGANIZER.with(|cell| {
            cell.try_borrow_mut()
                .ok()
                .and_then(|mut g| {
                    g.as_mut().map(|org| {
                        if !visible {
                            org.morphing = false;
                            org.drag_action = DragAction::None;
                            org.drag_moved = false;
                            org.disarm_drag_settle_timer();
                            if !org.hwnd.is_null() {
                                unsafe { KillTimer(org.hwnd, TIMER_ORG_MORPH_ID) };
                            }
                            org.set_smooth_active(false);
                            org.sync_active_screen_rect(false);
                        } else if !org.hwnd.is_null() {
                            let sig = org
                                .glass
                                .as_ref()
                                .map(|gl| org.current_backdrop_sig(gl))
                                .unwrap_or(0);
                            if org.backdrop_buf.is_empty() || sig != org.last_plate_sig {
                                org.present_glass();
                            }
                            org.sync_active_screen_rect(true);
                        }
                        org.hwnd
                    })
                })
                .unwrap_or(null_mut())
        });
        if !hwnd.is_null() {
            unsafe {
                ShowWindow(hwnd, if visible { SW_SHOWNOACTIVATE } else { SW_HIDE });
            }
        }
    }

    pub fn repaint_glass_only() {
        ACTIVE_ORGANIZER.with(|cell| {
            if let Ok(mut guard) = cell.try_borrow_mut() {
                if let Some(org) = guard.as_mut() {
                    if !org.hwnd.is_null()
                        && !org.morphing
                        && org.drag_action == DragAction::None
                    {
                        let sig = org
                            .glass
                            .as_ref()
                            .map(|g| org.current_backdrop_sig(g))
                            .unwrap_or(0);
                        if sig != org.last_plate_sig {
                            org.present_glass();
                        }
                    }
                }
            }
        });
    }

    /// Lightweight live 3D spatial fold / prismatic rim preview for the Desktop Organizer panel.
    #[allow(dead_code)]
    pub fn apply_live_spatial_update(update: &crate::ipc::LiveSpatialUpdate) {
        ACTIVE_ORGANIZER.with(|cell| {
            if let Ok(mut guard) = cell.try_borrow_mut() {
                if let Some(org) = guard.as_mut() {
                    org.apply_live_spatial_update(update);
                }
            }
        });
    }

    /// Restores an accidentally hidden/minimized visible Desktop Organizer and re-pins it above the desktop layer (e.g. after `Win+D`).
    pub fn ensure_all_above_desktop() {
        if !ORG_EXPECTED_VISIBLE.with(|v| v.get()) {
            return;
        }
        let hwnd: HWND = ACTIVE_ORGANIZER.with(|cell| {
            cell.try_borrow()
                .ok()
                .and_then(|g| g.as_ref().map(|org| org.hwnd))
                .unwrap_or(null_mut())
        });
        if hwnd.is_null() {
            return;
        }
        unsafe {
            if IsWindow(hwnd) == 0 {
                return;
            }
            if IsIconic(hwnd) != 0 || IsWindowVisible(hwnd) == 0 {
                ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            }
        }
        crate::desktop::ensure_window_above_desktop(hwnd);
    }

    pub fn destroy() {
        ORG_EXPECTED_VISIBLE.with(|v| v.set(false));
        LAST_ORG_SYNC_SIG.with(|s| s.set(0));
        set_active_screen_rect(None);
        crate::desktop_layout::hide_magnetic_seams();
        let old = ACTIVE_ORGANIZER.with(|cell| {
            cell.try_borrow_mut().ok().and_then(|mut g| g.take())
        });
        drop(old);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::glass::DpGlassRenderParams;

    #[test]
    fn organizer_morph_never_drops_optical_plate_and_throttles_cleanly() {
        // Without a cached optical plate, even fast_plate=true MUST render real optical glass
        assert!(should_rebuild_organizer_plate(true, false, false, false, 0, 0, 0, 0, 0));
        // Skin change MUST rebuild immediately even during active morph
        assert!(should_rebuild_organizer_plate(true, true, false, true, 4, 0, 0, 0, 0));
        // Short 8ms morph tick with cached plate GPU-stretches existing optical glass (zero dark flat fallback)
        assert!(!should_rebuild_organizer_plate(true, true, false, false, 8, 40, 40, 0, 0));
        // After >=32ms and meaningful delta, refreshes crisp optical glass mid-morph
        assert!(should_rebuild_organizer_plate(true, true, false, false, 36, 30, 0, 0, 0));
        // Settled frame (fast_plate=false) rebuilds 1:1 when not exact_match, and skips when exact_match
        assert!(should_rebuild_organizer_plate(false, true, false, false, 4, 2, 2, 0, 0));
        assert!(!should_rebuild_organizer_plate(false, true, true, false, 500, 0, 0, 0, 0));
    }

    #[test]
    fn organizer_collapsed_and_expanded_share_consistent_passthrough_glass_tone() {
        let g = NativeGlassLib::try_load().expect("static glass runtime");
        let skin = encode_zone_skin_code("liquid");
        let render_center = |w: i32, h: i32| -> [u8; 4] {
            let pad = 22;
            let (sw, sh) = (w + pad * 2, h + pad * 2);
            let src = vec![96u8; (sw * sh * 4) as usize];
            let mut out = vec![0u8; (w * h * 4) as usize];
            let p = DpGlassRenderParams {
                src_w: sw,
                src_h: sh,
                pad,
                card_w: w,
                card_h: h,
                s_l: 0,
                s_t: 0,
                out_w: w,
                out_h: h,
                corner_radius: (23.0f32).min(h as f32 * 0.5),
                is_popup_surface: 0,
                skin_code: skin,
            };
            assert!(g.render_passthrough_refraction(&p, &src, &src, &mut out));
            let off = (((h / 2) * w + (w / 2)) * 4) as usize;
            [out[off], out[off + 1], out[off + 2], out[off + 3]]
        };
        let collapsed = render_center(192, 46);
        let expanded = render_center(360, 400);
        // Both states must remain clear passthrough glass (not dark smoked 0xA0=160) with close alpha
        assert!(collapsed[3] < 70 && expanded[3] < 70, "collapsed={collapsed:?} expanded={expanded:?}");
        assert!((collapsed[3] as i32 - expanded[3] as i32).abs() <= 12);
    }

    #[test]
    fn organizer_edit_mode_strictly_gates_expanded_while_allowing_collapsed_direct_drag() {
        // Collapsed capsule can be directly repositioned without Alt+E edit mode
        assert!(can_interact_organizer_geometry(false, false));
        assert!(can_interact_organizer_geometry(false, true));
        // Expanded workbench geometry remains strictly gated by edit mode
        assert!(!can_interact_organizer_geometry(true, false));
        assert!(can_interact_organizer_geometry(true, true));
        assert!(!should_draw_organizer_edit_chrome(false, false));
        assert!(!should_draw_organizer_edit_chrome(true, false));
        assert!(!should_draw_organizer_edit_chrome(false, true));
        assert!(should_draw_organizer_edit_chrome(true, true));
    }

    #[test]
    fn organizer_collapsed_fold_padding_is_always_zero() {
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
        let fold_cfg = SpatialFoldConfig {
            enabled: true,
            mode: deskpilot_glass::SpatialFoldMode::default(),
            max_angle_deg: 18.0,
            hover_flatten: true,
            prismatic_rim_intensity: 0.78,
        };
        assert_eq!(
            compute_organizer_fold_padding(1670, 14, 236, 46, false, &metrics, &fold_cfg),
            (0, 0)
        );
        assert_eq!(
            compute_organizer_fold_padding(1540, 14, 360, 460, true, &metrics, &fold_cfg),
            (0, 0)
        );
    }

    #[test]
    fn organizer_expanded_avoidance_never_pollutes_persisted_pos_and_restores_anchor_on_collapse() {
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
        let mut cfg = DesktopOrganizerConfig::default();
        cfg.pos_x = 1670.0;
        cfg.pos_y = 14.0;
        cfg.expanded = true;
        cfg.expanded_width = 360.0;
        cfg.expanded_height = 460.0;

        let right_zone_obstacle = crate::desktop_layout::DesktopObstacle {
            id: "zone:right".to_string(),
            kind: crate::desktop_layout::SurfaceKind::SpatialZone,
            rect: RectF::new(1860.0, 10.0, 60.0, 960.0),
        };
        let (exp_x, exp_y, exp_w, _exp_h, temp_offset) =
            resolve_organizer_display_rect(&cfg, &metrics, &[right_zone_obstacle], true);
        assert!(temp_offset, "expected expanded organizer to record temporary avoidance offset");
        assert!(
            exp_x + exp_w <= 1860,
            "expected expanded organizer to shift left of right-side Bento zone, got x={exp_x}, w={exp_w}"
        );

        // Temporary avoidance offset must NEVER overwrite persisted PosX/PosY
        assert_eq!(
            resolve_persisted_organizer_pos(exp_x, exp_y, 1.0, true, temp_offset),
            None
        );
        // Resize-only must also never overwrite PosX/PosY
        assert_eq!(
            resolve_persisted_organizer_pos(exp_x, exp_y, 1.0, false, false),
            None
        );
        // Direct user drag without avoidance persists the new anchor cleanly
        assert_eq!(
            resolve_persisted_organizer_pos(1620, 20, 1.0, true, false),
            Some((1620.0, 20.0))
        );

        // Collapsing back returns to the untouched user anchor (1670, 14)
        cfg.expanded = false;
        let (col_x, col_y, _col_w, _col_h, col_temp) =
            resolve_organizer_display_rect(&cfg, &metrics, &[], false);
        assert!(!col_temp);
        assert_eq!((col_x, col_y), (1670, 14));
    }
}
