//! Pure-Rust Optical Liquid Glass Application Launchpad summoned from Dock's 9-dot button:
//! - True `deskpilot-glass` Snell optical refraction + 4-stage Rolled Bevel + 3D Fresnel fallback
//! - Top bar: `[桌面 | 文件]` mode switch, centered self-drawn search box (caret blink / IME / `Ctrl+V`),
//!   and `+` button (`comdlg32.dll` `GetOpenFileNameW` -> persists to `Launchpad.PinnedPaths`)
//! - Zone category filter capsules synced with `config.json` `Zones`
//! - 7-column real Windows Shell icon grid grouped by Zone with mouse-wheel scroll & glass scrollbar

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use deskpilot_glass::{
    OverlayBitmapLayer, OverlayLine, OverlayPrimitive, OverlayRichText, OverlayRoundedRect,
    OverlayTextAlign, measure_text_size,
};
use windows_sys::Win32::Foundation::{FreeLibrary, GlobalFree, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::ValidateRect;
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetWindowRect, HWND_TOPMOST,
    KillTimer, PostMessageW, RegisterClassExW, SW_SHOW, SWP_NOACTIVATE, SetForegroundWindow,
    SetTimer, SetWindowPos, ShowWindow, WM_ACTIVATE, WM_APP, WM_CHAR, WM_ERASEBKGND, WM_KEYDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_RBUTTONUP, WM_TIMER, WNDCLASSEXW,
    WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::clipboard::read_system_clipboard_text;
use crate::config::{
    DesktopGridMetrics, HostConfig, ZoneConfig, hash_debug_sig, load_host_config,
    resolve_current_wallpaper_path, save_launchpad_pinned_path,
};
use crate::desktop::to_wide_z;
use crate::desktop_snapshot;
use crate::glass::{
    GlassSkin, LivePopupBackdrop, NativeGlassLib, PopupEntranceAnim, begin_smooth_interaction,
    capture_popup_backdrop, encode_zone_skin_code, end_smooth_interaction,
    render_popup_glass_plate_with_live,
};
use crate::icons::{self, SpritePbgra};
use crate::ime_edit::{
    TextEditAction, TextEditState, WM_IME_COMPOSITION, WM_IME_ENDCOMPOSITION, WM_IME_SETCONTEXT,
    WM_IME_STARTCOMPOSITION, enable_ime_for_window, is_ctrl_down, is_shift_down,
    strip_ime_composition_window_flag,
};
use crate::launcher;
use crate::topbar_capsule;

const WA_INACTIVE: usize = 0;
const WM_LP_SCAN_DONE: u32 = WM_APP + 0x421;
const WM_MOUSELEAVE: u32 = 0x02A3;
const TIMER_LP_CARET: usize = 0x7501;
const TIMER_LP_SCROLL: usize = 0x7502;
const TIMER_LP_ENTRANCE: usize = 0x7503;
const LP_ENTRANCE_TICK_MS: u32 = 8;
const LP_LIVE_REFRACT_PAD: i32 = 22;
const CF_UNICODETEXT: u32 = 13;
const GRID_COLS: usize = 7;
const MAX_CACHED_SPRITES: usize = 160;

fn monotonic_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

fn launchpad_entrance_anim() -> PopupEntranceAnim {
    PopupEntranceAnim::new(0.955, 6.0, 140)
}

fn launchpad_readability_veil_alpha(skin: GlassSkin, live_luma: Option<u8>) -> f32 {
    let base = match live_luma {
        Some(luma) if luma > 155 => {
            let t = ((luma as f32) - 155.0) / 100.0;
            0.30 + 0.24 * t.clamp(0.0, 1.0)
        }
        Some(luma) => {
            let t = (luma as f32) / 155.0;
            0.16 + 0.12 * t.clamp(0.0, 1.0)
        }
        None => 0.22,
    };
    match skin {
        GlassSkin::Obsidian => (base - 0.06).max(0.10),
        _ => base,
    }
}

fn apply_launchpad_readability_veil(pbgra: &mut [u8], veil_alpha: f32) {
    let va = veil_alpha.clamp(0.0, 0.72);
    if va <= 0.001 {
        return;
    }
    let keep = 1.0 - va;
    const VEIL_B: f32 = 24.0;
    const VEIL_G: f32 = 14.0;
    const VEIL_R: f32 = 10.0;
    for px in pbgra.chunks_exact_mut(4) {
        let a = px[3];
        if a == 0 {
            continue;
        }
        let af = a as f32;
        let add_s = va * (af * (1.0 / 255.0));
        px[0] = (px[0] as f32 * keep + VEIL_B * add_s).round().clamp(0.0, af) as u8;
        px[1] = (px[1] as f32 * keep + VEIL_G * add_s).round().clamp(0.0, af) as u8;
        px[2] = (px[2] as f32 * keep + VEIL_R * add_s).round().clamp(0.0, af) as u8;
    }
}

/// `OFN_NODEREFERENCELINKS` (0x0010_0000): preserves `.lnk` shortcut paths, arguments, and icons.
pub const OFN_NODEREFERENCELINKS: u32 = 0x0010_0000;
/// `OFN_NODEREFERENCELINKS | OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR`
pub const LAUNCHPAD_OPEN_FILE_FLAGS: u32 = OFN_NODEREFERENCELINKS | 0x1000 | 0x0800 | 0x0008;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchpadTab {
    Desktop,
    Files,
}

#[derive(Clone)]
pub struct LaunchpadEntry {
    pub name: String,
    pub full_path: String,
    pub is_dir: bool,
    pub is_pinned: bool,
    pub sys_id: Option<String>,
    pub zone_id: String,
    pub live_pos: Option<(i32, i32)>,
    pub sprite: Option<SpritePbgra>,
}

struct CachedScan {
    cfg_sig: u64,
    /// Metadata-only entries (`sprite == None`); pixel payloads live once in `sprites` below.
    desktop: Vec<LaunchpadEntry>,
    /// Metadata-only entries (`sprite == None`); pixel payloads live once in `sprites` below.
    files: Vec<LaunchpadEntry>,
    sprites: HashMap<String, SpritePbgra>,
}

static SCAN_CACHE: Mutex<Option<CachedScan>> = Mutex::new(None);

fn strip_entry_sprites(entries: &[LaunchpadEntry]) -> Vec<LaunchpadEntry> {
    entries
        .iter()
        .map(|e| LaunchpadEntry {
            name: e.name.clone(),
            full_path: e.full_path.clone(),
            is_dir: e.is_dir,
            is_pinned: e.is_pinned,
            sys_id: e.sys_id.clone(),
            zone_id: e.zone_id.clone(),
            live_pos: e.live_pos,
            sprite: None,
        })
        .collect()
}

fn hydrate_entry_sprites(entries: &mut [LaunchpadEntry], sprites: &HashMap<String, SpritePbgra>) {
    for e in entries {
        if e.sprite.is_none() {
            if let Some(sp) = sprites.get(&e.full_path.to_ascii_lowercase()) {
                e.sprite = Some(sp.clone());
            }
        }
    }
}

fn compute_scan_cfg_sig(cfg: &HostConfig) -> u64 {
    let mut ov_pairs: Vec<(&String, &String)> = cfg.manual_zone_overrides.iter().collect();
    ov_pairs.sort_by(|a, b| a.0.cmp(b.0));
    hash_debug_sig(&(&cfg.zones, &cfg.launchpad.pinned_paths, &ov_pairs))
}

fn write_system_clipboard_text(text: &str) {
    if text.is_empty() {
        return;
    }
    let wide = to_wide_z(text);
    let bytes = wide.len() * 2;
    unsafe {
        if OpenClipboard(null_mut()) == 0 {
            return;
        }
        EmptyClipboard();
        let hmem = GlobalAlloc(GMEM_MOVEABLE, bytes);
        if hmem.is_null() {
            CloseClipboard();
            return;
        }
        let ptr = GlobalLock(hmem) as *mut u16;
        if ptr.is_null() {
            GlobalFree(hmem);
            CloseClipboard();
            return;
        }
        core::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
        GlobalUnlock(hmem);
        if SetClipboardData(CF_UNICODETEXT, hmem).is_null() {
            GlobalFree(hmem);
        }
        CloseClipboard();
    }
}

pub fn sort_launchpad_entries(entries: &mut [LaunchpadEntry]) {
    entries.sort_by(|a, b| {
        b.is_pinned
            .cmp(&a.is_pinned)
            .then_with(|| match (a.live_pos, b.live_pos) {
                (Some(pa), Some(pb)) => pa.cmp(&pb),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => std::cmp::Ordering::Equal,
            })
            .then_with(|| b.is_dir.cmp(&a.is_dir))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.full_path.to_lowercase().cmp(&b.full_path.to_lowercase()))
    });
}

pub fn compute_launchpad_rect(metrics: &DesktopGridMetrics) -> (i32, i32, i32, i32) {
    let dx = if metrics.dpi_scale_x > 0.1 { metrics.dpi_scale_x } else { 1.0 };
    let dy = if metrics.dpi_scale_y > 0.1 { metrics.dpi_scale_y } else { 1.0 };
    let work_w_dip = metrics.work_w as f32 / dx;
    let work_h_dip = metrics.work_h as f32 / dy;
    let card_w_dip = (work_w_dip * 0.64).clamp(780.0, 1100.0);
    let card_h_dip = (work_h_dip * 0.70).clamp(520.0, 700.0);
    let w = (card_w_dip * dx).round() as i32;
    let h = (card_h_dip * dy).round() as i32;
    let x = metrics.work_left + ((metrics.work_w - w) / 2);
    let y = metrics.work_top + (((metrics.work_h - h) as f32) * 0.44).round() as i32;
    (
        x.clamp(metrics.work_left + 8, (metrics.work_left + metrics.work_w - w - 8).max(metrics.work_left + 8)),
        y.clamp(metrics.work_top + 8, (metrics.work_top + metrics.work_h - h - 8).max(metrics.work_top + 8)),
        w,
        h,
    )
}

#[allow(dead_code)]
pub fn classify_entry_zone_id(
    full_path: &str,
    name: &str,
    is_dir: bool,
    zones: &[ZoneConfig],
) -> String {
    let empty = HashMap::new();
    classify_entry_zone_id_with_overrides(full_path, name, is_dir, zones, &empty)
}

/// Classifies an entry into a configured zone via the unified `desktop_snapshot` classifier,
/// respecting `ManualZoneOverrides`, PE/URL/folder metadata, `ZoneConfig.keywords`, and `ZoneConfig.extensions`.
pub fn classify_entry_zone_id_with_overrides(
    full_path: &str,
    name: &str,
    is_dir: bool,
    zones: &[ZoneConfig],
    manual_overrides: &HashMap<String, String>,
) -> String {
    let file_name = Path::new(full_path)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| name.to_string());
    desktop_snapshot::classify_desktop_entry(
        full_path,
        &file_name,
        name,
        is_dir,
        zones,
        manual_overrides,
        None,
    )
}

fn seed_fast_entries(cfg: &HostConfig) -> (Vec<LaunchpadEntry>, Vec<LaunchpadEntry>) {
    let mut desktop = Vec::new();
    let mut files = Vec::new();
    let mut seen = HashSet::new();

    for p in &cfg.launchpad.pinned_paths {
        let clean = p.trim();
        if clean.is_empty() || !seen.insert(clean.to_ascii_lowercase()) {
            continue;
        }
        let path_obj = Path::new(clean);
        let is_dir = path_obj.is_dir();
        if is_dir || path_obj.is_file() {
            let lbl = if is_dir {
                path_obj
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| clean.to_string())
            } else {
                path_obj
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| clean.to_string())
            };
            let zone_id = classify_entry_zone_id_with_overrides(
                clean,
                &lbl,
                is_dir,
                &cfg.zones,
                &cfg.manual_zone_overrides,
            );
            desktop.push(LaunchpadEntry {
                name: lbl,
                full_path: clean.to_string(),
                is_dir,
                is_pinned: true,
                sys_id: None,
                zone_id,
                live_pos: None,
                sprite: None,
            });
        }
    }

    for &(sys_id, lbl) in &[
        ("thispc", "此电脑"),
        ("user", "用户"),
        ("recycle", "回收站"),
        ("control", "控制面板"),
        ("network", "网络"),
    ] {
        let shell_key = format!("shell:{}", sys_id);
        if seen.insert(shell_key.clone()) {
            let zone_id = classify_entry_zone_id_with_overrides(
                &shell_key,
                lbl,
                false,
                &cfg.zones,
                &cfg.manual_zone_overrides,
            );
            desktop.push(LaunchpadEntry {
                name: lbl.to_string(),
                full_path: shell_key,
                is_dir: false,
                is_pinned: false,
                sys_id: Some(sys_id.to_string()),
                zone_id,
                live_pos: None,
                sprite: Some(icons::extract_sys_target_sprite(sys_id)),
            });
        }
    }

    let cfg_sig = compute_scan_cfg_sig(cfg);
    // Hydrate cached entries/sprites if config (zones / overrides / pinned) still matches
    if let Ok(guard) = SCAN_CACHE.lock() {
        if let Some(cached) = guard.as_ref() {
            if cached.cfg_sig == cfg_sig {
                if !cached.desktop.is_empty() {
                    desktop = cached.desktop.clone();
                }
                if !cached.files.is_empty() {
                    files = cached.files.clone();
                }
            }
            hydrate_entry_sprites(&mut desktop, &cached.sprites);
            hydrate_entry_sprites(&mut files, &cached.sprites);
        }
    }

    sort_launchpad_entries(&mut desktop);
    sort_launchpad_entries(&mut files);
    (desktop, files)
}

fn scan_desktop_and_extract_sprites(cfg: &HostConfig) -> (Vec<LaunchpadEntry>, Vec<LaunchpadEntry>) {
    let mut desktop = Vec::new();
    let mut files = Vec::new();
    let mut seen_d = HashSet::new();
    let mut seen_f = HashSet::new();

    let prev_sprites: HashMap<String, SpritePbgra> = SCAN_CACHE
        .lock()
        .ok()
        .and_then(|g| g.as_ref().map(|c| c.sprites.clone()))
        .unwrap_or_default();

    let (_, _, live_map) = desktop_snapshot::probe_live_icon_zone_map(&cfg.zones);
    let disk_items = desktop_snapshot::scan_visible_desktop_items();

    for p in &cfg.launchpad.pinned_paths {
        let clean = p.trim();
        let dedup_k = clean.replace('/', "\\").to_lowercase();
        if clean.is_empty() || !seen_d.insert(dedup_k) {
            continue;
        }
        let path_obj = Path::new(clean);
        let is_dir = path_obj.is_dir();
        if is_dir || path_obj.is_file() {
            let fname = path_obj
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| clean.to_string());
            let lbl = desktop_snapshot::desktop_display_label(path_obj, &fname, is_dir);
            let zone_id = desktop_snapshot::classify_desktop_entry(
                clean,
                &fname,
                &lbl,
                is_dir,
                &cfg.zones,
                &cfg.manual_zone_overrides,
                Some(&live_map),
            );
            let live_pos = desktop_snapshot::lookup_live_placement(clean, &fname, &lbl, &live_map)
                .map(|pl| (pl.row, pl.col));
            desktop.push(LaunchpadEntry {
                name: lbl,
                full_path: clean.to_string(),
                is_dir,
                is_pinned: true,
                sys_id: None,
                zone_id,
                live_pos,
                sprite: prev_sprites.get(&clean.to_ascii_lowercase()).cloned(),
            });
        }
    }

    // 方案 A: 「桌面」 tab includes ALL visible desktop items (apps, shortcuts, scripts, folders, files)
    // mirroring real SysListView32 zones 1:1; 「文件」 tab includes folders + non-app files cleanly.
    for item in &disk_items {
        let dedup_k = item.full_path.trim().replace('/', "\\").to_lowercase();

        if seen_d.insert(dedup_k.clone()) {
            let zone_id = desktop_snapshot::classify_desktop_entry(
                &item.full_path,
                &item.file_name,
                &item.display_label,
                item.is_dir,
                &cfg.zones,
                &cfg.manual_zone_overrides,
                Some(&live_map),
            );
            let dup_builtin_sys = zone_id.eq_ignore_ascii_case("system")
                && desktop_snapshot::is_builtin_system_label(&item.display_label);
            if !dup_builtin_sys {
                let live_pos = desktop_snapshot::lookup_live_placement(
                    &item.full_path,
                    &item.file_name,
                    &item.display_label,
                    &live_map,
                )
                .map(|pl| (pl.row, pl.col));
                desktop.push(LaunchpadEntry {
                    name: item.display_label.clone(),
                    full_path: item.full_path.clone(),
                    is_dir: item.is_dir,
                    is_pinned: false,
                    sys_id: None,
                    zone_id,
                    live_pos,
                    sprite: prev_sprites.get(&item.full_path.to_ascii_lowercase()).cloned(),
                });
            }
        }

        if desktop_snapshot::is_files_tab_item(item.is_dir, &item.ext) && seen_f.insert(dedup_k) {
            files.push(LaunchpadEntry {
                name: item.file_name.clone(),
                full_path: item.full_path.clone(),
                is_dir: item.is_dir,
                is_pinned: false,
                sys_id: None,
                zone_id: "files".to_string(),
                live_pos: None,
                sprite: prev_sprites.get(&item.full_path.to_ascii_lowercase()).cloned(),
            });
        }
    }

    for &(sys_id, lbl) in &[
        ("thispc", "此电脑"),
        ("user", "用户"),
        ("recycle", "回收站"),
        ("control", "控制面板"),
        ("network", "网络"),
    ] {
        let shell_key = format!("shell:{}", sys_id);
        if seen_d.insert(shell_key.clone()) {
            let zone_id = desktop_snapshot::classify_desktop_entry(
                &shell_key,
                lbl,
                lbl,
                false,
                &cfg.zones,
                &cfg.manual_zone_overrides,
                Some(&live_map),
            );
            let live_pos = desktop_snapshot::lookup_live_placement(&shell_key, lbl, lbl, &live_map)
                .map(|pl| (pl.row, pl.col));
            desktop.push(LaunchpadEntry {
                name: lbl.to_string(),
                full_path: shell_key,
                is_dir: false,
                is_pinned: false,
                sys_id: Some(sys_id.to_string()),
                zone_id,
                live_pos,
                sprite: Some(icons::extract_sys_target_sprite(sys_id)),
            });
        }
    }

    sort_launchpad_entries(&mut desktop);
    sort_launchpad_entries(&mut files);

    // Rebuild sprite cache strictly from live current-scan entries (pruning deleted/renamed items)
    // and enforce a hard cap of MAX_CACHED_SPRITES, storing only ONE deduplicated sprite copy in SCAN_CACHE.
    let mut new_sprites: HashMap<String, SpritePbgra> = HashMap::with_capacity(
        desktop.len().saturating_add(files.len()).min(MAX_CACHED_SPRITES),
    );
    for e in desktop.iter_mut().chain(files.iter_mut()) {
        let key = e.full_path.to_ascii_lowercase();
        if e.sprite.is_none() {
            if let Some(existing) = new_sprites.get(&key) {
                e.sprite = Some(existing.clone());
            } else {
                let sp = if let Some(sid) = e.sys_id.as_deref() {
                    Some(icons::extract_sys_target_sprite(sid))
                } else {
                    icons::extract_file_icon_sprite(&e.full_path)
                };
                if let Some(s) = sp {
                    e.sprite = Some(s);
                }
            }
        }
        if let Some(s) = e.sprite.as_ref() {
            if !new_sprites.contains_key(&key) && new_sprites.len() < MAX_CACHED_SPRITES {
                new_sprites.insert(key, s.clone());
            }
        }
    }

    let cfg_sig = compute_scan_cfg_sig(cfg);
    if let Ok(mut guard) = SCAN_CACHE.lock() {
        *guard = Some(CachedScan {
            cfg_sig,
            desktop: strip_entry_sprites(&desktop),
            files: strip_entry_sprites(&files),
            sprites: new_sprites,
        });
    }

    (desktop, files)
}

#[repr(C)]
struct OpenFileNameW {
    l_struct_size: u32,
    hwnd_owner: HWND,
    h_instance: *mut c_void,
    lpstr_filter: *const u16,
    lpstr_custom_filter: *mut u16,
    n_max_custom_filter: u32,
    n_filter_index: u32,
    lpstr_file: *mut u16,
    n_max_file: u32,
    lpstr_file_title: *mut u16,
    n_max_file_title: u32,
    lpstr_initial_dir: *const u16,
    lpstr_title: *const u16,
    flags: u32,
    n_file_offset: u16,
    n_file_extension: u16,
    lpstr_def_ext: *const u16,
    l_cust_data: isize,
    lpfn_hook: *const c_void,
    lp_template_name: *const u16,
    pv_reserved: *mut c_void,
    dw_reserved: u32,
    flags_ex: u32,
}

fn pick_app_file_dialog(owner: HWND) -> Option<String> {
    type FnGetOpenFileNameW = unsafe extern "system" fn(*mut OpenFileNameW) -> i32;
    unsafe {
        let w = to_wide_z("comdlg32.dll");
        let hmod = LoadLibraryW(w.as_ptr());
        if hmod.is_null() {
            return None;
        }
        let Some(fp) = GetProcAddress(hmod, b"GetOpenFileNameW\0".as_ptr()) else {
            FreeLibrary(hmod);
            return None;
        };
        let f_open: FnGetOpenFileNameW = core::mem::transmute(fp);

        let filter: Vec<u16> = "应用程序与快捷方式 (*.exe;*.lnk;*.bat;*.cmd;*.url)\0*.exe;*.lnk;*.bat;*.cmd;*.url\0所有文件 (*.*)\0*.*\0\0"
            .encode_utf16()
            .collect();
        let title = to_wide_z("添加应用或快捷方式到启动台");
        let mut file_buf = vec![0u16; 1024];

        let mut ofn: OpenFileNameW = core::mem::zeroed();
        ofn.l_struct_size = core::mem::size_of::<OpenFileNameW>() as u32;
        ofn.hwnd_owner = owner;
        ofn.lpstr_filter = filter.as_ptr();
        ofn.n_filter_index = 1;
        ofn.lpstr_file = file_buf.as_mut_ptr();
        ofn.n_max_file = file_buf.len() as u32;
        ofn.lpstr_title = title.as_ptr();
        // OFN_NODEREFERENCELINKS (0x0010_0000) preserves .lnk shortcut paths/args/icons!
        ofn.flags = LAUNCHPAD_OPEN_FILE_FLAGS;

        let ok = f_open(&mut ofn) != 0;
        FreeLibrary(hmod);
        if !ok {
            return None;
        }
        let end = file_buf.iter().position(|&c| c == 0).unwrap_or(file_buf.len());
        let path = String::from_utf16_lossy(&file_buf[..end]).trim().to_string();
        if path.is_empty() { None } else { Some(path) }
    }
}

fn launch_entry(entry: &LaunchpadEntry) {
    if let Some(sid) = entry.sys_id.as_deref() {
        let wr = topbar_capsule::find_winrust_explorer_exe()
            .map(|p| p.to_string_lossy().into_owned());
        let (kind, payload) = topbar_capsule::resolve_capsule_command(sid, wr.as_deref());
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
            _ => {}
        }
        return;
    }
    let _ = launcher::launch_detached(&entry.full_path, None, None);
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum LpHitAction {
    TabDesktop,
    TabFiles,
    AddPinned,
    ZoneFilter(String),
    LaunchIndex(usize),
}

#[derive(Debug, Clone)]
struct LpHitRect {
    action: LpHitAction,
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
}

impl LpHitRect {
    fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.left && x <= self.right && y >= self.top && y <= self.bottom
    }
}

/// Returns `true` when popup overlays (Launchpad, Control Center, Clipboard, Quick Search) should
/// render with Option A true-transparent DComp passthrough (all skins except `GlassSkin::Frosted`).
#[inline]
pub(crate) fn launchpad_uses_passthrough(skin_code: i32) -> bool {
    crate::glass::use_passthrough_glass(false, skin_code)
}

/// Computes the glass backdrop cache key for popup overlays.
///
/// For passthrough skins, the interior is analytic transparent glass (live animated wallpaper
/// shines straight through Windows DWM at 60fps), so live-wallpaper `wp_sig` ticks are masked out
/// (`0`) to guarantee 100% glass-plate cache hits across hovers, scroll ticks, typing & caret blink.
#[inline]
pub(crate) fn launchpad_backdrop_cache_key(
    sx: i32,
    sy: i32,
    w: i32,
    h: i32,
    skin_code: i32,
    wp_sig: u64,
) -> (i32, i32, i32, i32, i32, u64) {
    let eff_wp_sig = if launchpad_uses_passthrough(skin_code) {
        0
    } else {
        wp_sig
    };
    (sx, sy, w, h, skin_code, eff_wp_sig)
}

/// Composites a subtle dark smoked readability veil UNDER a premultiplied-BGRA passthrough glass
/// plate (Porter-Duff DST_OVER, faded smoothly on AA edges where `a < 24`) so white text/labels
/// stay crisp over bright wallpapers while keeping the interior translucent for 60fps live DWM
/// passthrough and preserving the premultiplied `rgb <= a` invariant.
#[allow(dead_code)]
pub(crate) fn apply_passthrough_readability_veil(pbgra: &mut [u8], veil_alpha: f32) {
    let va_base = veil_alpha.clamp(0.0, 0.75);
    if va_base <= 0.001 {
        return;
    }
    const VEIL_B: f32 = 26.0;
    const VEIL_G: f32 = 14.0;
    const VEIL_R: f32 = 9.0;
    for px in pbgra.chunks_exact_mut(4) {
        let a = px[3];
        if a == 0 || a == 255 {
            continue;
        }
        let af = a as f32;
        let edge_cov = if a >= 24 { 1.0 } else { af * (1.0 / 24.0) };
        let eff_va = va_base * edge_cov;
        let inv_ga = 1.0 - af * (1.0 / 255.0);
        let add_a = eff_va * inv_ga;
        let out_a = (af + add_a * 255.0).round().clamp(0.0, 255.0);
        let out_a_u8 = out_a as u8;
        px[0] = (px[0] as f32 + VEIL_B * add_a).round().clamp(0.0, out_a) as u8;
        px[1] = (px[1] as f32 + VEIL_G * add_a).round().clamp(0.0, out_a) as u8;
        px[2] = (px[2] as f32 + VEIL_R * add_a).round().clamp(0.0, out_a) as u8;
        px[3] = out_a_u8;
    }
}

/// Bilinear-scales and alpha-blends a premultiplied BGRA sprite onto a destination premultiplied
/// BGRA plate, clipped strictly to `[clip_top, clip_bot]`. Preserves `rgb <= a` invariants.
pub fn composite_sprite_onto_pbgra(
    dst: &mut [u8],
    dst_w: i32,
    dst_h: i32,
    src: &[u8],
    src_w: i32,
    src_h: i32,
    dst_left: f32,
    dst_top: f32,
    dst_size: f32,
    clip_top: f32,
    clip_bot: f32,
) {
    if dst_w <= 0 || dst_h <= 0 || src_w <= 0 || src_h <= 0 || dst_size <= 0.5 {
        return;
    }
    if dst.len() < (dst_w as usize) * (dst_h as usize) * 4
        || src.len() < (src_w as usize) * (src_h as usize) * 4
    {
        return;
    }
    let x0 = dst_left.floor().max(0.0) as i32;
    let x1 = (dst_left + dst_size).ceil().min(dst_w as f32) as i32;
    let y0 = dst_top.max(clip_top).floor().max(0.0) as i32;
    let y1 = (dst_top + dst_size).min(clip_bot).ceil().min(dst_h as f32) as i32;
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let sw_u = src_w as usize;
    let dw_u = dst_w as usize;

    // Fast integer 1:1 path when sprite already matches target icon pixel size (eliminates bilinear math on scroll)
    if src_w == src_h && (dst_size - src_w as f32).abs() < 0.25 {
        let ox = dst_left.round() as i32;
        let oy = dst_top.round() as i32;
        let ix0 = x0.max(ox);
        let ix1 = x1.min(ox + src_w);
        let iy0 = y0.max(oy);
        let iy1 = y1.min(oy + src_h);
        for dy in iy0..iy1 {
            let sy = (dy - oy) as usize;
            let srow = sy * sw_u;
            let drow = (dy as usize) * dw_u;
            for dx in ix0..ix1 {
                let sx = (dx - ox) as usize;
                let si = (srow + sx) * 4;
                let sa = src[si + 3] as u32;
                if sa == 0 {
                    continue;
                }
                let di = (drow + dx as usize) * 4;
                if sa == 255 {
                    dst[di..di + 4].copy_from_slice(&src[si..si + 4]);
                } else {
                    let inv = 255 - sa;
                    let oa = (sa + (dst[di + 3] as u32 * inv + 127) / 255).min(255);
                    let ob = (src[si] as u32 + (dst[di] as u32 * inv + 127) / 255).min(oa);
                    let og = (src[si + 1] as u32 + (dst[di + 1] as u32 * inv + 127) / 255).min(oa);
                    let or = (src[si + 2] as u32 + (dst[di + 2] as u32 * inv + 127) / 255).min(oa);
                    dst[di] = ob as u8;
                    dst[di + 1] = og as u8;
                    dst[di + 2] = or as u8;
                    dst[di + 3] = oa as u8;
                }
            }
        }
        return;
    }

    let inv_s = 1.0 / dst_size;
    let sw_f = src_w as f32;
    let sh_f = src_h as f32;
    let max_sx = (src_w - 1) as usize;
    let max_sy = (src_h - 1) as usize;

    for dy in y0..y1 {
        let v = ((dy as f32 + 0.5 - dst_top) * inv_s * sh_f - 0.5).clamp(0.0, max_sy as f32);
        let sy0 = v.floor() as usize;
        let sy1 = (sy0 + 1).min(max_sy);
        let ty = v - sy0 as f32;
        let wy0 = 1.0 - ty;
        let dst_row = (dy as usize) * dw_u;

        for dx in x0..x1 {
            let u = ((dx as f32 + 0.5 - dst_left) * inv_s * sw_f - 0.5).clamp(0.0, max_sx as f32);
            let sx0 = u.floor() as usize;
            let sx1 = (sx0 + 1).min(max_sx);
            let tx = u - sx0 as f32;
            let wx0 = 1.0 - tx;

            let i00 = (sy0 * sw_u + sx0) * 4;
            let i10 = (sy0 * sw_u + sx1) * 4;
            let i01 = (sy1 * sw_u + sx0) * 4;
            let i11 = (sy1 * sw_u + sx1) * 4;

            let w00 = wx0 * wy0;
            let w10 = tx * wy0;
            let w01 = wx0 * ty;
            let w11 = tx * ty;

            let sa = src[i00 + 3] as f32 * w00
                + src[i10 + 3] as f32 * w10
                + src[i01 + 3] as f32 * w01
                + src[i11 + 3] as f32 * w11;
            if sa <= 0.5 {
                continue;
            }
            let sb = src[i00] as f32 * w00
                + src[i10] as f32 * w10
                + src[i01] as f32 * w01
                + src[i11] as f32 * w11;
            let sg = src[i00 + 1] as f32 * w00
                + src[i10 + 1] as f32 * w10
                + src[i01 + 1] as f32 * w01
                + src[i11 + 1] as f32 * w11;
            let sr = src[i00 + 2] as f32 * w00
                + src[i10 + 2] as f32 * w10
                + src[i01 + 2] as f32 * w01
                + src[i11 + 2] as f32 * w11;

            let inv_a = 1.0 - (sa / 255.0).clamp(0.0, 1.0);
            let doff = (dst_row + dx as usize) * 4;
            let oa = (sa + dst[doff + 3] as f32 * inv_a).clamp(0.0, 255.0);
            let ob = (sb + dst[doff] as f32 * inv_a).clamp(0.0, oa);
            let og = (sg + dst[doff + 1] as f32 * inv_a).clamp(0.0, oa);
            let or = (sr + dst[doff + 2] as f32 * inv_a).clamp(0.0, oa);
            dst[doff] = ob.round() as u8;
            dst[doff + 1] = og.round() as u8;
            dst[doff + 2] = or.round() as u8;
            dst[doff + 3] = oa.round() as u8;
        }
    }
}

struct LaunchpadInner {
    hwnd: HWND,
    dcomp_host: *mut c_void,
    glass: Arc<NativeGlassLib>,
    cfg: HostConfig,
    metrics: DesktopGridMetrics,
    skin_name: String,
    shown_at: Instant,
    modal_dialog_open: bool,

    active_tab: LaunchpadTab,
    active_zone: String,
    edit: TextEditState,
    last_caret_pos: (i32, i32, i32), // (caret_x, caret_y, line_h) for IMM32 candidate anchoring
    caret_on: bool,
    scroll_px: f32,
    max_scroll_px: f32,

    desktop_entries: Vec<LaunchpadEntry>,
    file_entries: Vec<LaunchpadEntry>,
    entries_rev: u64,
    hovered_idx: Option<usize>,
    tracking_mouse_leave: bool,
    hit_rects: Vec<LpHitRect>,
    backdrop_buf: Vec<u8>,
    backdrop_key: (i32, i32, i32, i32, i32, u64),
    live_backdrop: Option<LivePopupBackdrop>,
    composited_plate_buf: Vec<u8>,
    composited_plate_key: u64,
    last_scroll_present: Option<Instant>,
    scroll_dirty: bool,
    entrance_anim: PopupEntranceAnim,
    entrance_timer_active: bool,
    smooth_boost_active: bool,
    surface_w: i32,
    surface_h: i32,
}

impl LaunchpadInner {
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

    fn entrance_pivot(&self) -> (f32, f32) {
        (
            self.surface_w.max(1) as f32 * 0.5,
            self.surface_h.max(1) as f32 * 0.5,
        )
    }

    fn start_entrance_anim(&mut self, surf_w: i32, surf_h: i32) {
        self.surface_w = surf_w.max(1);
        self.surface_h = surf_h.max(1);
        if self.hwnd.is_null() || self.dcomp_host.is_null() {
            return;
        }
        let (px, py) = self.entrance_pivot();
        self.entrance_anim = launchpad_entrance_anim();
        self.entrance_anim.begin(monotonic_ms());
        self.entrance_anim.apply_start_raw(self.dcomp_host, px, py);
        self.set_smooth_boost(true);
        unsafe {
            SetTimer(self.hwnd, TIMER_LP_ENTRANCE, LP_ENTRANCE_TICK_MS, None);
        }
        self.entrance_timer_active = true;
    }

    fn step_entrance_anim(&mut self) {
        if !self.entrance_anim.is_active() {
            self.stop_entrance_anim();
            return;
        }
        let (px, py) = self.entrance_pivot();
        if !self
            .entrance_anim
            .step_host_raw(self.dcomp_host, monotonic_ms(), px, py)
        {
            self.stop_entrance_anim();
        }
    }

    fn stop_entrance_anim(&mut self) {
        if self.entrance_timer_active {
            self.entrance_timer_active = false;
            if !self.hwnd.is_null() {
                unsafe {
                    KillTimer(self.hwnd, TIMER_LP_ENTRANCE);
                }
            }
        }
        self.entrance_anim.cancel_raw(self.dcomp_host);
        self.set_smooth_boost(false);
    }

    fn clear_live_backdrop(&mut self) {
        self.live_backdrop = None;
        self.backdrop_buf.clear();
        self.backdrop_buf.shrink_to_fit();
        self.composited_plate_buf.clear();
        self.composited_plate_buf.shrink_to_fit();
        self.backdrop_key = (0, 0, 0, 0, -1, 0);
        self.composited_plate_key = 0;
    }

    fn current_entries(&self) -> &[LaunchpadEntry] {
        match self.active_tab {
            LaunchpadTab::Desktop => &self.desktop_entries,
            LaunchpadTab::Files => &self.file_entries,
        }
    }

    fn build_zone_tabs(&self) -> Vec<(String, String)> {
        if self.active_tab == LaunchpadTab::Files {
            return Vec::new();
        }
        let mut out = vec![("all".to_string(), "全部".to_string())];
        let entries = self.current_entries();
        for z in &self.cfg.zones {
            if entries.iter().any(|e| e.zone_id.eq_ignore_ascii_case(&z.id))
                || self.active_zone.eq_ignore_ascii_case(&z.id)
            {
                out.push((z.id.clone(), z.name.clone()));
            }
        }
        if entries.iter().any(|e| e.zone_id.eq_ignore_ascii_case("other")) {
            out.push(("other".to_string(), "其它".to_string()));
        }
        out
    }

    fn filtered_groups(&self) -> Vec<(String, Vec<(usize, &LaunchpadEntry)>)> {
        let entries = self.current_entries();
        let q = self.edit.text.trim().to_lowercase();

        if self.active_tab == LaunchpadTab::Files {
            let mut items: Vec<(usize, &LaunchpadEntry)> = entries
                .iter()
                .enumerate()
                .filter(|(_, e)| {
                    q.is_empty()
                        || e.name.to_lowercase().contains(&q)
                        || e.full_path.to_lowercase().contains(&q)
                })
                .collect();
            items.sort_by(|(_, a), (_, b)| {
                b.is_dir
                    .cmp(&a.is_dir)
                    .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                    .then_with(|| a.name.cmp(&b.name))
                    .then_with(|| a.full_path.to_lowercase().cmp(&b.full_path.to_lowercase()))
            });
            if items.is_empty() {
                return Vec::new();
            }
            return vec![(format!("桌面文件夹与文件 ({})", items.len()), items)];
        }

        let mut grouped: Vec<(String, Vec<(usize, &LaunchpadEntry)>)> = Vec::new();

        let mut order: Vec<(String, String)> = Vec::new();
        for z in &self.cfg.zones {
            order.push((z.id.clone(), z.name.clone()));
        }
        order.push(("other".to_string(), "其它项目".to_string()));

        let sort_group = |items: &mut Vec<(usize, &LaunchpadEntry)>| {
            items.sort_by(|(_, a), (_, b)| {
                b.is_pinned
                    .cmp(&a.is_pinned)
                    .then_with(|| match (a.live_pos, b.live_pos) {
                        (Some(pa), Some(pb)) => pa.cmp(&pb),
                        (Some(_), None) => std::cmp::Ordering::Less,
                        (None, Some(_)) => std::cmp::Ordering::Greater,
                        (None, None) => std::cmp::Ordering::Equal,
                    })
                    .then_with(|| b.is_dir.cmp(&a.is_dir))
                    .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                    .then_with(|| a.name.cmp(&b.name))
                    .then_with(|| a.full_path.to_lowercase().cmp(&b.full_path.to_lowercase()))
            });
        };

        for (zid, zname) in &order {
            if self.active_zone != "all" && !self.active_zone.eq_ignore_ascii_case(zid) {
                continue;
            }
            let mut items = Vec::new();
            for (idx, e) in entries.iter().enumerate() {
                if !e.zone_id.eq_ignore_ascii_case(zid) {
                    continue;
                }
                if !q.is_empty()
                    && !e.name.to_lowercase().contains(&q)
                    && !e.full_path.to_lowercase().contains(&q)
                {
                    continue;
                }
                items.push((idx, e));
            }
            if !items.is_empty() {
                sort_group(&mut items);
                grouped.push((format!("{} ({})", zname, items.len()), items));
            }
        }

        // Catch any entries whose zone_id didn't match known order
        if self.active_zone == "all" {
            let mut extra = Vec::new();
            for (idx, e) in entries.iter().enumerate() {
                if order.iter().any(|(zid, _)| zid.eq_ignore_ascii_case(&e.zone_id)) {
                    continue;
                }
                if !q.is_empty()
                    && !e.name.to_lowercase().contains(&q)
                    && !e.full_path.to_lowercase().contains(&q)
                {
                    continue;
                }
                extra.push((idx, e));
            }
            if !extra.is_empty() {
                sort_group(&mut extra);
                grouped.push((format!("桌面项目 ({})", extra.len()), extra));
            }
        }

        grouped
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
        self.surface_w = w;
        self.surface_h = h;

        if self.live_backdrop.is_none() && !self.glass.has_wallpaper_frame() {
            if let Some(wp) = resolve_current_wallpaper_path() {
                let _ = self
                    .glass
                    .load_static_wallpaper(&wp, self.metrics.screen_w, self.metrics.screen_h);
            }
        }

        let skin_code = encode_zone_skin_code(&self.skin_name);
        let skin = GlassSkin::from_code(skin_code);
        let wp_sig = self.glass.wallpaper_signature();
        let dx = if self.metrics.dpi_scale_x > 0.1 { self.metrics.dpi_scale_x } else { 1.0 };
        let dy = if self.metrics.dpi_scale_y > 0.1 { self.metrics.dpi_scale_y } else { 1.0 };
        let radius = (28.0 * dx.min(dy)).min(30.0);

        let key = if self.live_backdrop.is_some() {
            (sx, sy, w, h, skin_code, 1u64 << 63)
        } else {
            launchpad_backdrop_cache_key(sx, sy, w, h, skin_code, wp_sig)
        };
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
                let veil_alpha = launchpad_readability_veil_alpha(
                    skin,
                    self.live_backdrop.as_ref().map(|b| b.luma),
                );
                apply_launchpad_readability_veil(&mut plate, veil_alpha);
                self.backdrop_buf = plate;
            }
            self.backdrop_key = key;
            self.composited_plate_key = 0;
        }

        let fw = w as f32;
        let fh = h as f32;
        let pad_x = 24.0 * dx;
        let top_y = 18.0 * dy;
        let search_t = top_y;
        let search_b = top_y + 36.0 * dy;
        let zone_y = search_b + 12.0 * dy;
        let pill_h = 26.0 * dy;

        // Pre-layout wrapping zone filter pills (hidden on Files tab) BEFORE list_top & plate baking
        let zone_tabs = self.build_zone_tabs();
        let mut zone_pills: Vec<(f32, f32, f32, f32, String, String)> = Vec::new();
        let list_top = if zone_tabs.is_empty() {
            search_b + 14.0 * dy
        } else {
            let mut zx = pad_x;
            let mut zy = zone_y;
            let max_r = (fw - pad_x).max(pad_x + 120.0 * dx);
            for (zid, zname) in &zone_tabs {
                let (tw, _) = measure_text_size(zname, 11.5 * dy, true, 240.0, false);
                let pw = (tw + 22.0 * dx).clamp(50.0 * dx, 140.0 * dx);
                if zx + pw > max_r && zx > pad_x {
                    zx = pad_x;
                    zy += pill_h + 6.0 * dy;
                }
                zone_pills.push((zx, zy, zx + pw, zy + pill_h, zid.clone(), zname.clone()));
                zx += pw + 8.0 * dx;
            }
            zy + pill_h + 12.0 * dy
        };
        let list_bot = fh - 22.0 * dy;
        let list_h = (list_bot - list_top).max(80.0);
        let grid_w = fw - pad_x * 2.0 - 10.0 * dx;
        let cell_w = grid_w / (GRID_COLS as f32);
        let cell_h = 98.0 * dy;
        let icon_sz = 48.0 * dx.min(dy);
        let group_hdr_h = 26.0 * dy;

        // Pre-compute scroll clamping and cache composited (backdrop + all visible icon bitmaps)
        // so 530ms caret blink & hover NEVER re-upload 50+ icon textures to Direct2D!
        let (total_content_h, max_scroll, scroll_px) = {
            let groups_tmp = self.filtered_groups();
            let mut tch = 0.0f32;
            for (_, items) in &groups_tmp {
                let rows = ((items.len() + GRID_COLS - 1) / GRID_COLS).max(1);
                tch += group_hdr_h + (rows as f32) * cell_h + 8.0 * dy;
            }
            let ms = (tch - list_h).max(0.0);
            let sp = self.scroll_px.clamp(0.0, ms);
            (tch, ms, sp)
        };
        self.max_scroll_px = max_scroll;
        self.scroll_px = scroll_px;

        let plate_sig = hash_debug_sig(&(
            self.backdrop_key,
            self.active_tab,
            &self.active_zone,
            &self.edit.text,
            scroll_px.to_bits(),
            list_top.to_bits(),
            self.entries_rev,
        ));
        if self.composited_plate_buf.len() != needed || self.composited_plate_key != plate_sig {
            let mut plate = std::mem::take(&mut self.composited_plate_buf);
            if plate.len() != needed {
                plate.resize(needed, 0);
            }
            plate.copy_from_slice(&self.backdrop_buf);
            {
                let groups_bake = self.filtered_groups();
                let mut cur_y = list_top - scroll_px;
                for (_, items) in &groups_bake {
                    cur_y += group_hdr_h;
                    for (pos, &(_, entry)) in items.iter().enumerate() {
                        let row = pos / GRID_COLS;
                        let col = pos % GRID_COLS;
                        let cx0 = pad_x + (col as f32) * cell_w;
                        let cy0 = cur_y + (row as f32) * cell_h;
                        let cy1 = cy0 + cell_h - 4.0 * dy;
                        if cy1 < list_top || cy0 > list_bot {
                            continue;
                        }
                        if let Some(sp) = entry.sprite.as_ref() {
                            let icon_l = cx0 + ((cell_w - 4.0 * dx - icon_sz) * 0.5);
                            let icon_t = cy0 + 10.0 * dy;
                            composite_sprite_onto_pbgra(
                                &mut plate,
                                w,
                                h,
                                &sp.pbgra,
                                sp.w,
                                sp.h,
                                icon_l,
                                icon_t,
                                icon_sz,
                                list_top,
                                list_bot,
                            );
                        }
                    }
                    let rows = ((items.len() + GRID_COLS - 1) / GRID_COLS).max(1);
                    cur_y += (rows as f32) * cell_h + 8.0 * dy;
                }
            }
            self.composited_plate_buf = plate;
            self.composited_plate_key = plate_sig;
        }

        let mut prims: Vec<OverlayPrimitive<'_>> = Vec::with_capacity(128);
        // Single pre-composited glass + icons bitmap (eliminates 50+ per-icon D2D uploads on caret blink!)
        prims.push(OverlayPrimitive::Bitmap(OverlayBitmapLayer {
            pbgra: &self.composited_plate_buf,
            src_w: w as u32,
            src_h: h as u32,
            src_rect: None,
            dst_left: 0.0,
            dst_top: 0.0,
            dst_right: fw,
            dst_bottom: fh,
            opacity: 1.0,
        }));

        self.hit_rects.clear();

        // 1. Top Bar: Left [桌面 | 文件] capsules + Centered search pill + Right '+' add button
        let track_l = pad_x;
        let track_t = top_y;
        let tab_w = 64.0 * dx;
        let track_h = 34.0 * dy;
        let track_w = tab_w * 2.0 + 6.0 * dx;
        prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
            left: track_l,
            top: track_t,
            right: track_l + track_w,
            bottom: track_t + track_h,
            radius: track_h * 0.5,
            fill_argb: 0x18FF_FFFF,
            border_argb: 0x38FF_FFFF,
            border_width: 1.0,
        }));

        for (i, (tab_kind, label)) in [
            (LaunchpadTab::Desktop, "桌面"),
            (LaunchpadTab::Files, "文件"),
        ]
        .iter()
        .enumerate()
        {
            let tl = track_l + 3.0 * dx + (i as f32) * tab_w;
            let tr = tl + tab_w;
            let tt = track_t + 3.0 * dy;
            let tb = track_t + track_h - 3.0 * dy;
            let active = self.active_tab == *tab_kind;
            self.hit_rects.push(LpHitRect {
                action: if *tab_kind == LaunchpadTab::Desktop {
                    LpHitAction::TabDesktop
                } else {
                    LpHitAction::TabFiles
                },
                left: tl,
                top: tt,
                right: tr,
                bottom: tb,
            });
            if active {
                prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                    left: tl,
                    top: tt,
                    right: tr,
                    bottom: tb,
                    radius: (tb - tt) * 0.5,
                    fill_argb: 0x3CFF_FFFF,
                    border_argb: 0x6EFF_FFFF,
                    border_width: 1.0,
                }));
            }
            prims.push(OverlayPrimitive::Text(OverlayRichText {
                text: (*label).to_string(),
                left: tl,
                top: tt,
                right: tr,
                bottom: tb,
                font_size: 12.5 * dy,
                bold: active,
                color_argb: if active { 0xFFFF_FFFF } else { 0xDCF1_F5F9 },
                align: OverlayTextAlign::Center,
                valign_top: false,
                wrap: false,
                ellipsis: false,
            }));
        }

        // Right '+' button
        let add_sz = 36.0 * dy;
        let add_r = fw - pad_x;
        let add_l = add_r - add_sz;
        let add_t = top_y;
        let add_b = add_t + add_sz;
        self.hit_rects.push(LpHitRect {
            action: LpHitAction::AddPinned,
            left: add_l,
            top: add_t,
            right: add_r,
            bottom: add_b,
        });
        prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
            left: add_l,
            top: add_t,
            right: add_r,
            bottom: add_b,
            radius: add_sz * 0.5,
            fill_argb: 0x24FF_FFFF,
            border_argb: 0x6AFF_FFFF,
            border_width: 1.0,
        }));
        prims.push(OverlayPrimitive::Text(OverlayRichText {
            text: "+".to_string(),
            left: add_l,
            top: add_t - 1.0,
            right: add_r,
            bottom: add_b,
            font_size: 19.0 * dy,
            bold: false,
            color_argb: 0xFFFF_FFFF,
            align: OverlayTextAlign::Center,
            valign_top: false,
            wrap: false,
            ellipsis: false,
        }));

        // Centered pill search bar
        let search_max_w = (fw * 0.44).min(420.0 * dx);
        let search_w = search_max_w.min((add_l - (track_l + track_w) - 32.0 * dx).max(160.0));
        let search_l = ((fw - search_w) * 0.5).max(track_l + track_w + 14.0 * dx);
        let search_r = (search_l + search_w).min(add_l - 14.0 * dx);
        prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
            left: search_l,
            top: search_t,
            right: search_r,
            bottom: search_b,
            radius: 18.0 * dy,
            fill_argb: 0x24FF_FFFF,
            border_argb: 0x60FF_FFFF,
            border_width: 1.0,
        }));
        prims.push(OverlayPrimitive::Text(OverlayRichText {
            text: "🔍".to_string(),
            left: search_l + 10.0 * dx,
            top: search_t,
            right: search_l + 32.0 * dx,
            bottom: search_b,
            font_size: 12.5 * dy,
            bold: false,
            color_argb: 0xD2FF_FFFF,
            align: OverlayTextAlign::Center,
            valign_top: false,
            wrap: false,
            ellipsis: false,
        }));
        let q_l = search_l + 34.0 * dx;
        let q_r = search_r - 12.0 * dx;
        let search_font = 13.0 * dy;
        let (display_query, comp_start, comp_end) = self.edit.display_text_with_composition();
        if display_query.is_empty() {
            prims.push(OverlayPrimitive::Text(OverlayRichText {
                text: "输入名称即时筛选桌面应用与文件...".to_string(),
                left: q_l,
                top: search_t,
                right: q_r,
                bottom: search_b,
                font_size: 12.5 * dy,
                bold: false,
                color_argb: 0x98E2_E8F0,
                align: OverlayTextAlign::Leading,
                valign_top: false,
                wrap: false,
                ellipsis: true,
            }));
        } else {
            // Active text selection highlight (Ctrl+A / Shift+Arrow)
            if self.edit.composition.is_empty() {
                if let Some((sel_s, sel_e)) = self.edit.selection_range() {
                    let sx0 = if sel_s == 0 {
                        0.0
                    } else {
                        measure_text_size(&display_query[..sel_s], search_font, true, 1200.0, false).0
                    };
                    let sx1 =
                        measure_text_size(&display_query[..sel_e], search_font, true, 1200.0, false).0;
                    let hl_l = (q_l + sx0).min(q_r - 2.0);
                    let hl_r = (q_l + sx1).min(q_r - 1.0);
                    if hl_r > hl_l + 1.0 {
                        prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                            left: hl_l,
                            top: search_t + 6.0 * dy,
                            right: hl_r,
                            bottom: search_b - 6.0 * dy,
                            radius: 4.0 * dy,
                            fill_argb: 0x6638_BDF8,
                            border_argb: 0,
                            border_width: 0.0,
                        }));
                    }
                }
            }
            prims.push(OverlayPrimitive::Text(OverlayRichText {
                text: display_query.clone(),
                left: q_l,
                top: search_t,
                right: q_r,
                bottom: search_b,
                font_size: search_font,
                bold: true,
                color_argb: 0xFFFF_FFFF,
                align: OverlayTextAlign::Leading,
                valign_top: false,
                wrap: false,
                ellipsis: true,
            }));
            // Live Chinese/CJK IME pre-edit composition underline
            if comp_start < comp_end {
                let u0 = if comp_start == 0 {
                    0.0
                } else {
                    measure_text_size(&display_query[..comp_start], search_font, true, 1200.0, false).0
                };
                let u1 =
                    measure_text_size(&display_query[..comp_end], search_font, true, 1200.0, false).0;
                let ul_l = (q_l + u0).min(q_r - 2.0);
                let ul_r = (q_l + u1).min(q_r - 1.0);
                if ul_r > ul_l + 1.0 {
                    prims.push(OverlayPrimitive::Line(OverlayLine {
                        x1: ul_l,
                        y1: search_b - 7.5 * dy,
                        x2: ul_r,
                        y2: search_b - 7.5 * dy,
                        color_argb: 0xFF7D_D3FC,
                        stroke_width: 1.8 * dy.max(1.0),
                    }));
                }
            }
        }
        let caret_byte = self.edit.caret_byte_in_display();
        let caret_tw = if caret_byte == 0 {
            0.0
        } else {
            measure_text_size(&display_query[..caret_byte], search_font, true, 1200.0, false).0
        };
        let cx = (q_l + caret_tw + 1.0).min(q_r - 2.0);
        let new_caret_pos = (cx.round() as i32, search_t.round() as i32, (search_b - search_t).round() as i32);
        if self.caret_on {
            prims.push(OverlayPrimitive::Line(OverlayLine {
                x1: cx,
                y1: search_t + 9.0 * dy,
                x2: cx,
                y2: search_b - 9.0 * dy,
                color_argb: 0xF0FF_FFFF,
                stroke_width: 1.5,
            }));
        }

        // 2. Zone Category Filter Capsules (multi-row wrapped; hidden on Files tab)
        for (pl, pt, pr, pb, zid, zname) in &zone_pills {
            let active = self.active_zone.eq_ignore_ascii_case(zid);
            self.hit_rects.push(LpHitRect {
                action: LpHitAction::ZoneFilter(zid.clone()),
                left: *pl,
                top: *pt,
                right: *pr,
                bottom: *pb,
            });
            prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left: *pl,
                top: *pt,
                right: *pr,
                bottom: *pb,
                radius: (*pb - *pt) * 0.5,
                fill_argb: if active { 0x3EFF_FFFF } else { 0x16FF_FFFF },
                border_argb: if active { 0x72FF_FFFF } else { 0x24FF_FFFF },
                border_width: 1.0,
            }));
            prims.push(OverlayPrimitive::Text(OverlayRichText {
                text: zname.clone(),
                left: *pl,
                top: *pt,
                right: *pr,
                bottom: *pb,
                font_size: 11.5 * dy,
                bold: active,
                color_argb: if active { 0xFFFF_FFFF } else { 0xE0F1_F5F9 },
                align: OverlayTextAlign::Center,
                valign_top: false,
                wrap: false,
                ellipsis: true,
            }));
        }

        // 3. 7-Column Scrollable Grid (icons already baked into composited_plate_buf!)
        let groups = self.filtered_groups();
        let mut pending_hits = Vec::new();

        prims.push(OverlayPrimitive::PushClip {
            left: pad_x - 4.0,
            top: list_top,
            right: fw - pad_x + 4.0,
            bottom: list_bot,
        });

        if groups.is_empty() {
            prims.push(OverlayPrimitive::Text(OverlayRichText {
                text: "没有匹配的项目，尝试清空搜索或切换分区筛选".to_string(),
                left: pad_x,
                top: list_top + 40.0 * dy,
                right: fw - pad_x,
                bottom: list_top + 80.0 * dy,
                font_size: 13.5 * dy,
                bold: false,
                color_argb: 0xC8F1_F5F9,
                align: OverlayTextAlign::Center,
                valign_top: false,
                wrap: false,
                ellipsis: false,
            }));
        } else {
            let mut cur_y = list_top - scroll_px;
            for (header, items) in &groups {
                if cur_y + group_hdr_h >= list_top - 4.0 && cur_y <= list_bot + 4.0 {
                    prims.push(OverlayPrimitive::Text(OverlayRichText {
                        text: header.clone(),
                        left: pad_x + 4.0 * dx,
                        top: cur_y,
                        right: fw - pad_x,
                        bottom: cur_y + group_hdr_h,
                        font_size: 12.0 * dy,
                        bold: true,
                        color_argb: 0xC0E2_E8F0,
                        align: OverlayTextAlign::Leading,
                        valign_top: false,
                        wrap: false,
                        ellipsis: true,
                    }));
                }
                cur_y += group_hdr_h;

                for (pos, &(entry_idx, entry)) in items.iter().enumerate() {
                    let row = pos / GRID_COLS;
                    let col = pos % GRID_COLS;
                    let cx0 = pad_x + (col as f32) * cell_w;
                    let cy0 = cur_y + (row as f32) * cell_h;
                    let cx1 = cx0 + cell_w - 4.0 * dx;
                    let cy1 = cy0 + cell_h - 4.0 * dy;
                    if cy1 < list_top || cy0 > list_bot {
                        continue;
                    }
                    let vis_t = cy0.max(list_top);
                    let vis_b = cy1.min(list_bot);
                    if vis_b > vis_t + 4.0 {
                        pending_hits.push(LpHitRect {
                            action: LpHitAction::LaunchIndex(entry_idx),
                            left: cx0,
                            top: vis_t,
                            right: cx1,
                            bottom: vis_b,
                        });
                    }
                    let is_hov = self.hovered_idx == Some(entry_idx);
                    let icon_l = cx0 + ((cell_w - 4.0 * dx - icon_sz) * 0.5);
                    let icon_t = cy0 + 10.0 * dy;
                    if is_hov {
                        prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                            left: cx0 + 2.0,
                            top: cy0 + 2.0,
                            right: cx1 - 2.0,
                            bottom: cy1 - 2.0,
                            radius: 14.0 * dx,
                            fill_argb: 0x20FF_FFFF,
                            border_argb: 0x52FF_FFFF,
                            border_width: 1.0,
                        }));
                        // Re-draw ONLY the single hovered icon crisp over the hover glow (0 icons on caret blink!)
                        if let Some(sp) = entry.sprite.as_ref() {
                            prims.push(OverlayPrimitive::Bitmap(OverlayBitmapLayer {
                                pbgra: &sp.pbgra,
                                src_w: sp.w as u32,
                                src_h: sp.h as u32,
                                src_rect: None,
                                dst_left: icon_l,
                                dst_top: icon_t,
                                dst_right: icon_l + icon_sz,
                                dst_bottom: icon_t + icon_sz,
                                opacity: 1.0,
                            }));
                        }
                    }
                    if entry.sprite.is_none() {
                        prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                            left: icon_l,
                            top: icon_t,
                            right: icon_l + icon_sz,
                            bottom: icon_t + icon_sz,
                            radius: 12.0 * dx,
                            fill_argb: 0x28FF_FFFF,
                            border_argb: 0x48FF_FFFF,
                            border_width: 1.0,
                        }));
                    }
                    let display_name = if entry.is_pinned {
                        format!("📌 {}", entry.name)
                    } else if entry.is_dir {
                        format!("📁 {}", entry.name)
                    } else {
                        entry.name.clone()
                    };
                    prims.push(OverlayPrimitive::Text(OverlayRichText {
                        text: display_name,
                        left: cx0 + 4.0 * dx,
                        top: icon_t + icon_sz + 5.0 * dy,
                        right: cx1 - 4.0 * dx,
                        bottom: cy1 - 2.0 * dy,
                        font_size: 11.5 * dy,
                        bold: false,
                        color_argb: 0xEBFF_FFFF,
                        align: OverlayTextAlign::Center,
                        valign_top: true,
                        wrap: true,
                        ellipsis: true,
                    }));
                }

                let rows = ((items.len() + GRID_COLS - 1) / GRID_COLS).max(1);
                cur_y += (rows as f32) * cell_h + 8.0 * dy;
            }
        }

        prims.push(OverlayPrimitive::PopClip);

        // Sleek 4px translucent glass scrollbar when content overflows
        if max_scroll > 1.0 {
            let sb_x = fw - pad_x + 2.0 * dx;
            let track_h = list_h;
            let thumb_h = ((list_h / total_content_h.max(1.0)) * track_h).clamp(28.0, track_h);
            let ratio = scroll_px / max_scroll;
            let thumb_t = list_top + ratio * (track_h - thumb_h);
            prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left: sb_x,
                top: thumb_t,
                right: sb_x + 4.0 * dx,
                bottom: thumb_t + thumb_h,
                radius: 2.0 * dx,
                fill_argb: 0x70FF_FFFF,
                border_argb: 0x0000_0000,
                border_width: 0.0,
            }));
        }

        let _ = self
            .glass
            .dcomp_present_primitives(self.dcomp_host, w, h, radius, &prims);
        drop(prims);
        drop(groups);
        self.hit_rects.extend(pending_hits);
        self.last_caret_pos = new_caret_pos;
    }
}

impl Drop for LaunchpadInner {
    fn drop(&mut self) {
        self.stop_entrance_anim();
        self.clear_live_backdrop();
        if !self.hwnd.is_null() {
            unsafe {
                KillTimer(self.hwnd, TIMER_LP_ENTRANCE);
                KillTimer(self.hwnd, TIMER_LP_CARET);
                KillTimer(self.hwnd, TIMER_LP_SCROLL);
            }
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

thread_local! {
    static ACTIVE_LAUNCHPAD: RefCell<Option<LaunchpadInner>> = const { RefCell::new(None) };
}

unsafe extern "system" fn launchpad_wnd_proc(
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
        WM_ACTIVATE => {
            if (wparam & 0xFFFF) == WA_INACTIVE {
                let should_close = ACTIVE_LAUNCHPAD.with(|cell| {
                    cell.try_borrow().ok().is_some_and(|g| {
                        g.as_ref().is_some_and(|lp| {
                            !lp.modal_dialog_open
                                && lp.shown_at.elapsed() >= Duration::from_millis(280)
                        })
                    })
                });
                if should_close {
                    LaunchpadManager::close();
                }
            }
            0
        }
        WM_RBUTTONUP => {
            LaunchpadManager::close();
            0
        }
        WM_IME_SETCONTEXT => {
            let stripped = strip_ime_composition_window_flag(lparam);
            unsafe { DefWindowProcW(hwnd, msg, wparam, stripped) }
        }
        WM_IME_STARTCOMPOSITION => {
            let (cx, cy, lh) = ACTIVE_LAUNCHPAD.with(|cell| {
                cell.try_borrow()
                    .ok()
                    .and_then(|g| g.as_ref().map(|lp| lp.last_caret_pos))
                    .unwrap_or((360, 20, 36))
            });
            TextEditState::handle_ime_start_composition(hwnd, cx, cy, lh);
            0
        }
        WM_IME_COMPOSITION => {
            let handled_result = ACTIVE_LAUNCHPAD.with(|cell| {
                let Ok(mut guard) = cell.try_borrow_mut() else {
                    return false;
                };
                if let Some(lp) = guard.as_mut() {
                    let (cx, cy, lh) = lp.last_caret_pos;
                    let outcome = lp.edit.handle_ime_composition(hwnd, lparam, cx, cy, lh);
                    if outcome.changed {
                        if outcome.committed.is_some() {
                            lp.scroll_px = 0.0;
                        }
                        lp.caret_on = true;
                        lp.render_and_present();
                    }
                    return outcome.handled_result;
                }
                false
            });
            if handled_result {
                0
            } else {
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
        }
        WM_IME_ENDCOMPOSITION => {
            ACTIVE_LAUNCHPAD.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(lp) = guard.as_mut() {
                        lp.edit.handle_ime_end_composition();
                        lp.caret_on = true;
                        lp.render_and_present();
                    }
                }
            });
            0
        }
        WM_KEYDOWN => {
            let ctrl = is_ctrl_down();
            let shift = is_shift_down();
            let action = ACTIVE_LAUNCHPAD.with(|cell| {
                let Ok(mut guard) = cell.try_borrow_mut() else {
                    return TextEditAction::Ignored;
                };
                if let Some(lp) = guard.as_mut() {
                    let act = lp.edit.handle_keydown(
                        wparam as u32,
                        ctrl,
                        shift,
                        read_system_clipboard_text,
                        write_system_clipboard_text,
                    );
                    if act.text_changed() {
                        lp.scroll_px = 0.0;
                    }
                    if act.needs_redraw() {
                        lp.caret_on = true;
                        lp.render_and_present();
                    }
                    return act;
                }
                TextEditAction::Ignored
            });
            match action {
                TextEditAction::Cancel => {
                    LaunchpadManager::close();
                }
                TextEditAction::Submit => {
                    let picked = ACTIVE_LAUNCHPAD.with(|cell| {
                        let borrow = cell.try_borrow().ok()?;
                        let lp = borrow.as_ref()?;
                        let groups = lp.filtered_groups();
                        let first = groups.first()?.1.first()?.1.clone();
                        Some(first)
                    });
                    if let Some(entry) = picked {
                        LaunchpadManager::close();
                        launch_entry(&entry);
                    }
                }
                _ => {}
            }
            0
        }
        WM_CHAR => {
            let action = ACTIVE_LAUNCHPAD.with(|cell| {
                let Ok(mut guard) = cell.try_borrow_mut() else {
                    return TextEditAction::Ignored;
                };
                if let Some(lp) = guard.as_mut() {
                    let act = lp.edit.handle_char(wparam);
                    if act.text_changed() {
                        lp.scroll_px = 0.0;
                    }
                    if act.needs_redraw() {
                        lp.caret_on = true;
                        lp.render_and_present();
                    }
                    return act;
                }
                TextEditAction::Ignored
            });
            match action {
                TextEditAction::Cancel => {
                    LaunchpadManager::close();
                }
                TextEditAction::Submit => {
                    let picked = ACTIVE_LAUNCHPAD.with(|cell| {
                        let borrow = cell.try_borrow().ok()?;
                        let lp = borrow.as_ref()?;
                        let groups = lp.filtered_groups();
                        let first = groups.first()?.1.first()?.1.clone();
                        Some(first)
                    });
                    if let Some(entry) = picked {
                        LaunchpadManager::close();
                        launch_entry(&entry);
                    }
                }
                _ => {}
            }
            0
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam >> 16) as i16) as f32;
            let schedule_scroll_timer = ACTIVE_LAUNCHPAD.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(lp) = guard.as_mut() {
                        let next_scroll = (lp.scroll_px - (delta / 120.0) * 72.0)
                            .clamp(0.0, lp.max_scroll_px);
                        if (next_scroll - lp.scroll_px).abs() <= 0.25 {
                            return false;
                        }
                        lp.scroll_px = next_scroll;
                        let now = Instant::now();
                        let too_soon = lp
                            .last_scroll_present
                            .is_some_and(|t| now.duration_since(t) < Duration::from_millis(14));
                        if too_soon {
                            lp.scroll_dirty = true;
                            return true;
                        }
                        lp.scroll_dirty = false;
                        lp.last_scroll_present = Some(now);
                        lp.render_and_present();
                    }
                }
                false
            });
            if schedule_scroll_timer {
                unsafe { SetTimer(hwnd, TIMER_LP_SCROLL, 16, None) };
            }
            0
        }
        WM_MOUSEMOVE => {
            let lx = (lparam & 0xFFFF) as i16 as f32;
            let ly = ((lparam >> 16) & 0xFFFF) as i16 as f32;
            let need_track = ACTIVE_LAUNCHPAD.with(|cell| {
                let Ok(mut guard) = cell.try_borrow_mut() else {
                    return false;
                };
                if let Some(lp) = guard.as_mut() {
                    let track = !lp.tracking_mouse_leave;
                    if track {
                        lp.tracking_mouse_leave = true;
                    }
                    let hov = lp
                        .hit_rects
                        .iter()
                        .rev()
                        .find(|r| r.contains(lx, ly))
                        .and_then(|r| match r.action {
                            LpHitAction::LaunchIndex(idx) => Some(idx),
                            _ => None,
                        });
                    if hov != lp.hovered_idx {
                        lp.hovered_idx = hov;
                        lp.render_and_present();
                    }
                    return track;
                }
                false
            });
            if need_track {
                unsafe {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: core::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&mut tme);
                }
            }
            0
        }
        WM_MOUSELEAVE => {
            ACTIVE_LAUNCHPAD.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(lp) = guard.as_mut() {
                        lp.tracking_mouse_leave = false;
                        if lp.hovered_idx.take().is_some() {
                            lp.render_and_present();
                        }
                    }
                }
            });
            0
        }
        WM_LBUTTONUP => {
            let lx = (lparam & 0xFFFF) as i16 as f32;
            let ly = ((lparam >> 16) & 0xFFFF) as i16 as f32;
            let act = ACTIVE_LAUNCHPAD.with(|cell| {
                cell.try_borrow()
                    .ok()
                    .and_then(|g| {
                        g.as_ref().and_then(|lp| {
                            lp.hit_rects
                                .iter()
                                .rev()
                                .find(|r| r.contains(lx, ly))
                                .map(|r| r.action.clone())
                        })
                    })
            });
            if let Some(action) = act {
                match action {
                    LpHitAction::TabDesktop => {
                        ACTIVE_LAUNCHPAD.with(|cell| {
                            if let Ok(mut guard) = cell.try_borrow_mut() {
                                if let Some(lp) = guard.as_mut() {
                                    lp.active_tab = LaunchpadTab::Desktop;
                                    lp.active_zone = "all".to_string();
                                    lp.scroll_px = 0.0;
                                    lp.hovered_idx = None;
                                    lp.render_and_present();
                                }
                            }
                        });
                    }
                    LpHitAction::TabFiles => {
                        ACTIVE_LAUNCHPAD.with(|cell| {
                            if let Ok(mut guard) = cell.try_borrow_mut() {
                                if let Some(lp) = guard.as_mut() {
                                    lp.active_tab = LaunchpadTab::Files;
                                    lp.active_zone = "all".to_string();
                                    lp.scroll_px = 0.0;
                                    lp.hovered_idx = None;
                                    lp.render_and_present();
                                }
                            }
                        });
                    }
                    LpHitAction::ZoneFilter(zid) => {
                        ACTIVE_LAUNCHPAD.with(|cell| {
                            if let Ok(mut guard) = cell.try_borrow_mut() {
                                if let Some(lp) = guard.as_mut() {
                                    lp.active_zone = zid;
                                    lp.scroll_px = 0.0;
                                    lp.hovered_idx = None;
                                    lp.render_and_present();
                                }
                            }
                        });
                    }
                    LpHitAction::AddPinned => {
                        ACTIVE_LAUNCHPAD.with(|cell| {
                            if let Ok(mut guard) = cell.try_borrow_mut() {
                                if let Some(lp) = guard.as_mut() {
                                    lp.modal_dialog_open = true;
                                }
                            }
                        });
                        let picked = pick_app_file_dialog(hwnd);
                        ACTIVE_LAUNCHPAD.with(|cell| {
                            if let Ok(mut guard) = cell.try_borrow_mut() {
                                if let Some(lp) = guard.as_mut() {
                                    lp.modal_dialog_open = false;
                                    lp.shown_at = Instant::now();
                                }
                            }
                        });
                        if let Some(path) = picked {
                            let _ = save_launchpad_pinned_path(None, &path);
                            if let Ok(mut guard) = SCAN_CACHE.lock() {
                                *guard = None;
                            }
                            let fresh_cfg = load_host_config(None);
                            ACTIVE_LAUNCHPAD.with(|cell| {
                                if let Ok(mut guard) = cell.try_borrow_mut() {
                                    if let Some(lp) = guard.as_mut() {
                                        lp.cfg = fresh_cfg.clone();
                                        let (d, f) = scan_desktop_and_extract_sprites(&fresh_cfg);
                                        lp.desktop_entries = d;
                                        lp.file_entries = f;
                                        lp.entries_rev = lp.entries_rev.wrapping_add(1);
                                        lp.render_and_present();
                                    }
                                }
                            });
                            unsafe { SetForegroundWindow(hwnd) };
                        }
                    }
                    LpHitAction::LaunchIndex(idx) => {
                        let entry = ACTIVE_LAUNCHPAD.with(|cell| {
                            cell.try_borrow()
                                .ok()
                                .and_then(|g| g.as_ref().and_then(|lp| lp.current_entries().get(idx).cloned()))
                        });
                        if let Some(e) = entry {
                            LaunchpadManager::close();
                            launch_entry(&e);
                        }
                    }
                }
            }
            0
        }
        WM_LP_SCAN_DONE => {
            if let Ok(guard) = SCAN_CACHE.lock() {
                if let Some(cached) = guard.as_ref() {
                    let mut desktop = cached.desktop.clone();
                    let mut files = cached.files.clone();
                    hydrate_entry_sprites(&mut desktop, &cached.sprites);
                    hydrate_entry_sprites(&mut files, &cached.sprites);
                    ACTIVE_LAUNCHPAD.with(|cell| {
                        if let Ok(mut lp_guard) = cell.try_borrow_mut() {
                            if let Some(lp) = lp_guard.as_mut() {
                                lp.desktop_entries = desktop;
                                lp.file_entries = files;
                                lp.entries_rev = lp.entries_rev.wrapping_add(1);
                                lp.render_and_present();
                            }
                        }
                    });
                }
            }
            0
        }
        WM_TIMER => {
            if wparam == TIMER_LP_ENTRANCE {
                ACTIVE_LAUNCHPAD.with(|cell| {
                    if let Ok(mut guard) = cell.try_borrow_mut() {
                        if let Some(lp) = guard.as_mut() {
                            lp.step_entrance_anim();
                        }
                    }
                });
            } else if wparam == TIMER_LP_CARET {
                ACTIVE_LAUNCHPAD.with(|cell| {
                    if let Ok(mut guard) = cell.try_borrow_mut() {
                        if let Some(lp) = guard.as_mut() {
                            lp.caret_on = !lp.caret_on;
                            lp.render_and_present();
                        }
                    }
                });
            } else if wparam == TIMER_LP_SCROLL {
                unsafe { KillTimer(hwnd, TIMER_LP_SCROLL) };
                ACTIVE_LAUNCHPAD.with(|cell| {
                    if let Ok(mut guard) = cell.try_borrow_mut() {
                        if let Some(lp) = guard.as_mut() {
                            if lp.scroll_dirty {
                                lp.scroll_dirty = false;
                                lp.last_scroll_present = Some(Instant::now());
                                lp.render_and_present();
                            }
                        }
                    }
                });
            }
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

pub struct LaunchpadManager;

impl LaunchpadManager {
    pub fn is_open() -> bool {
        ACTIVE_LAUNCHPAD.with(|cell| cell.try_borrow().ok().is_some_and(|g| g.is_some()))
    }

    pub fn update_skin(skin_name: &str) {
        ACTIVE_LAUNCHPAD.with(|cell| {
            if let Ok(mut guard) = cell.try_borrow_mut() {
                if let Some(lp) = guard.as_mut() {
                    if !lp.skin_name.eq_ignore_ascii_case(skin_name) {
                        lp.skin_name = skin_name.to_string();
                        lp.backdrop_key = (0, 0, 0, 0, -1, 0);
                        lp.composited_plate_key = 0;
                        lp.render_and_present();
                    }
                }
            }
        });
    }

    pub fn toggle(skin_name: &str, metrics: &DesktopGridMetrics, glass: Option<&Arc<NativeGlassLib>>) {
        if Self::is_open() {
            Self::close();
            return;
        }
        let Some(glass_arc) = glass else {
            return;
        };

        let cfg = load_host_config(None);
        let (desktop_entries, file_entries) = seed_fast_entries(&cfg);
        let (x, y, w, h) = compute_launchpad_rect(metrics);
        // Capture live foreground screen pixels expanded by 22px BEFORE creating/showing the
        // launchpad window so optical refraction reflects the real desktop/app behind it.
        let live_backdrop = capture_popup_backdrop(
            x - LP_LIVE_REFRACT_PAD,
            y - LP_LIVE_REFRACT_PAD,
            (w + LP_LIVE_REFRACT_PAD * 2) as u32,
            (h + LP_LIVE_REFRACT_PAD * 2) as u32,
        );

        unsafe {
            let hinst = GetModuleHandleW(null());
            let cls = to_wide_z("DeskPilot.RustHost.Launchpad");
            let wc = WNDCLASSEXW {
                cbSize: core::mem::size_of::<WNDCLASSEXW>() as u32,
                style: 0,
                lpfnWndProc: Some(launchpad_wnd_proc),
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
                WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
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
            let dcomp_host = glass_arc.create_dcomp_host(hwnd);
            if dcomp_host.is_null() {
                DestroyWindow(hwnd);
                return;
            }
            enable_ime_for_window(hwnd);

            let mut inner = LaunchpadInner {
                hwnd,
                dcomp_host,
                glass: Arc::clone(glass_arc),
                cfg: cfg.clone(),
                metrics: *metrics,
                skin_name: skin_name.to_string(),
                shown_at: Instant::now(),
                modal_dialog_open: false,
                active_tab: LaunchpadTab::Desktop,
                active_zone: "all".to_string(),
                edit: TextEditState::new(),
                last_caret_pos: ((w / 2).max(160), 20, 36),
                caret_on: true,
                scroll_px: 0.0,
                max_scroll_px: 0.0,
                desktop_entries,
                file_entries,
                entries_rev: 1,
                hovered_idx: None,
                tracking_mouse_leave: false,
                hit_rects: Vec::new(),
                backdrop_buf: Vec::new(),
                backdrop_key: (0, 0, 0, 0, -1, 0),
                live_backdrop,
                composited_plate_buf: Vec::new(),
                composited_plate_key: 0,
                last_scroll_present: None,
                scroll_dirty: false,
                entrance_anim: launchpad_entrance_anim(),
                entrance_timer_active: false,
                smooth_boost_active: false,
                surface_w: w,
                surface_h: h,
            };

            // Position & commit first DComp glass frame while STILL HIDDEN, apply entrance start,
            // THEN reveal — zero black flash and hardware-composited 140ms slide-scale entrance.
            SetWindowPos(hwnd, HWND_TOPMOST, x, y, w, h, SWP_NOACTIVATE);
            inner.render_and_present();
            inner.start_entrance_anim(w, h);
            ShowWindow(hwnd, SW_SHOW);
            SetForegroundWindow(hwnd);
            SetTimer(hwnd, TIMER_LP_CARET, 530, None);

            let prev = ACTIVE_LAUNCHPAD.with(|cell| {
                cell.try_borrow_mut().ok().and_then(|mut g| g.replace(inner))
            });
            drop(prev);

            let hwnd_raw = hwnd as usize;
            let _ = thread::Builder::new()
                .name("dp-launchpad-scan".into())
                .spawn(move || {
                    let _ = scan_desktop_and_extract_sprites(&cfg);
                    if hwnd_raw != 0 {
                        PostMessageW(hwnd_raw as HWND, WM_LP_SCAN_DONE, 0, 0);
                    }
                });
        }
    }

    pub fn close() {
        let old = ACTIVE_LAUNCHPAD.with(|cell| {
            cell.try_borrow_mut().ok().and_then(|mut g| g.take())
        });
        drop(old);
    }

    pub fn destroy() {
        Self::close();
        if let Ok(mut guard) = SCAN_CACHE.lock() {
            *guard = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launchpad_rect_scales_and_stays_inside_work_area() {
        let m = DesktopGridMetrics {
            screen_w: 1920,
            screen_h: 1080,
            work_left: 0,
            work_top: 40,
            work_w: 1920,
            work_h: 1040,
            dpi_scale_x: 1.0,
            dpi_scale_y: 1.0,
            cell_w: 76,
            cell_h: 98,
            grid_origin_x: 14,
            grid_origin_y: 42,
            icon_bounds_offset_x: -14,
            icon_bounds_offset_y: 3,
            icon_bounds_w: 76,
            icon_bounds_h: 89,
            listview_screen_origin_x: 0,
            listview_screen_origin_y: 0,
            top_external_bar_bottom: 0,
        };
        let (x, y, w, h) = compute_launchpad_rect(&m);
        assert_eq!(w, 1100);
        assert_eq!(h, 700);
        assert!(x >= m.work_left && x + w <= m.work_left + m.work_w);
        assert!(y >= m.work_top && y + h <= m.work_top + m.work_h);
    }

    #[test]
    fn launchpad_classifies_entries_into_configured_zones() {
        let zones = vec![
            ZoneConfig {
                id: "office".to_string(),
                name: "办公效率".to_string(),
                accent_hex: "#38BDF8".to_string(),
                start_col: 0,
                start_row: 0,
                cols: 2,
                rows: 2,
                auto_size: true,
                custom_position: false,
                keywords: vec!["vs code".into(), "code".into(), "word".into()],
                extensions: vec![".docx".into()],
                ..Default::default()
            },
            ZoneConfig {
                id: "media".to_string(),
                name: "影音娱乐".to_string(),
                accent_hex: "#A855F7".to_string(),
                start_col: 2,
                start_row: 0,
                cols: 2,
                rows: 2,
                auto_size: true,
                custom_position: false,
                keywords: vec!["steam".into(), "spotify".into()],
                extensions: vec![".mp3".into()],
                ..Default::default()
            },
        ];
        assert_eq!(
            classify_entry_zone_id(r"C:\Apps\Code.exe", "VS Code", false, &zones),
            "office"
        );
        assert_eq!(
            classify_entry_zone_id(r"C:\Apps\Steam.lnk", "Steam", false, &zones),
            "media"
        );
        // Priority 5 fallback: first non-"system" zone when no keyword/extension matches
        assert_eq!(
            classify_entry_zone_id(r"C:\Random\foo.exe", "Foo", false, &zones),
            "office"
        );
    }

    #[test]
    fn launchpad_open_file_dialog_preserves_lnk_shortcuts_with_ofn_nodereferencelinks() {
        assert_ne!(LAUNCHPAD_OPEN_FILE_FLAGS & OFN_NODEREFERENCELINKS, 0);
        assert_eq!(OFN_NODEREFERENCELINKS, 0x0010_0000);
    }

    #[test]
    fn launchpad_respects_manual_zone_overrides_and_sorts_consistently() {
        let zones = vec![
            ZoneConfig {
                id: "office".to_string(),
                name: "办公效率".to_string(),
                accent_hex: "#38BDF8".to_string(),
                start_col: 0,
                start_row: 0,
                cols: 2,
                rows: 2,
                auto_size: true,
                custom_position: false,
                keywords: vec!["vs code".into()],
                extensions: Vec::new(),
                ..Default::default()
            },
            ZoneConfig {
                id: "media".to_string(),
                name: "影音娱乐".to_string(),
                accent_hex: "#A855F7".to_string(),
                start_col: 2,
                start_row: 0,
                cols: 2,
                rows: 2,
                auto_size: true,
                custom_position: false,
                keywords: vec!["steam".into()],
                extensions: Vec::new(),
                ..Default::default()
            },
        ];
        let mut overrides = HashMap::new();
        overrides.insert("steam".to_string(), "office".to_string());
        overrides.insert("c:\\random\\foo.exe".to_string(), "media".to_string());
        assert_eq!(
            classify_entry_zone_id_with_overrides(
                r"C:\Apps\Steam.lnk",
                "Steam",
                false,
                &zones,
                &overrides
            ),
            "office"
        );
        assert_eq!(
            classify_entry_zone_id_with_overrides(
                r"C:\Random\foo.exe",
                "Foo",
                false,
                &zones,
                &overrides
            ),
            "media"
        );

        let mut list = vec![
            LaunchpadEntry {
                name: "zeta".into(),
                full_path: "z".into(),
                is_dir: false,
                is_pinned: false,
                sys_id: None,
                zone_id: "office".into(),
                live_pos: None,
                sprite: None,
            },
            LaunchpadEntry {
                name: "Alpha".into(),
                full_path: "a".into(),
                is_dir: false,
                is_pinned: true,
                sys_id: None,
                zone_id: "office".into(),
                live_pos: None,
                sprite: None,
            },
            LaunchpadEntry {
                name: "BetaDir".into(),
                full_path: "b".into(),
                is_dir: true,
                is_pinned: false,
                sys_id: None,
                zone_id: "office".into(),
                live_pos: None,
                sprite: None,
            },
            LaunchpadEntry {
                name: "beta".into(),
                full_path: "b2".into(),
                is_dir: false,
                is_pinned: false,
                sys_id: None,
                zone_id: "office".into(),
                live_pos: None,
                sprite: None,
            },
        ];
        sort_launchpad_entries(&mut list);
        let names: Vec<&str> = list.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["Alpha", "BetaDir", "beta", "zeta"]);
    }

    #[test]
    fn launchpad_sprite_compositor_preserves_premultiplied_alpha_and_clips_viewport() {
        let mut plate = vec![0u8; 64 * 64 * 4];
        for px in plate.chunks_exact_mut(4) {
            px.copy_from_slice(&[20, 30, 40, 200]);
        }
        let mut sprite = vec![0u8; 16 * 16 * 4];
        for px in sprite.chunks_exact_mut(4) {
            px.copy_from_slice(&[180, 120, 60, 220]);
        }
        composite_sprite_onto_pbgra(&mut plate, 64, 64, &sprite, 16, 16, 10.0, 8.0, 24.0, 16.0, 48.0);
        // Above clip_top (y=10) must remain untouched
        let top_off = (10 * 64 + 14) * 4;
        assert_eq!(&plate[top_off..top_off + 4], &[20, 30, 40, 200]);
        // Inside viewport (y=20) must be blended with sprite
        let mid_off = (20 * 64 + 14) * 4;
        assert!(plate[mid_off] > 100);
        for px in plate.chunks_exact(4) {
            assert!(px[0] <= px[3] && px[1] <= px[3] && px[2] <= px[3]);
        }
    }

    #[test]
    fn launchpad_passthrough_routing_and_cache_key_ignore_live_wallpaper_ticks() {
        use deskpilot_glass::optics::GlassSkin;

        for skin in [GlassSkin::Crystal, GlassSkin::Obsidian, GlassSkin::Aurora] {
            let code = skin as i32;
            assert!(launchpad_uses_passthrough(code));
            let k1 = launchpad_backdrop_cache_key(100, 80, 1200, 760, code, 1001);
            let k2 = launchpad_backdrop_cache_key(100, 80, 1200, 760, code, 9999);
            assert_eq!(k1, k2, "passthrough skin must not invalidate backdrop on wp_sig tick");
            let k_resize = launchpad_backdrop_cache_key(100, 80, 1280, 760, code, 9999);
            assert_ne!(k1, k_resize, "resize must invalidate backdrop cache");
        }

        let frosted = GlassSkin::Frosted as i32;
        assert!(!launchpad_uses_passthrough(frosted));
        let f1 = launchpad_backdrop_cache_key(100, 80, 1200, 760, frosted, 1001);
        let f2 = launchpad_backdrop_cache_key(100, 80, 1200, 760, frosted, 9999);
        assert_ne!(f1, f2, "Frosted skin stays opaque and tracks wallpaper signature");
    }

    #[test]
    fn launchpad_readability_veil_preserves_transparency_and_premul_invariants() {
        let mut buf = vec![
            0, 0, 0, 0, // outside rounded corner -> must remain fully transparent
            20, 22, 24, 34, // translucent Crystal interior
            200, 210, 220, 255, // opaque pixel -> untouched
        ];
        apply_passthrough_readability_veil(&mut buf, 0.24);
        assert_eq!(&buf[0..4], &[0, 0, 0, 0]);
        assert!(buf[7] > 60 && buf[7] < 130, "interior must stay translucent, got alpha={}", buf[7]);
        assert!(buf[4] <= buf[7] && buf[5] <= buf[7] && buf[6] <= buf[7]);
        assert_eq!(&buf[8..12], &[200, 210, 220, 255]);
    }

    #[test]
    fn launchpad_live_veil_strengthens_on_bright_backdrop_and_keeps_premul() {
        let dark_v = launchpad_readability_veil_alpha(GlassSkin::Liquid, Some(40));
        let bright_v = launchpad_readability_veil_alpha(GlassSkin::Liquid, Some(230));
        assert!(bright_v > dark_v + 0.15, "bright={bright_v} vs dark={dark_v}");

        let mut plate = vec![
            0, 0, 0, 0, // transparent corner
            90, 100, 110, 128, // AA corner pixel
            240, 245, 250, 255, // bright interior pixel
        ];
        apply_launchpad_readability_veil(&mut plate, bright_v);
        assert_eq!(&plate[0..4], &[0, 0, 0, 0]);
        assert!(plate[10] < 170, "bright interior must be darkened for white label contrast");
        for px in plate.chunks_exact(4) {
            assert!(px[0] <= px[3] && px[1] <= px[3] && px[2] <= px[3]);
        }

        let mut anim = launchpad_entrance_anim();
        anim.begin(100);
        let (s0, y0, o0, r0) = anim.sample(100);
        assert!(r0);
        assert!((s0 - 0.955).abs() < 1e-6);
        assert!((y0 - 6.0).abs() < 1e-6);
        assert!(o0.abs() < 1e-6);
        assert_eq!(anim.sample(240), (1.0, 0.0, 1.0, false));
    }
}
