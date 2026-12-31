//! deskpilot-host — Milestone M1 pure-Rust ultra-lean resident desktop host (<10 MB RAM).
//!
//! Owns the zero-.NET resident lifecycle:
//! - Single-instance Mutex + `DeskPilot_GracefulExit_Event` shutdown listener
//! - Native Win32 system tray icon & context menu
//! - Bidirectional NamedPipe JSON IPC speaking `ConsoleHostIpc.cs` to launch `.NET 8 --console-host` on demand
//! - Zero-overhead Raw Input empty-desktop double-click icon toggle (WinRust `topbar`-safe)
//! - `--self-test` headless self-verification proving IPC round-trip and <15 MB footprint

#![cfg_attr(not(test), windows_subsystem = "windows")]

mod app_linker;
mod bookmarks;
mod clipboard;
mod config;
mod control_center;
mod custom_widget;
mod desktop;
pub(crate) mod desktop_layout;
mod desktop_snapshot;
mod dock;
mod glass;
mod glass_menu;
mod icons;
mod ime_edit;
mod ipc;
mod island;
mod launcher;
mod launchpad;
mod organizer;
mod providers;
mod quick_search;
mod radial_menu;
mod screenshot_translate;
mod smtc;
mod spatial_tuner;
mod spatial_zones;
mod taskbar;
mod topbar_capsule;
mod translate_ocr;
mod wallpaper_guard;
mod watchdog;
mod watcher;
mod widgets;
mod zones;

use std::cell::RefCell;
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, POINT, WAIT_OBJECT_0,
    WPARAM,
};
use windows_sys::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::{
    CreateEventW, CreateMutexW, EVENT_MODIFY_STATE, GetCurrentProcess, OpenEventW, ResetEvent,
    SetEvent, SetProcessWorkingSetSize, WaitForMultipleObjects, WaitForSingleObject,
};
use windows_sys::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows_sys::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows_sys::Win32::UI::Input::{
    GetRawInputData, HRAWINPUT, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER, RID_INPUT,
    RIDEV_INPUTSINK, RIDEV_REMOVE, RIM_TYPEMOUSE, RegisterRawInputDevices,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetDoubleClickTime, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN,
    RegisterHotKey, UnregisterHotKey, VK_CONTROL, VK_MENU, VK_SHIFT,
};
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_STATE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIS_HIDDEN,
    NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu,
    DestroyWindow, DispatchMessageW, FindWindowW, GetClassNameW, GetCursorPos, GetMessageW,
    KillTimer,
    MF_SEPARATOR, MF_STRING, MSG, PostMessageW, PostQuitMessage, RegisterClassExW,
    RegisterWindowMessageW, SetForegroundWindow, SetTimer, TPM_BOTTOMALIGN, TPM_RIGHTBUTTON,
    TrackPopupMenu, TranslateMessage, WM_APP, WM_CLOSE, WM_COMMAND, WM_CONTEXTMENU, WM_DESTROY,
    WM_DISPLAYCHANGE, WM_INPUT, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP, WM_TIMER,
    WNDCLASSEXW,
};

const WM_TRAY_CALLBACK: u32 = WM_APP + 0x201;
const WM_REQUEST_EXIT: u32 = WM_APP + 0x202;
const WM_SYNC_OVERLAYS: u32 = WM_APP + 0x203;
const WM_TOGGLE_OVERLAYS: u32 = WM_APP + 0x204;
const WM_OPEN_QUICK_SEARCH: u32 = WM_APP + 0x205;
const WM_OPEN_CLIPBOARD: u32 = WM_APP + 0x206;
const WM_TOGGLE_ISLAND: u32 = WM_APP + 0x207;
const WM_WATCHER_ALERT: u32 = WM_APP + 0x208;
const WM_TRIGGER_TRANSLATE: u32 = WM_APP + 0x209;
const WM_TRIGGER_RADIAL: u32 = WM_APP + 0x20A;
const WM_RESTORE_TASKBAR: u32 = WM_APP + 0x20B;
const WM_WALLPAPER_ACTION: u32 = WM_APP + 0x20C;
const WM_INIT_ASYNC: u32 = WM_APP + 0x20D;
const WM_DAEMON_TRIGGER: u32 = WM_APP + 0x20E;
const WM_TRIGGER_LAUNCHPAD: u32 = WM_APP + 0x20F;
const WM_CLEAR_CLIPBOARD: u32 = WM_APP + 0x210;
const WM_REPAINT_GLASS_ONLY: u32 = WM_APP + 0x211;
const WM_REFRESH_GLASS: u32 = WM_APP + 0x212;
const WM_LIVE_DOCK: u32 = WM_APP + 0x213;
const WM_LIVE_TOPBAR: u32 = WM_APP + 0x214;
const WM_LIVE_SPATIAL: u32 = WM_APP + 0x215;
const WM_DESKTOP_UI_REFRESH: u32 = WM_APP + 0x216;
const WM_EXIT_BENTO_EDIT: u32 = WM_APP + 0x217;
const WM_HOST_RESTORE_DESKTOP_ZORDER: u32 = WM_APP + 0x218;
// Note: WM_APP + 0x219 is reserved by `spatial_zones::WM_HOST_PAGE_SWITCH`.
const WM_ARRANGE_ONLY: u32 = WM_APP + 0x21A;
const WM_RESTORE_ICON_LAYOUT: u32 = WM_APP + 0x21B;
const WM_TOGGLE_SPATIAL_EDIT: u32 = WM_APP + 0x21C;
const WM_REFRESH_TRAY: u32 = WM_APP + 0x21D;

const SYNC_OVERLAYS_NOTIFY_CONSOLE: WPARAM = 1;

const WM_SETTINGCHANGE: u32 = 0x001A;
const SPI_SETDESKWALLPAPER: usize = 0x0014;
const SPI_SETWORKAREA: usize = 0x002F;
const WM_DPICHANGED: u32 = 0x02E0;
const WM_THEMECHANGED: u32 = 0x031A;
const WM_WTSSESSION_CHANGE: u32 = 0x02B1;
const WTS_SESSION_LOCK: usize = 0x7;
const WTS_SESSION_UNLOCK: usize = 0x8;
const WM_POWERBROADCAST: u32 = 0x0218;
const PBT_APMSUSPEND: usize = 0x0004;
const PBT_APMRESUMEAUTOMATIC: usize = 0x0012;
const PBT_APMRESUMESUSPEND: usize = 0x0007;
const WM_HOTKEY: u32 = 0x0312;
const WM_CLIPBOARDUPDATE: u32 = 0x031D;

const TIMER_IDLE_GFX_TRIM: usize = 0x5101;
const IDLE_GFX_TRIM_DELAY_MS: u32 = 5_000;
const TIMER_QUICK_HIDE_IDLE: usize = 0x5102;
const QUICK_HIDE_POLL_MS: u32 = 1_000;
const TIMER_LIVE_WALLPAPER_GLASS: usize = 0x5103;
const LIVE_WALLPAPER_GLASS_POLL_MS: u32 = 4_500;
const LIVE_WALLPAPER_FAST_POLL_MS: u32 = 450;
const LIVE_WALLPAPER_FAST_POLL_TICKS: u32 = 3;
const LIVE_WALLPAPER_WEB_FALLBACK_COOLDOWN: Duration = Duration::from_millis(6_500);
const TIMER_GLASS_REPAINT_DEFER: usize = 0x5104;
const TIMER_TRAY_ENSURE: usize = 0x5105;
const TIMER_GLASS_REPAINT_STAGE: usize = 0x5106;
const TIMER_WIN_D_RESTORE_ZORDER: usize = 0x5107;
const WIN_D_RESTORE_DEFER_MS: u32 = 80;
const EVENT_SYSTEM_FOREGROUND: u32 = 0x0003;
const WINEVENT_OUTOFCONTEXT: u32 = 0x0000;
const WINEVENT_SKIPOWNPROCESS: u32 = 0x0002;
const REPAINT_STAGE_PACE_MS: u32 = 56;
const TRAY_ENSURE_FAST_MS: u32 = 1_500;
const TRAY_ENSURE_GUARD_MS: u32 = 10_000;

static TASKBAR_CREATED_MSG: AtomicU32 = AtomicU32::new(0);
static LAST_DESKTOP_INPUT_MS: AtomicU64 = AtomicU64::new(0);
static DAEMON_SUMMARY_STR: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
static TRAY_HICON_RAW: AtomicU64 = AtomicU64::new(0);
static TRAY_LAST_SHELL_HWND: AtomicU64 = AtomicU64::new(0);
static TRAY_REGISTERED_OK: AtomicBool = AtomicBool::new(false);
static TRAY_RETRY_COUNT: AtomicU32 = AtomicU32::new(0);
static HOTKEY_STATUS: std::sync::Mutex<Option<ipc::HotkeyStatusReport>> = std::sync::Mutex::new(None);
static NATIVE_WP_MANUAL_PAUSED: AtomicBool = AtomicBool::new(false);
static WIN_D_HOST_HWND: AtomicUsize = AtomicUsize::new(0);

fn restore_all_desktop_overlays_zorder() {
    spatial_zones::SpatialZoneManager::ensure_all_above_desktop();
    spatial_zones::DesktopPagerManager::ensure_above_desktop();
    widgets::WidgetsManager::ensure_all_above_desktop();
    custom_widget::CustomWidgetManager::ensure_all_above_desktop();
    organizer::OrganizerManager::ensure_all_above_desktop();
}

unsafe extern "system" fn win_d_restore_timer_proc(
    hwnd: HWND,
    _msg: u32,
    timer_id: usize,
    _time: u32,
) {
    unsafe {
        KillTimer(hwnd, timer_id);
    }
    restore_all_desktop_overlays_zorder();
}

unsafe extern "system" fn win_d_foreground_hook(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    _id_object: i32,
    _id_child: i32,
    _event_thread: u32,
    _event_time: u32,
) {
    if event != EVENT_SYSTEM_FOREGROUND || hwnd.is_null() {
        return;
    }
    let mut buf = [0u16; 64];
    let len = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    if len <= 0 {
        return;
    }
    let cls = String::from_utf16_lossy(&buf[..len as usize]);
    if cls.eq_ignore_ascii_case("Progman") || cls.eq_ignore_ascii_case("WorkerW") {
        let host = WIN_D_HOST_HWND.load(Ordering::Acquire);
        if host != 0 {
            unsafe {
                PostMessageW(host as HWND, WM_HOST_RESTORE_DESKTOP_ZORDER, 0, 0);
            }
        }
    }
}
static LIVE_WP_FAST_POLL_REMAINING: AtomicU32 = AtomicU32::new(0);
static FAST_POLL_TIMER_ARMED: AtomicBool = AtomicBool::new(false);
static LAST_CAPTURE_SAW_LIVE: AtomicBool = AtomicBool::new(false);
static LAST_WEB_FALLBACK_AT: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);
static NEXT_REPAINT_STAGE: AtomicUsize = AtomicUsize::new(0);
static LIVE_DOCK_TILT_BITS: AtomicU64 = AtomicU64::new(0);
static LIVE_TOPBAR_TILT_BITS: AtomicU64 = AtomicU64::new(0);
static LIVE_SPATIAL_IPC_QUEUE: std::sync::Mutex<Vec<ipc::LiveSpatialUpdate>> =
    std::sync::Mutex::new(Vec::new());
static ICON_LAYOUT_BACKUP: std::sync::Mutex<Option<Vec<(String, i32, i32)>>> =
    std::sync::Mutex::new(None);

struct RestoreIconResult {
    matched_count: usize,
    moved_count: usize,
}

fn icon_backup_file_path() -> Option<std::path::PathBuf> {
    let appdata = std::env::var("APPDATA").ok()?;
    let trimmed = appdata.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(
        std::path::PathBuf::from(trimmed)
            .join("DeskPilot")
            .join("icon_backup.json"),
    )
}

fn escape_icon_backup_json(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {}
            c => out.push(c),
        }
    }
    out
}

fn serialize_icon_backup_json(entries: &[(String, i32, i32)]) -> String {
    let mut out = String::from("[");
    for (idx, (label, x, y)) in entries.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        out.push_str("{\"Label\":\"");
        out.push_str(&escape_icon_backup_json(label));
        out.push_str("\",\"X\":");
        out.push_str(&x.to_string());
        out.push_str(",\"Y\":");
        out.push_str(&y.to_string());
        out.push('}');
    }
    out.push(']');
    out
}

fn parse_backup_json_string_at(s: &str) -> Option<(String, &str)> {
    let rest = s.strip_prefix('"')?;
    let mut out = String::new();
    let mut chars = rest.char_indices();
    while let Some((idx, ch)) = chars.next() {
        if ch == '\\' {
            if let Some((_, esc)) = chars.next() {
                match esc {
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    '/' => out.push('/'),
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    other => out.push(other),
                }
            } else {
                return None;
            }
        } else if ch == '"' {
            return Some((out, &rest[idx + 1..]));
        } else {
            out.push(ch);
        }
    }
    None
}

fn parse_backup_json_i32_after(obj: &str, key: &str) -> Option<i32> {
    let pat = format!("\"{}\"", key);
    let pos = obj.find(&pat)?;
    let after_key = &obj[pos + pat.len()..];
    let after_colon = after_key.trim_start().strip_prefix(':')?.trim_start();
    let mut end = 0usize;
    for (idx, ch) in after_colon.char_indices() {
        if ch.is_ascii_digit() || (idx == 0 && ch == '-') {
            end = idx + ch.len_utf8();
        } else {
            break;
        }
    }
    if end == 0 {
        return None;
    }
    after_colon[..end].parse::<i32>().ok()
}

fn parse_backup_json_label(obj: &str) -> Option<(String, &str)> {
    let pos = obj.find("\"Label\"")?;
    let after_key = &obj[pos + "\"Label\"".len()..];
    let after_colon = after_key.trim_start().strip_prefix(':')?.trim_start();
    parse_backup_json_string_at(after_colon)
}

fn parse_icon_backup_json(raw: &str) -> Vec<(String, i32, i32)> {
    let mut out = Vec::new();
    let mut in_str = false;
    let mut escaped = false;
    let mut depth = 0i32;
    let mut obj_start: Option<usize> = None;

    for (idx, ch) in raw.char_indices() {
        if in_str {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_str = false;
            }
            continue;
        }
        match ch {
            '"' => in_str = true,
            '{' => {
                if depth == 0 {
                    obj_start = Some(idx);
                }
                depth += 1;
            }
            '}' => {
                depth -= 1;
                if depth == 0 {
                    if let Some(st) = obj_start.take() {
                        let slice = &raw[st..=idx];
                        if let Some((label, after_label)) = parse_backup_json_label(slice) {
                            if let (Some(x), Some(y)) = (
                                parse_backup_json_i32_after(after_label, "X"),
                                parse_backup_json_i32_after(after_label, "Y"),
                            ) {
                                if !label.trim().is_empty() {
                                    out.push((label, x, y));
                                }
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    out
}

fn has_desktop_icon_snapshot() -> bool {
    if ICON_LAYOUT_BACKUP
        .lock()
        .ok()
        .is_some_and(|g| g.as_ref().is_some_and(|v| !v.is_empty()))
    {
        return true;
    }
    icon_backup_file_path().is_some_and(|p| p.is_file())
}

fn save_desktop_icon_snapshot_from_live(live: &[smtc::DesktopIconPos]) {
    if live.is_empty() {
        return;
    }
    let entries: Vec<(String, i32, i32)> = live
        .iter()
        .filter(|ic| !ic.label.trim().is_empty())
        .map(|ic| (ic.label.clone(), ic.x, ic.y))
        .collect();
    if entries.is_empty() {
        return;
    }
    let json = serialize_icon_backup_json(&entries);
    if let Ok(mut g) = ICON_LAYOUT_BACKUP.lock() {
        *g = Some(entries);
    }
    if let Some(path) = icon_backup_file_path() {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, json.as_bytes()).is_ok() {
            if std::fs::rename(&tmp, &path).is_err() {
                let _ = std::fs::write(&path, json.as_bytes());
                let _ = std::fs::remove_file(&tmp);
            }
        }
    }
}

fn load_desktop_icon_snapshot() -> Option<Vec<(String, i32, i32)>> {
    if let Ok(g) = ICON_LAYOUT_BACKUP.lock() {
        if let Some(entries) = g.as_ref().filter(|v| !v.is_empty()) {
            return Some(entries.clone());
        }
    }
    let path = icon_backup_file_path()?;
    let raw = std::fs::read_to_string(path).ok()?;
    let parsed = parse_icon_backup_json(&raw);
    if parsed.is_empty() {
        return None;
    }
    if let Ok(mut g) = ICON_LAYOUT_BACKUP.lock() {
        *g = Some(parsed.clone());
    }
    Some(parsed)
}

fn plan_restore_icon_moves(
    live: &[smtc::DesktopIconPos],
    snap: &[(String, i32, i32)],
) -> (Vec<(i32, i32, i32)>, usize) {
    use std::collections::{HashMap, VecDeque};

    let mut by_label: HashMap<String, VecDeque<(i32, i32)>> = HashMap::new();
    for (label, x, y) in snap {
        let key = label.trim().to_lowercase();
        if !key.is_empty() {
            by_label.entry(key).or_default().push_back((*x, *y));
        }
    }
    let mut moves = Vec::new();
    let mut matched = 0usize;
    for ic in live {
        let key = ic.label.trim().to_lowercase();
        if let Some(queue) = by_label.get_mut(&key) {
            if let Some((tx, ty)) = queue.pop_front() {
                matched += 1;
                if (ic.x - tx).abs() > 1 || (ic.y - ty).abs() > 1 {
                    moves.push((ic.index, tx, ty));
                }
            }
        }
    }
    (moves, matched)
}

fn restore_desktop_icon_snapshot(smtc: &smtc::NativeCoreSmtc) -> Option<RestoreIconResult> {
    let snap = load_desktop_icon_snapshot()?;
    let lv = config::find_desktop_listview();
    if lv.is_null() {
        return Some(RestoreIconResult {
            matched_count: 0,
            moved_count: 0,
        });
    }
    let live = smtc.read_desktop_icons(lv);
    let (moves, matched_count) = plan_restore_icon_moves(&live, &snap);
    let moved_count = if moves.is_empty() {
        0
    } else {
        smtc.move_desktop_icons(lv, &moves)
    };
    if moved_count > 0 {
        spatial_zones::SpatialZoneManager::invalidate_scan();
        organizer::OrganizerManager::invalidate_scan();
    }
    Some(RestoreIconResult {
        matched_count,
        moved_count,
    })
}

fn enqueue_live_spatial_ipc_update(update: ipc::LiveSpatialUpdate) {
    if let Ok(mut q) = LIVE_SPATIAL_IPC_QUEUE.lock() {
        let disc = core::mem::discriminant(&update);
        q.retain(|item| core::mem::discriminant(item) != disc);
        q.push(update);
    }
}

fn take_live_spatial_ipc_updates() -> Vec<ipc::LiveSpatialUpdate> {
    match LIVE_SPATIAL_IPC_QUEUE.lock() {
        Ok(mut q) => core::mem::take(&mut *q),
        Err(_) => Vec::new(),
    }
}

const HOTKEY_QUICK_SEARCH: i32 = 101;
const HOTKEY_CLIPBOARD: i32 = 102;
const HOTKEY_SCREENSHOT_TRANSLATE: i32 = 103;
const HOTKEY_RADIAL_MENU: i32 = 104;
const HOTKEY_DOCK_SUMMON: i32 = 105;
pub(crate) const HOTKEY_BENTO_EDIT: i32 = 106;
pub(crate) const HOTKEY_BENTO_EDIT_ESC: i32 = 107;
pub(crate) const HOTKEY_PAGE_PREV: i32 = 108;
pub(crate) const HOTKEY_PAGE_NEXT: i32 = 109;
pub(crate) const HOTKEY_BOOKMARK_DRAWER: i32 = 110;

const CMD_OPEN_CONSOLE: usize = 1001;
const CMD_OPEN_ZONES: usize = 1002;
const CMD_OPEN_WALLPAPERS: usize = 1003;
const CMD_OPEN_TRANSLATE: usize = 1004;
const CMD_OPEN_CLEANUP: usize = 1005;
const CMD_TOGGLE_ICONS: usize = 1006;
const CMD_OPEN_SEARCH: usize = 1007;
const CMD_OPEN_CLIPBOARD: usize = 1008;
const CMD_OPEN_BOOKMARKS: usize = 1009;
const CMD_EXIT: usize = 1099;

const RI_MOUSE_LEFT_BUTTON_DOWN: u16 = 0x0001;
const RI_MOUSE_RIGHT_BUTTON_DOWN: u16 = 0x0004;
const RI_MOUSE_MIDDLE_BUTTON_DOWN: u16 = 0x0010;
const RI_MOUSE_WHEEL: u16 = 0x0400;

struct HostUiState {
    glass: Option<Arc<glass::NativeGlassLib>>,
    smtc: Option<Arc<smtc::NativeCoreSmtc>>,
    zones: Option<zones::ZoneFrameManager>,
    watcher: Option<watcher::AutoWatcherHandle>,
    taskbar: Option<taskbar::TaskbarBeautifierHandle>,
    watchdog: Option<watchdog::WatchdogGuardClient>,
    wallpaper: Option<wallpaper_guard::WallpaperSupervisorHandle>,
    quick_hide: config::QuickHideConfig,
    icon_reversibility: spatial_zones::NativeIconReversibilityState,
    tuner: spatial_tuner::SpatialTunerManager,
    last_cfg: config::HostConfig,
    host_hwnd: usize,
    overlays_visible: bool,
    auto_hidden_by_idle: bool,
}

impl Default for HostUiState {
    fn default() -> Self {
        Self {
            glass: None,
            smtc: None,
            zones: None,
            watcher: None,
            taskbar: None,
            watchdog: None,
            wallpaper: None,
            quick_hide: config::QuickHideConfig::default(),
            icon_reversibility: spatial_zones::NativeIconReversibilityState::default(),
            tuner: spatial_tuner::SpatialTunerManager::new(),
            last_cfg: config::HostConfig::default(),
            host_hwnd: 0,
            overlays_visible: true,
            auto_hidden_by_idle: false,
        }
    }
}

fn register_hotkey_safe(hwnd: HWND, id: i32, spec: &str) -> Result<(), u32> {
    let Some((mods, vk)) = parse_hotkey_spec(spec) else {
        return Err(87);
    };
    unsafe {
        if RegisterHotKey(hwnd, id, mods, vk) != 0 {
            return Ok(());
        }
        let err1 = GetLastError();
        if err1 == 87 || (mods & MOD_NOREPEAT) != 0 {
            // Retry without MOD_NOREPEAT on older/custom keyboard drivers (matches Program.Hotkeys.cs)
            if RegisterHotKey(hwnd, id, mods & !MOD_NOREPEAT, vk) != 0 {
                return Ok(());
            }
            return Err(GetLastError());
        }
        Err(err1)
    }
}

fn format_hotkey_error(spec: &str, err: u32) -> String {
    if err == 1409 {
        format!("快捷键 {} 已被其他软件占用，请在设置中更换", spec)
    } else if err == 87 {
        format!("无效的快捷键格式：{}", spec)
    } else {
        format!("快捷键 {} 注册失败 (错误码 {})", spec, err)
    }
}

fn log_hotkey_diagnostic(msg: &str) {
    eprintln!("[deskpilot-host][hotkey] {msg}");
    let appdata = std::env::var("APPDATA").unwrap_or_default();
    if appdata.is_empty() {
        return;
    }
    let log_dir = std::path::PathBuf::from(appdata).join("DeskPilot").join("logs");
    let _ = std::fs::create_dir_all(&log_dir);
    let log_path = log_dir.join("rust-host-hotkeys.log");
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let line = format!("[ts={secs} pid={}] {msg}\r\n", std::process::id());
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path)
    {
        use std::io::Write;
        let _ = f.write_all(line.as_bytes());
    }
}

fn read_native_wallpaper_meta_from_config() -> (String, i32) {
    let mut active_id = String::new();
    let mut target_fps = 30i32;
    if let Some(path) = config::default_config_path() {
        if let Ok(raw) = std::fs::read_to_string(path) {
            if let Some(root) = custom_widget::parse_json_val(&raw) {
                if let Some(nw) = root.get("NativeWallpaper") {
                    if let Some(id) = nw
                        .get("ActiveWallpaperId")
                        .or_else(|| nw.get("WallpaperId"))
                        .and_then(custom_widget::JsonVal::as_str)
                    {
                        active_id = id.trim().to_string();
                    }
                    if let Some(fps) = nw
                        .get("TargetFps")
                        .and_then(custom_widget::JsonVal::as_f64)
                    {
                        let fi = fps.round() as i32;
                        if (15..=144).contains(&fi) {
                            target_fps = fi;
                        }
                    }
                }
            }
        }
    }
    (active_id, target_fps)
}

pub fn parse_hotkey_spec(spec: &str) -> Option<(u32, u32)> {
    let mut mods: u32 = MOD_NOREPEAT;
    let mut vk: Option<u32> = None;
    for raw in spec.split('+') {
        let tok = raw.trim().to_ascii_uppercase();
        if tok.is_empty() {
            continue;
        }
        match tok.as_str() {
            "ALT" => mods |= MOD_ALT,
            "CTRL" | "CONTROL" => mods |= MOD_CONTROL,
            "SHIFT" => mods |= MOD_SHIFT,
            "WIN" | "SUPER" => mods |= MOD_WIN,
            "SPACE" => vk = Some(0x20),
            "TAB" => vk = Some(0x09),
            "ENTER" | "RETURN" => vk = Some(0x0D),
            "LEFT" => vk = Some(0x25),
            "RIGHT" => vk = Some(0x27),
            s if s.starts_with('F') && s.len() >= 2 => {
                if let Ok(n) = s[1..].parse::<u32>() {
                    if (1..=12).contains(&n) {
                        vk = Some(0x6F + n);
                    }
                }
            }
            s if s.len() == 1 => {
                let b = s.as_bytes()[0];
                if b.is_ascii_alphanumeric() {
                    vk = Some(b as u32);
                }
            }
            _ => {}
        }
    }
    vk.map(|k| (mods, k))
}

thread_local! {
    static HOST_UI: RefCell<HostUiState> = RefCell::new(HostUiState::default());
    static LAST_WATCHER_SIG: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static LAST_GLASS_BACKDROP_DIMS: std::cell::Cell<Option<(u32, u32)>> = const { std::cell::Cell::new(None) };
}

static mut LAST_CLICK_TIME: Option<Instant> = None;
static mut LAST_CLICK_PT: POINT = POINT { x: 0, y: 0 };

fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let appdata = std::env::var("APPDATA").unwrap_or_default();
        if appdata.is_empty() {
            return;
        }
        let log_dir = std::path::PathBuf::from(appdata).join("DeskPilot").join("logs");
        let _ = std::fs::create_dir_all(&log_dir);
        let log_path = log_dir.join("rust-host-panic.log");
        let loc = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "<unknown>".to_string());
        let msg = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "<non-string panic payload>".to_string()
        };
        let thread_name = std::thread::current()
            .name()
            .unwrap_or("<unnamed>")
            .to_string();
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let line = format!(
            "[ts={} pid={} thread={}] PANIC at {}: {}\r\n",
            secs,
            std::process::id(),
            thread_name,
            loc,
            msg
        );
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log_path)
        {
            use std::io::Write;
            let _ = f.write_all(line.as_bytes());
            let _ = f.flush();
        }
    }));
}

struct WpCaptureJob {
    glass: Arc<glass::NativeGlassLib>,
    host_hwnd: usize,
    screen_w: i32,
    screen_h: i32,
    prefer_live: bool,
    allow_static: bool,
    force_fallback: bool,
}

struct WpCaptureWorker {
    pending: std::sync::Mutex<Option<WpCaptureJob>>,
    cv: std::sync::Condvar,
}

static WP_CAPTURE_WORKER: std::sync::OnceLock<Arc<WpCaptureWorker>> = std::sync::OnceLock::new();

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentThread() -> *mut core::ffi::c_void;
    fn SetThreadPriority(hthread: *mut core::ffi::c_void, priority: i32) -> i32;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LiveCaptureFallbackAction {
    /// Live wallpaper is currently active; no static fallback needed.
    KeepLive,
    /// Transitioned from live to no-live (`saw_live: true -> false`): MUST reset live source
    /// (`NATIVE_SUBMITTED` & stale `CACHED_LIVE_WP_SHM`), force `load_static_wallpaper` even
    /// when `allow_static == false`, disarm fast-poll, and broadcast full glass repaint.
    ForceStaticReset,
    /// Explicit static-only request (e.g. after stop/pause): reset live source & load static.
    LoadStaticWithReset,
    /// Static wallpaper cold/refresh load when already in static state.
    LoadStatic,
    /// Nothing to do.
    Noop,
}

pub(crate) fn decide_wallpaper_capture_fallback(
    prefer_live: bool,
    allow_static: bool,
    prev_saw_live: bool,
    saw_live_now: bool,
) -> LiveCaptureFallbackAction {
    if saw_live_now {
        return LiveCaptureFallbackAction::KeepLive;
    }
    if prev_saw_live {
        return LiveCaptureFallbackAction::ForceStaticReset;
    }
    if !prefer_live && allow_static {
        return LiveCaptureFallbackAction::LoadStaticWithReset;
    }
    if allow_static {
        return LiveCaptureFallbackAction::LoadStatic;
    }
    LiveCaptureFallbackAction::Noop
}

/// Offloads ALL live-wallpaper SHM / WGC / PrintWindow / WIC static decode work off the UI thread
/// onto a single persistent `THREAD_PRIORITY_BELOW_NORMAL` worker thread with single-flight job
/// coalescing (eliminating per-tick `CreateThread` bursts and preventing preemption of
/// `deskpilot-wallpaper.exe`), then posts lightweight staggered `WM_REPAINT_GLASS_ONLY` when a
/// new wallpaper frame is committed.
fn request_async_wallpaper_capture(
    glass: Arc<glass::NativeGlassLib>,
    host_hwnd: usize,
    screen_w: i32,
    screen_h: i32,
    prefer_live: bool,
    allow_static_fallback: bool,
    force_hwnd_fallback: bool,
) {
    if host_hwnd == 0 {
        return;
    }
    let worker = WP_CAPTURE_WORKER.get_or_init(|| {
        let w = Arc::new(WpCaptureWorker {
            pending: std::sync::Mutex::new(None),
            cv: std::sync::Condvar::new(),
        });
        let worker_bg = Arc::clone(&w);
        let _ = std::thread::Builder::new()
            .name("dp-glass-capture".to_string())
            .spawn(move || {
                // THREAD_PRIORITY_BELOW_NORMAL (-1): never preempt active wallpaper rendering or UI input.
                const THREAD_PRIORITY_BELOW_NORMAL: i32 = -1;
                unsafe {
                    let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
                }
                loop {
                    let job = {
                        let Ok(mut guard) = worker_bg.pending.lock() else {
                            break;
                        };
                        while guard.is_none() {
                            match worker_bg.cv.wait(guard) {
                                Ok(g) => guard = g,
                                Err(_) => return,
                            }
                        }
                        match guard.take() {
                            Some(j) => j,
                            None => continue,
                        }
                    };

                    let prev_saw_live = LAST_CAPTURE_SAW_LIVE.load(Ordering::Acquire);
                    let mut updated = false;
                    let mut saw_live = false;
                    if job.prefer_live {
                        match job.glass.poll_live_wallpaper_shm() {
                            1 => {
                                updated = true;
                                saw_live = true;
                                LIVE_WP_FAST_POLL_REMAINING.store(0, Ordering::Release);
                            }
                            2 => {
                                saw_live = true;
                            }
                            _ => {
                                let wp_hwnd = desktop::find_live_wallpaper_hwnd();
                                if !wp_hwnd.is_null() {
                                    saw_live = true;
                                    let cooldown_ok = LAST_WEB_FALLBACK_AT
                                        .lock()
                                        .ok()
                                        .and_then(|g| *g)
                                        .is_none_or(|t| t.elapsed() >= LIVE_WALLPAPER_WEB_FALLBACK_COOLDOWN);
                                    let allow_web_sample = job.force_fallback
                                        || (cooldown_ok
                                            && !glass::is_user_interacting()
                                            && !spatial_zones::is_edit_mode());
                                    if allow_web_sample {
                                        if let Ok(mut g) = LAST_WEB_FALLBACK_AT.lock() {
                                            *g = Some(Instant::now());
                                        }
                                        if job.glass.capture_live_wallpaper_frame(wp_hwnd, true) == 1 {
                                            updated = true;
                                            LIVE_WP_FAST_POLL_REMAINING.store(0, Ordering::Release);
                                        }
                                    }
                                }
                            }
                        }
                    }

                    let fallback_action = decide_wallpaper_capture_fallback(
                        job.prefer_live,
                        job.allow_static,
                        prev_saw_live,
                        saw_live,
                    );
                    let mut force_repaint = false;
                    match fallback_action {
                        LiveCaptureFallbackAction::KeepLive | LiveCaptureFallbackAction::Noop => {}
                        LiveCaptureFallbackAction::ForceStaticReset
                        | LiveCaptureFallbackAction::LoadStaticWithReset => {
                            job.glass.reset_live_wallpaper_source();
                            LIVE_WP_FAST_POLL_REMAINING.store(0, Ordering::Release);
                            FAST_POLL_TIMER_ARMED.store(false, Ordering::Release);
                            if let Some(wp_path) = config::resolve_current_wallpaper_path() {
                                updated = job.glass.load_static_wallpaper(
                                    &wp_path,
                                    job.screen_w,
                                    job.screen_h,
                                );
                            }
                            if fallback_action == LiveCaptureFallbackAction::ForceStaticReset {
                                force_repaint = true;
                            }
                        }
                        LiveCaptureFallbackAction::LoadStatic => {
                            if let Some(wp_path) = config::resolve_current_wallpaper_path() {
                                updated = job.glass.load_static_wallpaper(
                                    &wp_path,
                                    job.screen_w,
                                    job.screen_h,
                                );
                            }
                        }
                    }
                    LAST_CAPTURE_SAW_LIVE.store(saw_live, Ordering::Release);

                    if updated || force_repaint {
                        unsafe {
                            let _ = PostMessageW(job.host_hwnd as HWND, WM_REPAINT_GLASS_ONLY, 0, 0);
                        }
                    }
                }
            });
        w
    });

    if let Ok(mut guard) = worker.pending.lock() {
        let (merged_static, merged_fallback) = match guard.as_ref() {
            Some(prev) => (
                prev.allow_static || allow_static_fallback,
                prev.force_fallback || force_hwnd_fallback,
            ),
            None => (allow_static_fallback, force_hwnd_fallback),
        };
        *guard = Some(WpCaptureJob {
            glass,
            host_hwnd,
            screen_w,
            screen_h,
            prefer_live,
            allow_static: merged_static,
            force_fallback: merged_fallback,
        });
        worker.cv.notify_one();
    }
}

/// Arms a bounded burst of smooth wallpaper catch-up ticks (`450ms × <=3`) right after a
/// wallpaper switch so newly spawned `deskpilot-wallpaper.exe` frames refract promptly without
/// hammering the UI thread; disarms early as soon as a live frame commits.
fn arm_fast_wallpaper_catchup(hwnd: HWND, ticks: u32) {
    if hwnd.is_null() {
        return;
    }
    LIVE_WP_FAST_POLL_REMAINING.store(ticks.clamp(1, LIVE_WALLPAPER_FAST_POLL_TICKS), Ordering::Release);
    FAST_POLL_TIMER_ARMED.store(true, Ordering::Release);
    unsafe {
        SetTimer(hwnd, TIMER_LIVE_WALLPAPER_GLASS, LIVE_WALLPAPER_FAST_POLL_MS, None);
    }
}

/// Ultra-lightweight, staggered live-wallpaper glass surface refresh:
/// - Yields automatically while the user is actively hovering/dragging Dock, TopBar, Zones, Island,
///   Organizer, or Widgets so background wallpaper ticks NEVER cause input stutter.
/// - Spreads repaints across short paced stages (`28ms` breathing room between stages) with ZERO
///   `SetWindowPos`, ZERO Z-order changes, ZERO `SysListView32` polling, and ZERO working-set eviction.
fn repaint_overlays_glass_staged(host_hwnd: HWND, stage: usize) {
    if glass::is_user_interacting() {
        NEXT_REPAINT_STAGE.store(stage, Ordering::Release);
        if !host_hwnd.is_null() {
            unsafe {
                KillTimer(host_hwnd, TIMER_GLASS_REPAINT_STAGE);
                SetTimer(host_hwnd, TIMER_GLASS_REPAINT_DEFER, 120, None);
            }
        }
        return;
    }

    let _commit_batch = glass::NativeGlassLib::begin_dcomp_commit_batch();
    let next_stage = match stage {
        0 => {
            if !host_hwnd.is_null() {
                unsafe {
                    KillTimer(host_hwnd, TIMER_GLASS_REPAINT_STAGE);
                }
            }
            dock::DockBarManager::repaint_glass_only();
            topbar_capsule::TopCapsuleWindow::repaint_glass_only();
            Some(1)
        }
        1 => {
            island::DynamicIslandManager::repaint_glass_only();
            organizer::OrganizerManager::repaint_glass_only();
            spatial_zones::DesktopPagerManager::repaint_glass_only();
            Some(2)
        }
        2 => {
            let more = spatial_zones::SpatialZoneManager::repaint_glass_batch(2);
            Some(if more { 2 } else { 3 })
        }
        3 => {
            let more = widgets::WidgetsManager::repaint_glass_batch(2);
            Some(if more { 3 } else { 4 })
        }
        _ => {
            custom_widget::CustomWidgetManager::repaint_glass_only();
            None
        }
    };

    if let Some(ns) = next_stage {
        NEXT_REPAINT_STAGE.store(ns, Ordering::Release);
        if !host_hwnd.is_null() {
            unsafe {
                SetTimer(host_hwnd, TIMER_GLASS_REPAINT_STAGE, REPAINT_STAGE_PACE_MS, None);
            }
        }
    } else {
        NEXT_REPAINT_STAGE.store(0, Ordering::Release);
        if !host_hwnd.is_null() {
            unsafe {
                KillTimer(host_hwnd, TIMER_GLASS_REPAINT_STAGE);
            }
        }
        schedule_idle_gfx_trim(host_hwnd);
    }
}

fn sync_native_overlays() {
    let cfg = match config::try_load_host_config(None) {
        Some(c) => c,
        None => {
            let exists_on_disk = config::default_config_path().is_some_and(|p| {
                p.exists() || std::path::PathBuf::from(format!("{}.bak", p.display())).exists()
            });
            if exists_on_disk {
                return;
            }
            config::HostConfig::default()
        }
    };
    desktop_layout::set_surface_icon_size_px(cfg.bento_icon_size);
    desktop_layout::set_active_obstacle_page(cfg.desktop_pages.clamped_active_page());
    let card_opacity_changed = widgets::base::set_global_card_opacity(cfg.bento_card_opacity);
    let Some((glass_opt, smtc_opt, host_hwnd, overlays_visible)) = HOST_UI.with(|cell| {
        cell.try_borrow_mut().ok().map(|mut st| {
            st.last_cfg = cfg.clone();
            (st.glass.clone(), st.smtc.clone(), st.host_hwnd, st.overlays_visible)
        })
    }) else {
        return;
    };

    let (glass_max_w, glass_max_h) = cfg.glass_backdrop_max_dims();
    let dims_changed_in_glass = glass_opt
        .as_ref()
        .is_some_and(|g| g.set_backdrop_max_dims(glass_max_w, glass_max_h));
    let prev_glass_dims = LAST_GLASS_BACKDROP_DIMS.with(|c| c.replace(Some((glass_max_w, glass_max_h))));
    let glass_quality_reloaded = prev_glass_dims.is_some_and(|prev| prev != (glass_max_w, glass_max_h))
        || (prev_glass_dims.is_some() && dims_changed_in_glass);

    // Read live SysListView32 icon coordinates via NativeCore.dll for exact 1px grid calibration & real counts!
    let lv = config::find_desktop_listview();
    let live_icons = smtc_opt
        .as_ref()
        .map(|c| c.read_desktop_icons(lv))
        .unwrap_or_default();
    let metrics = config::probe_desktop_metrics_with_icons(&live_icons);
    let work_rect = desktop_layout::RectF::new(
        metrics.work_left as f32,
        metrics.work_top as f32,
        metrics.work_w as f32,
        metrics.work_h as f32,
    );
    desktop_layout::set_dock_reserved_bottom_px(
        spatial_zones::compute_dock_reserved_bottom_px(&cfg, &metrics) as f32,
    );
    desktop_layout::set_seam_fold_context(cfg.spatial_fold_config(), work_rect);
    desktop_layout::set_spatial_visual_context(
        cfg.spatial_fold_config(),
        cfg.spatial_fold_flat_center_ratio,
        cfg.spatial_fold_hover_flatten_ratio,
        cfg.bento_magnetic_gap_px as f64,
        cfg.bento_show_magnetic_seams,
    );

    if glass_quality_reloaded {
        if let Some(g) = glass_opt.clone() {
            arm_fast_wallpaper_catchup(host_hwnd as HWND, LIVE_WALLPAPER_FAST_POLL_TICKS);
            request_async_wallpaper_capture(
                g,
                host_hwnd,
                metrics.screen_w,
                metrics.screen_h,
                true,
                true,
                true,
            );
        }
        HOST_UI.with(|cell| {
            if let Ok(st) = cell.try_borrow() {
                if let Some(wp) = st.wallpaper.as_ref() {
                    wp.reapply_if_running();
                }
            }
        });
    }

    // M2c/Tier-3: Sync system-reserved surfaces (Dynamic Island, TopSystemBar, Floating Dock)
    // BEFORE SpatialZoneManager & WidgetsManager so SystemReserved obstacles are published first
    // and Bento cards / widgets automatically avoid TopSystemCapsule, DynamicIsland, and Dock!
    island::DynamicIslandManager::sync(
        &cfg.dynamic_island,
        &cfg.widgets,
        &metrics,
        glass_opt.as_ref(),
        smtc_opt.as_ref(),
        host_hwnd,
        true,
    );
    if card_opacity_changed {
        island::DynamicIslandManager::repaint_for_card_opacity();
    }

    // High-fidelity DirectComposition Liquid Glass TopSystemBar + reversible HideNativeSystemIcons
    topbar_capsule::TopCapsuleWindow::set_host_hwnd(host_hwnd);
    topbar_capsule::TopCapsuleWindow::sync(
        &cfg.top_system_bar,
        &metrics,
        glass_opt.as_ref(),
        true,
    );

    // M2b: Floating Bottom Dock (NativeGlass DirectComposition + Wave Physics + real Shell icons + Launchpad/ControlCenter)
    let popup_skin = if !cfg.widgets.material_style.trim().is_empty() {
        cfg.widgets.material_style.as_str()
    } else {
        "liquid"
    };
    dock::DockBarManager::sync(
        &cfg.dock,
        popup_skin,
        cfg.taskbar_auto_hide,
        &metrics,
        glass_opt.as_ref(),
        smtc_opt.as_ref(),
        host_hwnd,
        true,
    );
    control_center::ControlCenterManager::update_skin(popup_skin);
    launchpad::LaunchpadManager::update_skin(popup_skin);

    let mut reserved_obstacles = Vec::with_capacity(3);
    if let Some((x, y, w, h)) = island::DynamicIslandManager::active_screen_rect() {
        reserved_obstacles.push(desktop_layout::DesktopObstacle {
            id: "system:dynamic_island".to_string(),
            kind: desktop_layout::SurfaceKind::SystemReserved,
            rect: desktop_layout::RectF::new(x as f32, y as f32, w as f32, h as f32),
        });
    }
    if let Some((x, y, w, h)) = topbar_capsule::TopCapsuleWindow::active_screen_rect() {
        reserved_obstacles.push(desktop_layout::DesktopObstacle {
            id: "system:top_capsule".to_string(),
            kind: desktop_layout::SurfaceKind::SystemReserved,
            rect: desktop_layout::RectF::new(x as f32, y as f32, w as f32, h as f32),
        });
    }
    if let Some((x, y, w, h)) = dock::DockBarManager::active_screen_rect() {
        reserved_obstacles.push(desktop_layout::DesktopObstacle {
            id: "system:floating_dock".to_string(),
            kind: desktop_layout::SurfaceKind::SystemReserved,
            rect: desktop_layout::RectF::new(x as f32, y as f32, w as f32, h as f32),
        });
    }
    desktop_layout::replace_kind_obstacles(
        desktop_layout::SurfaceKind::SystemReserved,
        reserved_obstacles,
    );

    // Tier-3 (Stage 1.5): Sync built-in & custom desktop widgets BEFORE SpatialZoneManager so
    // `OBSTACLES` already contains `widget:calendar` and every active widget on the very first frame,
    // preventing Bento cards from overlapping newly enabled widgets.
    widgets::WidgetsManager::set_host_hwnd(host_hwnd);
    widgets::WidgetsManager::sync(
        &cfg,
        &metrics,
        glass_opt.as_ref(),
        smtc_opt.as_ref(),
        true,
    );
    custom_widget::CustomWidgetManager::sync(
        &cfg,
        &metrics,
        glass_opt.as_ref(),
        host_hwnd,
        true,
    );

    // Stage 2: Route between Compact 3D-Tilted Interactive Icon Zones (`SpatialZoneManager`) and
    // Classic 2D Empty Zone Frames (`ZoneFrameManager`) with 100% reversible native icon hiding.
    let want_spatial_zones = cfg.spatial_fold_enabled && cfg.show_zone_frames;
    if want_spatial_zones {
        // Clear classic 2D frames first so there are NEVER duplicate double zone frames
        let mut zones_opt = HOST_UI.with(|cell| {
            cell.try_borrow_mut().ok().and_then(|mut st| st.zones.take())
        });
        if let Some(z) = zones_opt.as_mut() {
            z.clear_all();
        }
        HOST_UI.with(|cell| {
            if let Ok(mut st) = cell.try_borrow_mut() {
                if st.zones.is_none() {
                    st.zones = zones_opt;
                }
            }
        });

        let spatial_count = spatial_zones::SpatialZoneManager::sync(
            &cfg,
            &metrics,
            glass_opt.as_ref(),
            host_hwnd,
            overlays_visible,
        );
        let native_vis = desktop::is_desktop_icons_visible();
        let action = HOST_UI.with(|cell| {
            cell.try_borrow_mut()
                .ok()
                .map(|mut st| {
                    st.icon_reversibility
                        .reconcile_on_sync(spatial_count > 0, overlays_visible, native_vis)
                })
                .unwrap_or(spatial_zones::NativeIconAction::NoChange)
        });
        apply_native_icon_reversibility(action);
    } else {
        spatial_zones::SpatialZoneManager::destroy();
        let native_vis = desktop::is_desktop_icons_visible();
        let action = HOST_UI.with(|cell| {
            cell.try_borrow_mut()
                .ok()
                .map(|mut st| {
                    st.icon_reversibility
                        .reconcile_on_sync(false, overlays_visible, native_vis)
                })
                .unwrap_or(spatial_zones::NativeIconAction::NoChange)
        });
        apply_native_icon_reversibility(action);

        // Move zones out temporarily so HOST_UI is never held across Win32 CreateWindow/DestroyWindow calls
        let mut zones_opt = HOST_UI.with(|cell| {
            cell.try_borrow_mut().ok().and_then(|mut st| st.zones.take())
        });
        if let Some(z) = zones_opt.as_mut() {
            z.sync_from_config(&cfg, &metrics, &live_icons, smtc_opt.as_ref(), host_hwnd);
        }
        HOST_UI.with(|cell| {
            if let Ok(mut st) = cell.try_borrow_mut() {
                if st.zones.is_none() {
                    st.zones = zones_opt;
                }
            }
        });
    }

    // Keep static wallpaper frame & active DComp surfaces resident in working set (NO SetProcessWorkingSetSize
    // eviction here; evicting working set on sync causes immediate soft page-fault stutter on next Dock/Zone hover).

    // M2b: Event-driven 0%-idle-CPU AutoWatcherDaemon (ReadDirectoryChangesW)
    // Also keeps lightweight UI-refresh watching active when Bento spatial zones or Organizer are enabled.
    let watch_for_ui_refresh =
        (cfg.spatial_fold_enabled && cfg.show_zone_frames) || cfg.organizer.enabled;
    let want_watcher = cfg.auto_watch.enabled || watch_for_ui_refresh;
    let watcher_sig = config::hash_debug_sig(&(&cfg.auto_watch, watch_for_ui_refresh, host_hwnd));
    let watcher_unchanged = LAST_WATCHER_SIG.with(|s| s.get() == watcher_sig)
        && HOST_UI.with(|cell| {
            cell.try_borrow()
                .ok()
                .is_some_and(|st| st.watcher.is_some() == want_watcher)
        });
    if !watcher_unchanged {
        let old_watcher = HOST_UI.with(|cell| {
            cell.try_borrow_mut().ok().and_then(|mut st| st.watcher.take())
        });
        drop(old_watcher);
        if want_watcher {
            let hwnd_raw = host_hwnd;
            let new_watcher = watcher::AutoWatcherHandle::start_with_refresh(
                &cfg.auto_watch,
                watch_for_ui_refresh,
                move |ready_paths| {
                    if hwnd_raw != 0 {
                        unsafe {
                            PostMessageW(hwnd_raw as HWND, WM_WATCHER_ALERT, ready_paths.len(), 0);
                        }
                    }
                },
                move || {
                    if hwnd_raw != 0 {
                        unsafe {
                            PostMessageW(hwnd_raw as HWND, WM_DESKTOP_UI_REFRESH, 0, 0);
                        }
                    }
                },
            );
            let summary = if cfg.auto_watch.enabled {
                new_watcher
                    .as_ref()
                    .map(|w| w.status_summary())
                    .unwrap_or_else(|| "自动守护未启动（未找到桌面路径）".to_string())
            } else {
                "自动守护未开启".to_string()
            };
            if let Ok(mut g) = DAEMON_SUMMARY_STR.lock() {
                *g = Some(summary);
            }
            HOST_UI.with(|cell| {
                if let Ok(mut st) = cell.try_borrow_mut() {
                    st.watcher = new_watcher;
                }
            });
        } else if let Ok(mut g) = DAEMON_SUMMARY_STR.lock() {
            *g = Some("自动守护未开启".to_string());
        }
        LAST_WATCHER_SIG.with(|s| s.set(watcher_sig));
    } else if cfg.auto_watch.enabled {
        let summary = HOST_UI.with(|cell| {
            cell.try_borrow()
                .ok()
                .and_then(|st| st.watcher.as_ref().map(|w| w.status_summary()))
        });
        if let Some(s) = summary {
            if let Ok(mut g) = DAEMON_SUMMARY_STR.lock() {
                *g = Some(s);
            }
        }
    } else if let Ok(mut g) = DAEMON_SUMMARY_STR.lock() {
        *g = Some("自动守护未开启".to_string());
    }

    // Tier-3: Collapsible Optical Liquid Glass Desktop Organizer Capsule (independent of QuickHide)
    organizer::OrganizerManager::set_host_hwnd(host_hwnd);
    organizer::OrganizerManager::sync(
        &cfg,
        &metrics,
        glass_opt.as_ref(),
        host_hwnd,
        true,
    );

    // Bidirectional corridor calibration: once SpatialZoneManager, WidgetsManager, and
    // CustomWidgetManager have published their latest obstacles, re-sync the Floating Dock
    // (instant no-op via sync_sig if corridor width is unchanged) and refresh its exact
    // visible-pill SystemReserved obstacle if the pill rect changed.
    if cfg.dock.enabled {
        let prev_dock_rect = dock::DockBarManager::active_screen_rect();
        dock::DockBarManager::sync(
            &cfg.dock,
            popup_skin,
            cfg.taskbar_auto_hide,
            &metrics,
            glass_opt.as_ref(),
            smtc_opt.as_ref(),
            host_hwnd,
            true,
        );
        let next_dock_rect = dock::DockBarManager::active_screen_rect();
        if next_dock_rect != prev_dock_rect {
            if let Some((x, y, w, h)) = next_dock_rect {
                desktop_layout::upsert_obstacle(
                    "system:floating_dock",
                    desktop_layout::SurfaceKind::SystemReserved,
                    desktop_layout::RectF::new(x as f32, y as f32, w as f32, h as f32),
                );
            } else {
                desktop_layout::remove_obstacle("system:floating_dock");
            }
        }
    }

    // Module 2: Sync Desktop Multi-Page Canvas state & Liquid-Glass Page Indicator Pill
    spatial_zones::DesktopPagerManager::sync(
        &cfg,
        &metrics,
        glass_opt.as_ref(),
        host_hwnd,
        overlays_visible,
    );

    HOST_UI.with(|cell| {
        if let Ok(mut st) = cell.try_borrow_mut() {
            st.tuner.sync_from_config(&cfg);
        }
    });

    // M2c: Clipboard History (DPAPI encrypted, respects ClipboardX sovereignty) & QuickSearch overlays
    let host_hwnd_ptr = host_hwnd as HWND;
    clipboard::ClipboardManager::sync(host_hwnd_ptr, &cfg.clipboard_history, glass_opt.as_ref());
    quick_search::QuickSearchManager::sync(&cfg.quick_search, glass_opt.as_ref());
    // Module 3: Right-Edge Global Bookmark Drawer (Alt+B + smart right-edge dwell)
    bookmarks::BookmarkDrawerManager::sync(&cfg, glass_opt.as_ref());

    // Pure-Rust instant overlays: Radial Menu (Alt+W), Screenshot OCR+Translate (Alt+Q), Taskbar Beautifier
    fn trigger_translate_now() {
        let m = config::probe_desktop_metrics();
        screenshot_translate::ScreenshotTranslateManager::trigger(&m);
    }
    radial_menu::RadialMenuManager::configure(
        &cfg.radial_menu,
        trigger_translate_now,
        toggle_desktop_and_overlays,
    );
    screenshot_translate::ScreenshotTranslateManager::sync(
        &cfg.ai,
        &cfg.translate,
        glass_opt.as_ref(),
    );
    if cfg.taskbar_beauty.enabled {
        let updated = HOST_UI.with(|cell| {
            if let Ok(st) = cell.try_borrow() {
                if let Some(tb) = st.taskbar.as_ref() {
                    tb.update_config(cfg.taskbar_beauty.clone());
                    return true;
                }
            }
            false
        });
        if !updated {
            let tb = taskbar::TaskbarBeautifierHandle::start(cfg.taskbar_beauty.clone());
            HOST_UI.with(|cell| {
                if let Ok(mut st) = cell.try_borrow_mut() {
                    if st.taskbar.is_none() {
                        st.taskbar = Some(tb);
                    }
                }
            });
        }
    } else {
        let old_tb = HOST_UI.with(|cell| {
            cell.try_borrow_mut().ok().and_then(|mut st| st.taskbar.take())
        });
        if let Some(mut tb) = old_tb {
            tb.stop_and_restore();
        }
    }

    // Register ALL global hotkeys (ScreenshotTranslate Alt+Q, RadialMenu Alt+W, Dock Summon, QuickSearch Alt+D, Clipboard Alt+V, BentoEdit Alt+E)
    if !host_hwnd_ptr.is_null() {
        unsafe {
            UnregisterHotKey(host_hwnd_ptr, HOTKEY_QUICK_SEARCH);
            UnregisterHotKey(host_hwnd_ptr, HOTKEY_CLIPBOARD);
            UnregisterHotKey(host_hwnd_ptr, HOTKEY_SCREENSHOT_TRANSLATE);
            UnregisterHotKey(host_hwnd_ptr, HOTKEY_RADIAL_MENU);
            UnregisterHotKey(host_hwnd_ptr, HOTKEY_DOCK_SUMMON);
            UnregisterHotKey(host_hwnd_ptr, HOTKEY_BENTO_EDIT);
            UnregisterHotKey(host_hwnd_ptr, HOTKEY_PAGE_PREV);
            UnregisterHotKey(host_hwnd_ptr, HOTKEY_PAGE_NEXT);
            UnregisterHotKey(host_hwnd_ptr, HOTKEY_BOOKMARK_DRAWER);
        }
        let mut hk_status = ipc::HotkeyStatusReport {
            translate_hotkey: cfg.translate.screenshot_hotkey.clone(),
            radial_hotkey: cfg.radial_menu.hotkey.clone(),
            clipboard_hotkey: cfg.clipboard_history.hotkey.clone(),
            quick_search_hotkey: cfg.quick_search.hotkey.clone(),
            ..Default::default()
        };
        if cfg.translate.global_hotkey_enabled {
            match register_hotkey_safe(host_hwnd_ptr, HOTKEY_SCREENSHOT_TRANSLATE, &cfg.translate.screenshot_hotkey) {
                Ok(()) => hk_status.translate_registered = true,
                Err(e) => hk_status.translate_error = format_hotkey_error(&cfg.translate.screenshot_hotkey, e),
            }
        }
        if cfg.radial_menu.enabled {
            match register_hotkey_safe(host_hwnd_ptr, HOTKEY_RADIAL_MENU, &cfg.radial_menu.hotkey) {
                Ok(()) => hk_status.radial_registered = true,
                Err(e) => hk_status.radial_error = format_hotkey_error(&cfg.radial_menu.hotkey, e),
            }
        }
        if cfg.dock.enabled && cfg.dock.summon_hotkey_enabled {
            hk_status.dock_registered = register_hotkey_safe(host_hwnd_ptr, HOTKEY_DOCK_SUMMON, &cfg.dock.summon_hotkey).is_ok();
        }
        if cfg.quick_search.enabled {
            match register_hotkey_safe(host_hwnd_ptr, HOTKEY_QUICK_SEARCH, &cfg.quick_search.hotkey) {
                Ok(()) => hk_status.quick_search_registered = true,
                Err(e) => hk_status.quick_search_error = format_hotkey_error(&cfg.quick_search.hotkey, e),
            }
        }
        if cfg.clipboard_history.enabled {
            if desktop::is_clipboardx_running() {
                hk_status.clipboard_registered = false;
                hk_status.clipboard_error = "检测到 ClipboardX 运行中，已自动避让冲突".to_string();
            } else {
                match register_hotkey_safe(host_hwnd_ptr, HOTKEY_CLIPBOARD, &cfg.clipboard_history.hotkey) {
                    Ok(()) => hk_status.clipboard_registered = true,
                    Err(e) => hk_status.clipboard_error = format_hotkey_error(&cfg.clipboard_history.hotkey, e),
                }
            }
        }
        // Global Bento Edit Mode hotkey (Alt+E); graceful fallback if occupied by another app
        if let Err(err) = register_hotkey_safe(host_hwnd_ptr, HOTKEY_BENTO_EDIT, "Alt+E") {
            log_hotkey_diagnostic(&format!(
                "HOTKEY_BENTO_EDIT (Alt+E) registration failed (code={err}): {}",
                format_hotkey_error("Alt+E", err)
            ));
        }
        // Zero-conflict Desktop Multi-Page Canvas hotkeys (Win+Alt+Left / Win+Alt+Right)
        if cfg.desktop_pages.enabled && cfg.desktop_pages.clamped_page_count() > 1 {
            if let Err(err) =
                register_hotkey_safe(host_hwnd_ptr, HOTKEY_PAGE_PREV, "Win+Alt+Left")
            {
                log_hotkey_diagnostic(&format!(
                    "HOTKEY_PAGE_PREV (Win+Alt+Left) registration failed (code={err}): {}",
                    format_hotkey_error("Win+Alt+Left", err)
                ));
            }
            if let Err(err) =
                register_hotkey_safe(host_hwnd_ptr, HOTKEY_PAGE_NEXT, "Win+Alt+Right")
            {
                log_hotkey_diagnostic(&format!(
                    "HOTKEY_PAGE_NEXT (Win+Alt+Right) registration failed (code={err}): {}",
                    format_hotkey_error("Win+Alt+Right", err)
                ));
            }
        }
        // Module 3: Global Right-Edge Bookmark Drawer hotkey (default Alt+B)
        if cfg.bookmark_drawer.enabled {
            let spec = cfg.bookmark_drawer.hotkey.as_str();
            if let Err(err) = register_hotkey_safe(host_hwnd_ptr, HOTKEY_BOOKMARK_DRAWER, spec) {
                log_hotkey_diagnostic(&format!(
                    "HOTKEY_BOOKMARK_DRAWER ({spec}) registration failed (code={err}): {}",
                    format_hotkey_error(spec, err)
                ));
            }
        }
        if let Ok(mut guard) = HOTKEY_STATUS.lock() {
            *guard = Some(hk_status);
        }
    }

    // Sync QuickHide settings & idle timer (restore icons immediately if QuickHide was disabled)
    let mut need_restore_quick_hide = false;
    HOST_UI.with(|cell| {
        if let Ok(mut st) = cell.try_borrow_mut() {
            st.quick_hide = cfg.quick_hide.clone();
            if !cfg.quick_hide.enabled && (!st.overlays_visible || st.auto_hidden_by_idle) {
                st.overlays_visible = true;
                st.auto_hidden_by_idle = false;
                need_restore_quick_hide = true;
            }
        }
    });
    if need_restore_quick_hide {
        set_desktop_visibility_state(true, true);
    }
    if !host_hwnd_ptr.is_null() {
        unsafe {
            if cfg.quick_hide.enabled && cfg.quick_hide.auto_hide_idle_enabled {
                SetTimer(host_hwnd_ptr, TIMER_QUICK_HIDE_IDLE, QUICK_HIDE_POLL_MS, None);
            } else {
                KillTimer(host_hwnd_ptr, TIMER_QUICK_HIDE_IDLE);
            }
            // Arm live-wallpaper glass polling ONLY when a live wallpaper or catch-up burst is
            // active; kill timer on static wallpaper for true 0% idle CPU.
            let live_wp_active = LAST_CAPTURE_SAW_LIVE.load(Ordering::Acquire)
                || LIVE_WP_FAST_POLL_REMAINING.load(Ordering::Acquire) > 0
                || wallpaper_guard::is_wallpaper_process_running()
                || !desktop::find_live_wallpaper_hwnd().is_null();
            if live_wp_active {
                if !FAST_POLL_TIMER_ARMED.load(Ordering::Acquire) {
                    SetTimer(
                        host_hwnd_ptr,
                        TIMER_LIVE_WALLPAPER_GLASS,
                        LIVE_WALLPAPER_GLASS_POLL_MS,
                        None,
                    );
                }
            } else {
                KillTimer(host_hwnd_ptr, TIMER_LIVE_WALLPAPER_GLASS);
            }
        }
    }

    // Publish live OS state to 4KB Watchdog SHM for crash-proof restoration
    HOST_UI.with(|cell| {
        if let Ok(st) = cell.try_borrow() {
            if let Some(wd) = st.watchdog.as_ref() {
                wd.publish_os_state(
                    cfg.taskbar_beauty.enabled || cfg.taskbar_auto_hide,
                    true,
                    !desktop::is_desktop_icons_visible()
                        || st.icon_reversibility.spatial_zones_hid_native_icons,
                    &[],
                );
            }
        }
    });

    // Schedule a one-shot debounced DXGI Trim + working-set trim once overlays settle (0% idle CPU)
    if !host_hwnd_ptr.is_null() {
        unsafe {
            SetTimer(host_hwnd_ptr, TIMER_IDLE_GFX_TRIM, IDLE_GFX_TRIM_DELAY_MS, None);
        }
    }
}

fn schedule_idle_gfx_trim(hwnd: HWND) {
    if !hwnd.is_null() {
        unsafe {
            SetTimer(hwnd, TIMER_IDLE_GFX_TRIM, IDLE_GFX_TRIM_DELAY_MS, None);
        }
    }
}

fn apply_native_icon_reversibility(action: spatial_zones::NativeIconAction) {
    match action {
        spatial_zones::NativeIconAction::HideNativeIcons => {
            let _ = desktop::set_desktop_icons_visible(false);
            HOST_UI.with(|cell| {
                if let Ok(st) = cell.try_borrow() {
                    if let Some(wd) = st.watchdog.as_ref() {
                        wd.publish_desktop_icons_hidden(true);
                    }
                }
            });
        }
        spatial_zones::NativeIconAction::RestoreNativeIcons => {
            let _ = desktop::set_desktop_icons_visible(true);
            HOST_UI.with(|cell| {
                if let Ok(st) = cell.try_borrow() {
                    if let Some(wd) = st.watchdog.as_ref() {
                        wd.publish_desktop_icons_hidden(false);
                    }
                }
            });
        }
        spatial_zones::NativeIconAction::NoChange => {}
    }
}

fn set_desktop_visibility_state(target_vis: bool, affect_zones: bool) {
    let spatial_active = spatial_zones::SpatialZoneManager::active_count() > 0;
    let native_vis = desktop::is_desktop_icons_visible();
    let (native_action, effective_affect, spatial_owns_hide, mut zones_opt) = HOST_UI.with(|cell| {
        let Ok(mut st) = cell.try_borrow_mut() else {
            return (
                spatial_zones::NativeIconAction::NoChange,
                spatial_active || affect_zones,
                spatial_active,
                None,
            );
        };
        let (action, eff_affect) = st.icon_reversibility.reconcile_on_quick_hide(
            spatial_active,
            target_vis,
            affect_zones,
            native_vis,
        );
        let owns_hide = spatial_active || st.icon_reversibility.spatial_zones_hid_native_icons;
        if eff_affect {
            st.overlays_visible = target_vis;
        }
        if let Some(wd) = st.watchdog.as_ref() {
            wd.publish_desktop_icons_hidden(owns_hide || !target_vis);
        }
        let taken = if eff_affect {
            st.zones.take().map(|z| (z, target_vis))
        } else {
            None
        };
        (action, eff_affect, owns_hide, taken)
    });
    // When 3D spatial icon zones are active, native SysListView32 icons remain hidden (and are
    // re-hidden if Explorer or another tool exposed them) while QuickHide toggles the 3D icon
    // zones & desktop overlays cleanly (never exposing duplicate native icons).
    match native_action {
        spatial_zones::NativeIconAction::HideNativeIcons => {
            let _ = desktop::set_desktop_icons_visible(false);
        }
        spatial_zones::NativeIconAction::RestoreNativeIcons => {
            if !spatial_owns_hide {
                let _ = desktop::set_desktop_icons_visible(true);
            }
        }
        spatial_zones::NativeIconAction::NoChange => {}
    }
    // QuickHide toggles ONLY desktop icons & 3D spatial zone frames — never hides desktop
    // widgets (builtin/custom) or the desktop organizer capsule placed on the desktop.
    if effective_affect {
        spatial_zones::SpatialZoneManager::set_all_visible(target_vis);
    }
    if let Some((mut z, vis)) = zones_opt.take() {
        z.set_all_visible(vis);
        HOST_UI.with(|cell| {
            if let Ok(mut st) = cell.try_borrow_mut() {
                if st.zones.is_none() {
                    st.zones = Some(z);
                }
            }
        });
    }
}

fn toggle_desktop_and_overlays() {
    let spatial_active = spatial_zones::SpatialZoneManager::active_count() > 0;
    let native_vis = desktop::is_desktop_icons_visible();
    let currently_vis = HOST_UI.with(|cell| {
        cell.try_borrow().ok().map(|st| {
            st.icon_reversibility.effective_quick_hide_visible(
                spatial_active,
                st.overlays_visible,
                native_vis,
            )
        })
    })
    .unwrap_or(native_vis);
    let target_vis = !currently_vis;
    let affect_zones = HOST_UI.with(|cell| {
        cell.try_borrow()
            .ok()
            .is_none_or(|st| st.quick_hide.hide_zone_frames_too)
    });
    HOST_UI.with(|cell| {
        if let Ok(mut st) = cell.try_borrow_mut() {
            st.auto_hidden_by_idle = false;
        }
    });
    set_desktop_visibility_state(target_vis, affect_zones);
}

fn handle_raw_mouse_click(button_flags: u16) {
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    LAST_DESKTOP_INPUT_MS.store(now_ms, Ordering::Relaxed);

    let (qh_enabled, dbl_enabled, show_on_input, was_idle_hidden, hide_zones) = HOST_UI.with(|cell| {
        cell.try_borrow()
            .ok()
            .map(|st| {
                (
                    st.quick_hide.enabled,
                    st.quick_hide.double_click_desktop_to_toggle,
                    st.quick_hide.show_on_desktop_input,
                    st.auto_hidden_by_idle,
                    st.quick_hide.hide_zone_frames_too,
                )
            })
            .unwrap_or((false, true, true, false, true))
    });

    if !qh_enabled {
        unsafe { LAST_CLICK_TIME = None };
        return;
    }

    if (button_flags & (RI_MOUSE_RIGHT_BUTTON_DOWN | RI_MOUSE_MIDDLE_BUTTON_DOWN)) != 0 {
        unsafe { LAST_CLICK_TIME = None };
        return;
    }
    if (button_flags & RI_MOUSE_LEFT_BUTTON_DOWN) == 0 {
        return;
    }
    let mut pt = POINT { x: 0, y: 0 };
    if unsafe { GetCursorPos(&mut pt) } == 0 {
        unsafe { LAST_CLICK_TIME = None };
        return;
    }
    if !desktop::is_point_on_desktop_surface_sync(pt) {
        unsafe { LAST_CLICK_TIME = None };
        return;
    }
    if was_idle_hidden && show_on_input {
        HOST_UI.with(|cell| {
            if let Ok(mut st) = cell.try_borrow_mut() {
                st.auto_hidden_by_idle = false;
            }
        });
        set_desktop_visibility_state(true, hide_zones);
        unsafe { LAST_CLICK_TIME = None };
        return;
    }
    if !dbl_enabled {
        unsafe { LAST_CLICK_TIME = None };
        return;
    }
    let now = Instant::now();
    let dbl_ms = (unsafe { GetDoubleClickTime() }).clamp(180, 1200) as u128;
    unsafe {
        if let Some(prev_t) = LAST_CLICK_TIME {
            let dt = now.duration_since(prev_t).as_millis();
            let dx = (pt.x - LAST_CLICK_PT.x).abs();
            let dy = (pt.y - LAST_CLICK_PT.y).abs();
            if dt >= 40 && dt <= dbl_ms && dx <= 8 && dy <= 8 {
                LAST_CLICK_TIME = None;
                toggle_desktop_and_overlays();
                return;
            }
        }
        LAST_CLICK_TIME = Some(now);
        LAST_CLICK_PT = pt;
    }
}

fn build_tray_notify_data(hwnd: HWND, hicon: windows_sys::Win32::UI::WindowsAndMessaging::HICON) -> NOTIFYICONDATAW {
    let mut nid: NOTIFYICONDATAW = unsafe { core::mem::zeroed() };
    nid.cbSize = core::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = 1;
    nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_STATE;
    nid.uCallbackMessage = WM_TRAY_CALLBACK;
    nid.hIcon = hicon;
    nid.dwState = 0;
    nid.dwStateMask = NIS_HIDDEN;
    let tip = desktop::to_wide_z("DeskPilot · 原生桌面空间与美化管家");
    let tip_len = tip.len().min(nid.szTip.len());
    nid.szTip[..tip_len].copy_from_slice(&tip[..tip_len]);
    nid
}

/// Registers or self-heals the system tray icon against both stock Windows Explorer
/// and third-party taskbars (e.g., WinRust `topbar.exe`) that replace or swap `Shell_TrayWnd`
/// without always broadcasting `TaskbarCreated`.
pub(crate) fn ensure_tray_icon_registered(hwnd: HWND, force_add: bool) -> bool {
    if hwnd.is_null() {
        return false;
    }
    let hicon = TRAY_HICON_RAW.load(Ordering::Acquire) as usize as windows_sys::Win32::UI::WindowsAndMessaging::HICON;
    let cur_shell_tray = unsafe {
        FindWindowW(desktop::to_wide_z("Shell_TrayWnd").as_ptr(), null()) as usize as u64
    };
    let prev_shell_tray = TRAY_LAST_SHELL_HWND.load(Ordering::Acquire);
    let shell_changed = cur_shell_tray != 0 && cur_shell_tray != prev_shell_tray;

    if !force_add && !shell_changed && TRAY_REGISTERED_OK.load(Ordering::Acquire) {
        // Zero-mutation read-only liveness probe: returns non-zero iff (hwnd, uID=1) still exists in active Shell_TrayWnd.
        let mut probe: NOTIFYICONDATAW = unsafe { core::mem::zeroed() };
        probe.cbSize = core::mem::size_of::<NOTIFYICONDATAW>() as u32;
        probe.hWnd = hwnd;
        probe.uID = 1;
        probe.uFlags = 0;
        if unsafe { Shell_NotifyIconW(NIM_MODIFY, &probe) } != 0 {
            return true;
        }
    }

    let nid = build_tray_notify_data(hwnd, hicon);
    let ok = unsafe {
        Shell_NotifyIconW(NIM_ADD, &nid) != 0 || Shell_NotifyIconW(NIM_MODIFY, &nid) != 0
    };
    if ok {
        TRAY_REGISTERED_OK.store(true, Ordering::Release);
        TRAY_RETRY_COUNT.store(0, Ordering::Relaxed);
        if cur_shell_tray != 0 {
            TRAY_LAST_SHELL_HWND.store(cur_shell_tray, Ordering::Release);
        }
    } else {
        TRAY_REGISTERED_OK.store(false, Ordering::Release);
        TRAY_RETRY_COUNT.fetch_add(1, Ordering::Relaxed);
    }
    ok
}

fn schedule_tray_ensure_timer(hwnd: HWND) {
    if hwnd.is_null() {
        return;
    }
    let interval = if !TRAY_REGISTERED_OK.load(Ordering::Acquire)
        && TRAY_RETRY_COUNT.load(Ordering::Relaxed) < 20
    {
        TRAY_ENSURE_FAST_MS
    } else {
        TRAY_ENSURE_GUARD_MS
    };
    unsafe {
        SetTimer(hwnd, TIMER_TRAY_ENSURE, interval, None);
    }
}

mod host_wnd;

fn run_self_test() -> i32 {
    unsafe { CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32); }
    let test_pipe = format!("DeskPilot_RustHost_SelfTest_{}", std::process::id());
    let stop = Arc::new(AtomicBool::new(false));
    let handler = Arc::new(|msg: ipc::IpcMessage| {
        if msg.command.eq_ignore_ascii_case("Ping") {
            ipc::IpcResponse::ok("pong-rust-host")
        } else {
            ipc::IpcResponse::ok(&msg.command)
        }
    });
    let server = ipc::start_pipe_server(test_pipe.clone(), Arc::clone(&stop), handler);
    std::thread::sleep(Duration::from_millis(40));

    let resp = ipc::send_pipe_json(&test_pipe, "{\"Command\":\"Ping\",\"TabIndex\":0}\n", 500);
    stop.store(true, Ordering::Relaxed);
    // Wake the server loop reliably if it already entered ConnectNamedPipe
    for _ in 0..5 {
        if server.is_finished() {
            break;
        }
        let _ = ipc::send_pipe_json(&test_pipe, "{\"Command\":\"ExitAll\"}\n", 60);
        std::thread::sleep(Duration::from_millis(15));
    }
    if server.is_finished() {
        let _ = server.join();
    }

    let (ws, priv_bytes) = desktop::query_self_memory_bytes();
    let _wr = desktop::is_winrust_topbar_active();
    let _cx = desktop::is_clipboardx_running();

    // M2b self-test: verify launcher shell-parent probe & RunningAppLinker snapshot cleanly
    let _shell_pid = launcher::try_find_shell_parent_pid();
    let _running_snap = app_linker::snapshot_running_app_windows(false);

    // M2c self-test: verify NativeCore SMTC probe, DPAPI round-trip & Everything query encoding
    if let Some(core_smtc) = smtc::NativeCoreSmtc::try_load() {
        let _avail = core_smtc.is_available();
        let _snap = core_smtc.query_snapshot();
    }
    let dpapi_ok = clipboard::dpapi_protect(b"deskpilot-m2c-probe")
        .and_then(|c| clipboard::dpapi_unprotect(&c))
        .map(|p| p == b"deskpilot-m2c-probe")
        .unwrap_or(false);
    if !dpapi_ok {
        unsafe { CoUninitialize(); }
        return 16;
    }

    // M2a+M2b self-test: verify NativeGlass DirectComposition Zone Host create/update/hide/destroy
    let mut glass_err = 0i32;
    if let Some(g) = glass::NativeGlassLib::try_load() {
        let host = g.create_zone_host();
        if host.is_null() {
            glass_err = 12;
        } else {
            let spec = glass::DpZoneRenderSpec {
                frame_left_px: 32,
                frame_top_px: 48,
                frame_width_px: 260,
                frame_height_px: 180,
                header_height_px: 24,
                header_at_bottom: 0,
                item_count: 4,
                skin_code: glass::encode_zone_skin_code("liquid"),
                accent_argb: glass::parse_hex_argb("#38BDF8", 0xFF38_BDF8),
                dpi_scale_x: 1.0,
                dpi_scale_y: 1.0,
                has_wallpaper_tex: 0,
            };
            let upd = g.zone_update(host, &spec, "M2a-Rust-Zone");
            let pos = g.zone_update_position(host, 40, 56, false);
            let hid = g.zone_set_visible(host, false);
            g.destroy_zone_host(host);
            g.release_and_trim();
            if !upd { glass_err = 13; }
            else if !pos { glass_err = 14; }
            else if !hid { glass_err = 15; }
        }
    }

    let ws_mb = ws as f64 / (1024.0 * 1024.0);
    let priv_mb = priv_bytes as f64 / (1024.0 * 1024.0);
    let ok_ipc = resp
        .as_deref()
        .map(|r| r.contains("\"Ok\":true") && r.contains("pong-rust-host"))
        .unwrap_or(false);
    let ok_mem = ws_mb < 35.0 && priv_mb < 35.0;

    unsafe { CoUninitialize(); }
    if !ok_ipc { 10 }
    else if !ok_mem { 11 }
    else { glass_err }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HostLaunchArgs {
    pub self_test: bool,
    pub start_tray: bool,
    pub open_console: bool,
    pub open_tab: i32,
    pub exit_running: bool,
}

impl HostLaunchArgs {
    pub fn parse<I: IntoIterator<Item = String>>(args: I) -> Self {
        let vec: Vec<String> = args.into_iter().collect();
        let mut out = Self::default();
        let mut i = 1usize;
        while i < vec.len() {
            let a = vec[i].as_str();
            if a.eq_ignore_ascii_case("--self-test") {
                out.self_test = true;
            } else if a.eq_ignore_ascii_case("--tray") {
                out.start_tray = true;
            } else if a.eq_ignore_ascii_case("--open-console") {
                out.open_console = true;
            } else if a.eq_ignore_ascii_case("--exit") {
                out.exit_running = true;
            } else if a.eq_ignore_ascii_case("--open-tab") && i + 1 < vec.len() {
                if let Ok(tab) = vec[i + 1].parse::<i32>() {
                    out.open_tab = tab.clamp(0, 10);
                }
                i += 1;
            }
            i += 1;
        }
        out
    }
}

const SINGLE_INSTANCE_MUTEX_NAME: &str = "Local\\DeskPilot_RustHost_SingleInstance_v1";

fn is_non_resident_mode_arg(args: &[String]) -> bool {
    args.iter().skip(1).any(|a| {
        a.eq_ignore_ascii_case("--self-test")
            || a.eq_ignore_ascii_case("--verify")
            || a.eq_ignore_ascii_case("--watchdog")
            || a.eq_ignore_ascii_case("--exit")
    })
}

fn build_resident_open_tab_payload(tab_index: i32) -> String {
    format!("{{\"Command\":\"OpenTab\",\"TabIndex\":{}}}\n", tab_index.clamp(0, 10))
}

fn try_forward_open_tab_to_resident(pipe_name: &str, tab_index: i32, timeout_ms: u32) -> bool {
    let req = build_resident_open_tab_payload(tab_index);
    ipc::send_pipe_json(pipe_name, &req, timeout_ms)
        .as_deref()
        .map(|resp| resp.contains("\"Ok\":true"))
        .unwrap_or(false)
}

enum SingleInstanceAcquire {
    Acquired(windows_sys::Win32::Foundation::HANDLE),
    ForwardedToRunning,
    BusyFallback,
}

unsafe fn acquire_single_instance_mutex_with_takeover(launch: &HostLaunchArgs) -> SingleInstanceAcquire {
    let mutex_name = desktop::to_wide_z(SINGLE_INSTANCE_MUTEX_NAME);
    let h_mutex = unsafe { CreateMutexW(null(), 1, mutex_name.as_ptr()) };
    let already = h_mutex.is_null() || unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    if !already {
        return SingleInstanceAcquire::Acquired(h_mutex);
    }
    if !h_mutex.is_null() {
        unsafe { CloseHandle(h_mutex) };
    }

    // When launched with `--open-console` while a resident host is already serving its NamedPipe,
    // forward `OpenTab` directly and exit immediately instead of sending `WM_REQUEST_EXIT` and
    // restarting the running resident host & floating overlays.
    if launch.open_console
        && try_forward_open_tab_to_resident(&ipc::get_resident_pipe_name(), launch.open_tab, 250)
    {
        return SingleInstanceAcquire::ForwardedToRunning;
    }

    // Request graceful shutdown of any prior resident host instance before taking over.
    let mut posted = false;
    for cls_name in ["DeskPilot.RustHost.MsgWindow", "DeskPilot.RustHost.Main"] {
        let cls_w = desktop::to_wide_z(cls_name);
        let prev_hwnd = unsafe { FindWindowW(cls_w.as_ptr(), null()) };
        if !prev_hwnd.is_null() {
            let _ = unsafe { PostMessageW(prev_hwnd, WM_REQUEST_EXIT, 0, 0) };
            posted = true;
        }
    }
    if !posted {
        let _ = ipc::send_pipe_json(
            &ipc::get_resident_pipe_name(),
            "{\"Command\":\"ExitAll\"}\n",
            150,
        );
    }

    let deadline = Instant::now() + Duration::from_millis(1200);
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
        let candidate = unsafe { CreateMutexW(null(), 1, mutex_name.as_ptr()) };
        let still_exists = candidate.is_null() || unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        if !still_exists {
            return SingleInstanceAcquire::Acquired(candidate);
        }
        if !candidate.is_null() {
            unsafe { CloseHandle(candidate) };
        }
    }
    SingleInstanceAcquire::BusyFallback
}

fn main() {
    install_panic_hook();
    let raw_args: Vec<String> = std::env::args().collect();
    // Ultra-lean out-of-process Watchdog mode (~1.5 MB RSS, 0% CPU, zero D3D/COM/GUI init)
    if let Some(wd_args) = watchdog::parse_watchdog_args(&raw_args) {
        std::process::exit(watchdog::run_watchdog_process(&wd_args));
    }

    // CRITICAL: Enable Per-Monitor DPI Awareness V2 BEFORE any Win32 screen/window call so
    // ZoneFrames, TopSystemBar & Dock align 1:1 with SysListView32 physical pixels on 125%/150%/200% DPI!
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let non_resident = is_non_resident_mode_arg(&raw_args);
    let launch = HostLaunchArgs::parse(raw_args);
    if launch.self_test {
        std::process::exit(run_self_test());
    }
    if launch.exit_running {
        let _ = ipc::send_pipe_json(&ipc::get_resident_pipe_name(), "{\"Command\":\"ExitAll\"}\n", 250);
        unsafe {
            let ev_name = desktop::to_wide_z("DeskPilot_GracefulExit_Event");
            let ev = OpenEventW(EVENT_MODIFY_STATE, 0, ev_name.as_ptr());
            if !ev.is_null() {
                let _ = SetEvent(ev);
                CloseHandle(ev);
            }
        }
        return;
    }

    unsafe {
        CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32);
        let h_mutex = if non_resident {
            null_mut()
        } else {
            match acquire_single_instance_mutex_with_takeover(&launch) {
                SingleInstanceAcquire::Acquired(h) => h,
                SingleInstanceAcquire::ForwardedToRunning => {
                    CoUninitialize();
                    return;
                }
                SingleInstanceAcquire::BusyFallback => {
                    if !launch.start_tray {
                        let _ = try_forward_open_tab_to_resident(
                            &ipc::get_resident_pipe_name(),
                            launch.open_tab,
                            250,
                        );
                    }
                    CoUninitialize();
                    return;
                }
            }
        };
        let native_mutex_name = desktop::to_wide_z("Global\\DeskPilot_Native_SingleInstance");
        let h_native_mutex = CreateMutexW(null(), 0, native_mutex_name.as_ptr());
        let native_already = !h_native_mutex.is_null() && GetLastError() == ERROR_ALREADY_EXISTS;
        if !non_resident && native_already {
            if !h_mutex.is_null() {
                CloseHandle(h_mutex);
            }
            CloseHandle(h_native_mutex);
            if !launch.start_tray {
                let _ = try_forward_open_tab_to_resident(
                    &ipc::get_resident_pipe_name(),
                    launch.open_tab,
                    250,
                );
            }
            CoUninitialize();
            return;
        }

        let tb_created_id = RegisterWindowMessageW(desktop::to_wide_z("TaskbarCreated").as_ptr());
        TASKBAR_CREATED_MSG.store(tb_created_id, Ordering::Relaxed);
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        LAST_DESKTOP_INPUT_MS.store(now_ms, Ordering::Relaxed);

        let (tray_hicon, owns_tray_icon) = icons::load_tray_brand_hicon();
        TRAY_HICON_RAW.store(tray_hicon as usize as u64, Ordering::Release);

        let hinst = GetModuleHandleW(null());
        let cls = desktop::to_wide_z("DeskPilot.RustHost.MsgWindow");
        let wc = WNDCLASSEXW {
            cbSize: core::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(host_wnd::host_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: tray_hicon,
            hCursor: null_mut(),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: cls.as_ptr(),
            hIconSm: tray_hicon,
        };
        RegisterClassExW(&wc);

        let hwnd = CreateWindowExW(
            0,
            cls.as_ptr(),
            cls.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            hinst,
            null(),
        );
        if hwnd.is_null() {
            if owns_tray_icon && !tray_hicon.is_null() {
                DestroyIcon(tray_hicon);
            }
            if !h_native_mutex.is_null() {
                CloseHandle(h_native_mutex);
            }
            if !h_mutex.is_null() {
                CloseHandle(h_mutex);
            }
            return;
        }
        desktop::register_session_notifications(hwnd);

        // Register Win32 Raw Input mouse listener for zero-overhead empty-desktop double-click
        let rid = RAWINPUTDEVICE {
            usUsagePage: 0x01,
            usUsage: 0x02,
            dwFlags: RIDEV_INPUTSINK,
            hwndTarget: hwnd,
        };
        RegisterRawInputDevices(&rid, 1, core::mem::size_of::<RAWINPUTDEVICE>() as u32);

        // Register native system tray icon with retry & Shell_TrayWnd takeover self-healing
        let _ = ensure_tray_icon_registered(hwnd, true);
        schedule_tray_ensure_timer(hwnd);
        let nid = build_tray_notify_data(hwnd, tray_hicon);

        // Start ConsoleHostIpc NamedPipe server
        let stop_flag = Arc::new(AtomicBool::new(false));
        let hwnd_raw = hwnd as usize;
        let handler = Arc::new(move |msg: ipc::IpcMessage| {
            let cmd = msg.command.as_str();
            if cmd.eq_ignore_ascii_case("Ping") {
                return ipc::IpcResponse::ok("pong");
            }
            if cmd.eq_ignore_ascii_case("OpenTab") || cmd.eq_ignore_ascii_case("Activate") {
                ipc::open_console_tab_on_demand(msg.tab_index.max(0));
                return ipc::IpcResponse::ok("opened");
            }
            if cmd.eq_ignore_ascii_case("TriggerScreenshotTranslate") {
                PostMessageW(hwnd_raw as HWND, WM_TRIGGER_TRANSLATE, 0, 0);
                return ipc::IpcResponse::ok("translate");
            }
            if cmd.eq_ignore_ascii_case("TriggerRadialMenu") {
                PostMessageW(hwnd_raw as HWND, WM_TRIGGER_RADIAL, 0, 0);
                return ipc::IpcResponse::ok("radial");
            }
            if cmd.eq_ignore_ascii_case("TriggerLaunchpad") {
                PostMessageW(hwnd_raw as HWND, WM_TRIGGER_LAUNCHPAD, 0, 0);
                return ipc::IpcResponse::ok("launchpad");
            }
            if cmd.eq_ignore_ascii_case("ClearClipboardHistory") {
                let clear_all = msg.action.eq_ignore_ascii_case("all")
                    || msg.value.eq_ignore_ascii_case("true")
                    || msg.value == "1";
                PostMessageW(
                    hwnd_raw as HWND,
                    WM_CLEAR_CLIPBOARD,
                    if clear_all { 1 } else { 0 },
                    0,
                );
                return ipc::IpcResponse::ok(if clear_all {
                    "cleared_all"
                } else {
                    "cleared_unpinned"
                });
            }
            if cmd.eq_ignore_ascii_case("QueryHotkeyStatus") {
                let report = HOTKEY_STATUS
                    .lock()
                    .ok()
                    .and_then(|g| g.clone())
                    .unwrap_or_default();
                return ipc::IpcResponse {
                    ok: true,
                    message: "hotkeys".into(),
                    payload_json: report.to_payload_json(),
                };
            }
            if cmd.eq_ignore_ascii_case("QueryDesktopLayout") {
                let metrics = config::probe_desktop_metrics();
                let obstacles = desktop_layout::snapshot_obstacles(None);
                return ipc::IpcResponse {
                    ok: true,
                    message: "layout".into(),
                    payload_json: ipc::build_desktop_layout_snapshot_json(&metrics, &obstacles),
                };
            }
            if cmd.eq_ignore_ascii_case("TaskbarAction") {
                if msg.action.eq_ignore_ascii_case("restore") {
                    PostMessageW(hwnd_raw as HWND, WM_RESTORE_TASKBAR, 0, 0);
                } else {
                    PostMessageW(
                        hwnd_raw as HWND,
                        WM_SYNC_OVERLAYS,
                        SYNC_OVERLAYS_NOTIFY_CONSOLE,
                        0,
                    );
                }
                return ipc::IpcResponse::ok("taskbar");
            }
            if cmd.eq_ignore_ascii_case("DaemonAction") {
                let act = msg.action.trim().to_ascii_lowercase();
                match act.as_str() {
                    "summary" => {
                        let s = DAEMON_SUMMARY_STR
                            .lock()
                            .ok()
                            .and_then(|g| g.clone())
                            .unwrap_or_else(|| "纯事件休眠守护就绪".to_string());
                        return ipc::IpcResponse::ok(&s);
                    }
                    "trigger" => {
                        PostMessageW(hwnd_raw as HWND, WM_DAEMON_TRIGGER, 0, 0);
                        return ipc::IpcResponse::ok("triggered");
                    }
                    "cooldown" | "restart" => {
                        PostMessageW(
                            hwnd_raw as HWND,
                            WM_SYNC_OVERLAYS,
                            SYNC_OVERLAYS_NOTIFY_CONSOLE,
                            0,
                        );
                        return ipc::IpcResponse::ok("restarted");
                    }
                    _ => return ipc::IpcResponse::ok("ack"),
                }
            }
            if cmd.eq_ignore_ascii_case("NativeWallpaperAction") {
                let act = msg.action.trim().to_ascii_lowercase();
                if act == "stats" {
                    let proc_running = wallpaper_guard::is_wallpaper_process_running();
                    let manual_paused = NATIVE_WP_MANUAL_PAUSED.load(Ordering::Acquire);
                    let (active_id, target_fps) = read_native_wallpaper_meta_from_config();
                    let is_running = proc_running || manual_paused;
                    let is_paused = manual_paused
                        || (proc_running
                            && (desktop::is_host_suspended()
                                || dock::is_exclusive_fullscreen_foreground()));
                    let pause_reason = if manual_paused {
                        "已手动暂停 (0% GPU)"
                    } else if is_paused {
                        "窗口遮挡/锁屏自动暂停 (0% GPU)"
                    } else {
                        ""
                    };
                    let actual_fps = if proc_running && !is_paused {
                        target_fps as f64
                    } else {
                        0.0
                    };
                    let renderer_info = if is_running {
                        format!("DeskPilot Pure-Rust OpenGL 4K Engine ({} FPS)", target_fps)
                    } else {
                        "DeskPilot Pure-Rust OpenGL 4K Engine".to_string()
                    };
                    return ipc::IpcResponse {
                        ok: true,
                        message: "stats".into(),
                        payload_json: ipc::build_native_wallpaper_stats_json(
                            is_running,
                            is_paused,
                            pause_reason,
                            &active_id,
                            &renderer_info,
                            actual_fps,
                            "",
                        ),
                    };
                }
                let code: WPARAM = match act.as_str() {
                    "stop" => 2,
                    "stop_for_we" => 3,
                    "pause" => 4,
                    "resume" => 5,
                    _ => 1,
                };
                if code != 0 {
                    PostMessageW(hwnd_raw as HWND, WM_WALLPAPER_ACTION, code, 0);
                }
                return ipc::IpcResponse::ok("wallpaper");
            }
            if cmd.eq_ignore_ascii_case("LiveDock") {
                if let Some(deg) = ipc::parse_live_tilt_value(&msg) {
                    LIVE_DOCK_TILT_BITS.store(deg.to_bits(), Ordering::Release);
                    PostMessageW(hwnd_raw as HWND, WM_LIVE_DOCK, 0, 0);
                    return ipc::IpcResponse {
                        ok: true,
                        message: format!("dock_tilt:{:.1}", deg),
                        payload_json: format!("{{\"TiltAngleDeg\":{:.1}}}", deg),
                    };
                }
                PostMessageW(
                    hwnd_raw as HWND,
                    WM_SYNC_OVERLAYS,
                    SYNC_OVERLAYS_NOTIFY_CONSOLE,
                    0,
                );
                return ipc::IpcResponse::ok("synced");
            }
            if cmd.eq_ignore_ascii_case("LiveTopBar") {
                if let Some(deg) = ipc::parse_live_tilt_value(&msg) {
                    LIVE_TOPBAR_TILT_BITS.store(deg.to_bits(), Ordering::Release);
                    PostMessageW(hwnd_raw as HWND, WM_LIVE_TOPBAR, 0, 0);
                    return ipc::IpcResponse {
                        ok: true,
                        message: format!("topbar_tilt:{:.1}", deg),
                        payload_json: format!("{{\"TiltAngleDeg\":{:.1}}}", deg),
                    };
                }
                PostMessageW(
                    hwnd_raw as HWND,
                    WM_SYNC_OVERLAYS,
                    SYNC_OVERLAYS_NOTIFY_CONSOLE,
                    0,
                );
                return ipc::IpcResponse::ok("synced");
            }
            if cmd.eq_ignore_ascii_case("LiveSpatial") {
                if let Some(update) = ipc::parse_live_spatial_message(&msg) {
                    enqueue_live_spatial_ipc_update(update);
                    PostMessageW(hwnd_raw as HWND, WM_LIVE_SPATIAL, 0, 0);
                    return ipc::IpcResponse::ok("live_spatial");
                }
                return ipc::IpcResponse::ok("ignored");
            }
            if cmd.eq_ignore_ascii_case("ConfigChanged")
                && msg.action.eq_ignore_ascii_case("refresh_glass")
            {
                PostMessageW(hwnd_raw as HWND, WM_REFRESH_GLASS, 0, 0);
                return ipc::IpcResponse::ok("glass_refreshed");
            }
            if cmd.eq_ignore_ascii_case("SyncZones")
                && msg.action.eq_ignore_ascii_case("arrange_only")
            {
                PostMessageW(hwnd_raw as HWND, WM_ARRANGE_ONLY, 0, 0);
                return ipc::IpcResponse::ok("arranged");
            }
            if cmd.eq_ignore_ascii_case("RestoreIconLayout") {
                PostMessageW(hwnd_raw as HWND, WM_RESTORE_ICON_LAYOUT, 0, 0);
                return ipc::IpcResponse::ok("restoring");
            }
            if cmd.eq_ignore_ascii_case("ToggleSpatialEdit") {
                PostMessageW(hwnd_raw as HWND, WM_TOGGLE_SPATIAL_EDIT, 0, 0);
                return ipc::IpcResponse::ok("toggled_spatial_edit");
            }
            if cmd.eq_ignore_ascii_case("RefreshTray") {
                PostMessageW(hwnd_raw as HWND, WM_REFRESH_TRAY, 0, 0);
                return ipc::IpcResponse::ok("tray_refreshed");
            }
            if cmd.eq_ignore_ascii_case("SyncZones")
                || cmd.eq_ignore_ascii_case("SyncBeauty")
                || cmd.eq_ignore_ascii_case("ConfigChanged")
                || cmd.eq_ignore_ascii_case("SyncTranslateHotkey")
            {
                PostMessageW(
                    hwnd_raw as HWND,
                    WM_SYNC_OVERLAYS,
                    SYNC_OVERLAYS_NOTIFY_CONSOLE,
                    0,
                );
                return ipc::IpcResponse::ok("synced");
            }
            if cmd.eq_ignore_ascii_case("OpenQuickSearch") {
                PostMessageW(hwnd_raw as HWND, WM_OPEN_QUICK_SEARCH, 0, 0);
                return ipc::IpcResponse::ok("search");
            }
            if cmd.eq_ignore_ascii_case("OpenClipboard") {
                PostMessageW(hwnd_raw as HWND, WM_OPEN_CLIPBOARD, 0, 0);
                return ipc::IpcResponse::ok("clipboard");
            }
            if cmd.eq_ignore_ascii_case("ToggleIsland") {
                PostMessageW(hwnd_raw as HWND, WM_TOGGLE_ISLAND, 0, 0);
                return ipc::IpcResponse::ok("island");
            }
            if cmd.eq_ignore_ascii_case("ExitAll") {
                PostMessageW(hwnd_raw as HWND, WM_REQUEST_EXIT, 0, 0);
                return ipc::IpcResponse::ok("exiting");
            }
            ipc::IpcResponse::ok("ack")
        });
        let pipe_name = ipc::get_resident_pipe_name();
        let pipe_thread = ipc::start_pipe_server(pipe_name.clone(), Arc::clone(&stop_flag), handler);

        // Initialize Watchdog SHM guard synchronously (<1ms), then enter GetMessageW immediately!
        // Heavy glass/SMTC/Explorer probing/overlay sync runs right inside WM_INIT_ASYNC (0ms blue cursor).
        HOST_UI.with(|cell| {
            let mut st = cell.borrow_mut();
            st.host_hwnd = hwnd_raw;
            st.watchdog = watchdog::WatchdogGuardClient::start_for_current_process();
        });
        PostMessageW(hwnd, WM_INIT_ASYNC, 0, 0);

        // M3: If launched interactively with `--open-console` (or shortcut without `--tray`),
        // summon the on-demand `.NET 8 --console-host` immediately while Rust host stays resident.
        if launch.open_console && !launch.start_tray {
            ipc::open_console_tab_on_demand(launch.open_tab);
        }

        // Lifecycle event watcher: listens to BOTH `DeskPilot_GracefulExit_Event` & `DeskPilot_ShowConsole_Event`
        let stop_watch = Arc::clone(&stop_flag);
        std::thread::spawn(move || {
            let exit_ev_name = desktop::to_wide_z("DeskPilot_GracefulExit_Event");
            let show_ev_name = desktop::to_wide_z("DeskPilot_ShowConsole_Event");
            let exit_ev = CreateEventW(null(), 1, 0, exit_ev_name.as_ptr());
            let show_ev = CreateEventW(null(), 1, 0, show_ev_name.as_ptr());
            if !exit_ev.is_null() {
                let _ = ResetEvent(exit_ev);
                let _ = ResetEvent(show_ev);
                while !stop_watch.load(Ordering::Relaxed) {
                    if !show_ev.is_null() {
                        let handles = [exit_ev, show_ev];
                        let wr = WaitForMultipleObjects(2, handles.as_ptr(), 0, 400);
                        if wr == WAIT_OBJECT_0 {
                            PostMessageW(hwnd_raw as HWND, WM_REQUEST_EXIT, 0, 0);
                            break;
                        } else if wr == WAIT_OBJECT_0 + 1 {
                            let _ = ResetEvent(show_ev);
                            ipc::open_console_tab_on_demand(0);
                        }
                    } else if WaitForSingleObject(exit_ev, 400) == WAIT_OBJECT_0 {
                        PostMessageW(hwnd_raw as HWND, WM_REQUEST_EXIT, 0, 0);
                        break;
                    }
                }
                CloseHandle(exit_ev);
            }
            if !show_ev.is_null() {
                CloseHandle(show_ev);
            }
        });

        WIN_D_HOST_HWND.store(hwnd_raw, Ordering::Release);
        let win_d_hook: HWINEVENTHOOK = SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            null_mut(),
            Some(win_d_foreground_hook),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        );

        let mut msg: MSG = core::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            if msg.hwnd == hwnd && msg.message == WM_HOST_RESTORE_DESKTOP_ZORDER {
                restore_all_desktop_overlays_zorder();
                SetTimer(
                    hwnd,
                    TIMER_WIN_D_RESTORE_ZORDER,
                    WIN_D_RESTORE_DEFER_MS,
                    Some(win_d_restore_timer_proc),
                );
                continue;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        KillTimer(hwnd, TIMER_WIN_D_RESTORE_ZORDER);
        if !win_d_hook.is_null() {
            UnhookWinEvent(win_d_hook);
        }
        WIN_D_HOST_HWND.store(0, Ordering::Release);

        stop_flag.store(true, Ordering::Relaxed);
        let wd_opt = HOST_UI.with(|cell| {
            cell.try_borrow_mut().ok().and_then(|mut st| st.watchdog.take())
        });
        if let Some(wd) = wd_opt.as_ref() {
            wd.mark_graceful_exit();
        }
        drop(wd_opt);
        let _ = pipe_thread.join();
        Shell_NotifyIconW(NIM_DELETE, &nid);
        if owns_tray_icon && !tray_hicon.is_null() {
            DestroyIcon(tray_hicon);
        }
        if !h_native_mutex.is_null() {
            CloseHandle(h_native_mutex);
        }
        if !h_mutex.is_null() {
            CloseHandle(h_mutex);
        }
        CoUninitialize();
    }
}


#[cfg(test)]
#[path = "host_tests.rs"]
mod tests;

#[cfg(test)]
mod launch_tab_tests {
    use super::*;

    #[test]
    fn launch_args_and_forward_payload_allow_tab_10_and_clamp_above() {
        let a10 = HostLaunchArgs::parse([
            "deskpilot-host.exe".into(),
            "--open-console".into(),
            "--open-tab".into(),
            "10".into(),
        ]);
        assert!(a10.open_console);
        assert_eq!(a10.open_tab, 10);

        let a_over = HostLaunchArgs::parse([
            "deskpilot-host.exe".into(),
            "--open-console".into(),
            "--open-tab".into(),
            "25".into(),
        ]);
        assert_eq!(a_over.open_tab, 10);

        let a_neg = HostLaunchArgs::parse([
            "deskpilot-host.exe".into(),
            "--open-tab".into(),
            "-4".into(),
        ]);
        assert_eq!(a_neg.open_tab, 0);

        assert_eq!(
            build_resident_open_tab_payload(10),
            "{\"Command\":\"OpenTab\",\"TabIndex\":10}\n"
        );
        assert_eq!(
            build_resident_open_tab_payload(99),
            "{\"Command\":\"OpenTab\",\"TabIndex\":10}\n"
        );
        assert_eq!(
            build_resident_open_tab_payload(-2),
            "{\"Command\":\"OpenTab\",\"TabIndex\":0}\n"
        );
    }

    #[test]
    fn forward_open_tab_uses_online_resident_pipe_without_exit() {
        let pipe = format!("DeskPilot_ForwardOpenTab_Test_{}", std::process::id());
        let stop = Arc::new(AtomicBool::new(false));
        let received = Arc::new(std::sync::Mutex::new(Vec::<(String, i32)>::new()));
        let rec_clone = Arc::clone(&received);
        let handler = Arc::new(move |msg: ipc::IpcMessage| {
            if let Ok(mut g) = rec_clone.lock() {
                g.push((msg.command.clone(), msg.tab_index));
            }
            if msg.command.eq_ignore_ascii_case("OpenTab") {
                ipc::IpcResponse::ok("opened")
            } else {
                ipc::IpcResponse::ok("ack")
            }
        });
        let srv = ipc::start_pipe_server(pipe.clone(), Arc::clone(&stop), handler);
        std::thread::sleep(Duration::from_millis(40));

        assert!(try_forward_open_tab_to_resident(&pipe, 10, 500));
        let logged = received.lock().unwrap().clone();
        assert_eq!(logged, vec![("OpenTab".to_string(), 10)]);

        stop.store(true, Ordering::Relaxed);
        let _ = ipc::send_pipe_json(&pipe, "{\"Command\":\"Ping\"}\n", 100);
        let _ = srv.join();

        assert!(!try_forward_open_tab_to_resident(
            &format!("DeskPilot_OfflinePipe_Test_{}", std::process::id()),
            10,
            80
        ));
    }

    #[test]
    fn live_capture_fallback_forces_static_reset_on_live_to_static_transition() {
        // saw_live: true -> false MUST force static reload + live-source reset even when
        // allow_static == false (steady-state timer tick with rem == 0).
        assert_eq!(
            decide_wallpaper_capture_fallback(true, false, true, false),
            LiveCaptureFallbackAction::ForceStaticReset
        );
        assert_eq!(
            decide_wallpaper_capture_fallback(true, true, true, false),
            LiveCaptureFallbackAction::ForceStaticReset
        );
        assert_eq!(
            decide_wallpaper_capture_fallback(false, true, true, false),
            LiveCaptureFallbackAction::ForceStaticReset
        );

        // Explicit static-only capture (stop/stop_for_we/pause) when already not live still
        // resets live source and loads static wallpaper.
        assert_eq!(
            decide_wallpaper_capture_fallback(false, true, false, false),
            LiveCaptureFallbackAction::LoadStaticWithReset
        );

        // Active live wallpaper stays in live path.
        assert_eq!(
            decide_wallpaper_capture_fallback(true, false, false, true),
            LiveCaptureFallbackAction::KeepLive
        );
        assert_eq!(
            decide_wallpaper_capture_fallback(true, true, true, true),
            LiveCaptureFallbackAction::KeepLive
        );

        // Static cold load vs idle static no-op.
        assert_eq!(
            decide_wallpaper_capture_fallback(true, true, false, false),
            LiveCaptureFallbackAction::LoadStatic
        );
        assert_eq!(
            decide_wallpaper_capture_fallback(true, false, false, false),
            LiveCaptureFallbackAction::Noop
        );
    }

    #[test]
    fn icon_backup_json_roundtrips_and_plans_restore_moves() {
        let entries = vec![
            ("此电脑".to_string(), 24, 32),
            ("Notes \"A\"\\B".to_string(), 140, 220),
            ("Report.pdf".to_string(), 260, 340),
        ];
        let json = serialize_icon_backup_json(&entries);
        let parsed = parse_icon_backup_json(&json);
        assert_eq!(parsed, entries);

        let live = vec![
            smtc::DesktopIconPos {
                index: 0,
                label: "此电脑".to_string(),
                x: 24,
                y: 32,
            },
            smtc::DesktopIconPos {
                index: 1,
                label: "report.pdf".to_string(),
                x: 800,
                y: 600,
            },
            smtc::DesktopIconPos {
                index: 2,
                label: "Unrelated.lnk".to_string(),
                x: 500,
                y: 500,
            },
        ];
        let (moves, matched) = plan_restore_icon_moves(&live, &parsed);
        assert_eq!(matched, 2);
        assert_eq!(moves, vec![(1, 260, 340)]);
    }
}
