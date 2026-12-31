//! High-Fidelity Pure-Rust DirectComposition Liquid Glass Top-Center System Mini-Icon Bar
//! (`此电脑 | 用户 | 回收站 | 控制面板 | 网络`) matching `TopSystemBarWindow.cs` 1:1:
//! - Hardware DirectComposition premultiplied-BGRA Liquid Glass pill backed by `NativeGlassLib`
//! - Real Windows Shell Stock icons (`SIID_DESKTOPPC`, `SIID_USERS`, dynamic empty/full `SIID_RECYCLER`,
//!   `SIID_SETTINGS`, `SIID_WORLD`) with bilinear wave hover magnification (0% idle CPU when settled)
//! - Automatically avoids WinRust `topbar` at the top screen edge
//! - Routes This PC / User Folder / Recycle Bin directly to `rust-explorer.exe` (`--bin`) when installed
//! - Reversible `HideNativeSystemIcons` (`HideDesktopIcons\NewStartPanel`): backs up exact original
//!   registry states before hiding and 100% restores them when disabled or exiting (hard redline #4)!

use std::cell::RefCell;
use std::collections::HashMap;
use std::f64::consts::PI;
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use deskpilot_glass::{
    BlurScratch, OverlayBitmapLayer, OverlayPrimitive, OverlayRichText, OverlayTextAlign,
    measure_text_size,
};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::{
    HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_DWORD, REG_OPTION_NON_VOLATILE, RegCloseKey,
    RegCreateKeyExW, RegDeleteValueW, RegQueryValueExW, RegSetValueExW,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
    VK_MENU,
};
use windows_sys::Win32::UI::Shell::{
    DragAcceptFiles, DragFinish, DragQueryFileW, HDROP, SHCNE_UPDATEDIR, SHCNF_FLUSH, SHCNF_PATHW,
    SHChangeNotify,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    FindWindowW, GetCursorPos, GetWindowRect, HTCLIENT, HTTRANSPARENT, HWND_TOPMOST, KillTimer,
    MA_NOACTIVATE, MF_SEPARATOR, MF_STRING, PostMessageW, RegisterClassExW, SW_HIDE,
    SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetForegroundWindow,
    SetTimer, SetWindowPos, ShowWindow, TPM_BOTTOMALIGN, TPM_NONOTIFY, TPM_RETURNCMD,
    TPM_RIGHTBUTTON, TrackPopupMenu, WM_CAPTURECHANGED, WM_COMMAND, WM_DESTROY, WM_DROPFILES,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_NCHITTEST, WM_RBUTTONUP,
    WM_TIMER, WM_WINDOWPOSCHANGING, WNDCLASSEXW, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP,
    WS_EX_TOOLWINDOW, WS_POPUP,
};

const WM_MOUSELEAVE: u32 = 0x02A3;

use crate::config::{
    DesktopGridMetrics, TopSystemBarConfig, load_topbar_original_icon_states,
    save_topbar_original_icon_states,
};
use crate::desktop::{self, find_desktop_defview, find_desktop_listview, to_wide_z};
use crate::dock::{
    allocated_tilt_tier_deg, build_z_tilt_matrix, compute_tilt_padding,
    is_exclusive_fullscreen_foreground, unproject_client_to_bar,
};
use crate::glass::{DpGlassRenderParams, NativeGlassLib, encode_zone_skin_code};
use crate::icons::{self, SpritePbgra, blit_sprite_bilinear};
use crate::ipc;
use crate::launcher;
use crate::watchdog::{NATIVE_SYS_ICON_GUIDS, publish_global_native_sys_icons_backup};
use crate::watcher::resolve_desktop_dirs;

const TIMER_TOP_WAVE_ID: usize = 21;
const TIMER_TOP_SMART_LAYER_ID: usize = 22;
const FCIDM_SHVIEW_REFRESH: usize = 0x7103;

const CAPSULE_ITEMS: &[(&str, &str)] = &[
    ("thispc", "此电脑"),
    ("user", "用户"),
    ("recycle", "回收站"),
    ("control", "控制面板"),
    ("network", "网络"),
];

const NATIVE_SYSTEM_ICON_GUIDS: &[&str] = &[
    "{20D04FE0-3AEA-1069-A2D8-08002B30309D}", // This PC
    "{59031a47-3f72-44a7-89c5-5595fe6b30ee}", // User's Files
    "{645FF040-5081-101B-9F08-00AA002F954E}", // Recycle Bin
    "{5399E694-6CE5-4D6C-8FCE-1D8870FDCBA0}", // Control Panel
    "{F02C1A0D-BE21-4350-88B0-7367FC96EF3C}", // Network
];

pub fn find_winrust_explorer_exe() -> Option<PathBuf> {
    let pf = std::env::var("ProgramFiles").ok()?;
    let candidates = [
        PathBuf::from(&pf).join("rust-explorer").join("rust-explorer.exe"),
        PathBuf::from(&pf).join("winrust-files").join("rs-files.exe"),
        PathBuf::from(&pf).join("topbar").join("rust-explorer.exe"),
    ];
    candidates.into_iter().find(|p| p.is_file())
}

pub fn resolve_capsule_command(entry_id: &str, winrust_explorer: Option<&str>) -> (&'static str, String) {
    match entry_id {
        "thispc" => {
            if let Some(ex) = winrust_explorer {
                if !ex.is_empty() {
                    return ("winrust", format!("{}|shell:MyComputerFolder", ex));
                }
            }
            ("explorer", "shell:MyComputerFolder".to_string())
        }
        "recycle" => {
            if let Some(ex) = winrust_explorer {
                if !ex.is_empty() {
                    return ("winrust", format!("{}|--bin", ex));
                }
            }
            ("explorer", "shell:RecycleBinFolder".to_string())
        }
        "user" => {
            let prof = std::env::var("USERPROFILE").unwrap_or_else(|_| "C:\\".to_string());
            if let Some(ex) = winrust_explorer {
                if !ex.is_empty() {
                    return ("winrust", format!("{}|{}", ex, prof));
                }
            }
            ("explorer", prof)
        }
        "control" => ("control", String::new()),
        "network" => ("explorer", "shell:NetworkPlacesFolder".to_string()),
        _ => ("console", "0".to_string()),
    }
}

#[allow(dead_code)]
pub fn hit_test_capsule_item(x_px: i32, width_px: i32) -> Option<usize> {
    if width_px <= 0 || x_px < 0 || x_px >= width_px {
        return None;
    }
    let idx = (x_px as usize * CAPSULE_ITEMS.len()) / (width_px as usize);
    if idx < CAPSULE_ITEMS.len() {
        Some(idx)
    } else {
        None
    }
}

#[allow(dead_code)]
pub fn compute_capsule_rect(metrics: &DesktopGridMetrics) -> (i32, i32, i32, i32) {
    compute_capsule_rect_with_cfg(&TopSystemBarConfig::default(), metrics)
}

pub fn compute_capsule_rect_with_cfg(
    cfg: &TopSystemBarConfig,
    metrics: &DesktopGridMetrics,
) -> (i32, i32, i32, i32) {
    let island_rect = crate::island::DynamicIslandManager::active_screen_rect();
    compute_capsule_rect_avoiding_island(cfg, metrics, island_rect)
}

#[inline]
fn is_vertical_orientation(cfg: &TopSystemBarConfig) -> bool {
    cfg.orientation.eq_ignore_ascii_case("vertical")
}

/// Computes TopSystemBar geometry with full DPI scaling, negative multi-monitor support,
/// horizontal/vertical orientation, free-canvas `(free_x, free_y)` positioning,
/// and automatic collision avoidance when Dynamic Island occupies top-center.
pub fn compute_capsule_rect_avoiding_island(
    cfg: &TopSystemBarConfig,
    metrics: &DesktopGridMetrics,
    island_rect: Option<(i32, i32, i32, i32)>,
) -> (i32, i32, i32, i32) {
    let vertical = is_vertical_orientation(cfg);
    let dpi_x = if metrics.dpi_scale_x > 0.1 { metrics.dpi_scale_x } else { 1.0 };
    let dpi_y = if metrics.dpi_scale_y > 0.1 { metrics.dpi_scale_y } else { 1.0 };
    let base = (cfg.icon_size.clamp(18, 56) as f32 * dpi_x).round() as i32;
    let gap = (cfg.icon_spacing.clamp(4, 32) as f32 * dpi_x).round() as i32;
    let rest_span = CAPSULE_ITEMS.len() as i32 * base + (CAPSULE_ITEMS.len() as i32 - 1) * gap;
    let max_scale = cfg.hover_scale.clamp(1.0, 1.8) as f32;

    let (w, h) = if vertical {
        let vert_pad = (44.0 * dpi_y).round() as i32;
        let vh = (rest_span + ((base as f32) * (max_scale - 1.0) * 2.4).ceil() as i32 + vert_pad)
            .max((200.0 * dpi_y).round() as i32);
        let vw = (((base as f32) * max_scale).ceil() as i32
            + (cfg.hover_lift_px.clamp(0, 18) as f32 * dpi_x).round() as i32
            + (28.0 * dpi_x).round() as i32)
            .max((56.0 * dpi_x).round() as i32);
        (vw, vh)
    } else {
        let show_ref = cfg.show_reflection || cfg.skin.eq_ignore_ascii_case("reflection");
        let ref_h = if show_ref {
            ((base as f32 * max_scale) * cfg.reflection_height_ratio.clamp(0.15, 1.0) as f32).round()
                as i32
        } else {
            0
        };
        let ref_gap = (cfg.reflection_gap_px.clamp(-4, 14).max(0) as f32 * dpi_y).round() as i32;
        let tip_room = if cfg.show_tooltip {
            (44.0 * dpi_y).round() as i32
        } else {
            (14.0 * dpi_y).round() as i32
        };
        let bottom_headroom = (ref_h + ref_gap + (14.0 * dpi_y).round() as i32).max(tip_room);
        let top_pad = (10.0 * dpi_y).round() as i32;
        let side_pad = (44.0 * dpi_x).round() as i32;
        let hw = (rest_span + ((base as f32) * (max_scale - 1.0) * 2.4).ceil() as i32 + side_pad)
            .max((200.0 * dpi_x).round() as i32);
        let hh = (top_pad
            + ((base as f32) * max_scale).ceil() as i32
            + (cfg.hover_lift_px.clamp(0, 18) as f32 * dpi_y).round() as i32
            + bottom_headroom)
            .max((56.0 * dpi_y).round() as i32);
        (hw, hh)
    };

    let min_x = metrics.work_left;
    let max_x = (metrics.work_left + metrics.work_w - w).max(min_x);
    let top_base = metrics.work_top.max(metrics.top_external_bar_bottom);
    let max_y = (metrics.work_top + metrics.work_h - h).max(top_base);

    let (x, mut y) = match (cfg.free_x, cfg.free_y) {
        (Some(fx), Some(fy)) if fx.is_finite() && fy.is_finite() => {
            let raw_x = metrics.work_left + (fx as f32 * dpi_x).round() as i32;
            let raw_y = metrics.work_top + (fy as f32 * dpi_y).round() as i32;
            (raw_x.clamp(min_x, max_x), raw_y.clamp(top_base, max_y))
        }
        _ => {
            let raw_x = metrics.work_left
                + ((metrics.work_w - w) / 2)
                + ((cfg.horizontal_offset_px as f32) * dpi_x).round() as i32;
            let raw_y =
                top_base + ((cfg.top_margin_px.clamp(4, 4000) as f32) * dpi_y).round() as i32;
            (raw_x.clamp(min_x, max_x), raw_y.clamp(top_base, max_y))
        }
    };

    if let Some((ix, iy, iw, ih)) = island_rect {
        let (bar_left, bar_right, bar_top, bar_bot) = if vertical {
            let pill_w = (base + (16.0 * dpi_x).round() as i32).min(w);
            let pill_h = (rest_span + (28.0 * dpi_y).round() as i32).min(h);
            let bl = x + (w - pill_w) / 2;
            let bt = y + (h - pill_h) / 2;
            (bl, bl + pill_w, bt, bt + pill_h)
        } else {
            let pill_w = (rest_span + (28.0 * dpi_x).round() as i32).min(w);
            let bl = x + (w - pill_w) / 2;
            (bl, bl + pill_w, y, y + base + (16.0 * dpi_y).round() as i32)
        };
        let h_overlap = bar_left < ix + iw + 8 && bar_right > ix - 8;
        let v_overlap = bar_top < iy + ih + 6 && bar_bot > iy - 6;
        if h_overlap && v_overlap {
            let gap_island = (8.0 * dpi_y).round() as i32;
            let shifted_y = iy + ih + gap_island;
            y = shifted_y.min(max_y);
        }
    }
    (x, y, w, h)
}

fn launch_capsule_entry(entry_id: &str) {
    if entry_id == "console" {
        ipc::open_console_tab_on_demand(0);
        return;
    }
    let wr = find_winrust_explorer_exe().map(|p| p.to_string_lossy().into_owned());
    let (kind, payload) = resolve_capsule_command(entry_id, wr.as_deref());
    match kind {
        "winrust" => {
            if let Some((exe, arg)) = payload.split_once('|') {
                let _ = launcher::launch_detached(exe, Some(arg), None);
            }
        }
        "explorer" => {
            let _ = launcher::launch_detached("explorer.exe", Some(&payload), None);
        }
        "control" => {
            let _ = launcher::launch_detached("control.exe", None, None);
        }
        _ => {
            ipc::open_console_tab_on_demand(0);
        }
    }
}

// --- Reversible OS-state HideNativeSystemIcons (hard redline #4) ---

thread_local! {
    static ICON_HIDE_BACKUP: RefCell<HashMap<String, Option<u32>>> = RefCell::new(HashMap::new());
}

fn refresh_explorer_desktop_view() {
    let lv = find_desktop_listview();
    let before_icons = if !lv.is_null() {
        deskpilot_core::icons::read_desktop_icons(lv as *mut _)
    } else {
        Vec::new()
    };

    let (user_dir, _) = resolve_desktop_dirs();
    if let Some(desk) = user_dir {
        let w = to_wide_z(&desk.to_string_lossy());
        unsafe {
            SHChangeNotify(
                SHCNE_UPDATEDIR as i32,
                SHCNF_PATHW | SHCNF_FLUSH,
                w.as_ptr() as *const _,
                null(),
            );
        }
    }
    let dv = find_desktop_defview();
    if !dv.is_null() {
        unsafe { PostMessageW(dv, WM_COMMAND, FCIDM_SHVIEW_REFRESH, 0) };
    }

    // Preserve user icon positions if Explorer's refresh causes any layout scramble
    if !before_icons.is_empty() {
        let lv_raw = lv as usize;
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(220));
            let lv_h = lv_raw as HWND;
            if lv_h.is_null() {
                return;
            }
            let after = deskpilot_core::icons::read_desktop_icons(lv_h as *mut _);
            if after.is_empty() {
                return;
            }
            let mut moves = Vec::new();
            for b in &before_icons {
                if let Some(a) = after.iter().find(|ic| ic.label.eq_ignore_ascii_case(&b.label)) {
                    if (a.x - b.x).abs() > 6 || (a.y - b.y).abs() > 6 {
                        moves.push((a.index, b.x, b.y));
                    }
                }
            }
            if !moves.is_empty() {
                let _ = deskpilot_core::icons::move_desktop_icons(lv_h as *mut _, &moves);
            }
        });
    }
}

/// Applies or restores `HideDesktopIcons\NewStartPanel` cleanly with full backup/rollback
/// persisted to both Watchdog 4KB SHM and `config.json` (`TopSystemBar.OriginalIconStates`).
pub fn set_native_system_icons_hidden(hide: bool) {
    let subkey = to_wide_z(r"Software\Microsoft\Windows\CurrentVersion\Explorer\HideDesktopIcons\NewStartPanel");
    let mut hkey = null_mut();
    let opened = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            null(),
            REG_OPTION_NON_VOLATILE,
            KEY_READ | KEY_WRITE,
            null(),
            &mut hkey,
            null_mut(),
        )
    };
    if opened != 0 || hkey.is_null() {
        return;
    }

    let mut changed = false;
    ICON_HIDE_BACKUP.with(|cell| {
        let mut backup = cell.borrow_mut();
        if hide {
            if backup.is_empty() {
                let persisted = load_topbar_original_icon_states(None);
                for &guid in NATIVE_SYSTEM_ICON_GUIDS {
                    if let Some(&saved_val) = persisted.get(guid) {
                        backup.insert(
                            guid.to_string(),
                            if saved_val < 0 { None } else { Some(saved_val as u32) },
                        );
                        continue;
                    }
                    let gw = to_wide_z(guid);
                    let mut val: u32 = 0;
                    let mut sz: u32 = 4;
                    let mut ty: u32 = 0;
                    let rc = unsafe {
                        RegQueryValueExW(
                            hkey,
                            gw.as_ptr(),
                            null(),
                            &mut ty,
                            &mut val as *mut u32 as *mut u8,
                            &mut sz,
                        )
                    };
                    backup.insert(guid.to_string(), if rc == 0 { Some(val) } else { None });
                }
                let mut shm_states = [-1i32; 5];
                let mut persist_pairs = Vec::with_capacity(5);
                for (i, &g) in NATIVE_SYS_ICON_GUIDS.iter().enumerate() {
                    let v = match backup.get(g).copied().flatten() {
                        Some(d) => d as i32,
                        None => -1,
                    };
                    shm_states[i] = v;
                    persist_pairs.push((g.to_string(), v));
                }
                publish_global_native_sys_icons_backup(true, shm_states);
                if persisted.is_empty() {
                    let _ = save_topbar_original_icon_states(None, &persist_pairs);
                }
            }
            for &guid in NATIVE_SYSTEM_ICON_GUIDS {
                let gw = to_wide_z(guid);
                let mut cur: u32 = 0;
                let mut sz: u32 = 4;
                let mut ty: u32 = 0;
                let rc = unsafe {
                    RegQueryValueExW(
                        hkey,
                        gw.as_ptr(),
                        null(),
                        &mut ty,
                        &mut cur as *mut u32 as *mut u8,
                        &mut sz,
                    )
                };
                if rc != 0 || cur != 1 {
                    let one: u32 = 1;
                    unsafe {
                        RegSetValueExW(
                            hkey,
                            gw.as_ptr(),
                            0,
                            REG_DWORD,
                            &one as *const u32 as *const u8,
                            4,
                        );
                    }
                    changed = true;
                }
            }
        } else {
            if backup.is_empty() {
                let persisted = load_topbar_original_icon_states(None);
                for (k, v) in persisted {
                    backup.insert(k, if v < 0 { None } else { Some(v as u32) });
                }
            }
            if !backup.is_empty() {
                for (guid, orig) in backup.drain() {
                    let gw = to_wide_z(&guid);
                    match orig {
                        None => {
                            if unsafe { RegDeleteValueW(hkey, gw.as_ptr()) } == 0 {
                                changed = true;
                            }
                        }
                        Some(v) => {
                            unsafe {
                                RegSetValueExW(
                                    hkey,
                                    gw.as_ptr(),
                                    0,
                                    REG_DWORD,
                                    &v as *const u32 as *const u8,
                                    4,
                                );
                            }
                            changed = true;
                        }
                    }
                }
                publish_global_native_sys_icons_backup(false, [-1; 5]);
                let _ = save_topbar_original_icon_states(None, &[]);
            }
        }
    });

    unsafe { RegCloseKey(hkey) };
    if changed {
        refresh_explorer_desktop_view();
    }
}

// --- DirectComposition Liquid Glass Icon Pill ---

struct TopSlot {
    id: &'static str,
    label: &'static str,
    sprite: SpritePbgra,
    rest_center: f64,
    live_center: f64,
    current_scale: f64,
    target_scale: f64,
    current_lift: f64,
    target_lift: f64,
}

#[derive(Default)]
struct TopBarGlassCache {
    wp_sig: u64,
    pill_x: i32,
    pill_y: i32,
    pill_w: i32,
    pill_h: i32,
    skin_code: i32,
    has_wp: bool,
    // Full window-width horizontal backdrop strip cache so wave hover width changes
    // never lock PIPELINE or re-blur (sliced row-by-row via copy_from_slice).
    strip_valid: bool,
    strip_key: (u64, i32, i32, i32, i32, i32, i32), // (wp_sig, win_left, win_top, win_w, pill_y, pill_h, skin_code)
    strip_w: i32,
    strip_h: i32,
    strip_raw: Vec<u8>,
    strip_blur: Vec<u8>,
    raw_patch: Vec<u8>,
    blur_patch: Vec<u8>,
    blur_scratch: BlurScratch,
    plate_pbgra: Vec<u8>,
    valid: bool,
}

impl TopBarGlassCache {
    fn invalidate_all(&mut self) {
        self.valid = false;
        self.strip_valid = false;
    }
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
struct TooltipPlateKey {
    valid: bool,
    wp_sig: u64,
    screen_x: i32,
    screen_y: i32,
    tip_w: i32,
    tip_h: i32,
    skin_code: i32,
}

struct LiveTopBarInner {
    hwnd: HWND,
    glass: Arc<NativeGlassLib>,
    dcomp_host: *mut core::ffi::c_void,
    cfg: TopSystemBarConfig,
    metrics: DesktopGridMetrics,
    dpi_scale: f64,
    win_left: i32,
    win_top: i32,
    win_w: i32,
    win_h: i32,
    bar_w: i32,
    bar_h: i32,
    tilt_deg: f64,
    allocated_tilt_deg: f64,
    tilt_pad_x: i32,
    tilt_pad_y: i32,
    active_tilt_matrix: Option<windows_numerics::Matrix4x4>,
    base_px: f64,
    gap_px: f64,
    top_anchor_y: f64,
    slots: Vec<TopSlot>,
    live_total_span: f64,
    skin_code: i32,
    base_visible: bool,
    smart_hidden: bool,
    mouse_tracking: bool,
    hovered_index: Option<usize>,
    animating: bool,
    smooth_active: bool,
    mouse_inside: bool,
    smooth_mouse_x: f64,
    has_smooth_mouse: bool,
    last_frame: Instant,
    canvas: Vec<u8>,
    glass_cache: TopBarGlassCache,
    tooltip_glass: Vec<u8>,
    tooltip_key: TooltipPlateKey,
    tooltip_width_cache: Vec<(&'static str, u32, u32, f32)>,
    drag_armed: bool,
    dragging: bool,
    drag_start_cursor: (i32, i32),
    drag_start_bar_origin: (i32, i32),
    drag_last_move: Instant,
}

impl LiveTopBarInner {
    #[inline]
    fn is_vertical(&self) -> bool {
        is_vertical_orientation(&self.cfg)
    }

    fn cancel_drag_state(&mut self) {
        let was_dragging = self.dragging;
        self.drag_armed = false;
        self.dragging = false;
        if was_dragging {
            crate::desktop_layout::hide_magnetic_seams();
            crate::desktop_layout::end_canvas_drag();
        }
    }

    fn is_desktop_locked(&self) -> bool {
        !self.cfg.layer_mode.eq_ignore_ascii_case("topmost")
    }

    fn apply_layer_zorder(&self) {
        if self.hwnd.is_null() {
            return;
        }
        let z_after = if self.cfg.layer_mode.eq_ignore_ascii_case("topmost") {
            HWND_TOPMOST
        } else {
            desktop::resolve_above_desktop_anchor(self.hwnd)
        };
        unsafe {
            SetWindowPos(
                self.hwnd,
                z_after,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }

    fn pill_rect(&self) -> (i32, i32, i32, i32) {
        if self.is_vertical() {
            let pad_x = (12.0 * self.dpi_scale).round() as i32;
            let pad_y = (28.0 * self.dpi_scale).round() as i32;
            let pill_w = (self.base_px.round() as i32 + pad_x).min((self.bar_w - 4).max(20));
            let pill_x = (self.bar_w - pill_w) / 2;
            let pill_h = (self.live_total_span.ceil() as i32 + pad_y)
                .clamp((80.0 * self.dpi_scale) as i32, (self.bar_h - 4).max(40));
            let pill_y = ((self.bar_h - pill_h) / 2).clamp(2, (self.bar_h - pill_h - 2).max(2));
            return (pill_x, pill_y, pill_w, pill_h);
        }
        let pad_x = (28.0 * self.dpi_scale).round() as i32;
        let pad_y = (12.0 * self.dpi_scale).round() as i32;
        let pill_w = (self.live_total_span.ceil() as i32 + pad_x)
            .clamp((80.0 * self.dpi_scale) as i32, (self.bar_w - 4).max(40));
        let pill_x = (self.bar_w - pill_w) / 2;
        let pill_h = (self.base_px.round() as i32 + pad_y).min((self.bar_h - 4).max(20));
        let pill_y = (self.top_anchor_y.round() as i32 - (6.0 * self.dpi_scale).round() as i32)
            .clamp(2, (self.bar_h - pill_h - 2).max(2));
        (pill_x, pill_y, pill_w, pill_h)
    }

    #[inline]
    fn map_client_to_bar(&self, lx: f64, ly: f64) -> (f64, f64) {
        unproject_client_to_bar(
            self.active_tilt_matrix.as_ref(),
            self.tilt_pad_x,
            self.tilt_pad_y,
            lx,
            ly,
        )
    }

    fn update_tilt_matrix(&mut self) {
        let pivot_x = self.tilt_pad_x as f32 + self.bar_w as f32 * 0.5;
        let pivot_y = self.tilt_pad_y as f32 + self.bar_h as f32 * 0.5;
        let mat = build_z_tilt_matrix(pivot_x, pivot_y, self.tilt_deg);
        self.active_tilt_matrix = mat;
        if !self.dcomp_host.is_null() {
            let _ = self
                .glass
                .dcomp_set_spatial_fold_3d(self.dcomp_host, self.active_tilt_matrix.as_ref());
        }
    }

    fn apply_live_tilt(&mut self, angle_deg: f64) {
        let clamped = if angle_deg.is_finite() {
            angle_deg.clamp(-45.0, 45.0)
        } else {
            0.0
        };
        let next_tier = allocated_tilt_tier_deg(clamped);
        let prev_tier = self.allocated_tilt_deg;
        self.tilt_deg = clamped;
        self.cfg.tilt_angle_deg = clamped;
        if (next_tier - prev_tier).abs() > 0.01 {
            self.allocated_tilt_deg = next_tier;
            if next_tier < 0.05 {
                self.active_tilt_matrix = None;
                if !self.dcomp_host.is_null() {
                    let _ = self.glass.dcomp_set_spatial_fold_3d(self.dcomp_host, None);
                }
            }
            let island_rect = crate::island::DynamicIslandManager::active_screen_rect();
            let (base_x, base_y, bar_w, bar_h) =
                compute_capsule_rect_avoiding_island(&self.cfg, &self.metrics, island_rect);
            let max_win_w = self.metrics.screen_w.max(self.metrics.work_w);
            let max_win_h = self.metrics.screen_h.max(self.metrics.work_h);
            let (pad_x, pad_y) =
                compute_tilt_padding(bar_w, bar_h, self.tilt_deg, max_win_w, max_win_h);
            self.bar_w = bar_w;
            self.bar_h = bar_h;
            self.tilt_pad_x = pad_x;
            self.tilt_pad_y = pad_y;
            self.win_left = base_x - pad_x;
            self.win_top = base_y - pad_y;
            self.win_w = bar_w + pad_x * 2;
            self.win_h = bar_h + pad_y * 2;
            self.glass_cache.invalidate_all();
            self.tooltip_key = TooltipPlateKey::default();
            if !self.hwnd.is_null() {
                unsafe {
                    SetWindowPos(
                        self.hwnd,
                        null_mut(),
                        self.win_left,
                        self.win_top,
                        self.win_w,
                        self.win_h,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
                self.apply_layer_zorder();
            }
            self.render_and_present();
            self.update_tilt_matrix();
        } else {
            self.update_tilt_matrix();
        }
    }

    fn hit_test_interactive_2d(&self, x: f64, y: f64) -> bool {
        let skip_backdrop = self.cfg.skin.eq_ignore_ascii_case("reflection")
            || self.cfg.skin.eq_ignore_ascii_case("minimal");
        if !skip_backdrop {
            let (px, py, pw, ph) = self.pill_rect();
            if x >= px as f64 && x <= (px + pw) as f64 && y >= py as f64 && y <= (py + ph) as f64 {
                return true;
            }
        } else if self.is_vertical() {
            let cx = self.bar_w as f64 * 0.5;
            let half_w = self.base_px * 0.5 + 8.0 * self.dpi_scale;
            let left = (cx - half_w).max(0.0);
            let right = cx + half_w;
            let top = ((self.bar_h as f64) - self.live_total_span) * 0.5 - 6.0 * self.dpi_scale;
            let bot = ((self.bar_h as f64) + self.live_total_span) * 0.5 + 6.0 * self.dpi_scale;
            if x >= left && x <= right && y >= top && y <= bot {
                return true;
            }
        } else {
            let left = ((self.bar_w as f64) - self.live_total_span) * 0.5 - 6.0 * self.dpi_scale;
            let right = ((self.bar_w as f64) + self.live_total_span) * 0.5 + 6.0 * self.dpi_scale;
            let top = (self.top_anchor_y - 4.0 * self.dpi_scale).max(0.0);
            let bot = self.top_anchor_y + self.base_px + 8.0 * self.dpi_scale;
            if x >= left && x <= right && y >= top && y <= bot {
                return true;
            }
        }
        self.hit_test_slot_2d(x, y).is_some()
    }

    fn hit_test_slot_2d(&self, x: f64, y: f64) -> Option<usize> {
        if self.is_vertical() {
            let pad_h = 6.0 * self.dpi_scale;
            let cx = self.bar_w as f64 * 0.5;
            let mut best: Option<(usize, f64)> = None;
            for (i, sl) in self.slots.iter().enumerate() {
                let sz = self.base_px * sl.current_scale;
                let left = (cx - sz * 0.5 - pad_h).max(0.0);
                let right = cx + sz * 0.5 + pad_h;
                if x < left || x > right {
                    continue;
                }
                let half = sz * 0.58;
                let d = (y - sl.live_center).abs();
                if d <= half && best.map(|(_, bd)| d < bd).unwrap_or(true) {
                    best = Some((i, d));
                }
            }
            return best.map(|(i, _)| i);
        }
        let pad_v = 6.0 * self.dpi_scale;
        let mut best: Option<(usize, f64)> = None;
        for (i, sl) in self.slots.iter().enumerate() {
            let sz = self.base_px * sl.current_scale;
            let top = (self.top_anchor_y + sl.current_lift - pad_v).max(0.0);
            let bot = self.top_anchor_y + sl.current_lift + sz + pad_v;
            if y < top || y > bot {
                continue;
            }
            let half = sz * 0.58;
            let d = (x - sl.live_center).abs();
            if d <= half && best.map(|(_, bd)| d < bd).unwrap_or(true) {
                best = Some((i, d));
            }
        }
        best.map(|(i, _)| i)
    }

    fn refresh_recycle_sprite(&mut self) {
        let max_scale = self.cfg.hover_scale.clamp(1.0, 1.80);
        let extract_sz = (self.base_px * max_scale).round().clamp(48.0, 96.0) as i32;
        for sl in &mut self.slots {
            if sl.id == "recycle" {
                sl.sprite = icons::extract_sys_target_sprite_sized("recycle", extract_sz);
            }
        }
    }

    fn sync_smart_layer(&mut self) {
        if !self.base_visible || self.hwnd.is_null() {
            return;
        }
        if !self.cfg.layer_mode.eq_ignore_ascii_case("smart") {
            return;
        }
        let hide = is_exclusive_fullscreen_foreground();
        if hide != self.smart_hidden {
            self.smart_hidden = hide;
            unsafe {
                ShowWindow(self.hwnd, if hide { SW_HIDE } else { SW_SHOWNOACTIVATE });
                if hide {
                    self.stop_animating();
                    self.set_smooth_active(false);
                } else {
                    self.apply_layer_zorder();
                }
            }
        }
    }
    fn layout_slots(&mut self) {
        let mut total = 0.0;
        for (i, sl) in self.slots.iter().enumerate() {
            if i > 0 {
                total += self.gap_px;
            }
            total += self.base_px * sl.current_scale;
        }
        let main_dim = if self.is_vertical() {
            self.bar_h as f64
        } else {
            self.bar_w as f64
        };
        let mut cur = (main_dim - total) * 0.5;
        for (i, sl) in self.slots.iter_mut().enumerate() {
            if i > 0 {
                cur += self.gap_px;
            }
            let w = self.base_px * sl.current_scale;
            sl.live_center = cur + w * 0.5;
            cur += w;
        }
        self.live_total_span = total;
    }

    fn step_wave(&mut self, dt_sec: f64, inside: bool, mouse_x: f64) -> bool {
        let dt = dt_sec.clamp(0.001, 0.050);
        self.mouse_inside = inside;
        let max_scale = self.cfg.hover_scale.clamp(1.0, 1.80);
        let influence = self.base_px.max((self.base_px + self.gap_px) * self.cfg.hover_radius.clamp(1.0, 4.5));
        let max_lift = self.cfg.hover_lift_px.clamp(0, 18) as f64 * self.dpi_scale;
        let speed = self.cfg.animation_speed.clamp(0.08, 0.55);
        let alpha = 1.0 - (-( -(1.0 - speed).ln() * 60.0 ) * dt).exp();

        if inside {
            if !self.has_smooth_mouse {
                self.smooth_mouse_x = mouse_x;
                self.has_smooth_mouse = true;
            } else {
                let ca = 1.0 - (-42.0 * dt).exp();
                self.smooth_mouse_x += (mouse_x - self.smooth_mouse_x) * ca;
            }
        } else {
            self.has_smooth_mouse = false;
        }

        let mut any_moving = false;
        let mut closest_idx: Option<usize> = None;
        let mut closest_dist = f64::MAX;
        for (i, sl) in self.slots.iter_mut().enumerate() {
            let hit_d = (mouse_x - sl.live_center).abs();
            if inside && hit_d < closest_dist {
                closest_dist = hit_d;
                closest_idx = Some(i);
            }
            if inside {
                let d = (self.smooth_mouse_x - sl.rest_center).abs();
                if d < influence {
                    let w = ((d / influence) * PI * 0.5).cos();
                    let w2 = w * w;
                    sl.target_scale = 1.0 + (max_scale - 1.0) * w2;
                    sl.target_lift = max_lift * w2;
                } else {
                    sl.target_scale = 1.0;
                    sl.target_lift = 0.0;
                }
            } else {
                sl.target_scale = 1.0;
                sl.target_lift = 0.0;
            }
            let ds = sl.target_scale - sl.current_scale;
            if ds.abs() > 0.0025 {
                sl.current_scale += ds * alpha;
                any_moving = true;
            } else {
                sl.current_scale = sl.target_scale;
            }
            let dl = sl.target_lift - sl.current_lift;
            if dl.abs() > 0.04 {
                sl.current_lift += dl * alpha;
                any_moving = true;
            } else {
                sl.current_lift = sl.target_lift;
            }
        }
        self.layout_slots();
        self.hovered_index = closest_idx.filter(|&idx| {
            inside && closest_dist < (self.base_px * self.slots[idx].current_scale * 0.65)
        });
        any_moving
    }

    #[allow(dead_code)]
    fn hit_test_slot(&self, x: f64) -> Option<usize> {
        let mut best: Option<(usize, f64)> = None;
        for (i, sl) in self.slots.iter().enumerate() {
            let half = self.base_px * sl.current_scale * 0.58;
            let d = (x - sl.live_center).abs();
            if d <= half && best.map(|(_, bd)| d < bd).unwrap_or(true) {
                best = Some((i, d));
            }
        }
        best.map(|(i, _)| i)
    }

    #[inline]
    fn current_backdrop_sig(&self) -> u64 {
        let bezel_only = crate::glass::use_passthrough_glass(false, self.skin_code);
        self.glass.region_backdrop_signature(
            self.win_left + self.tilt_pad_x,
            self.win_top + self.tilt_pad_y,
            self.bar_w.max(1),
            self.bar_h.max(1),
            bezel_only,
        )
    }

    fn render_and_present(&mut self) {
        if self.dcomp_host.is_null() {
            return;
        }
        let cw = self.bar_w;
        let ch = self.bar_h;
        let ox = self.tilt_pad_x;
        let oy = self.tilt_pad_y;
        let surf_w = self.win_w;
        let surf_h = self.win_h;
        let bar_screen_left = self.win_left + ox;
        let bar_screen_top = self.win_top + oy;
        let needed = (surf_w as usize) * (surf_h as usize) * 4;
        if self.canvas.len() != needed {
            self.canvas.resize(needed, 0);
        } else {
            self.canvas.fill(0);
        }

        let vertical = self.is_vertical();
        let (pill_x, pill_y, pill_w, pill_h) = self.pill_rect();
        let radius = ((self.cfg.backdrop_radius.clamp(0, 32) as f64 * self.dpi_scale) as f32)
            .min((pill_w.min(pill_h) as f32) * 0.5);
        let skip_backdrop = self.cfg.skin.eq_ignore_ascii_case("reflection")
            || self.cfg.skin.eq_ignore_ascii_case("minimal");

        if !skip_backdrop && pill_w >= 16 && pill_h >= 12 {
            let wp_sig = self.current_backdrop_sig();
            let has_wp = self.glass.has_wallpaper_frame();
            let cache_hit = self.glass_cache.valid
                && self.glass_cache.wp_sig == wp_sig
                && self.glass_cache.has_wp == has_wp
                && self.glass_cache.pill_x == pill_x
                && self.glass_cache.pill_y == pill_y
                && self.glass_cache.pill_w == pill_w
                && self.glass_cache.pill_h == pill_h
                && self.glass_cache.skin_code == self.skin_code;
            let plate_bytes = (pill_w as usize) * (pill_h as usize) * 4;
            if !cache_hit {
                if self.glass_cache.plate_pbgra.len() < plate_bytes {
                    self.glass_cache.plate_pbgra.resize(plate_bytes, 0);
                }
                let mut drew_optical = false;
                if has_wp && pill_w >= 32 && pill_h >= 20 {
                    let pad = 22;
                    let src_w = pill_w + pad * 2;
                    let src_h = pill_h + pad * 2;
                    let src_bytes = (src_w as usize) * (src_h as usize) * 4;
                    if self.glass_cache.raw_patch.len() < src_bytes {
                        self.glass_cache.raw_patch.resize(src_bytes, 0);
                    }
                    if self.glass_cache.blur_patch.len() < src_bytes {
                        self.glass_cache.blur_patch.resize(src_bytes, 0);
                    }

                    let strip_w = cw + pad * 2;
                    let strip_h = pill_h + pad * 2;
                    let strip_key = (
                        wp_sig,
                        bar_screen_left,
                        bar_screen_top,
                        cw,
                        pill_y,
                        pill_h,
                        self.skin_code,
                    );
                    let mut sliced_from_strip = false;
                    if !vertical && pill_x >= 0 && pill_x + src_w <= strip_w && src_h == strip_h {
                        if !self.glass_cache.strip_valid
                            || self.glass_cache.strip_key != strip_key
                            || self.glass_cache.strip_w != strip_w
                            || self.glass_cache.strip_h != strip_h
                        {
                            let strip_bytes = (strip_w as usize) * (strip_h as usize) * 4;
                            if self.glass_cache.strip_raw.len() < strip_bytes {
                                self.glass_cache.strip_raw.resize(strip_bytes, 0);
                            }
                            if self.glass_cache.strip_blur.len() < strip_bytes {
                                self.glass_cache.strip_blur.resize(strip_bytes, 0);
                            }
                            if self.glass.extract_wallpaper_patch(
                                bar_screen_left - pad,
                                bar_screen_top + pill_y - pad,
                                strip_w,
                                strip_h,
                                &mut self.glass_cache.strip_raw[..strip_bytes],
                            ) {
                                let got_preblur = self.glass.extract_blurred_wallpaper_patch(
                                    bar_screen_left - pad,
                                    bar_screen_top + pill_y - pad,
                                    strip_w,
                                    strip_h,
                                    &mut self.glass_cache.strip_blur[..strip_bytes],
                                );
                                if !got_preblur
                                    && !self.glass.blur_bgra_3pass_reusable(
                                        &self.glass_cache.strip_raw[..strip_bytes],
                                        &mut self.glass_cache.strip_blur[..strip_bytes],
                                        strip_w,
                                        strip_h,
                                        5,
                                        &mut self.glass_cache.blur_scratch,
                                    )
                                {
                                    self.glass_cache.strip_blur[..strip_bytes]
                                        .copy_from_slice(&self.glass_cache.strip_raw[..strip_bytes]);
                                }
                                self.glass_cache.strip_key = strip_key;
                                self.glass_cache.strip_w = strip_w;
                                self.glass_cache.strip_h = strip_h;
                                self.glass_cache.strip_valid = true;
                            } else {
                                self.glass_cache.strip_valid = false;
                            }
                        }
                        if self.glass_cache.strip_valid {
                            let strip_row = (strip_w as usize) * 4;
                            let patch_row = (src_w as usize) * 4;
                            let x_off = (pill_x as usize) * 4;
                            for row in 0..(src_h as usize) {
                                let s0 = row * strip_row + x_off;
                                let d0 = row * patch_row;
                                self.glass_cache.raw_patch[d0..d0 + patch_row]
                                    .copy_from_slice(&self.glass_cache.strip_raw[s0..s0 + patch_row]);
                                self.glass_cache.blur_patch[d0..d0 + patch_row]
                                    .copy_from_slice(&self.glass_cache.strip_blur[s0..s0 + patch_row]);
                            }
                            sliced_from_strip = true;
                        }
                    }

                    if sliced_from_strip {
                        let params = DpGlassRenderParams {
                            src_w,
                            src_h,
                            pad,
                            card_w: pill_w,
                            card_h: pill_h,
                            s_l: 0,
                            s_t: 0,
                            out_w: pill_w,
                            out_h: pill_h,
                            corner_radius: radius,
                            is_popup_surface: 0,
                            skin_code: self.skin_code,
                        };
                        drew_optical = self.glass.render_passthrough_refraction(
                            &params,
                            &self.glass_cache.blur_patch[..src_bytes],
                            &self.glass_cache.raw_patch[..src_bytes],
                            &mut self.glass_cache.plate_pbgra[..plate_bytes],
                        );
                    } else if self.glass.extract_wallpaper_patch(
                        bar_screen_left + pill_x - pad,
                        bar_screen_top + pill_y - pad,
                        src_w,
                        src_h,
                        &mut self.glass_cache.raw_patch[..src_bytes],
                    ) {
                        let got_preblur = self.glass.extract_blurred_wallpaper_patch(
                            bar_screen_left + pill_x - pad,
                            bar_screen_top + pill_y - pad,
                            src_w,
                            src_h,
                            &mut self.glass_cache.blur_patch[..src_bytes],
                        );
                        let body_ref = if got_preblur {
                            &self.glass_cache.blur_patch[..src_bytes]
                        } else if self.glass.blur_bgra_3pass_reusable(
                            &self.glass_cache.raw_patch[..src_bytes],
                            &mut self.glass_cache.blur_patch[..src_bytes],
                            src_w,
                            src_h,
                            5,
                            &mut self.glass_cache.blur_scratch,
                        ) {
                            &self.glass_cache.blur_patch[..src_bytes]
                        } else {
                            &self.glass_cache.raw_patch[..src_bytes]
                        };
                        let params = DpGlassRenderParams {
                            src_w,
                            src_h,
                            pad,
                            card_w: pill_w,
                            card_h: pill_h,
                            s_l: 0,
                            s_t: 0,
                            out_w: pill_w,
                            out_h: pill_h,
                            corner_radius: radius,
                            is_popup_surface: 0,
                            skin_code: self.skin_code,
                        };
                        drew_optical = self.glass.render_passthrough_refraction(
                            &params,
                            body_ref,
                            &self.glass_cache.raw_patch[..src_bytes],
                            &mut self.glass_cache.plate_pbgra[..plate_bytes],
                        );
                    }
                } else if !has_wp {
                    self.glass_cache.strip_valid = false;
                }
                if !drew_optical {
                    self.glass.render_fresnel_fallback(
                        &mut self.glass_cache.plate_pbgra[..plate_bytes],
                        pill_w as usize,
                        pill_h as usize,
                        0,
                        0,
                        pill_w as usize,
                        pill_h as usize,
                        radius,
                        self.skin_code,
                        0.84,
                    );
                }
                self.glass_cache.wp_sig = wp_sig;
                self.glass_cache.has_wp = has_wp;
                self.glass_cache.pill_x = pill_x;
                self.glass_cache.pill_y = pill_y;
                self.glass_cache.pill_w = pill_w;
                self.glass_cache.pill_h = pill_h;
                self.glass_cache.skin_code = self.skin_code;
                self.glass_cache.valid = true;
            }
            // Fast row-wise blit onto cleared canvas (replaces per-pixel blend loop)
            let plate = &self.glass_cache.plate_pbgra[..plate_bytes];
            for y in 0..pill_h {
                let dy = oy + pill_y + y;
                if dy < 0 || dy >= surf_h {
                    continue;
                }
                let src_row_off = (y as usize * pill_w as usize) * 4;
                let dst_x0 = (ox + pill_x).max(0) as usize;
                let dst_row_off = (dy as usize * surf_w as usize + dst_x0) * 4;
                let copy_x0 = (-(ox + pill_x)).max(0) as usize;
                let copy_w = (pill_w as usize)
                    .saturating_sub(copy_x0)
                    .min((surf_w as usize).saturating_sub(dst_x0));
                if copy_w > 0 {
                    let s0 = src_row_off + copy_x0 * 4;
                    self.canvas[dst_row_off..dst_row_off + copy_w * 4]
                        .copy_from_slice(&plate[s0..s0 + copy_w * 4]);
                }
            }
        }

        let show_ref = !vertical
            && (self.cfg.show_reflection || self.cfg.skin.eq_ignore_ascii_case("reflection"));
        let ref_op = self.cfg.reflection_opacity.clamp(0.10, 1.0) as f32;
        let ref_ratio = self.cfg.reflection_height_ratio.clamp(0.15, 1.0);
        let ref_gap = (self.cfg.reflection_gap_px.clamp(-4, 14) as f64 * self.dpi_scale).round() as i32;
        for sl in &self.slots {
            let sz = (self.base_px * sl.current_scale).round() as i32;
            let (ix, iy) = if vertical {
                let x = ox + ((self.bar_w as f64) * 0.5 - (sz as f64) * 0.5).round().max(1.0) as i32;
                let y = oy + (sl.live_center - (sz as f64) * 0.5).round().max(1.0) as i32;
                (x, y)
            } else {
                let x = ox + (sl.live_center - (sz as f64) * 0.5).round() as i32;
                // Expand downward from top_anchor_y + downward lift so magnified icons NEVER clip at y<0!
                let y = oy + (self.top_anchor_y + sl.current_lift).round().max(1.0) as i32;
                (x, y)
            };
            if show_ref {
                let rh = ((sz as f64) * ref_ratio).round().max(4.0) as i32;
                let ry = iy + sz + ref_gap;
                blit_sprite_bilinear(&mut self.canvas, surf_w, surf_h, &sl.sprite, ix, ry, sz, rh, true, ref_op);
            }
            blit_sprite_bilinear(&mut self.canvas, surf_w, surf_h, &sl.sprite, ix, iy, sz, sz, false, 1.0);
        }

        // Optical Liquid Glass Tooltip Bubble below hovered TopBar icon
        let mut tip_overlay: Option<(i32, i32, i32, i32, String, f32)> = None;
        if self.cfg.show_tooltip {
            if let Some(hov_idx) = self.hovered_index {
                if let Some(sl) = self.slots.get(hov_idx) {
                    let font_sz = (self.cfg.tooltip_font_size.clamp(10, 16) as f32)
                        * (self.dpi_scale as f32);
                    let max_tip_w = 200.0 * self.dpi_scale as f32;
                    let font_bits = font_sz.to_bits();
                    let max_w_bits = max_tip_w.to_bits();
                    let tw_raw = if let Some(&(_, _, _, w)) = self
                        .tooltip_width_cache
                        .iter()
                        .find(|&&(l, fb, mb, _)| l == sl.label && fb == font_bits && mb == max_w_bits)
                    {
                        w
                    } else {
                        let (w, _) = measure_text_size(sl.label, font_sz, true, max_tip_w, false);
                        if self.tooltip_width_cache.len() > 32 {
                            self.tooltip_width_cache.clear();
                        }
                        self.tooltip_width_cache
                            .push((sl.label, font_bits, max_w_bits, w));
                        w
                    };
                    let tip_w = (tw_raw.ceil() as i32 + (22.0 * self.dpi_scale).round() as i32)
                        .clamp((48.0 * self.dpi_scale) as i32, (cw - 8).max(48));
                    let tip_h = (font_sz.ceil() as i32 + (11.0 * self.dpi_scale).round() as i32)
                        .clamp((22.0 * self.dpi_scale) as i32, (44.0 * self.dpi_scale) as i32);
                    let sz = (self.base_px * sl.current_scale).round() as i32;
                    let arrow_h = 5i32;
                    let (tip_x, tip_y) = if vertical {
                        let tx = ox + ((cw - tip_w) / 2).clamp(2, (cw - tip_w - 2).max(2));
                        let icon_bot = (sl.live_center + (sz as f64) * 0.5).round() as i32;
                        let ty = oy
                            + (icon_bot + (4.0 * self.dpi_scale).round() as i32)
                                .clamp(2, (ch - tip_h - arrow_h - 2).max(2));
                        (tx, ty)
                    } else {
                        let icon_bot = (self.top_anchor_y + sl.current_lift).round() as i32 + sz;
                        let tx = ox
                            + (sl.live_center.round() as i32 - tip_w / 2)
                                .clamp(4, (cw - tip_w - 4).max(4));
                        let ty = oy
                            + (icon_bot + (6.0 * self.dpi_scale).round() as i32)
                                .clamp(2, (ch - tip_h - arrow_h - 2).max(2));
                        (tx, ty)
                    };
                    let total_h = tip_h + arrow_h;
                    let needed = (tip_w as usize) * (total_h as usize) * 4;
                    if self.tooltip_glass.len() != needed {
                        self.tooltip_glass.resize(needed, 0);
                        self.tooltip_key = TooltipPlateKey::default();
                    }
                    let cur_sx = self.win_left + tip_x;
                    let cur_sy = self.win_top + tip_y + arrow_h;
                    let wp_sig_tip = self
                        .glass
                        .region_backdrop_signature(cur_sx, cur_sy, tip_w.max(1), tip_h.max(1), false);
                    let need_tip_redraw = !self.tooltip_key.valid
                        || self.tooltip_key.wp_sig != wp_sig_tip
                        || self.tooltip_key.tip_w != tip_w
                        || self.tooltip_key.tip_h != tip_h
                        || self.tooltip_key.skin_code != self.skin_code
                        || (cur_sx - self.tooltip_key.screen_x).abs() >= 24
                        || (cur_sy - self.tooltip_key.screen_y).abs() >= 24;
                    if need_tip_redraw {
                        self.tooltip_glass.fill(0);
                        let row_bytes = (tip_w as usize) * 4;
                        let body_start = (arrow_h as usize) * row_bytes;
                        let _ = self.glass.render_overlay_glass_plate(
                            cur_sx,
                            cur_sy,
                            tip_w,
                            tip_h,
                            (tip_h as f32) * 0.48,
                            self.skin_code,
                            true,
                            &mut self.tooltip_glass[body_start..needed],
                        );
                        let cx = tip_w / 2;
                        for row in 0..arrow_h {
                            let half = row + 1;
                            for dx in -half..=half {
                                let px = cx + dx;
                                if px >= 0 && px < tip_w {
                                    let is_edge = dx.abs() == half || row == 0;
                                    let off = ((row * tip_w + px) * 4) as usize;
                                    if is_edge {
                                        self.tooltip_glass[off..off + 4]
                                            .copy_from_slice(&[205, 195, 185, 200]);
                                    } else {
                                        self.tooltip_glass[off..off + 4]
                                            .copy_from_slice(&[46, 32, 24, 210]);
                                    }
                                }
                            }
                        }
                        self.tooltip_key = TooltipPlateKey {
                            valid: true,
                            wp_sig: wp_sig_tip,
                            screen_x: cur_sx,
                            screen_y: cur_sy,
                            tip_w,
                            tip_h,
                            skin_code: self.skin_code,
                        };
                    }
                    tip_overlay = Some((tip_x, tip_y, tip_w, total_h, sl.label.to_string(), font_sz));
                }
            }
        }

        let mut prims: Vec<OverlayPrimitive<'_>> = Vec::with_capacity(4);
        prims.push(OverlayPrimitive::Bitmap(OverlayBitmapLayer {
            pbgra: &self.canvas,
            src_w: surf_w as u32,
            src_h: surf_h as u32,
            src_rect: None,
            dst_left: 0.0,
            dst_top: 0.0,
            dst_right: surf_w as f32,
            dst_bottom: surf_h as f32,
            opacity: 1.0,
        }));
        if let Some((tx, ty, tw, th, label, font_sz)) = tip_overlay {
            let arrow_h = 5.0f32;
            prims.push(OverlayPrimitive::Bitmap(OverlayBitmapLayer {
                pbgra: &self.tooltip_glass,
                src_w: tw as u32,
                src_h: th as u32,
                src_rect: None,
                dst_left: tx as f32,
                dst_top: ty as f32,
                dst_right: (tx + tw) as f32,
                dst_bottom: (ty + th) as f32,
                opacity: 1.0,
            }));
            prims.push(OverlayPrimitive::Text(OverlayRichText {
                text: label,
                left: tx as f32 + 5.0,
                top: ty as f32 + arrow_h,
                right: (tx + tw) as f32 - 5.0,
                bottom: (ty + th) as f32,
                font_size: font_sz,
                bold: true,
                color_argb: 0xFFFF_FFFF,
                align: OverlayTextAlign::Center,
                valign_top: false,
                wrap: false,
                ellipsis: true,
            }));
        }
        let _ = self
            .glass
            .dcomp_present_primitives(self.dcomp_host, surf_w, surf_h, 0.0, &prims);
    }

    fn set_smooth_active(&mut self, active: bool) {
        if self.smooth_active != active {
            self.smooth_active = active;
            if active {
                crate::glass::begin_smooth_interaction();
            } else {
                crate::glass::end_smooth_interaction();
            }
        }
    }

    fn ensure_animating(&mut self) {
        if !self.animating && !self.hwnd.is_null() {
            self.animating = true;
            self.last_frame = Instant::now();
            self.set_smooth_active(true);
            unsafe { SetTimer(self.hwnd, TIMER_TOP_WAVE_ID, 8, None) };
        }
    }

    fn stop_animating(&mut self) {
        if self.animating && !self.hwnd.is_null() {
            self.animating = false;
            unsafe { KillTimer(self.hwnd, TIMER_TOP_WAVE_ID) };
        }
        self.set_smooth_active(false);
    }
}

impl Drop for LiveTopBarInner {
    fn drop(&mut self) {
        self.cancel_drag_state();
        self.stop_animating();
        self.set_smooth_active(false);
        if !self.hwnd.is_null() {
            unsafe { KillTimer(self.hwnd, TIMER_TOP_SMART_LAYER_ID) };
        }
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

static TOPBAR_HOST_HWND: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    static ACTIVE_TOP_BAR: RefCell<Option<LiveTopBarInner>> = const { RefCell::new(None) };
    static LAST_TOPBAR_SYNC_SIG: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

unsafe extern "system" fn capsule_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_NCHITTEST => {
            let sx = (lparam & 0xFFFF) as i16 as i32;
            let sy = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let hit = ACTIVE_TOP_BAR.with(|cell| {
                let Ok(guard) = cell.try_borrow() else {
                    return false;
                };
                let Some(tb) = guard.as_ref() else {
                    return false;
                };
                let lx = (sx - tb.win_left) as f64;
                let ly = (sy - tb.win_top) as f64;
                let (bx, by) = tb.map_client_to_bar(lx, ly);
                tb.hit_test_interactive_2d(bx, by)
            });
            return if hit {
                HTCLIENT as LRESULT
            } else {
                HTTRANSPARENT as LRESULT
            };
        }
        WM_MOUSEACTIVATE => {
            return MA_NOACTIVATE as LRESULT;
        }
        WM_WINDOWPOSCHANGING => {
            let lock_desktop = ACTIVE_TOP_BAR.with(|cell| {
                cell.try_borrow()
                    .ok()
                    .and_then(|g| g.as_ref().map(|tb| tb.is_desktop_locked()))
                    .unwrap_or(false)
            });
            desktop::handle_desktop_overlay_poschanging(hwnd, lparam, lock_desktop);
            return 0;
        }
        WM_DESTROY => {
            ACTIVE_TOP_BAR.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(tb) = guard.as_mut() {
                        tb.cancel_drag_state();
                        tb.stop_animating();
                        tb.set_smooth_active(false);
                    }
                }
            });
            return 0;
        }
        WM_CAPTURECHANGED => {
            ACTIVE_TOP_BAR.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(tb) = guard.as_mut() {
                        tb.cancel_drag_state();
                    }
                }
            });
            return 0;
        }
        WM_LBUTTONDOWN => {
            let mut pt = POINT { x: 0, y: 0 };
            if unsafe { GetCursorPos(&mut pt) } != 0 {
                let armed = ACTIVE_TOP_BAR.with(|cell| {
                    if let Ok(mut guard) = cell.try_borrow_mut() {
                        if let Some(tb) = guard.as_mut() {
                            tb.drag_armed = true;
                            tb.dragging = false;
                            tb.drag_start_cursor = (pt.x, pt.y);
                            tb.drag_start_bar_origin =
                                (tb.win_left + tb.tilt_pad_x, tb.win_top + tb.tilt_pad_y);
                            tb.drag_last_move =
                                Instant::now() - std::time::Duration::from_millis(32);
                            return true;
                        }
                    }
                    false
                });
                if armed {
                    unsafe { SetCapture(hwnd) };
                }
            }
            return 0;
        }
        WM_MOUSELEAVE => {
            ACTIVE_TOP_BAR.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(tb) = guard.as_mut() {
                        tb.mouse_tracking = false;
                        tb.mouse_inside = false;
                        tb.ensure_animating();
                    }
                }
            });
            return 0;
        }
        WM_DROPFILES => {
            let hdrop = wparam as HDROP;
            if !hdrop.is_null() {
                let count = unsafe { DragQueryFileW(hdrop, 0xFFFF_FFFF, null_mut(), 0) };
                let mut paths = Vec::with_capacity(count as usize);
                let mut buf = vec![0u16; 1024];
                for i in 0..count {
                    let len = unsafe {
                        DragQueryFileW(hdrop, i, buf.as_mut_ptr(), buf.len() as u32)
                    } as usize;
                    if len > 0 && len < buf.len() {
                        paths.push(String::from_utf16_lossy(&buf[..len]));
                    }
                }
                unsafe { DragFinish(hdrop) };
                if !paths.is_empty() && icons::send_files_to_recycle_bin(&paths) {
                    ACTIVE_TOP_BAR.with(|cell| {
                        if let Ok(mut guard) = cell.try_borrow_mut() {
                            if let Some(tb) = guard.as_mut() {
                                tb.refresh_recycle_sprite();
                                tb.render_and_present();
                            }
                        }
                    });
                }
            }
            return 0;
        }
        WM_MOUSEMOVE => {
            let lx = (lparam & 0xFFFF) as i16 as f64;
            let ly = ((lparam >> 16) & 0xFFFF) as i16 as f64;
            ACTIVE_TOP_BAR.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(tb) = guard.as_mut() {
                        if tb.drag_armed || tb.dragging {
                            let mut pt = POINT { x: 0, y: 0 };
                            if unsafe { GetCursorPos(&mut pt) } != 0 {
                                let dx = pt.x - tb.drag_start_cursor.0;
                                let dy = pt.y - tb.drag_start_cursor.1;
                                let thresh = 5.0 * tb.dpi_scale.max(1.0);
                                if !tb.dragging {
                                    if (dx as f64).hypot(dy as f64) > thresh {
                                        tb.dragging = true;
                                        tb.hovered_index = None;
                                        tb.stop_animating();
                                        crate::desktop_layout::begin_canvas_drag();
                                    } else {
                                        return;
                                    }
                                }
                                let now = Instant::now();
                                if now.duration_since(tb.drag_last_move)
                                    < std::time::Duration::from_millis(16)
                                {
                                    return;
                                }
                                tb.drag_last_move = now;

                                let dpi_x = if tb.metrics.dpi_scale_x > 0.1 {
                                    tb.metrics.dpi_scale_x
                                } else {
                                    1.0
                                };
                                let dpi_y = if tb.metrics.dpi_scale_y > 0.1 {
                                    tb.metrics.dpi_scale_y
                                } else {
                                    1.0
                                };
                                let work_rect = crate::desktop_layout::RectF::new(
                                    tb.metrics.work_left as f32,
                                    tb.metrics.work_top as f32,
                                    tb.metrics.work_w as f32,
                                    tb.metrics.work_h as f32,
                                );
                                let grid = crate::desktop_layout::DesktopSurfaceGrid::from_work_area(
                                    work_rect,
                                    dpi_x,
                                    dpi_y,
                                    crate::desktop_layout::current_magnetic_gap_px() as f32,
                                    crate::desktop_layout::current_dock_reserved_bottom_px(),
                                );
                                let candidate = crate::desktop_layout::RectF::new(
                                    (tb.drag_start_bar_origin.0 + dx) as f32,
                                    (tb.drag_start_bar_origin.1 + dy) as f32,
                                    tb.bar_w as f32,
                                    tb.bar_h as f32,
                                );
                                let obstacles: Vec<_> =
                                    crate::desktop_layout::snapshot_obstacles(None)
                                        .into_iter()
                                        .filter(|o| {
                                            o.id != "system:topbar_capsule"
                                                && o.id != "system:top_capsule"
                                        })
                                        .collect();
                                let free_mode = unsafe {
                                    (GetAsyncKeyState(VK_MENU as i32) as u16 & 0x8000) != 0
                                };
                                let snapped = crate::desktop_layout::snap_drag_rect_unified(
                                    candidate, &obstacles, &grid, free_mode,
                                );
                                let new_base_x = snapped.x.round() as i32;
                                let new_base_y = snapped.y.round() as i32;
                                let new_win_x = new_base_x - tb.tilt_pad_x;
                                let new_win_y = new_base_y - tb.tilt_pad_y;
                                if new_win_x != tb.win_left || new_win_y != tb.win_top {
                                    tb.win_left = new_win_x;
                                    tb.win_top = new_win_y;
                                    unsafe {
                                        SetWindowPos(
                                            hwnd,
                                            null_mut(),
                                            new_win_x,
                                            new_win_y,
                                            0,
                                            0,
                                            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                                        );
                                    }
                                    tb.glass_cache.invalidate_all();
                                    tb.tooltip_key = TooltipPlateKey::default();
                                    tb.render_and_present();
                                }
                                crate::desktop_layout::show_magnetic_seams(
                                    &snapped.seams,
                                    0.5 * (dpi_x + dpi_y),
                                );
                            }
                            return;
                        }
                        if !tb.mouse_tracking {
                            let mut tme = TRACKMOUSEEVENT {
                                cbSize: core::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                                dwFlags: TME_LEAVE,
                                hwndTrack: hwnd,
                                dwHoverTime: 0,
                            };
                            if unsafe { TrackMouseEvent(&mut tme) } != 0 {
                                tb.mouse_tracking = true;
                            }
                        }
                        let (bx, by) = tb.map_client_to_bar(lx, ly);
                        if !tb.hit_test_interactive_2d(bx, by) {
                            let was_inside = tb.mouse_inside;
                            tb.mouse_inside = false;
                            if was_inside || tb.animating {
                                tb.ensure_animating();
                            }
                            return;
                        }
                        let axis = if tb.is_vertical() { by } else { bx };
                        let was_animating = tb.animating;
                        let was_inside = tb.mouse_inside;
                        tb.mouse_inside = true;
                        if !tb.has_smooth_mouse {
                            tb.smooth_mouse_x = axis;
                            tb.has_smooth_mouse = true;
                        }
                        tb.ensure_animating();
                        if !was_animating || !was_inside {
                            tb.last_frame = Instant::now();
                            let _ = tb.step_wave(0.008, true, axis);
                            tb.render_and_present();
                        }
                    }
                }
            });
            0
        }
        WM_TIMER => {
            if wparam == TIMER_TOP_SMART_LAYER_ID {
                ACTIVE_TOP_BAR.with(|cell| {
                    if let Ok(mut guard) = cell.try_borrow_mut() {
                        if let Some(tb) = guard.as_mut() {
                            tb.sync_smart_layer();
                        }
                    }
                });
                return 0;
            }
            if wparam == TIMER_TOP_WAVE_ID {
                ACTIVE_TOP_BAR.with(|cell| {
                    let Ok(mut guard) = cell.try_borrow_mut() else {
                        return;
                    };
                    if let Some(tb) = guard.as_mut() {
                        let now = Instant::now();
                        let dt = now.duration_since(tb.last_frame).as_secs_f64();
                        tb.last_frame = now;
                        let mut pt = POINT { x: 0, y: 0 };
                        let (inside, axis) = if unsafe { GetCursorPos(&mut pt) } != 0 {
                            let lx = (pt.x - tb.win_left) as f64;
                            let ly = (pt.y - tb.win_top) as f64;
                            let (bx, by) = tb.map_client_to_bar(lx, ly);
                            let ax = if tb.is_vertical() { by } else { bx };
                            (tb.hit_test_interactive_2d(bx, by), ax)
                        } else {
                            (false, 0.0)
                        };
                        let moving = tb.step_wave(dt, inside, axis);
                        tb.render_and_present();
                        if !inside && !moving {
                            tb.stop_animating();
                        }
                    }
                });
            }
            0
        }
        WM_LBUTTONUP => {
            let lx = (lparam & 0xFFFF) as i16 as f64;
            let ly = ((lparam >> 16) & 0xFFFF) as i16 as f64;
            let mut need_release_capture = false;
            let mut dropped_free_pos: Option<(f64, f64)> = None;
            let mut picked: Option<&'static str> = None;

            ACTIVE_TOP_BAR.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(tb) = guard.as_mut() {
                        if tb.dragging {
                            need_release_capture = true;
                            tb.cancel_drag_state();
                            let dpi_x = if tb.metrics.dpi_scale_x > 0.1 {
                                tb.metrics.dpi_scale_x as f64
                            } else {
                                1.0
                            };
                            let dpi_y = if tb.metrics.dpi_scale_y > 0.1 {
                                tb.metrics.dpi_scale_y as f64
                            } else {
                                1.0
                            };
                            let base_x = tb.win_left + tb.tilt_pad_x;
                            let base_y = tb.win_top + tb.tilt_pad_y;
                            let fx = ((base_x - tb.metrics.work_left) as f64 / dpi_x * 10.0).round()
                                / 10.0;
                            let fy = ((base_y - tb.metrics.work_top) as f64 / dpi_y * 10.0).round()
                                / 10.0;
                            tb.cfg.free_x = Some(fx);
                            tb.cfg.free_y = Some(fy);
                            crate::desktop_layout::upsert_obstacle(
                                "system:top_capsule",
                                crate::desktop_layout::SurfaceKind::SystemReserved,
                                crate::desktop_layout::RectF::new(
                                    tb.win_left as f32,
                                    tb.win_top as f32,
                                    tb.win_w as f32,
                                    tb.win_h as f32,
                                ),
                            );
                            dropped_free_pos = Some((fx, fy));
                        } else {
                            if tb.drag_armed {
                                tb.drag_armed = false;
                                need_release_capture = true;
                            }
                            let (bx, by) = tb.map_client_to_bar(lx, ly);
                            if let Some(idx) = tb.hit_test_slot_2d(bx, by) {
                                picked = Some(tb.slots[idx].id);
                            }
                        }
                    }
                }
            });

            if need_release_capture {
                unsafe { ReleaseCapture() };
            }
            if let Some((fx, fy)) = dropped_free_pos {
                LAST_TOPBAR_SYNC_SIG.with(|s| s.set(0));
                if let Some(config_path) = crate::config::default_config_path() {
                    let _ = crate::config::save_topbar_free_pos_to_config(
                        &config_path,
                        Some(fx),
                        Some(fy),
                        None,
                    );
                }
                crate::ipc::notify_console_host_refresh("topbar");
            } else if let Some(id) = picked {
                launch_capsule_entry(id);
            }
            0
        }
        WM_RBUTTONUP => {
            let lx = (lparam & 0xFFFF) as i16 as f64;
            let ly = ((lparam >> 16) & 0xFFFF) as i16 as f64;
            let slot_id = ACTIVE_TOP_BAR.with(|cell| {
                let borrow = cell.try_borrow().ok()?;
                let tb = borrow.as_ref()?;
                let (bx, by) = tb.map_client_to_bar(lx, ly);
                let idx = tb.hit_test_slot_2d(bx, by)?;
                Some(tb.slots[idx].id)
            });

            const CMD_OPEN_SLOT: i32 = 1;
            const CMD_EMPTY_BIN: i32 = 2;
            const CMD_TOGGLE_ICONS: i32 = 3;
            const CMD_ARRANGE: i32 = 4;
            const CMD_REFRESH: i32 = 5;
            const CMD_SETTINGS: i32 = 6;
            const CMD_CONSOLE: i32 = 7;

            let picked = unsafe {
                let menu = CreatePopupMenu();
                if menu.is_null() {
                    0
                } else {
                    if let Some(id) = slot_id {
                        let open_lbl = match id {
                            "thispc" => "打开此电脑",
                            "user" => "打开用户文件夹",
                            "recycle" => "打开回收站",
                            "control" => "打开控制面板",
                            "network" => "打开网络",
                            _ => "打开",
                        };
                        let s_open = to_wide_z(open_lbl);
                        AppendMenuW(menu, MF_STRING, CMD_OPEN_SLOT as usize, s_open.as_ptr());
                        if id == "recycle" {
                            let s_empty = to_wide_z("清空回收站");
                            AppendMenuW(menu, MF_STRING, CMD_EMPTY_BIN as usize, s_empty.as_ptr());
                        }
                        AppendMenuW(menu, MF_SEPARATOR, 0, null());
                    }
                    let s_tog = to_wide_z("显隐桌面图标");
                    let s_arr = to_wide_z("一键排布桌面");
                    let s_ref = to_wide_z("刷新桌面");
                    let s_set = to_wide_z("顶部系统条设置");
                    let s_con = to_wide_z("打开 DeskPilot 控制台");
                    AppendMenuW(menu, MF_STRING, CMD_TOGGLE_ICONS as usize, s_tog.as_ptr());
                    AppendMenuW(menu, MF_STRING, CMD_ARRANGE as usize, s_arr.as_ptr());
                    AppendMenuW(menu, MF_STRING, CMD_REFRESH as usize, s_ref.as_ptr());
                    AppendMenuW(menu, MF_SEPARATOR, 0, null());
                    AppendMenuW(menu, MF_STRING, CMD_SETTINGS as usize, s_set.as_ptr());
                    AppendMenuW(menu, MF_STRING, CMD_CONSOLE as usize, s_con.as_ptr());

                    let mut pt = POINT { x: 0, y: 0 };
                    GetCursorPos(&mut pt);
                    SetForegroundWindow(hwnd);
                    let cmd = TrackPopupMenu(
                        menu,
                        TPM_RIGHTBUTTON | TPM_BOTTOMALIGN | TPM_RETURNCMD | TPM_NONOTIFY,
                        pt.x,
                        pt.y,
                        0,
                        hwnd,
                        null(),
                    );
                    DestroyMenu(menu);
                    cmd
                }
            };
            match picked {
                CMD_OPEN_SLOT => {
                    if let Some(id) = slot_id {
                        launch_capsule_entry(id);
                    }
                }
                CMD_EMPTY_BIN => {
                    if icons::empty_recycle_bin(hwnd) {
                        ACTIVE_TOP_BAR.with(|cell| {
                            if let Ok(mut guard) = cell.try_borrow_mut() {
                                if let Some(tb) = guard.as_mut() {
                                    tb.refresh_recycle_sprite();
                                    tb.render_and_present();
                                }
                            }
                        });
                    }
                }
                CMD_TOGGLE_ICONS => {
                    if crate::spatial_zones::SpatialZoneManager::active_count() > 0 {
                        let mut host_raw = TOPBAR_HOST_HWND.load(Ordering::Acquire);
                        if host_raw == 0 {
                            let cls = to_wide_z("DeskPilot.RustHost.MsgWindow");
                            host_raw = unsafe { FindWindowW(cls.as_ptr(), null()) } as usize;
                        }
                        if host_raw != 0 {
                            unsafe {
                                PostMessageW(
                                    host_raw as HWND,
                                    crate::WM_TOGGLE_OVERLAYS,
                                    0,
                                    0,
                                );
                            }
                        }
                    } else {
                        desktop::toggle_desktop_icons();
                    }
                }
                CMD_ARRANGE => {
                    let cfg = crate::config::load_host_config(None);
                    if let Some(core_lib) = crate::smtc::NativeCoreSmtc::try_load() {
                        let lv = crate::config::find_desktop_listview();
                        let live_icons = core_lib.read_desktop_icons(lv);
                        let metrics = crate::config::probe_desktop_metrics_with_icons(&live_icons);
                        let _ = crate::zones::arrange_icons_into_zones(&cfg, &metrics, &core_lib, false);
                    }
                }
                CMD_REFRESH => {
                    refresh_explorer_desktop_view();
                }
                CMD_SETTINGS => {
                    ipc::open_console_tab_on_demand(2);
                }
                CMD_CONSOLE => {
                    ipc::open_console_tab_on_demand(0);
                }
                _ => {}
            }
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

pub struct TopCapsuleWindow;

impl TopCapsuleWindow {
    pub fn set_host_hwnd(hwnd: usize) {
        TOPBAR_HOST_HWND.store(hwnd, Ordering::Release);
    }

    /// Returns the live screen rect `(x, y, w, h)` of the active TopSystemBar window, if enabled.
    pub fn active_screen_rect() -> Option<(i32, i32, i32, i32)> {
        ACTIVE_TOP_BAR.with(|cell| {
            let guard = cell.try_borrow().ok()?;
            let tb = guard.as_ref()?;
            if !tb.cfg.enabled || tb.hwnd.is_null() {
                return None;
            }
            let mut rc: RECT = unsafe { core::mem::zeroed() };
            if unsafe { GetWindowRect(tb.hwnd, &mut rc) } != 0 {
                let w = rc.right - rc.left;
                let h = rc.bottom - rc.top;
                if w > 0 && h > 0 {
                    return Some((rc.left, rc.top, w, h));
                }
            }
            if tb.win_w > 0 && tb.win_h > 0 {
                Some((tb.win_left, tb.win_top, tb.win_w, tb.win_h))
            } else {
                None
            }
        })
    }

    pub fn sync(
        cfg: &TopSystemBarConfig,
        metrics: &DesktopGridMetrics,
        glass: Option<&Arc<NativeGlassLib>>,
        visible: bool,
    ) {
        if !cfg.enabled {
            Self::destroy();
            set_native_system_icons_hidden(false);
            return;
        }
        set_native_system_icons_hidden(cfg.hide_native_icons);

        let Some(glass_arc) = glass else {
            return;
        };

        let island_rect = crate::island::DynamicIslandManager::active_screen_rect();
        let sync_sig = crate::config::hash_debug_sig(&(
            cfg,
            metrics,
            visible,
            island_rect,
            glass_arc.wallpaper_signature(),
        ));
        let already_synced = LAST_TOPBAR_SYNC_SIG.with(|s| s.get() == sync_sig)
            && ACTIVE_TOP_BAR.with(|cell| cell.try_borrow().ok().is_some_and(|g| g.is_some()));
        if already_synced {
            return;
        }

        // Zero-flicker in-place update when TopSystemBar HWND is already alive
        let tilt_deg = if cfg.tilt_angle_deg.is_finite() {
            cfg.tilt_angle_deg.clamp(-45.0, 45.0)
        } else {
            0.0
        };
        let allocated_tilt_deg = allocated_tilt_tier_deg(tilt_deg);
        let mut norm_cfg = cfg.clone();
        norm_cfg.tilt_angle_deg = tilt_deg;

        let (base_x, base_y, bar_w, bar_h) =
            compute_capsule_rect_avoiding_island(&norm_cfg, metrics, island_rect);
        let max_win_w = metrics.screen_w.max(metrics.work_w);
        let max_win_h = metrics.screen_h.max(metrics.work_h);
        let (pad_x, pad_y) =
            compute_tilt_padding(bar_w, bar_h, tilt_deg, max_win_w, max_win_h);
        let (x, y, w, h) = (
            base_x - pad_x,
            base_y - pad_y,
            bar_w + pad_x * 2,
            bar_h + pad_y * 2,
        );
        let new_skin_code = encode_zone_skin_code(&cfg.skin);
        let updated_in_place = ACTIVE_TOP_BAR.with(|cell| {
            let Ok(mut guard) = cell.try_borrow_mut() else {
                return false;
            };
            let Some(tb) = guard.as_mut() else {
                return false;
            };
            if tb.hwnd.is_null() {
                return false;
            }
            let dpi_x = if metrics.dpi_scale_x > 0.1 { metrics.dpi_scale_x as f64 } else { 1.0 };
            let dpi_y = if metrics.dpi_scale_y > 0.1 { metrics.dpi_scale_y as f64 } else { 1.0 };
            let base_px = (cfg.icon_size.clamp(18, 56) as f64 * dpi_x).round();
            let gap_px = (cfg.icon_spacing.clamp(4, 32) as f64 * dpi_x).round();
            let old_extract = (tb.base_px * tb.cfg.hover_scale.clamp(1.0, 1.80))
                .round()
                .clamp(48.0, 96.0) as i32;
            let new_extract = (base_px * cfg.hover_scale.clamp(1.0, 1.80))
                .round()
                .clamp(48.0, 96.0) as i32;
            let rect_changed = tb.win_left != x || tb.win_top != y || tb.win_w != w || tb.win_h != h;
            let layer_changed = !tb.cfg.layer_mode.eq_ignore_ascii_case(&cfg.layer_mode);
            let orientation_changed = !tb.cfg.orientation.eq_ignore_ascii_case(&cfg.orientation);
            let layout_changed = tb.bar_w != bar_w
                || tb.bar_h != bar_h
                || orientation_changed
                || (tb.base_px - base_px).abs() > 0.5
                || (tb.gap_px - gap_px).abs() > 0.5
                || (tb.dpi_scale - dpi_x).abs() > 0.01;

            tb.cfg = norm_cfg.clone();
            tb.metrics = *metrics;
            tb.glass = Arc::clone(glass_arc);
            tb.dpi_scale = dpi_x;
            tb.bar_w = bar_w;
            tb.bar_h = bar_h;
            tb.tilt_deg = tilt_deg;
            tb.allocated_tilt_deg = allocated_tilt_deg;
            tb.tilt_pad_x = pad_x;
            tb.tilt_pad_y = pad_y;
            tb.base_px = base_px;
            tb.gap_px = gap_px;
            tb.top_anchor_y = (10.0 * dpi_y).round();
            tb.skin_code = new_skin_code;
            tb.base_visible = visible;
            tb.glass_cache.invalidate_all();
            tb.tooltip_key = TooltipPlateKey::default();
            tb.tooltip_width_cache.clear();

            if layout_changed {
                let rest_span = CAPSULE_ITEMS.len() as f64 * base_px
                    + (CAPSULE_ITEMS.len() as f64 - 1.0) * gap_px;
                let main_dim = if tb.is_vertical() {
                    bar_h as f64
                } else {
                    bar_w as f64
                };
                let mut cur = (main_dim - rest_span) * 0.5;
                for (i, sl) in tb.slots.iter_mut().enumerate() {
                    if i > 0 {
                        cur += gap_px;
                    }
                    let center = cur + base_px * 0.5;
                    cur += base_px;
                    sl.rest_center = center;
                    sl.live_center = center;
                    if new_extract != old_extract {
                        sl.sprite = icons::extract_sys_target_sprite_sized(sl.id, new_extract);
                    }
                }
                tb.live_total_span = rest_span;
            }
            if rect_changed {
                tb.win_left = x;
                tb.win_top = y;
                tb.win_w = w;
                tb.win_h = h;
                unsafe {
                    SetWindowPos(
                        tb.hwnd,
                        null_mut(),
                        x,
                        y,
                        w,
                        h,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
            }
            if layer_changed {
                unsafe {
                    KillTimer(tb.hwnd, TIMER_TOP_SMART_LAYER_ID);
                    if cfg.layer_mode.eq_ignore_ascii_case("smart") {
                        SetTimer(tb.hwnd, TIMER_TOP_SMART_LAYER_ID, 650, None);
                    }
                }
                tb.apply_layer_zorder();
            }
            tb.sync_smart_layer();
            let show_now = visible && !tb.smart_hidden;
            if !show_now {
                tb.stop_animating();
                tb.set_smooth_active(false);
            }
            if allocated_tilt_deg < 0.05 {
                tb.update_tilt_matrix();
            }
            tb.render_and_present();
            if allocated_tilt_deg >= 0.05 {
                tb.update_tilt_matrix();
            }
            unsafe {
                ShowWindow(
                    tb.hwnd,
                    if show_now { SW_SHOWNOACTIVATE } else { SW_HIDE },
                );
            }
            true
        });
        if updated_in_place {
            LAST_TOPBAR_SYNC_SIG.with(|s| s.set(sync_sig));
            return;
        }

        Self::destroy();

        unsafe {
            let hinst = GetModuleHandleW(null());
            let cls = to_wide_z("DeskPilot.RustHost.TopSystemCapsule");
            let wc = WNDCLASSEXW {
                cbSize: core::mem::size_of::<WNDCLASSEXW>() as u32,
                style: 0,
                lpfnWndProc: Some(capsule_wnd_proc),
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
            desktop::apply_desktop_overlay_guards(hwnd);
            DragAcceptFiles(hwnd, 1);

            let dcomp_host = glass_arc.create_dcomp_host(hwnd);
            if dcomp_host.is_null() {
                DestroyWindow(hwnd);
                return;
            }

            let dpi_x = if metrics.dpi_scale_x > 0.1 { metrics.dpi_scale_x as f64 } else { 1.0 };
            let dpi_y = if metrics.dpi_scale_y > 0.1 { metrics.dpi_scale_y as f64 } else { 1.0 };
            let base_px = (cfg.icon_size.clamp(18, 56) as f64 * dpi_x).round();
            let gap_px = (cfg.icon_spacing.clamp(4, 32) as f64 * dpi_x).round();
            let extract_sz = (base_px * cfg.hover_scale.clamp(1.0, 1.80))
                .round()
                .clamp(48.0, 96.0) as i32;
            let rest_span = CAPSULE_ITEMS.len() as f64 * base_px + (CAPSULE_ITEMS.len() as f64 - 1.0) * gap_px;
            let main_dim = if is_vertical_orientation(&norm_cfg) {
                bar_h as f64
            } else {
                bar_w as f64
            };
            let mut cur = (main_dim - rest_span) * 0.5;
            let mut slots = Vec::with_capacity(CAPSULE_ITEMS.len());
            for (i, &(id, lbl)) in CAPSULE_ITEMS.iter().enumerate() {
                if i > 0 {
                    cur += gap_px;
                }
                let center = cur + base_px * 0.5;
                cur += base_px;
                slots.push(TopSlot {
                    id,
                    label: lbl,
                    sprite: icons::extract_sys_target_sprite_sized(id, extract_sz),
                    rest_center: center,
                    live_center: center,
                    current_scale: 1.0,
                    target_scale: 1.0,
                    current_lift: 0.0,
                    target_lift: 0.0,
                });
            }

            let top_anchor_y = (10.0 * dpi_y).round();
            // Hard parity fix: "smart" & "desktop" stay at desktop layer (above WorkerW/Progman),
            // never naked HWND_TOPMOST blocking maximized browser tabs!
            let z_after = if cfg.layer_mode.eq_ignore_ascii_case("topmost") {
                HWND_TOPMOST
            } else {
                desktop::resolve_above_desktop_anchor(hwnd)
            };
            // Position & Z-order while STILL HIDDEN; show only AFTER first DComp frame commits below.
            SetWindowPos(hwnd, z_after, x, y, w, h, SWP_NOACTIVATE);
            if cfg.layer_mode.eq_ignore_ascii_case("smart") {
                SetTimer(hwnd, TIMER_TOP_SMART_LAYER_ID, 650, None);
            }

            let mut inner = LiveTopBarInner {
                hwnd,
                glass: Arc::clone(glass_arc),
                dcomp_host,
                cfg: norm_cfg,
                metrics: *metrics,
                dpi_scale: dpi_x,
                win_left: x,
                win_top: y,
                win_w: w,
                win_h: h,
                bar_w,
                bar_h,
                tilt_deg,
                allocated_tilt_deg,
                tilt_pad_x: pad_x,
                tilt_pad_y: pad_y,
                active_tilt_matrix: None,
                base_px,
                gap_px,
                top_anchor_y,
                slots,
                live_total_span: rest_span,
                skin_code: encode_zone_skin_code(&cfg.skin),
                base_visible: visible,
                smart_hidden: false,
                mouse_tracking: false,
                hovered_index: None,
                animating: false,
                smooth_active: false,
                mouse_inside: false,
                smooth_mouse_x: 0.0,
                has_smooth_mouse: false,
                last_frame: Instant::now(),
                canvas: Vec::new(),
                glass_cache: TopBarGlassCache::default(),
                tooltip_glass: Vec::new(),
                tooltip_key: TooltipPlateKey::default(),
                tooltip_width_cache: Vec::new(),
                drag_armed: false,
                dragging: false,
                drag_start_cursor: (0, 0),
                drag_start_bar_origin: (base_x, base_y),
                drag_last_move: Instant::now(),
            };
            inner.render_and_present();
            inner.update_tilt_matrix();
            ShowWindow(hwnd, if visible { SW_SHOWNOACTIVATE } else { SW_HIDE });
            inner.sync_smart_layer();

            let prev = ACTIVE_TOP_BAR.with(|cell| {
                cell.try_borrow_mut().ok().and_then(|mut g| g.replace(inner))
            });
            drop(prev);
            LAST_TOPBAR_SYNC_SIG.with(|s| s.set(sync_sig));
        }
    }

    /// Repositions the active TopSystemBar cleanly when Dynamic Island expands/collapses.
    pub fn reposition_for_island() {
        let island_rect = crate::island::DynamicIslandManager::active_screen_rect();
        ACTIVE_TOP_BAR.with(|cell| {
            if let Ok(mut guard) = cell.try_borrow_mut() {
                if let Some(tb) = guard.as_mut() {
                    let (base_x, base_y, bar_w, bar_h) =
                        compute_capsule_rect_avoiding_island(&tb.cfg, &tb.metrics, island_rect);
                    let max_win_w = tb.metrics.screen_w.max(tb.metrics.work_w);
                    let max_win_h = tb.metrics.screen_h.max(tb.metrics.work_h);
                    let (pad_x, pad_y) =
                        compute_tilt_padding(bar_w, bar_h, tb.tilt_deg, max_win_w, max_win_h);
                    let (nx, ny, nw, nh) = (
                        base_x - pad_x,
                        base_y - pad_y,
                        bar_w + pad_x * 2,
                        bar_h + pad_y * 2,
                    );
                    if nx != tb.win_left
                        || ny != tb.win_top
                        || nw != tb.win_w
                        || nh != tb.win_h
                        || bar_w != tb.bar_w
                        || bar_h != tb.bar_h
                    {
                        tb.bar_w = bar_w;
                        tb.bar_h = bar_h;
                        tb.tilt_pad_x = pad_x;
                        tb.tilt_pad_y = pad_y;
                        tb.win_left = nx;
                        tb.win_top = ny;
                        tb.win_w = nw;
                        tb.win_h = nh;
                        tb.glass_cache.invalidate_all();
                        tb.tooltip_key = TooltipPlateKey::default();
                        if !tb.hwnd.is_null() {
                            unsafe {
                                SetWindowPos(
                                    tb.hwnd,
                                    null_mut(),
                                    nx,
                                    ny,
                                    nw,
                                    nh,
                                    SWP_NOZORDER | SWP_NOACTIVATE,
                                );
                            }
                            tb.apply_layer_zorder();
                            tb.render_and_present();
                            tb.update_tilt_matrix();
                        }
                    }
                }
            }
        });
    }

    /// Updates live Z-axis tilt (`-45°..=+45°`) on the active TopSystemBar window:
    /// same padding tier refreshes DirectComposition `Matrix4x4` at 60fps with ZERO surface redraw;
    /// crossing a tier (`0 / 25 / 45`) symmetrically resizes padding while keeping the bar center fixed.
    pub fn apply_live_tilt(angle_deg: f64) {
        let changed = ACTIVE_TOP_BAR.with(|cell| {
            if let Ok(mut guard) = cell.try_borrow_mut() {
                if let Some(tb) = guard.as_mut() {
                    let prev = tb.tilt_deg;
                    tb.apply_live_tilt(angle_deg);
                    return (tb.tilt_deg - prev).abs() > 1e-6;
                }
            }
            false
        });
        if changed {
            LAST_TOPBAR_SYNC_SIG.with(|s| s.set(0));
        }
    }

    #[allow(dead_code)]
    pub fn set_visible(visible: bool) {
        ACTIVE_TOP_BAR.with(|cell| {
            if let Ok(mut guard) = cell.try_borrow_mut() {
                if let Some(tb) = guard.as_mut() {
                    if !visible {
                        tb.stop_animating();
                        tb.set_smooth_active(false);
                    }
                    if !tb.hwnd.is_null() {
                        unsafe {
                            ShowWindow(
                                tb.hwnd,
                                if visible { SW_SHOWNOACTIVATE } else { SW_HIDE },
                            );
                        }
                    }
                }
            }
        });
    }

    /// Lightweight live-wallpaper glass refresh: repaints TopSystemBar optical plate in-place
    /// when `wp_sig` changed with ZERO `SetWindowPos`, ZERO Z-order changes, and ZERO window teardown.
    pub fn repaint_glass_only() {
        ACTIVE_TOP_BAR.with(|cell| {
            if let Ok(mut guard) = cell.try_borrow_mut() {
                if let Some(tb) = guard.as_mut() {
                    if tb.base_visible && !tb.smart_hidden && !tb.hwnd.is_null() {
                        let sig = tb.current_backdrop_sig();
                        if sig != tb.glass_cache.wp_sig {
                            tb.glass_cache.invalidate_all();
                            tb.tooltip_key = TooltipPlateKey::default();
                            tb.render_and_present();
                        }
                    }
                }
            }
        });
    }

    pub fn destroy() {
        LAST_TOPBAR_SYNC_SIG.with(|s| s.set(0));
        let old = ACTIVE_TOP_BAR.with(|cell| {
            cell.try_borrow_mut().ok().and_then(|mut g| g.take())
        });
        drop(old);
    }
}

/// Releases transient blur/patch scratch buffers while the TopSystemBar is idle.
/// Persistent optical caches (`plate_pbgra`, `canvas`, `strip_raw`, `strip_blur`) and icon sprites are untouched.
pub fn trim_idle_scratch() {
    ACTIVE_TOP_BAR.with(|cell| {
        if let Ok(mut guard) = cell.try_borrow_mut() {
            if let Some(tb) = guard.as_mut() {
                if !tb.animating {
                    tb.glass_cache.raw_patch.clear();
                    tb.glass_cache.raw_patch.shrink_to_fit();
                    tb.glass_cache.blur_patch.clear();
                    tb.glass_cache.blur_patch.shrink_to_fit();
                    tb.glass_cache.blur_scratch = BlurScratch::default();
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn topbar_avoids_dynamic_island_when_overlapping_top_center() {
        let cfg = TopSystemBarConfig::default();
        let metrics = DesktopGridMetrics {
            work_left: 0,
            work_top: 0,
            work_w: 1920,
            work_h: 1040,
            screen_w: 1920,
            screen_h: 1080,
            dpi_scale_x: 1.0,
            dpi_scale_y: 1.0,
            ..DesktopGridMetrics::default()
        };
        let (_, y_no_island, _, _) = compute_capsule_rect_avoiding_island(&cfg, &metrics, None);
        let island_collapsed = (796, 10, 328, 38);
        let (_, y_avoid, _, _) =
            compute_capsule_rect_avoiding_island(&cfg, &metrics, Some(island_collapsed));
        assert!(
            y_avoid >= island_collapsed.1 + island_collapsed.3 + 8,
            "expected TopBar y={} below collapsed island bottom={}, no-island y={}",
            y_avoid,
            island_collapsed.1 + island_collapsed.3,
            y_no_island
        );
    }

    #[test]
    fn topbar_supports_negative_left_monitor() {
        let cfg = TopSystemBarConfig::default();
        let neg = DesktopGridMetrics {
            work_left: -1920,
            work_top: 0,
            work_w: 1920,
            work_h: 1040,
            screen_w: 1920,
            screen_h: 1080,
            dpi_scale_x: 1.5,
            dpi_scale_y: 1.5,
            ..DesktopGridMetrics::default()
        };
        let (x, _, w, _) = compute_capsule_rect_avoiding_island(&cfg, &neg, None);
        assert!(x < 0 && x + w <= 0, "expected negative left monitor placement, got x={} w={}", x, w);
    }

    #[test]
    fn topbar_tilt_tiers_padding_and_hit_test_round_trip() {
        let cfg = TopSystemBarConfig::default();
        let metrics = DesktopGridMetrics {
            work_left: 0,
            work_top: 0,
            work_w: 1920,
            work_h: 1040,
            screen_w: 1920,
            screen_h: 1080,
            dpi_scale_x: 1.0,
            dpi_scale_y: 1.0,
            ..DesktopGridMetrics::default()
        };
        let (base_x, base_y, bar_w, bar_h) =
            compute_capsule_rect_avoiding_island(&cfg, &metrics, None);
        let anchor_cx = base_x as f64 + bar_w as f64 * 0.5;
        let anchor_cy = base_y as f64 + bar_h as f64 * 0.5;

        let base_px = cfg.icon_size as f64;
        let gap_px = cfg.icon_spacing as f64;
        let rest_span =
            CAPSULE_ITEMS.len() as f64 * base_px + (CAPSULE_ITEMS.len() as f64 - 1.0) * gap_px;
        let slot2_bx = ((bar_w as f64) - rest_span) * 0.5 + 2.0 * (base_px + gap_px) + base_px * 0.5;
        let slot2_by = 10.0 + base_px * 0.5;

        for &deg in &[-30.0f64, 0.0, 30.0] {
            let (pad_x, pad_y) =
                compute_tilt_padding(bar_w, bar_h, deg, metrics.screen_w, metrics.screen_h);
            let win_x = base_x - pad_x;
            let win_y = base_y - pad_y;
            let win_w = bar_w + pad_x * 2;
            let win_h = bar_h + pad_y * 2;
            // Bar center anchor on screen stays invariant across all tilt tiers
            assert!((win_x as f64 + win_w as f64 * 0.5 - anchor_cx).abs() < 1e-6);
            assert!((win_y as f64 + win_h as f64 * 0.5 - anchor_cy).abs() < 1e-6);

            let px = pad_x as f32 + bar_w as f32 * 0.5;
            let py = pad_y as f32 + bar_h as f32 * 0.5;
            let mat = build_z_tilt_matrix(px, py, deg);
            if deg.abs() < 0.05 {
                assert!(mat.is_none());
                assert_eq!((pad_x, pad_y), (0, 0));
            } else {
                let m = mat.as_ref().expect("tilt matrix expected");
                let (sx, sy) = deskpilot_glass::project_point_2d(
                    m,
                    pad_x as f32 + slot2_bx as f32,
                    pad_y as f32 + slot2_by as f32,
                );
                let (rx, ry) =
                    unproject_client_to_bar(Some(m), pad_x, pad_y, sx as f64, sy as f64);
                assert!(
                    (rx - slot2_bx).abs() < 1e-3 && (ry - slot2_by).abs() < 1e-3,
                    "topbar round-trip drift at {deg}deg: ({slot2_bx},{slot2_by}) -> ({rx},{ry})"
                );
            }
        }
    }

    #[test]
    fn topbar_top_margin_px_above_120_is_not_truncated() {
        let mut cfg = TopSystemBarConfig::default();
        cfg.top_margin_px = 420;
        let metrics = DesktopGridMetrics {
            work_left: 0,
            work_top: 0,
            work_w: 1920,
            work_h: 1040,
            screen_w: 1920,
            screen_h: 1080,
            dpi_scale_x: 1.0,
            dpi_scale_y: 1.0,
            ..DesktopGridMetrics::default()
        };
        let (_, y, _, h) = compute_capsule_rect_avoiding_island(&cfg, &metrics, None);
        assert_eq!(y, 420, "top_margin_px=420 should not be truncated to 120");
        assert!(y + h <= metrics.work_top + metrics.work_h);

        // Extreme top_margin_px clamps safely inside work area height
        cfg.top_margin_px = 3500;
        let (_, y_clamped, _, h_clamped) = compute_capsule_rect_avoiding_island(&cfg, &metrics, None);
        assert_eq!(y_clamped, metrics.work_top + metrics.work_h - h_clamped);
    }

    #[test]
    fn topbar_free_canvas_positioning_and_dpi_scaling() {
        let mut cfg = TopSystemBarConfig::default();
        cfg.free_x = Some(200.0);
        cfg.free_y = Some(300.0);
        let metrics = DesktopGridMetrics {
            work_left: 100,
            work_top: 20,
            work_w: 1920,
            work_h: 1040,
            screen_w: 2020,
            screen_h: 1080,
            dpi_scale_x: 1.5,
            dpi_scale_y: 1.5,
            ..DesktopGridMetrics::default()
        };
        let (x, y, w, h) = compute_capsule_rect_avoiding_island(&cfg, &metrics, None);
        assert_eq!(x, 100 + (200.0f32 * 1.5).round() as i32);
        assert_eq!(y, 20 + (300.0f32 * 1.5).round() as i32);
        assert!(x >= metrics.work_left && x + w <= metrics.work_left + metrics.work_w);
        assert!(y >= metrics.work_top && y + h <= metrics.work_top + metrics.work_h);

        // Out-of-bounds free coords clamp to safe work area
        cfg.free_x = Some(9999.0);
        cfg.free_y = Some(-500.0);
        let (cx, cy, cw, _) = compute_capsule_rect_avoiding_island(&cfg, &metrics, None);
        assert_eq!(cx, metrics.work_left + metrics.work_w - cw);
        assert_eq!(cy, metrics.work_top);
    }

    #[test]
    fn topbar_vertical_orientation_transposes_capsule_geometry() {
        let metrics = DesktopGridMetrics {
            work_left: 0,
            work_top: 0,
            work_w: 1920,
            work_h: 1040,
            screen_w: 1920,
            screen_h: 1080,
            dpi_scale_x: 1.0,
            dpi_scale_y: 1.0,
            ..DesktopGridMetrics::default()
        };
        let horiz_cfg = TopSystemBarConfig::default();
        let (_, _, hw, hh) = compute_capsule_rect_avoiding_island(&horiz_cfg, &metrics, None);
        assert!(hw > hh, "horizontal capsule should be wider than tall: {hw}x{hh}");

        let mut vert_cfg = TopSystemBarConfig::default();
        vert_cfg.orientation = "vertical".to_string();
        let (vx, vy, vw, vh) = compute_capsule_rect_avoiding_island(&vert_cfg, &metrics, None);
        assert!(vh > vw, "vertical capsule should be taller than wide: {vw}x{vh}");
        assert_eq!(vh, hw, "vertical main span should match horizontal main span");
        assert!(vx >= metrics.work_left && vx + vw <= metrics.work_left + metrics.work_w);
        assert!(vy >= metrics.work_top && vy + vh <= metrics.work_top + metrics.work_h);
    }
}
