//! Frameless native Win32 + DirectComposition + Direct2D host for `deskpilot-console`.
//!
//! Launches with zero console window (`windows_subsystem = "windows"`), Per-Monitor V2 DPI
//! awareness, native Aero Snap & 8-way resize borders, taskbar-safe maximize (`rcWork`),
//! native Chinese IMM32 IME composition, and 0% idle CPU timer scheduling.

#![cfg_attr(not(test), windows_subsystem = "windows")]

use std::ffi::{OsStr, c_void};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HWND, LPARAM, LRESULT, POINT, RECT,
    WAIT_ABANDONED, WAIT_OBJECT_0, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, GetMonitorInfoW, InvalidateRect, MONITOR_DEFAULTTONEAREST,
    MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint, MonitorFromWindow, PAINTSTRUCT,
    ScreenToClient,
};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::ProcessStatus::K32EnumProcesses;
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, INFINITE, OpenMutexW, OpenProcess, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, QueryFullProcessImageNameW,
    ReleaseMutex, SYNCHRONIZATION_ACCESS_RIGHTS, SetEvent, WaitForMultipleObjects,
    WaitForSingleObject,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForSystem, GetDpiForWindow,
    SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::Ime::GCS_RESULTSTR;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, SetFocus, TME_LEAVE, TRACKMOUSEEVENT,
    TrackMouseEvent, VK_CONTROL, VK_MENU, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, CS_DBLCLKS, CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW,
    DestroyWindow, DispatchMessageW, FindWindowW, GWLP_USERDATA, GetClientRect, GetCursorPos,
    GetMessageW, GetSystemMetrics, GetWindowLongPtrW, HCURSOR, HICON, HWND_NOTOPMOST, HWND_TOPMOST,
    IDC_ARROW, IDC_HAND, IDC_IBEAM, IDC_SIZEALL, IDC_SIZENESW, IDC_SIZENS, IDC_SIZENWSE,
    IDC_SIZEWE, IMAGE_ICON, IsIconic, IsWindowVisible, IsZoomed, KillTimer, LR_DEFAULTCOLOR,
    LoadCursorW, LoadImageW, MINMAXINFO, MSG, PostMessageW, PostQuitMessage, RegisterClassExW,
    SIZE_MINIMIZED, SM_CXICON, SM_CXSMICON, SM_CYICON, SM_CYSMICON, SW_MAXIMIZE, SW_MINIMIZE,
    SW_RESTORE, SW_SHOW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW,
    SetCursor, SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    TranslateMessage, WM_APP, WM_CAPTURECHANGED, WM_CHAR, WM_CLOSE, WM_DESTROY, WM_DPICHANGED,
    WM_ERASEBKGND, WM_GETMINMAXINFO, WM_IME_COMPOSITION, WM_IME_ENDCOMPOSITION, WM_IME_SETCONTEXT,
    WM_IME_STARTCOMPOSITION, WM_KEYDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCCALCSIZE, WM_NCDESTROY, WM_NCHITTEST, WM_PAINT,
    WM_SETCURSOR, WM_SIZE, WM_TIMER, WNDCLASSEXW, WS_EX_APPWINDOW, WS_EX_NOREDIRECTIONBITMAP,
    WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_POPUP, WS_SYSMENU,
};
use windows::core::{PCWSTR, PWSTR, w};

use deskpilot_console::ai_store::{
    self, AiConfigSnapshot, AiZoneSuggestion, TranslateConfigSnapshot, TranslateResult,
    TranslateStreamEvent,
};
use deskpilot_console::beauty_view::{CustomWidgetCard, scan_custom_widgets};
use deskpilot_console::config_store::ConfigStore;
use deskpilot_console::cleanup_store;
use deskpilot_console::desktop_scan::{
    DecodedImage, DesktopEntry, capture_or_resolve_wallpaper_960, scan_desktop_entries,
    scan_desktop_for_cleanup, user_desktop_dir,
};
use deskpilot_console::ime_input::{enable_ime_for_window, strip_ime_composition_window_flag};
use deskpilot_console::ipc_client::{
    DesktopLayoutSnapshot, HotkeyStatusSnapshot, IpcResponse, NativeWallpaperStats,
    console_child_pipe_name, console_host_mutex_name, daemon_action, forward_to_existing_console,
    ping_resident_host, query_desktop_layout, query_hotkey_status, query_native_wallpaper_stats,
    refresh_glass, refresh_tray, restore_icon_layout, send_exit_all_to_resident, sync_beauty,
    sync_zones, sync_zones_arrange_only, toggle_spatial_edit,
};
use deskpilot_console::ipc_server::{ConsoleIpcCommand, ConsoleIpcServer};
use deskpilot_console::layout::{ConsoleTab, DEFAULT_WIN_H, DEFAULT_WIN_W, MIN_WIN_H, MIN_WIN_W};
use deskpilot_console::maintenance_store::{self, SoftwareMoveProgress};
use deskpilot_console::renderer::{D2DRenderer, FrameStatus};
use deskpilot_console::settings_view::SettingsRuntimeStatus;
use deskpilot_console::shell::{
    BgReloadKind, CleanupOpDone, CleanupScanPayload, ConsoleShell, HostIpcOpKind, HostIpcOpResult,
    MaintOpDone, MaintScanPayload, PendingCleanupOp, PendingHostIpcOp, PendingMaintOp,
    PendingMaintScan, PendingWorkshopOp, ShellCommand, ShellCursor, WorkshopOpDone,
};
use deskpilot_console::theme::ThemeMode;
use deskpilot_console::wallpaper_store::{
    EngineSettings, NativePackInfo, WallpaperEntry, decode_cover_thumb, load_engine_settings,
    load_selected_wallpaper_file, scan_library_entries, scan_native_packs,
};
use deskpilot_console::wallpapers_view::cover_cache_key;
use deskpilot_console::widget_studio_store::{
    self, AiWidgetGenerateResult, CustomWidgetPackage,
};
use deskpilot_console::workshop_store::{
    self, DecodedPreviewMedia, WorkshopBrowseQuery, WorkshopBrowseResult, WorkshopConfig,
    WorkshopDownloadProgress,
};
use deskpilot_console::workshop_view::PreviewGpuFrame;

const TIMER_ANIM: usize = 1;
const TIMER_CARET: usize = 2;
const TIMER_MEM: usize = 3;
const TIMER_IDLE_CLEANUP: usize = 4;
const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_APP_BG_LOADED: u32 = WM_APP + 10;
const WM_APP_SETTINGS_STATUS: u32 = WM_APP + 11;
const WM_APP_WALLPAPERS_LOADED: u32 = WM_APP + 12;
const WM_APP_COVER_DECODED: u32 = WM_APP + 13;
const WM_APP_WORKSHOP_BROWSE: u32 = WM_APP + 14;
const WM_APP_WORKSHOP_THUMB: u32 = WM_APP + 15;
const WM_APP_WORKSHOP_PREVIEW: u32 = WM_APP + 16;
const WM_APP_WORKSHOP_PROGRESS: u32 = WM_APP + 17;
const WM_APP_WORKSHOP_DONE: u32 = WM_APP + 18;
const WM_APP_WORKSHOP_JUNK: u32 = WM_APP + 19;
const WM_APP_CLEANUP_SCANNED: u32 = WM_APP + 20;
const WM_APP_CLEANUP_DONE: u32 = WM_APP + 21;
const WM_APP_MAINT_SCANNED: u32 = WM_APP + 22;
const WM_APP_MAINT_MOVE_PROGRESS: u32 = WM_APP + 23;
const WM_APP_MAINT_DONE: u32 = WM_APP + 24;
const WM_APP_AI_TRANSLATE_EVENT: u32 = WM_APP + 25;
const WM_APP_AI_TRANSLATE_DONE: u32 = WM_APP + 26;
const WM_APP_AI_TEST_DONE: u32 = WM_APP + 27;
const WM_APP_AI_HOTKEY_STATUS: u32 = WM_APP + 28;
const WM_APP_AUTOWATCH_STATUS: u32 = WM_APP + 29;
const WM_APP_AI_DIAG_DONE: u32 = WM_APP + 30;
const WM_APP_WIDGET_PACKAGES: u32 = WM_APP + 31;
const WM_APP_WIDGET_GEN_DONE: u32 = WM_APP + 32;
const WM_APP_IPC_CMD: u32 = WM_APP + 33;
const WM_APP_HOST_IPC_RESULT: u32 = WM_APP + 34;

const RUST_HOST_MUTEX_NAME: &str = "DeskPilot_RustHost_SingleInstance";

const ANIM_INTERVAL_MS: u32 = 16;
const CARET_INTERVAL_MS: u32 = 500;
const MEM_INTERVAL_MS: u32 = 2000;
const IDLE_CLEANUP_INTERVAL_MS: u32 = 45_000;
const WORKSHOP_THUMB_MAX_INFLIGHT: usize = 6;

/// RAII guard for apartment-threaded COM initialization (`CoInitializeEx` / `CoUninitialize`).
struct ComGuard {
    initialized: bool,
}

impl ComGuard {
    fn init() -> Self {
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        Self {
            initialized: hr.is_ok(),
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.initialized {
            unsafe {
                CoUninitialize();
            }
        }
    }
}

/// Parsed command-line launch options (`--theme`, `--tab`, `--open-tab`, `--console-host`,
/// `--parent-pid`, `--tray`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LaunchArgs {
    theme: ThemeMode,
    theme_explicit: bool,
    tab: ConsoleTab,
    tab_explicit: bool,
    console_host: bool,
    parent_pid: Option<u32>,
    tray: bool,
}

fn strip_prefix_ascii_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() >= prefix.len() && s[..prefix.len()].eq_ignore_ascii_case(prefix) {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

fn parse_clamped_open_tab(raw: &str) -> Option<ConsoleTab> {
    let n = raw.trim().parse::<i32>().ok()?;
    let clamped = n.clamp(0, 10) as usize;
    ConsoleTab::from_index(clamped)
}

fn parse_positive_pid(raw: &str) -> Option<u32> {
    raw.trim().parse::<u32>().ok().filter(|&pid| pid > 0)
}

fn parse_launch_args<I, S>(args: I) -> LaunchArgs
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut theme = ThemeMode::LumeDark;
    let mut theme_explicit = false;
    let mut tab = ConsoleTab::ZonesMap;
    let mut tab_explicit = false;
    let mut console_host = false;
    let mut parent_pid = None;
    let mut tray = false;

    let mut iter = args.into_iter().skip(1);
    while let Some(raw) = iter.next() {
        let arg = raw.as_ref();
        if arg.eq_ignore_ascii_case("--console-host") {
            console_host = true;
        } else if arg.eq_ignore_ascii_case("--tray") {
            tray = true;
        } else if let Some(val) = strip_prefix_ascii_ci(arg, "--theme=") {
            theme = ThemeMode::from_config_str(val);
            theme_explicit = true;
        } else if arg.eq_ignore_ascii_case("--theme") {
            if let Some(next) = iter.next() {
                theme = ThemeMode::from_config_str(next.as_ref());
                theme_explicit = true;
            }
        } else if let Some(val) = strip_prefix_ascii_ci(arg, "--open-tab=") {
            if let Some(parsed) = parse_clamped_open_tab(val) {
                tab = parsed;
                tab_explicit = true;
            }
        } else if arg.eq_ignore_ascii_case("--open-tab") {
            if let Some(next) = iter.next() {
                if let Some(parsed) = parse_clamped_open_tab(next.as_ref()) {
                    tab = parsed;
                    tab_explicit = true;
                }
            }
        } else if let Some(val) = strip_prefix_ascii_ci(arg, "--tab=") {
            if let Ok(idx) = val.parse::<usize>() {
                if let Some(parsed) = ConsoleTab::from_index(idx) {
                    tab = parsed;
                    tab_explicit = true;
                }
            }
        } else if arg.eq_ignore_ascii_case("--tab") {
            if let Some(next) = iter.next() {
                if let Ok(idx) = next.as_ref().parse::<usize>() {
                    if let Some(parsed) = ConsoleTab::from_index(idx) {
                        tab = parsed;
                        tab_explicit = true;
                    }
                }
            }
        } else if let Some(val) = strip_prefix_ascii_ci(arg, "--parent-pid=") {
            if let Some(pid) = parse_positive_pid(val) {
                parent_pid = Some(pid);
            }
        } else if arg.eq_ignore_ascii_case("--parent-pid") {
            if let Some(next) = iter.next() {
                if let Some(pid) = parse_positive_pid(next.as_ref()) {
                    parent_pid = Some(pid);
                }
            }
        }
    }

    LaunchArgs {
        theme,
        theme_explicit,
        tab,
        tab_explicit,
        console_host,
        parent_pid,
        tray,
    }
}

fn to_wide_z(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

/// Deterministic RAII guard holding the console single-instance named Mutex.
struct SingleInstanceMutex(HANDLE);

impl Drop for SingleInstanceMutex {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = ReleaseMutex(self.0);
                let _ = CloseHandle(self.0);
            }
            self.0 = HANDLE::default();
        }
    }
}

fn try_create_or_claim_mutex(name: &str) -> Option<Result<SingleInstanceMutex, ()>> {
    let wide = to_wide_z(name);
    let handle = unsafe { CreateMutexW(None, true, PCWSTR(wide.as_ptr())) }.ok()?;
    let already_exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    if !already_exists {
        return Some(Ok(SingleInstanceMutex(handle)));
    }
    let wait = unsafe { WaitForSingleObject(handle, 0) };
    if wait == WAIT_OBJECT_0 || wait == WAIT_ABANDONED {
        return Some(Ok(SingleInstanceMutex(handle)));
    }
    unsafe {
        let _ = CloseHandle(handle);
    }
    Some(Err(()))
}

/// Acquires the per-user console single-instance Mutex; if another console instance already
/// owns it, forwards `OpenTab`/`Activate` over `DeskPilot_ConsoleIpc_<User>_Host` and returns
/// `None` so this duplicate process exits without creating a second window.
fn acquire_single_instance_or_forward(args: &LaunchArgs) -> Option<SingleInstanceMutex> {
    let primary_name = console_host_mutex_name();
    let fallback_name = primary_name.replacen(r"Global\", r"Local\", 1);
    let forward_tab = if args.tab_explicit {
        Some(args.tab.index() as i32)
    } else {
        None
    };

    const MAX_RETRIES: usize = 20;
    for attempt in 0..=MAX_RETRIES {
        match try_create_or_claim_mutex(&primary_name)
            .or_else(|| try_create_or_claim_mutex(&fallback_name))
        {
            Some(Ok(guard)) => return Some(guard),
            Some(Err(())) => {}
            None => return None,
        }

        let timeout_ms = if attempt == 0 { 220 } else { 140 };
        if forward_to_existing_console(forward_tab, timeout_ms) {
            return None;
        }
        if attempt < MAX_RETRIES {
            std::thread::sleep(Duration::from_millis(60));
        }
    }
    None
}

fn is_rust_host_mutex_present() -> bool {
    let wide = to_wide_z(RUST_HOST_MUTEX_NAME);
    match unsafe {
        OpenMutexW(
            SYNCHRONIZATION_ACCESS_RIGHTS(PROCESS_SYNCHRONIZE.0),
            false,
            PCWSTR(wide.as_ptr()),
        )
    } {
        Ok(h) => {
            unsafe {
                let _ = CloseHandle(h);
            }
            true
        }
        Err(err) => ((err.code().0 as u32) & 0xFFFF) == 5,
    }
}

/// Probes the resident `deskpilot-host` IPC pipe; if offline (and not mid-startup), silently
/// launches sibling `deskpilot-host.exe --tray` with `CREATE_NO_WINDOW`.
fn ensure_resident_host_running() {
    if ping_resident_host(120) || is_rust_host_mutex_present() {
        return;
    }
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let Some(dir) = exe.parent() else {
        return;
    };
    let host_exe = dir.join("deskpilot-host.exe");
    if !host_exe.is_file() {
        return;
    }
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let _ = std::process::Command::new(&host_exe)
        .arg("--tray")
        .current_dir(dir)
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();
}

/// Opens the parent resident host process for zero-polling exit monitoring.
/// Returns `None` if the parent has already exited or cannot be opened.
fn open_alive_parent_process(parent_pid: u32) -> Option<ProcHandleGuard> {
    let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, parent_pid) }.ok()?;
    let guard = ProcHandleGuard(handle);
    if unsafe { WaitForSingleObject(guard.0, 0) } == WAIT_OBJECT_0 {
        return None;
    }
    Some(guard)
}

/// Kernel-event-driven parent process watchdog (0% idle CPU, instant shutdown on stop).
struct ParentWatchdog {
    stop_event: HANDLE,
    worker: Option<JoinHandle<()>>,
}

impl ParentWatchdog {
    fn start(mut parent: ProcHandleGuard, hwnd: HWND) -> Option<Self> {
        let stop_event = unsafe { CreateEventW(None, true, false, PCWSTR::null()) }.ok()?;
        let parent_raw = parent.0.0 as usize;
        // Ownership of `parent` transfers into the watchdog thread.
        parent.0 = HANDLE::default();
        let stop_raw = stop_event.0 as usize;
        let hwnd_raw = hwnd.0 as usize;

        let worker = std::thread::Builder::new()
            .name("dp-parent-watch".to_string())
            .spawn(move || {
                let _parent_guard = ProcHandleGuard(HANDLE(parent_raw as *mut c_void));
                let handles = [
                    HANDLE(parent_raw as *mut c_void),
                    HANDLE(stop_raw as *mut c_void),
                ];
                let wr = unsafe { WaitForMultipleObjects(&handles, false, INFINITE) };
                if wr == WAIT_OBJECT_0 {
                    unsafe {
                        let _ = PostMessageW(
                            Some(HWND(hwnd_raw as *mut c_void)),
                            WM_CLOSE,
                            WPARAM(0),
                            LPARAM(0),
                        );
                    }
                }
            })
            .ok();

        if worker.is_none() {
            unsafe {
                let _ = CloseHandle(HANDLE(parent_raw as *mut c_void));
                let _ = CloseHandle(stop_event);
            }
            return None;
        }

        Some(Self { stop_event, worker })
    }

    fn stop(&mut self) {
        if !self.stop_event.is_invalid() {
            unsafe {
                let _ = SetEvent(self.stop_event);
            }
        }
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
        if !self.stop_event.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.stop_event);
            }
            self.stop_event = HANDLE::default();
        }
    }
}

impl Drop for ParentWatchdog {
    fn drop(&mut self) {
        self.stop();
    }
}

fn restore_and_activate_window(hwnd: HWND) {
    unsafe {
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        } else {
            let _ = ShowWindow(hwnd, SW_SHOW);
        }
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE,
        );
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_NOTOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
        );
        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);
    }
}

/// Result payload posted back from a background desktop/wallpaper/widgets worker via `WM_APP_BG_LOADED`.
struct BgLoadResult {
    entries: Option<Vec<DesktopEntry>>,
    snapshot: Option<Option<DesktopLayoutSnapshot>>,
    wallpaper_img: Option<Option<DecodedImage>>,
    custom_widgets: Option<Vec<CustomWidgetCard>>,
}

/// Spawns a non-blocking background worker thread to query host layout, scan desktop entries,
/// scan custom QuickJS widgets, and/or decode the active 960px wallpaper bitmap, posting the
/// boxed result back to `hwnd`.
fn spawn_bg_load(hwnd: HWND, kind: BgReloadKind) {
    let hwnd_raw = hwnd.0 as usize;
    std::thread::spawn(move || {
        let (entries, snapshot, wallpaper_img, custom_widgets) = match kind {
            BgReloadKind::Full => {
                let store = ConfigStore::load_default();
                let snap = query_desktop_layout(200);
                let list = scan_desktop_entries(&store);
                let wp = capture_or_resolve_wallpaper_960(&store);
                let cw = scan_custom_widgets();
                (Some(list), Some(snap), Some(wp), Some(cw))
            }
            BgReloadKind::DesktopOnly => {
                let store = ConfigStore::load_default();
                let snap = query_desktop_layout(200);
                let list = scan_desktop_entries(&store);
                (Some(list), Some(snap), None, None)
            }
            BgReloadKind::WallpaperOnly => {
                let store = ConfigStore::load_default();
                let wp = capture_or_resolve_wallpaper_960(&store);
                (None, None, Some(wp), None)
            }
            BgReloadKind::CustomWidgetsOnly => {
                let cw = scan_custom_widgets();
                (None, None, None, Some(cw))
            }
            BgReloadKind::DesktopAndCustomWidgets => {
                let store = ConfigStore::load_default();
                let snap = query_desktop_layout(200);
                let list = scan_desktop_entries(&store);
                let cw = scan_custom_widgets();
                (Some(list), Some(snap), None, Some(cw))
            }
        };

        let boxed = Box::new(BgLoadResult {
            entries,
            snapshot,
            wallpaper_img,
            custom_widgets,
        });
        let raw_ptr = Box::into_raw(boxed);
        let post_res = unsafe {
            PostMessageW(
                Some(HWND(hwnd_raw as *mut c_void)),
                WM_APP_BG_LOADED,
                WPARAM(0),
                LPARAM(raw_ptr as isize),
            )
        };
        if post_res.is_err() {
            unsafe {
                drop(Box::from_raw(raw_ptr));
            }
        }
    });
}

/// Spawns a non-blocking worker thread to execute a typed host IPC command, post the real
/// [`IpcResponse`] back to the UI thread for accurate Toast/status feedback, and (when requested)
/// perform a delayed `QueryDesktopLayout` fallback refresh after the host finishes async overlay sync.
fn spawn_host_ipc_op(hwnd: HWND, op: PendingHostIpcOp) {
    let hwnd_raw = hwnd.0 as usize;
    std::thread::spawn(move || {
        let response = match op.kind {
            HostIpcOpKind::DaemonTrigger => daemon_action("trigger"),
            HostIpcOpKind::SyncZones => sync_zones(),
            HostIpcOpKind::SyncZonesArrangeOnly => sync_zones_arrange_only(),
            HostIpcOpKind::RestoreIconLayout => restore_icon_layout(),
            HostIpcOpKind::ToggleSpatialEdit => toggle_spatial_edit(),
            HostIpcOpKind::SyncBeauty => sync_beauty(),
            HostIpcOpKind::RefreshGlass => {
                let z = sync_zones();
                let g = refresh_glass();
                g.or(z)
            }
            HostIpcOpKind::RefreshTray => refresh_tray(),
        };
        let ok = response.as_ref().is_some_and(|r| r.ok);
        post_boxed(
            hwnd_raw,
            WM_APP_HOST_IPC_RESULT,
            HostIpcOpResult {
                kind: op.kind,
                response,
                toast_on_success: op.toast_on_success,
                custom_success_msg: op.custom_success_msg,
            },
        );

        if ok {
            if let Some(delay_ms) = op.reload_desktop_after_ms {
                if delay_ms > 0 {
                    std::thread::sleep(Duration::from_millis(delay_ms));
                }
                let store = ConfigStore::load_default();
                let snap = query_desktop_layout(200);
                let list = scan_desktop_entries(&store);
                post_boxed(
                    hwnd_raw,
                    WM_APP_BG_LOADED,
                    BgLoadResult {
                        entries: Some(list),
                        snapshot: Some(snap),
                        wallpaper_img: None,
                        custom_widgets: None,
                    },
                );
            }
        }
    });
}

/// Deterministic RAII guard for a Win32 process `HANDLE`.
struct ProcHandleGuard(HANDLE);

impl Drop for ProcHandleGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

/// Fast Win32 detection of Everything IPC window (zero subprocess / zero console window).
fn detect_everything_running() -> bool {
    unsafe {
        FindWindowW(w!("EVERYTHING_TASKBAR_NOTIFICATION"), PCWSTR::null())
            .is_ok_and(|h| !h.0.is_null())
            || FindWindowW(w!("EVERYTHING"), PCWSTR::null()).is_ok_and(|h| !h.0.is_null())
    }
}

/// Zero-console-window Win32 process scan detecting third-party taskbar/dock tools
/// (`TaskbarX` and `Nexus`), strictly read-only with deterministic RAII handle cleanup.
fn detect_conflict_tools() -> (bool, bool) {
    let mut pids = vec![0u32; 1024];
    let mut bytes_returned = 0u32;
    let ok = unsafe {
        K32EnumProcesses(
            pids.as_mut_ptr(),
            (pids.len() * std::mem::size_of::<u32>()) as u32,
            &mut bytes_returned,
        )
    };
    if !ok.as_bool() {
        return (false, false);
    }
    let count = (bytes_returned as usize / std::mem::size_of::<u32>()).min(pids.len());
    let mut taskbarx = false;
    let mut nexus = false;
    let mut name_buf = [0u16; 520];

    for &pid in &pids[..count] {
        if pid <= 4 || (taskbarx && nexus) {
            continue;
        }
        let Ok(raw_h) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) })
        else {
            continue;
        };
        let guard = ProcHandleGuard(raw_h);
        let mut len = name_buf.len() as u32;
        if unsafe {
            QueryFullProcessImageNameW(
                guard.0,
                PROCESS_NAME_WIN32,
                PWSTR(name_buf.as_mut_ptr()),
                &mut len,
            )
        }
        .is_ok()
            && len > 0
        {
            let full = String::from_utf16_lossy(&name_buf[..(len as usize).min(name_buf.len())]);
            let exe_name = full
                .rsplit(['\\', '/'])
                .next()
                .unwrap_or("")
                .to_ascii_lowercase();
            if exe_name == "taskbarx.exe" {
                taskbarx = true;
            } else if exe_name == "nexus.exe" || exe_name == "nexusultimate.exe" {
                nexus = true;
            }
        }
    }
    (taskbarx, nexus)
}

/// Spawns a non-blocking background worker thread to probe live hotkey registration status,
/// auto-watch daemon summary, Everything IPC availability, and third-party conflict tools.
fn spawn_settings_runtime_probe(hwnd: HWND, delay_ms: u64) {
    let hwnd_raw = hwnd.0 as usize;
    std::thread::spawn(move || {
        if delay_ms > 0 {
            std::thread::sleep(Duration::from_millis(delay_ms));
        }
        let hotkeys = query_hotkey_status(150);
        let daemon_summary = daemon_action("summary")
            .filter(|r| r.ok && !r.message.trim().is_empty())
            .map(|r| r.message)
            .unwrap_or_default();
        let everything_running = detect_everything_running();
        let (taskbarx_running, nexus_running) = detect_conflict_tools();

        let boxed = Box::new(SettingsRuntimeStatus {
            hotkeys,
            daemon_summary,
            everything_running,
            taskbarx_running,
            nexus_running,
        });
        let raw_ptr = Box::into_raw(boxed);
        let post_res = unsafe {
            PostMessageW(
                Some(HWND(hwnd_raw as *mut c_void)),
                WM_APP_SETTINGS_STATUS,
                WPARAM(0),
                LPARAM(raw_ptr as isize),
            )
        };
        if post_res.is_err() {
            unsafe {
                drop(Box::from_raw(raw_ptr));
            }
        }
    });
}

/// Result payload posted back from a background Wallpaper Center library + Native 4K scan
/// via `WM_APP_WALLPAPERS_LOADED`.
struct WallpapersScanResult {
    entries: Vec<WallpaperEntry>,
    native_packs: Vec<NativePackInfo>,
    active_library_file: Option<String>,
    engine_settings: EngineSettings,
    native_stats: Option<NativeWallpaperStats>,
}

/// Spawns a non-blocking background worker thread scanning the unified wallpaper library,
/// built-in Native 4K packs, active selection, engine settings, and live host stats.
fn spawn_wallpapers_scan(hwnd: HWND) {
    let hwnd_raw = hwnd.0 as usize;
    std::thread::spawn(move || {
        let entries = scan_library_entries();
        let native_packs = scan_native_packs();
        let active_library_file = load_selected_wallpaper_file();
        let engine_settings = load_engine_settings();
        let native_stats = query_native_wallpaper_stats(150);

        let boxed = Box::new(WallpapersScanResult {
            entries,
            native_packs,
            active_library_file,
            engine_settings,
            native_stats,
        });
        let raw_ptr = Box::into_raw(boxed);
        let post_res = unsafe {
            PostMessageW(
                Some(HWND(hwnd_raw as *mut c_void)),
                WM_APP_WALLPAPERS_LOADED,
                WPARAM(0),
                LPARAM(raw_ptr as isize),
            )
        };
        if post_res.is_err() {
            unsafe {
                drop(Box::from_raw(raw_ptr));
            }
        }
    });
}

/// Result payload posted back from an off-thread cover thumbnail decode batch
/// via `WM_APP_COVER_DECODED`.
struct DecodedCoverBatch {
    items: Vec<(PathBuf, DecodedImage)>,
}

/// Spawns a non-blocking background worker thread decoding up to a small batch of cover
/// preview images into premultiplied BGRA8 buffers (`max_width = 320`) with zero disk cache.
fn spawn_cover_decode_batch(hwnd: HWND, paths: Vec<PathBuf>) {
    if paths.is_empty() {
        return;
    }
    let hwnd_raw = hwnd.0 as usize;
    std::thread::spawn(move || {
        let mut items = Vec::with_capacity(paths.len());
        for path in paths {
            if let Some(img) = decode_cover_thumb(&path, 320) {
                items.push((path, img));
            }
        }
        if items.is_empty() {
            return;
        }
        let boxed = Box::new(DecodedCoverBatch { items });
        let raw_ptr = Box::into_raw(boxed);
        let post_res = unsafe {
            PostMessageW(
                Some(HWND(hwnd_raw as *mut c_void)),
                WM_APP_COVER_DECODED,
                WPARAM(0),
                LPARAM(raw_ptr as isize),
            )
        };
        if post_res.is_err() {
            unsafe {
                drop(Box::from_raw(raw_ptr));
            }
        }
    });
}

/// Posts a heap-boxed message payload to `hwnd_raw`, freeing it deterministically if posting fails.
/// Returns `true` if the message was successfully queued to the window.
fn try_post_boxed<T>(hwnd_raw: usize, msg: u32, payload: T) -> bool {
    let raw_ptr = Box::into_raw(Box::new(payload));
    let post_res = unsafe {
        PostMessageW(
            Some(HWND(hwnd_raw as *mut c_void)),
            msg,
            WPARAM(0),
            LPARAM(raw_ptr as isize),
        )
    };
    if post_res.is_err() {
        unsafe {
            drop(Box::from_raw(raw_ptr));
        }
        false
    } else {
        true
    }
}

/// Posts a heap-boxed message payload to `hwnd_raw`, freeing it deterministically if posting fails.
fn post_boxed<T>(hwnd_raw: usize, msg: u32, payload: T) {
    let _ = try_post_boxed(hwnd_raw, msg, payload);
}

/// RAII guard decrementing `workshop_thumb_inflight` even on early error or unwind.
struct InflightGuard(Arc<AtomicUsize>);

impl Drop for InflightGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

struct WorkshopBrowseMsg {
    result: Result<WorkshopBrowseResult, String>,
    cancel: Arc<AtomicBool>,
}

struct WorkshopThumbMsg {
    url: String,
    img: DecodedImage,
}

struct WorkshopPreviewMsg {
    item_id: String,
    result: Result<DecodedPreviewMedia, String>,
    cancel: Arc<AtomicBool>,
}

struct WorkshopProgressMsg {
    for_settings: bool,
    progress: WorkshopDownloadProgress,
}

struct WorkshopDoneMsg {
    done: WorkshopOpDone,
}

struct WorkshopJunkMsg {
    bytes: u64,
}

fn spawn_workshop_browse(hwnd: HWND, query: WorkshopBrowseQuery, cancel: Arc<AtomicBool>) {
    let hwnd_raw = hwnd.0 as usize;
    std::thread::spawn(move || {
        let result = workshop_store::http_gif::fetch_browse_page(&query, Some(&cancel));
        post_boxed(
            hwnd_raw,
            WM_APP_WORKSHOP_BROWSE,
            WorkshopBrowseMsg { result, cancel },
        );
    });
}

fn spawn_workshop_thumb_fetch(hwnd: HWND, url: String, inflight: Arc<AtomicUsize>) {
    inflight.fetch_add(1, Ordering::AcqRel);
    let hwnd_raw = hwnd.0 as usize;
    std::thread::spawn(move || {
        let _guard = InflightGuard(inflight);
        if let Ok(img) = workshop_store::http_gif::fetch_remote_thumbnail(&url, 320, None) {
            post_boxed(hwnd_raw, WM_APP_WORKSHOP_THUMB, WorkshopThumbMsg { url, img });
        }
    });
}

fn spawn_workshop_preview_load(
    hwnd: HWND,
    item_id: String,
    url: String,
    cancel: Arc<AtomicBool>,
) {
    let hwnd_raw = hwnd.0 as usize;
    std::thread::spawn(move || {
        let result = workshop_store::http_gif::load_preview_media(&url, Some(&cancel));
        post_boxed(
            hwnd_raw,
            WM_APP_WORKSHOP_PREVIEW,
            WorkshopPreviewMsg {
                item_id,
                result,
                cancel,
            },
        );
    });
}

fn spawn_workshop_op(hwnd: HWND, op: PendingWorkshopOp, cancel: Arc<AtomicBool>) {
    let hwnd_raw = hwnd.0 as usize;
    let for_settings = matches!(
        op,
        PendingWorkshopOp::InstallSteamCmd | PendingWorkshopOp::VerifyLogin { .. }
    );
    std::thread::spawn(move || {
        let mut emit_progress = |progress: WorkshopDownloadProgress| {
            post_boxed(
                hwnd_raw,
                WM_APP_WORKSHOP_PROGRESS,
                WorkshopProgressMsg {
                    for_settings,
                    progress,
                },
            );
        };

        let done = match op {
            PendingWorkshopOp::InstallSteamCmd => {
                let mut cfg = workshop_store::load_config();
                let res = workshop_store::steamcmd::install_official_steamcmd(
                    &mut cfg,
                    &cancel,
                    &mut emit_progress,
                );
                WorkshopOpDone::InstallSteamCmd(res)
            }
            PendingWorkshopOp::VerifyLogin {
                mut cfg,
                password,
                guard_code,
            } => {
                let res = workshop_store::steamcmd::verify_login(
                    &mut cfg,
                    &password,
                    &guard_code,
                    &cancel,
                    &mut emit_progress,
                );
                WorkshopOpDone::VerifyLogin(res)
            }
            PendingWorkshopOp::DownloadSingle {
                mut cfg,
                id,
                title,
                expected_bytes,
                password,
                guard_code,
            } => {
                let res = workshop_store::steamcmd::download_item(
                    &mut cfg,
                    &id,
                    &title,
                    expected_bytes,
                    &password,
                    &guard_code,
                    &cancel,
                    &mut emit_progress,
                );
                WorkshopOpDone::Download {
                    result: res,
                    is_batch: false,
                }
            }
            PendingWorkshopOp::DownloadBatch {
                mut cfg,
                items,
                password,
                guard_code,
            } => {
                let res = workshop_store::steamcmd::download_batch(
                    &mut cfg,
                    &items,
                    &password,
                    &guard_code,
                    &cancel,
                    &mut emit_progress,
                );
                WorkshopOpDone::Download {
                    result: res,
                    is_batch: true,
                }
            }
        };

        post_boxed(hwnd_raw, WM_APP_WORKSHOP_DONE, WorkshopDoneMsg { done });
    });
}

fn spawn_workshop_junk_probe(hwnd: HWND, cfg: WorkshopConfig) {
    let hwnd_raw = hwnd.0 as usize;
    std::thread::spawn(move || {
        let bytes = workshop_store::estimate_transient_junk_bytes(&cfg);
        post_boxed(hwnd_raw, WM_APP_WORKSHOP_JUNK, WorkshopJunkMsg { bytes });
    });
}

fn spawn_workshop_idle_disk_cleanup(hwnd: HWND, cfg: WorkshopConfig) {
    let hwnd_raw = hwnd.0 as usize;
    std::thread::spawn(move || {
        let _ = workshop_store::cleanup_transient_junk(&cfg, false);
        let bytes = workshop_store::estimate_transient_junk_bytes(&cfg);
        post_boxed(hwnd_raw, WM_APP_WORKSHOP_JUNK, WorkshopJunkMsg { bytes });
    });
}

struct CleanupScanMsg {
    payload: CleanupScanPayload,
    cancel: Arc<AtomicBool>,
}

struct CleanupDoneMsg {
    done: CleanupOpDone,
}

struct MaintScanMsg {
    payload: MaintScanPayload,
    cancel: Arc<AtomicBool>,
}

struct MaintMoveProgressMsg {
    progress: SoftwareMoveProgress,
}

struct MaintDoneMsg {
    done: MaintOpDone,
}

fn spawn_cleanup_scan(hwnd: HWND, store: ConfigStore, cancel: Arc<AtomicBool>) {
    let hwnd_raw = hwnd.0 as usize;
    std::thread::spawn(move || {
        if cancel.load(Ordering::Acquire) {
            return;
        }
        let _com = ComGuard::init();
        let items = scan_desktop_for_cleanup(&store);
        if cancel.load(Ordering::Acquire) {
            return;
        }
        let sys_junk = cleanup_store::scan_radar_system_junk(Some(&cancel));
        if cancel.load(Ordering::Acquire) {
            return;
        }
        let protected_set: std::collections::HashSet<String> = store
            .protected_paths()
            .into_iter()
            .map(|p| {
                p.trim()
                    .replace('/', "\\")
                    .trim_end_matches('\\')
                    .to_ascii_lowercase()
            })
            .filter(|p| !p.is_empty())
            .collect();
        let summary = cleanup_store::analyze_cleanup_with_system_junk(&items, &sys_junk, &protected_set);
        let user_desktop = user_desktop_dir().unwrap_or_default();
        let plan = cleanup_store::build_loose_file_plan(&items, &user_desktop);
        let transactions = cleanup_store::load_transactions();
        if cancel.load(Ordering::Acquire) {
            return;
        }
        post_boxed(
            hwnd_raw,
            WM_APP_CLEANUP_SCANNED,
            CleanupScanMsg {
                payload: CleanupScanPayload {
                    summary,
                    plan,
                    transactions,
                },
                cancel,
            },
        );
    });
}

/// Spawns a non-cancellable desktop cleanup / loose-file / undo transaction worker.
fn spawn_cleanup_op(hwnd: HWND, op: PendingCleanupOp) {
    let hwnd_raw = hwnd.0 as usize;
    std::thread::spawn(move || {
        let _com = ComGuard::init();
        let done = match op {
            PendingCleanupOp::Recycle(paths) => {
                let (moved, failed, errors, _tx) = cleanup_store::recycle_cleanup_paths(&paths);
                CleanupOpDone::Recycle {
                    moved,
                    failed,
                    errors,
                }
            }
            PendingCleanupOp::LooseMove(items) => {
                let self_root = std::env::current_exe()
                    .ok()
                    .and_then(|p| p.parent().map(|d| d.to_path_buf()));
                let (moved, failed, errors, _tx) =
                    cleanup_store::execute_loose_file_moves(&items, self_root.as_deref());
                CleanupOpDone::LooseMove {
                    moved,
                    failed,
                    errors,
                }
            }
            PendingCleanupOp::UndoTx(tx_id) => {
                let result = cleanup_store::undo_transaction(&tx_id);
                CleanupOpDone::UndoTx { tx_id, result }
            }
        };
        post_boxed(hwnd_raw, WM_APP_CLEANUP_DONE, CleanupDoneMsg { done });
    });
}

/// Spawns a cancellable read-only scan worker for System Maintenance.
fn spawn_maint_scan(hwnd: HWND, scan: PendingMaintScan, cancel: Arc<AtomicBool>) {
    let hwnd_raw = hwnd.0 as usize;
    std::thread::spawn(move || {
        if cancel.load(Ordering::Acquire) {
            return;
        }
        let _com = ComGuard::init();
        let payload = match scan {
            PendingMaintScan::Apps { include_uwp } => {
                let apps =
                    maintenance_store::uninstaller::scan_installed_apps(include_uwp, Some(&cancel));
                if cancel.load(Ordering::Acquire) {
                    return;
                }
                MaintScanPayload::Apps(apps)
            }
            PendingMaintScan::Leftovers { app, force_mode } => {
                let still_present = maintenance_store::uninstaller::verify_app_still_present(&app);
                if cancel.load(Ordering::Acquire) {
                    return;
                }
                let items = maintenance_store::uninstaller::scan_leftovers(
                    &app,
                    force_mode,
                    Some(&cancel),
                );
                if cancel.load(Ordering::Acquire) {
                    return;
                }
                MaintScanPayload::Leftovers {
                    app,
                    items,
                    force_mode,
                    still_present,
                }
            }
            PendingMaintScan::Startup => {
                let deskpilot_autostart =
                    maintenance_store::startup_junk::is_deskpilot_autostart_enabled();
                let entries =
                    maintenance_store::startup_junk::scan_startup_entries(Some(&cancel));
                if cancel.load(Ordering::Acquire) {
                    return;
                }
                MaintScanPayload::Startup {
                    deskpilot_autostart,
                    entries,
                }
            }
            PendingMaintScan::SystemJunk => {
                let categories =
                    maintenance_store::startup_junk::scan_system_junk(Some(&cancel));
                if cancel.load(Ordering::Acquire) {
                    return;
                }
                MaintScanPayload::SystemJunk(categories)
            }
            PendingMaintScan::SoftwareMove => {
                let drives = maintenance_store::software_move::list_fixed_drives();
                let records = maintenance_store::software_move::load_move_records();
                let installed =
                    maintenance_store::uninstaller::scan_installed_apps(false, Some(&cancel));
                if cancel.load(Ordering::Acquire) {
                    return;
                }
                let apps = maintenance_store::software_move::scan_movable_apps(
                    &installed,
                    &records,
                    Some(&cancel),
                );
                if cancel.load(Ordering::Acquire) {
                    return;
                }
                MaintScanPayload::SoftwareMove {
                    drives,
                    records,
                    apps,
                }
            }
        };
        post_boxed(
            hwnd_raw,
            WM_APP_MAINT_SCANNED,
            MaintScanMsg { payload, cancel },
        );
    });
}

/// Spawns a non-cancellable System Maintenance transaction worker.
fn spawn_maint_op(hwnd: HWND, op: PendingMaintOp) {
    let hwnd_raw = hwnd.0 as usize;
    std::thread::spawn(move || {
        let _com = ComGuard::init();
        let done = match op {
            PendingMaintOp::RemoveGhosts(ghosts) => {
                let summary = maintenance_store::uninstaller::remove_ghost_entries(&ghosts);
                MaintOpDone::RemoveGhosts(summary)
            }
            PendingMaintOp::Uninstall { app, silent } => {
                let run_result =
                    maintenance_store::uninstaller::run_official_uninstaller(&app, silent);
                let still_present =
                    maintenance_store::uninstaller::verify_app_still_present(&app);
                let leftovers =
                    maintenance_store::uninstaller::scan_leftovers(&app, false, None);
                MaintOpDone::Uninstall {
                    app,
                    run_result,
                    still_present,
                    leftovers,
                }
            }
            PendingMaintOp::CleanLeftovers {
                app,
                items,
                force_mode,
            } => {
                let summary =
                    maintenance_store::uninstaller::clean_selected_leftovers(&items, force_mode);
                MaintOpDone::CleanLeftovers {
                    app,
                    force_mode,
                    summary,
                }
            }
            PendingMaintOp::ToggleAutostart(enabled) => {
                let result = maintenance_store::startup_junk::set_deskpilot_autostart(enabled);
                MaintOpDone::ToggleAutostart { enabled, result }
            }
            PendingMaintOp::RemoveStartup(entry) => {
                let name = entry.name.clone();
                let result = maintenance_store::startup_junk::remove_startup_entry(&entry);
                MaintOpDone::RemoveStartup { name, result }
            }
            PendingMaintOp::CleanJunk(categories) => {
                let summary = maintenance_store::startup_junk::clean_selected_junk(&categories);
                MaintOpDone::CleanJunk(summary)
            }
            PendingMaintOp::MoveSoftware { app, target_drive } => {
                let app_name = app.display_name.clone();
                let mut emit = |progress: SoftwareMoveProgress| {
                    post_boxed(
                        hwnd_raw,
                        WM_APP_MAINT_MOVE_PROGRESS,
                        MaintMoveProgressMsg { progress },
                    );
                };
                let result = maintenance_store::software_move::move_directory_transactional(
                    &app,
                    target_drive,
                    &mut emit,
                );
                MaintOpDone::MoveSoftware { app_name, result }
            }
            PendingMaintOp::UndoSoftwareMove(record) => {
                let app_name = record.app_name.clone();
                let mut emit = |progress: SoftwareMoveProgress| {
                    post_boxed(
                        hwnd_raw,
                        WM_APP_MAINT_MOVE_PROGRESS,
                        MaintMoveProgressMsg { progress },
                    );
                };
                let result = maintenance_store::software_move::undo_directory_transactional(
                    &record,
                    &mut emit,
                );
                MaintOpDone::UndoSoftwareMove { app_name, result }
            }
        };
        post_boxed(hwnd_raw, WM_APP_MAINT_DONE, MaintDoneMsg { done });
    });
}

struct AiTranslateEventMsg {
    event: TranslateStreamEvent,
    cancel: Arc<AtomicBool>,
}

struct AiTranslateDoneMsg {
    result: Result<TranslateResult, String>,
    cancel: Arc<AtomicBool>,
}

struct AiTestDoneMsg {
    result: Result<String, String>,
}

struct AiHotkeyStatusMsg {
    snapshot: Option<HotkeyStatusSnapshot>,
}

struct AutoWatchStatusMsg {
    status: String,
}

struct AiDiagDoneMsg {
    result: Result<Vec<AiZoneSuggestion>, String>,
}

struct WidgetPackagesMsg {
    packages: Vec<CustomWidgetPackage>,
}

struct WidgetGenDoneMsg {
    result: Result<AiWidgetGenerateResult, String>,
    cancel: Arc<AtomicBool>,
}

fn spawn_ai_translate(
    hwnd: HWND,
    text: String,
    ai: AiConfigSnapshot,
    translate: TranslateConfigSnapshot,
    cancel: Arc<AtomicBool>,
) {
    let hwnd_raw = hwnd.0 as usize;
    std::thread::spawn(move || {
        let cancel_ev = Arc::clone(&cancel);
        let mut emit = move |event: TranslateStreamEvent| {
            if !cancel_ev.load(Ordering::Acquire) {
                post_boxed(
                    hwnd_raw,
                    WM_APP_AI_TRANSLATE_EVENT,
                    AiTranslateEventMsg {
                        event,
                        cancel: Arc::clone(&cancel_ev),
                    },
                );
            }
        };
        let result = ai_store::stream_translate_text(&ai, &translate, &text, &cancel, &mut emit);
        post_boxed(
            hwnd_raw,
            WM_APP_AI_TRANSLATE_DONE,
            AiTranslateDoneMsg { result, cancel },
        );
    });
}

fn spawn_ai_test_connection(hwnd: HWND, ai: AiConfigSnapshot, cancel: Arc<AtomicBool>) {
    let hwnd_raw = hwnd.0 as usize;
    std::thread::spawn(move || {
        let result = ai_store::test_deepseek_connection(&ai, &cancel);
        post_boxed(hwnd_raw, WM_APP_AI_TEST_DONE, AiTestDoneMsg { result });
    });
}

fn spawn_translate_hotkey_probe(hwnd: HWND) {
    let hwnd_raw = hwnd.0 as usize;
    std::thread::spawn(move || {
        let snapshot = query_hotkey_status(160);
        post_boxed(
            hwnd_raw,
            WM_APP_AI_HOTKEY_STATUS,
            AiHotkeyStatusMsg { snapshot },
        );
    });
}

fn spawn_daemon_status_probe(hwnd: HWND) {
    let hwnd_raw = hwnd.0 as usize;
    std::thread::spawn(move || {
        let status = daemon_action("summary")
            .filter(|r| r.ok && !r.message.trim().is_empty())
            .map(|r| r.message)
            .unwrap_or_else(|| "常驻守护未运行（或未连接宿主）".to_string());
        post_boxed(
            hwnd_raw,
            WM_APP_AUTOWATCH_STATUS,
            AutoWatchStatusMsg { status },
        );
    });
}

fn spawn_ai_diag(hwnd: HWND, ai: AiConfigSnapshot, cancel: Arc<AtomicBool>) {
    let hwnd_raw = hwnd.0 as usize;
    std::thread::spawn(move || {
        let _com = ComGuard::init();
        let store = ConfigStore::load_default();
        let items = scan_desktop_for_cleanup(&store);
        let zones = store.zones();
        let result = ai_store::request_ai_desktop_suggestions(&ai, &items, &zones, &cancel);
        post_boxed(hwnd_raw, WM_APP_AI_DIAG_DONE, AiDiagDoneMsg { result });
    });
}

fn spawn_widget_packages_scan(hwnd: HWND) {
    let hwnd_raw = hwnd.0 as usize;
    std::thread::spawn(move || {
        let packages = widget_studio_store::scan_packages();
        post_boxed(
            hwnd_raw,
            WM_APP_WIDGET_PACKAGES,
            WidgetPackagesMsg { packages },
        );
    });
}

fn spawn_widget_generate(
    hwnd: HWND,
    prompt: String,
    ai: AiConfigSnapshot,
    cancel: Arc<AtomicBool>,
) {
    let hwnd_raw = hwnd.0 as usize;
    std::thread::spawn(move || {
        let result = widget_studio_store::generate_widget_with_ai(&ai, &prompt, &cancel);
        post_boxed(
            hwnd_raw,
            WM_APP_WIDGET_GEN_DONE,
            WidgetGenDoneMsg { result, cancel },
        );
    });
}

/// Owned runtime state attached to the Win32 `HWND` via `GWLP_USERDATA` and dropped on `WM_NCDESTROY`.
struct AppState {
    renderer: Option<D2DRenderer>,
    shell: ConsoleShell,
    dpi: f32,
    phys_w: u32,
    phys_h: u32,
    tracking_mouse: bool,
    anim_timer_active: bool,
    caret_timer_active: bool,
    mem_timer_active: bool,
    idle_cleanup_timer_active: bool,
    last_anim_tick: Instant,
    workshop_browse_cancel: Arc<AtomicBool>,
    workshop_preview_cancel: Arc<AtomicBool>,
    workshop_op_cancel: Arc<AtomicBool>,
    workshop_thumb_inflight: Arc<AtomicUsize>,
    cleanup_scan_cancel: Arc<AtomicBool>,
    maint_scan_cancel: Arc<AtomicBool>,
    ai_translate_cancel: Arc<AtomicBool>,
    widget_gen_cancel: Arc<AtomicBool>,
    ai_aux_cancel: Arc<AtomicBool>,
    ipc_exiting: Arc<AtomicBool>,
    ipc_server: Option<ConsoleIpcServer>,
    single_instance_mutex: Option<SingleInstanceMutex>,
    parent_watchdog: Option<ParentWatchdog>,
    cursor_arrow: HCURSOR,
    cursor_hand: HCURSOR,
    cursor_ibeam: HCURSOR,
    cursor_size_all: HCURSOR,
    cursor_size_ns: HCURSOR,
    cursor_size_we: HCURSOR,
    cursor_size_nwse: HCURSOR,
    cursor_size_nesw: HCURSOR,
}

impl AppState {
    #[inline]
    fn scale(&self) -> f32 {
        self.dpi.max(48.0) / 96.0
    }

    #[inline]
    fn to_dip(&self, px: i32, py: i32) -> (f32, f32) {
        let s = self.scale();
        (px as f32 / s, py as f32 / s)
    }

    fn sync_timers(&mut self, hwnd: HWND) {
        let visible = unsafe { IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool() };

        // 1. 60Hz animation timer: active ONLY while scrolls/switches/toasts are moving.
        let need_anim = visible && self.shell.has_active_animations();
        if need_anim && !self.anim_timer_active {
            self.last_anim_tick = Instant::now();
            unsafe {
                let _ = SetTimer(Some(hwnd), TIMER_ANIM, ANIM_INTERVAL_MS, None);
            }
            self.anim_timer_active = true;
        } else if !need_anim && self.anim_timer_active {
            unsafe {
                let _ = KillTimer(Some(hwnd), TIMER_ANIM);
            }
            self.anim_timer_active = false;
        }

        // 2. 500ms caret blink timer: active ONLY when a text input is focused and not IME-composing.
        let need_caret = visible && self.shell.needs_caret_blink();
        if need_caret && !self.caret_timer_active {
            unsafe {
                let _ = SetTimer(Some(hwnd), TIMER_CARET, CARET_INTERVAL_MS, None);
            }
            self.caret_timer_active = true;
        } else if !need_caret && self.caret_timer_active {
            unsafe {
                let _ = KillTimer(Some(hwnd), TIMER_CARET);
            }
            self.caret_timer_active = false;
        }

        // 3. 2000ms memory readout timer: active ONLY while window is visible and not minimized.
        if visible && !self.mem_timer_active {
            unsafe {
                let _ = SetTimer(Some(hwnd), TIMER_MEM, MEM_INTERVAL_MS, None);
            }
            self.mem_timer_active = true;
        } else if !visible && self.mem_timer_active {
            unsafe {
                let _ = KillTimer(Some(hwnd), TIMER_MEM);
            }
            self.mem_timer_active = false;
        }
    }

    fn kill_active_ui_timers(&mut self, hwnd: HWND) {
        if self.anim_timer_active {
            unsafe {
                let _ = KillTimer(Some(hwnd), TIMER_ANIM);
            }
            self.anim_timer_active = false;
        }
        if self.caret_timer_active {
            unsafe {
                let _ = KillTimer(Some(hwnd), TIMER_CARET);
            }
            self.caret_timer_active = false;
        }
        if self.mem_timer_active {
            unsafe {
                let _ = KillTimer(Some(hwnd), TIMER_MEM);
            }
            self.mem_timer_active = false;
        }
    }

    fn kill_all_timers(&mut self, hwnd: HWND) {
        self.kill_active_ui_timers(hwnd);
        if self.idle_cleanup_timer_active {
            unsafe {
                let _ = KillTimer(Some(hwnd), TIMER_IDLE_CLEANUP);
            }
            self.idle_cleanup_timer_active = false;
        }
    }

    fn execute_command(&mut self, hwnd: HWND, cmd: ShellCommand) {
        match cmd {
            ShellCommand::None => {}
            ShellCommand::Minimize => unsafe {
                let _ = ShowWindow(hwnd, SW_MINIMIZE);
            },
            ShellCommand::ToggleMaximize => unsafe {
                if IsZoomed(hwnd).as_bool() {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                } else {
                    let _ = ShowWindow(hwnd, SW_MAXIMIZE);
                }
            },
            ShellCommand::Close => {
                self.ipc_exiting.store(true, Ordering::Release);
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
            }
            ShellCommand::ExitAll => {
                self.ipc_exiting.store(true, Ordering::Release);
                let _ = send_exit_all_to_resident(250);
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
            }
        }
    }

    fn flush_bg_reloads(&mut self, hwnd: HWND) {
        if let Some(kind) = self.shell.take_pending_bg_reload() {
            spawn_bg_load(hwnd, kind);
        }
        for op in self.shell.take_pending_host_ipc_ops() {
            spawn_host_ipc_op(hwnd, op);
        }
        if self.shell.take_pending_settings_runtime_refresh() {
            spawn_settings_runtime_probe(hwnd, 160);
        }
        if self.shell.take_pending_wallpaper_scan() {
            spawn_wallpapers_scan(hwnd);
        }

        // Module 5: Workshop browse, preview, SteamCMD operations & junk probes
        if let Some(query) = self.shell.pending_workshop_browse.take() {
            self.workshop_browse_cancel.store(true, Ordering::Release);
            let cancel = Arc::new(AtomicBool::new(false));
            self.workshop_browse_cancel = Arc::clone(&cancel);
            spawn_workshop_browse(hwnd, query, cancel);
        }
        if std::mem::replace(&mut self.shell.cancel_workshop_preview, false) {
            self.workshop_preview_cancel.store(true, Ordering::Release);
        }
        if let Some((item_id, url)) = self.shell.pending_workshop_preview.take() {
            self.workshop_preview_cancel.store(true, Ordering::Release);
            let cancel = Arc::new(AtomicBool::new(false));
            self.workshop_preview_cancel = Arc::clone(&cancel);
            spawn_workshop_preview_load(hwnd, item_id, url, cancel);
        }
        if std::mem::replace(&mut self.shell.cancel_workshop_op, false) {
            self.workshop_op_cancel.store(true, Ordering::Release);
            std::thread::spawn(workshop_store::steamcmd::abort_active_steamcmd);
        }
        if let Some(op) = self.shell.pending_workshop_op.take() {
            self.workshop_op_cancel.store(true, Ordering::Release);
            let cancel = Arc::new(AtomicBool::new(false));
            self.workshop_op_cancel = Arc::clone(&cancel);
            spawn_workshop_op(hwnd, op, cancel);
        }
        if std::mem::replace(&mut self.shell.pending_workshop_junk_probe, false) {
            let cfg = self.shell.workshop_view.config.clone();
            spawn_workshop_junk_probe(hwnd, cfg);
        }

        // Module 6: Cleanup Radar, Loose Files & System Maintenance
        // Scan workers are cancellable; active file transactions are NEVER cancelled mid-flight.
        if std::mem::replace(&mut self.shell.pending_cleanup_scan, false) {
            self.cleanup_scan_cancel.store(true, Ordering::Release);
            let cancel = Arc::new(AtomicBool::new(false));
            self.cleanup_scan_cancel = Arc::clone(&cancel);
            let store = self.shell.config_store.clone();
            spawn_cleanup_scan(hwnd, store, cancel);
        }
        if let Some(op) = self.shell.pending_cleanup_op.take() {
            spawn_cleanup_op(hwnd, op);
        }
        if std::mem::replace(&mut self.shell.cancel_maint_scan, false) {
            self.maint_scan_cancel.store(true, Ordering::Release);
        }
        if let Some(scan) = self.shell.pending_maint_scan.take() {
            self.maint_scan_cancel.store(true, Ordering::Release);
            let cancel = Arc::new(AtomicBool::new(false));
            self.maint_scan_cancel = Arc::clone(&cancel);
            spawn_maint_scan(hwnd, scan, cancel);
        }
        if let Some(op) = self.shell.pending_maint_op.take() {
            spawn_maint_op(hwnd, op);
        }

        // Module 7: AI Translate, AutoWatch & AI Diagnostics, Widget Studio
        if std::mem::replace(&mut self.shell.cancel_translate, false) {
            self.ai_translate_cancel.store(true, Ordering::Release);
        }
        if let Some((text, ai, translate)) = self.shell.pending_translate_start.take() {
            self.ai_translate_cancel.store(true, Ordering::Release);
            let cancel = Arc::new(AtomicBool::new(false));
            self.ai_translate_cancel = Arc::clone(&cancel);
            spawn_ai_translate(hwnd, text, ai, translate, cancel);
        }
        if let Some(ai) = self.shell.pending_translate_test.take() {
            spawn_ai_test_connection(hwnd, ai, Arc::clone(&self.ai_aux_cancel));
        }
        if std::mem::replace(&mut self.shell.pending_translate_hotkey_probe, false) {
            spawn_translate_hotkey_probe(hwnd);
        }
        if std::mem::replace(&mut self.shell.pending_daemon_status_probe, false) {
            spawn_daemon_status_probe(hwnd);
        }
        if let Some(ai) = self.shell.pending_ai_diag.take() {
            spawn_ai_diag(hwnd, ai, Arc::clone(&self.ai_aux_cancel));
        }
        if std::mem::replace(&mut self.shell.pending_widget_packages_scan, false) {
            spawn_widget_packages_scan(hwnd);
        }
        if std::mem::replace(&mut self.shell.cancel_widget_generate, false) {
            self.widget_gen_cancel.store(true, Ordering::Release);
        }
        if let Some((prompt, ai)) = self.shell.pending_widget_generate.take() {
            self.widget_gen_cancel.store(true, Ordering::Release);
            let cancel = Arc::new(AtomicBool::new(false));
            self.widget_gen_cancel = Arc::clone(&cancel);
            spawn_widget_generate(hwnd, prompt, ai, cancel);
        }
    }

    fn render_frame(&mut self, hwnd: HWND) {
        if self.phys_w == 0 || self.phys_h == 0 {
            return;
        }
        if self.renderer.is_none() {
            if let Ok(ren) = D2DRenderer::new(hwnd, self.phys_w, self.phys_h, self.dpi) {
                let is_warp = ren.is_warp();
                let (lw, lh) = ren.logical_size();
                let maximized = unsafe { IsZoomed(hwnd).as_bool() };
                self.shell.set_viewport(lw, lh, self.dpi, maximized, is_warp);
                if self.shell.wallpaper_bmp.is_none() {
                    if let Some(img) = self.shell.last_wallpaper_img.as_ref() {
                        self.shell.wallpaper_bmp = ren
                            .create_bitmap_from_bgra(img.width, img.height, &img.premul_bgra)
                            .ok();
                    }
                }
                self.renderer = Some(ren);
            } else {
                return;
            }
        }

        let mut device_lost = false;
        if let Some(ren) = self.renderer.as_mut() {
            if let Ok(mut painter) = ren.begin_frame() {
                self.shell.paint(&mut painter);
                if let Ok(FrameStatus::DeviceLost) = painter.end_frame() {
                    device_lost = true;
                }
            }
        }

        if device_lost {
            // Deterministic RAII drop of all GPU bitmaps and old GPU device before recreating.
            self.shell.clear_gpu_resources();
            self.renderer = None;
            if let Ok(ren) = D2DRenderer::new(hwnd, self.phys_w, self.phys_h, self.dpi) {
                let is_warp = ren.is_warp();
                let (lw, lh) = ren.logical_size();
                let maximized = unsafe { IsZoomed(hwnd).as_bool() };
                self.shell.set_viewport(lw, lh, self.dpi, maximized, is_warp);
                if let Some(img) = self.shell.last_wallpaper_img.as_ref() {
                    self.shell.wallpaper_bmp = ren
                        .create_bitmap_from_bgra(img.width, img.height, &img.premul_bgra)
                        .ok();
                }
                self.renderer = Some(ren);
                if let Some(r) = self.renderer.as_mut() {
                    if let Ok(mut painter) = r.begin_frame() {
                        self.shell.paint(&mut painter);
                        let _ = painter.end_frame();
                    }
                }
            }
        }

        let cover_batch = self.shell.take_pending_cover_requests(8);
        if !cover_batch.is_empty() {
            spawn_cover_decode_batch(hwnd, cover_batch);
        }

        let inflight = self.workshop_thumb_inflight.load(Ordering::Acquire);
        let avail = WORKSHOP_THUMB_MAX_INFLIGHT.saturating_sub(inflight);
        if avail > 0 {
            let urls = self.shell.take_pending_workshop_thumb_requests(avail);
            for url in urls {
                spawn_workshop_thumb_fetch(hwnd, url, Arc::clone(&self.workshop_thumb_inflight));
            }
        }
    }
}

#[inline]
fn request_repaint(hwnd: HWND) {
    unsafe {
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

#[inline]
fn lparam_point(lparam: LPARAM) -> (i32, i32) {
    let x = (lparam.0 & 0xFFFF) as u16 as i16 as i32;
    let y = ((lparam.0 >> 16) & 0xFFFF) as u16 as i16 as i32;
    (x, y)
}

#[inline]
fn is_key_down(vk: i32) -> bool {
    (unsafe { GetKeyState(vk) } as u16 & 0x8000) != 0
}

#[inline]
unsafe fn get_state<'a>(hwnd: HWND) -> Option<&'a mut AppState> {
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut AppState;
    if ptr.is_null() {
        None
    } else {
        Some(unsafe { &mut *ptr })
    }
}

fn query_initial_window_rect(dpi: f32) -> (i32, i32, i32, i32) {
    let scale = dpi.max(48.0) / 96.0;
    let w = (DEFAULT_WIN_W * scale).round() as i32;
    let h = (DEFAULT_WIN_H * scale).round() as i32;

    let hmon = unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) };
    let mut mi = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if unsafe { GetMonitorInfoW(hmon, &mut mi).as_bool() } {
        let work_w = mi.rcWork.right - mi.rcWork.left;
        let work_h = mi.rcWork.bottom - mi.rcWork.top;
        let clamped_w = w.min(work_w.max(640));
        let clamped_h = h.min(work_h.max(480));
        let x = mi.rcWork.left + (work_w - clamped_w) / 2;
        let y = mi.rcWork.top + (work_h - clamped_h) / 2;
        (x, y, clamped_w, clamped_h)
    } else {
        (100, 80, w, h)
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_NCCALCSIZE => {
            if wparam.0 != 0 {
                return LRESULT(0);
            }
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_GETMINMAXINFO => {
            let mmi = lparam.0 as *mut MINMAXINFO;
            if !mmi.is_null() {
                let win_dpi = unsafe { GetDpiForWindow(hwnd) };
                let dpi = if win_dpi >= 48 {
                    win_dpi as f32
                } else {
                    unsafe { GetDpiForSystem().max(96) as f32 }
                };
                let scale = dpi / 96.0;
                unsafe {
                    (*mmi).ptMinTrackSize.x = (MIN_WIN_W * scale).round() as i32;
                    (*mmi).ptMinTrackSize.y = (MIN_WIN_H * scale).round() as i32;
                }

                // Strictly clamp maximized frameless popup window to monitor `rcWork`
                // so it NEVER covers the Windows taskbar!
                let hmon = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
                let mut mi = MONITORINFO {
                    cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                if unsafe { GetMonitorInfoW(hmon, &mut mi).as_bool() } {
                    unsafe {
                        (*mmi).ptMaxPosition.x = mi.rcWork.left - mi.rcMonitor.left;
                        (*mmi).ptMaxPosition.y = mi.rcWork.top - mi.rcMonitor.top;
                        (*mmi).ptMaxSize.x = mi.rcWork.right - mi.rcWork.left;
                        (*mmi).ptMaxSize.y = mi.rcWork.bottom - mi.rcWork.top;
                    }
                }
            }
            return LRESULT(0);
        }
        WM_CLOSE => {
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            return LRESULT(0);
        }
        WM_DESTROY => {
            if let Some(app) = unsafe { get_state(hwnd) } {
                // Release reverse IPC server and single-instance Mutex FIRST to prevent
                // instant close-and-reopen races (matching Program.ConsoleHost.cs).
                app.ipc_exiting.store(true, Ordering::Release);
                if let Some(mut srv) = app.ipc_server.take() {
                    srv.stop();
                }
                app.single_instance_mutex = None;
                if let Some(mut watch) = app.parent_watchdog.take() {
                    watch.stop();
                }

                app.workshop_browse_cancel.store(true, Ordering::Release);
                app.workshop_preview_cancel.store(true, Ordering::Release);
                app.workshop_op_cancel.store(true, Ordering::Release);
                app.cleanup_scan_cancel.store(true, Ordering::Release);
                app.maint_scan_cancel.store(true, Ordering::Release);
                app.ai_translate_cancel.store(true, Ordering::Release);
                app.widget_gen_cancel.store(true, Ordering::Release);
                app.ai_aux_cancel.store(true, Ordering::Release);
                workshop_store::steamcmd::abort_active_steamcmd();
                app.kill_all_timers(hwnd);
                app.shell.clear_gpu_resources();
                app.renderer = None;
            }
            unsafe {
                PostQuitMessage(0);
            }
            return LRESULT(0);
        }
        WM_NCDESTROY => {
            let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut AppState;
            if !ptr.is_null() {
                unsafe {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    drop(Box::from_raw(ptr));
                }
            }
            return LRESULT(0);
        }
        _ => {}
    }

    let Some(app) = (unsafe { get_state(hwnd) }) else {
        if msg == WM_APP_BG_LOADED {
            let raw_ptr = lparam.0 as *mut BgLoadResult;
            if !raw_ptr.is_null() {
                unsafe {
                    drop(Box::from_raw(raw_ptr));
                }
            }
            return LRESULT(0);
        }
        if msg == WM_APP_SETTINGS_STATUS {
            let raw_ptr = lparam.0 as *mut SettingsRuntimeStatus;
            if !raw_ptr.is_null() {
                unsafe {
                    drop(Box::from_raw(raw_ptr));
                }
            }
            return LRESULT(0);
        }
        if msg == WM_APP_WALLPAPERS_LOADED {
            let raw_ptr = lparam.0 as *mut WallpapersScanResult;
            if !raw_ptr.is_null() {
                unsafe {
                    drop(Box::from_raw(raw_ptr));
                }
            }
            return LRESULT(0);
        }
        if msg == WM_APP_COVER_DECODED {
            let raw_ptr = lparam.0 as *mut DecodedCoverBatch;
            if !raw_ptr.is_null() {
                unsafe {
                    drop(Box::from_raw(raw_ptr));
                }
            }
            return LRESULT(0);
        }
        if msg == WM_APP_WORKSHOP_BROWSE {
            let raw_ptr = lparam.0 as *mut WorkshopBrowseMsg;
            if !raw_ptr.is_null() {
                unsafe {
                    drop(Box::from_raw(raw_ptr));
                }
            }
            return LRESULT(0);
        }
        if msg == WM_APP_WORKSHOP_THUMB {
            let raw_ptr = lparam.0 as *mut WorkshopThumbMsg;
            if !raw_ptr.is_null() {
                unsafe {
                    drop(Box::from_raw(raw_ptr));
                }
            }
            return LRESULT(0);
        }
        if msg == WM_APP_WORKSHOP_PREVIEW {
            let raw_ptr = lparam.0 as *mut WorkshopPreviewMsg;
            if !raw_ptr.is_null() {
                unsafe {
                    drop(Box::from_raw(raw_ptr));
                }
            }
            return LRESULT(0);
        }
        if msg == WM_APP_WORKSHOP_PROGRESS {
            let raw_ptr = lparam.0 as *mut WorkshopProgressMsg;
            if !raw_ptr.is_null() {
                unsafe {
                    drop(Box::from_raw(raw_ptr));
                }
            }
            return LRESULT(0);
        }
        if msg == WM_APP_WORKSHOP_DONE {
            let raw_ptr = lparam.0 as *mut WorkshopDoneMsg;
            if !raw_ptr.is_null() {
                unsafe {
                    drop(Box::from_raw(raw_ptr));
                }
            }
            return LRESULT(0);
        }
        if msg == WM_APP_WORKSHOP_JUNK {
            let raw_ptr = lparam.0 as *mut WorkshopJunkMsg;
            if !raw_ptr.is_null() {
                unsafe {
                    drop(Box::from_raw(raw_ptr));
                }
            }
            return LRESULT(0);
        }
        if msg == WM_APP_CLEANUP_SCANNED {
            let raw_ptr = lparam.0 as *mut CleanupScanMsg;
            if !raw_ptr.is_null() {
                unsafe {
                    drop(Box::from_raw(raw_ptr));
                }
            }
            return LRESULT(0);
        }
        if msg == WM_APP_CLEANUP_DONE {
            let raw_ptr = lparam.0 as *mut CleanupDoneMsg;
            if !raw_ptr.is_null() {
                unsafe {
                    drop(Box::from_raw(raw_ptr));
                }
            }
            return LRESULT(0);
        }
        if msg == WM_APP_MAINT_SCANNED {
            let raw_ptr = lparam.0 as *mut MaintScanMsg;
            if !raw_ptr.is_null() {
                unsafe {
                    drop(Box::from_raw(raw_ptr));
                }
            }
            return LRESULT(0);
        }
        if msg == WM_APP_MAINT_MOVE_PROGRESS {
            let raw_ptr = lparam.0 as *mut MaintMoveProgressMsg;
            if !raw_ptr.is_null() {
                unsafe {
                    drop(Box::from_raw(raw_ptr));
                }
            }
            return LRESULT(0);
        }
        if msg == WM_APP_MAINT_DONE {
            let raw_ptr = lparam.0 as *mut MaintDoneMsg;
            if !raw_ptr.is_null() {
                unsafe {
                    drop(Box::from_raw(raw_ptr));
                }
            }
            return LRESULT(0);
        }
        if msg == WM_APP_AI_TRANSLATE_EVENT {
            let raw_ptr = lparam.0 as *mut AiTranslateEventMsg;
            if !raw_ptr.is_null() {
                unsafe {
                    drop(Box::from_raw(raw_ptr));
                }
            }
            return LRESULT(0);
        }
        if msg == WM_APP_AI_TRANSLATE_DONE {
            let raw_ptr = lparam.0 as *mut AiTranslateDoneMsg;
            if !raw_ptr.is_null() {
                unsafe {
                    drop(Box::from_raw(raw_ptr));
                }
            }
            return LRESULT(0);
        }
        if msg == WM_APP_AI_TEST_DONE {
            let raw_ptr = lparam.0 as *mut AiTestDoneMsg;
            if !raw_ptr.is_null() {
                unsafe {
                    drop(Box::from_raw(raw_ptr));
                }
            }
            return LRESULT(0);
        }
        if msg == WM_APP_AI_HOTKEY_STATUS {
            let raw_ptr = lparam.0 as *mut AiHotkeyStatusMsg;
            if !raw_ptr.is_null() {
                unsafe {
                    drop(Box::from_raw(raw_ptr));
                }
            }
            return LRESULT(0);
        }
        if msg == WM_APP_AUTOWATCH_STATUS {
            let raw_ptr = lparam.0 as *mut AutoWatchStatusMsg;
            if !raw_ptr.is_null() {
                unsafe {
                    drop(Box::from_raw(raw_ptr));
                }
            }
            return LRESULT(0);
        }
        if msg == WM_APP_AI_DIAG_DONE {
            let raw_ptr = lparam.0 as *mut AiDiagDoneMsg;
            if !raw_ptr.is_null() {
                unsafe {
                    drop(Box::from_raw(raw_ptr));
                }
            }
            return LRESULT(0);
        }
        if msg == WM_APP_WIDGET_PACKAGES {
            let raw_ptr = lparam.0 as *mut WidgetPackagesMsg;
            if !raw_ptr.is_null() {
                unsafe {
                    drop(Box::from_raw(raw_ptr));
                }
            }
            return LRESULT(0);
        }
        if msg == WM_APP_WIDGET_GEN_DONE {
            let raw_ptr = lparam.0 as *mut WidgetGenDoneMsg;
            if !raw_ptr.is_null() {
                unsafe {
                    drop(Box::from_raw(raw_ptr));
                }
            }
            return LRESULT(0);
        }
        if msg == WM_APP_IPC_CMD {
            let raw_ptr = lparam.0 as *mut ConsoleIpcCommand;
            if !raw_ptr.is_null() {
                unsafe {
                    drop(Box::from_raw(raw_ptr));
                }
            }
            return LRESULT(0);
        }
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    };

    match msg {
        WM_NCHITTEST => {
            let (sx, sy) = lparam_point(lparam);
            let mut pt = POINT { x: sx, y: sy };
            unsafe {
                let _ = ScreenToClient(hwnd, &mut pt);
            }
            let (dx, dy) = app.to_dip(pt.x, pt.y);
            LRESULT(app.shell.hit_test_nc(dx, dy))
        }
        WM_DPICHANGED => {
            let new_dpi = ((wparam.0 & 0xFFFF) as u32).max(48) as f32;
            app.dpi = new_dpi;
            let suggested = lparam.0 as *const RECT;
            if !suggested.is_null() {
                let rc = unsafe { *suggested };
                let w = (rc.right - rc.left).max(1);
                let h = (rc.bottom - rc.top).max(1);
                unsafe {
                    let _ = SetWindowPos(
                        hwnd,
                        None,
                        rc.left,
                        rc.top,
                        w,
                        h,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
            }
            let mut cr = RECT::default();
            if unsafe { GetClientRect(hwnd, &mut cr).is_ok() } {
                app.phys_w = (cr.right - cr.left).max(1) as u32;
                app.phys_h = (cr.bottom - cr.top).max(1) as u32;
                if let Some(ren) = app.renderer.as_mut() {
                    let _ = ren.resize(app.phys_w, app.phys_h, app.dpi);
                    let (lw, lh) = ren.logical_size();
                    let maximized = unsafe { IsZoomed(hwnd).as_bool() };
                    app.shell
                        .set_viewport(lw, lh, app.dpi, maximized, ren.is_warp());
                }
                app.render_frame(hwnd);
            }
            LRESULT(0)
        }
        WM_SIZE => {
            if wparam.0 == SIZE_MINIMIZED as usize {
                // Cancel active read-only scans only — NEVER interrupt active OS file transactions.
                app.cleanup_scan_cancel.store(true, Ordering::Release);
                app.maint_scan_cancel.store(true, Ordering::Release);
                app.kill_active_ui_timers(hwnd);
                if !app.idle_cleanup_timer_active {
                    unsafe {
                        let _ = SetTimer(Some(hwnd), TIMER_IDLE_CLEANUP, IDLE_CLEANUP_INTERVAL_MS, None);
                    }
                    app.idle_cleanup_timer_active = true;
                }
                if let Some(ren) = app.renderer.as_ref() {
                    ren.trim();
                }
                return LRESULT(0);
            }
            if app.idle_cleanup_timer_active {
                unsafe {
                    let _ = KillTimer(Some(hwnd), TIMER_IDLE_CLEANUP);
                }
                app.idle_cleanup_timer_active = false;
            }
            let w = (lparam.0 & 0xFFFF) as u32;
            let h = ((lparam.0 >> 16) & 0xFFFF) as u32;
            if w > 0 && h > 0 {
                app.phys_w = w;
                app.phys_h = h;
                let win_dpi = unsafe { GetDpiForWindow(hwnd) };
                if win_dpi >= 48 {
                    app.dpi = win_dpi as f32;
                }
                let maximized = unsafe { IsZoomed(hwnd).as_bool() };
                if let Some(ren) = app.renderer.as_mut() {
                    let _ = ren.resize(w, h, app.dpi);
                    let (lw, lh) = ren.logical_size();
                    app.shell
                        .set_viewport(lw, lh, app.dpi, maximized, ren.is_warp());
                } else {
                    let (lw, lh) = app.to_dip(w as i32, h as i32);
                    app.shell.set_viewport(lw, lh, app.dpi, maximized, false);
                }
                app.render_frame(hwnd);
                app.sync_timers(hwnd);
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            unsafe {
                let _ = BeginPaint(hwnd, &mut ps);
                let _ = EndPaint(hwnd, &ps);
            }
            app.render_frame(hwnd);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            if !app.tracking_mouse {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                if unsafe { TrackMouseEvent(&mut tme).is_ok() } {
                    app.tracking_mouse = true;
                }
            }
            let (px, py) = lparam_point(lparam);
            let (dx, dy) = app.to_dip(px, py);
            let alt = is_key_down(VK_MENU.0 as i32);
            if app
                .shell
                .on_pointer_move_ex(app.renderer.as_mut(), dx, dy, alt)
            {
                app.sync_timers(hwnd);
                request_repaint(hwnd);
            }
            app.flush_bg_reloads(hwnd);
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            app.tracking_mouse = false;
            if app.shell.on_mouse_leave() {
                request_repaint(hwnd);
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            unsafe {
                let _ = SetFocus(Some(hwnd));
                SetCapture(hwnd);
            }
            let (px, py) = lparam_point(lparam);
            let (dx, dy) = app.to_dip(px, py);
            let shift = is_key_down(VK_SHIFT.0 as i32);
            let alt = is_key_down(VK_MENU.0 as i32);
            let double_click = msg == WM_LBUTTONDBLCLK;
            let (dirty, cmd) = app.shell.on_pointer_down_ex(
                app.renderer.as_mut(),
                dx,
                dy,
                shift,
                alt,
                double_click,
            );
            if cmd != ShellCommand::None {
                app.execute_command(hwnd, cmd);
            } else {
                app.flush_bg_reloads(hwnd);
                app.sync_timers(hwnd);
                if dirty {
                    request_repaint(hwnd);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            unsafe {
                let _ = ReleaseCapture();
            }
            if app.shell.on_pointer_up() {
                request_repaint(hwnd);
            }
            app.flush_bg_reloads(hwnd);
            app.sync_timers(hwnd);
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            if app.shell.on_pointer_up() {
                request_repaint(hwnd);
            }
            app.flush_bg_reloads(hwnd);
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) as u16) as i16 as f32;
            let lines = (delta / 120.0) * 3.0;
            let (sx, sy) = lparam_point(lparam);
            let mut pt = POINT { x: sx, y: sy };
            unsafe {
                let _ = ScreenToClient(hwnd, &mut pt);
            }
            let (dx, dy) = app.to_dip(pt.x, pt.y);
            if app.shell.on_wheel(lines, dx, dy) {
                app.sync_timers(hwnd);
                request_repaint(hwnd);
            }
            app.flush_bg_reloads(hwnd);
            LRESULT(0)
        }
        WM_SETCURSOR => {
            let hit_code = (lparam.0 & 0xFFFF) as isize;
            if hit_code == 1 {
                let mut pt = POINT::default();
                if unsafe { GetCursorPos(&mut pt).is_ok() } {
                    unsafe {
                        let _ = ScreenToClient(hwnd, &mut pt);
                    }
                    let (dx, dy) = app.to_dip(pt.x, pt.y);
                    let cursor = match app.shell.cursor_at(dx, dy) {
                        ShellCursor::Arrow => app.cursor_arrow,
                        ShellCursor::Hand => app.cursor_hand,
                        ShellCursor::IBeam => app.cursor_ibeam,
                        ShellCursor::SizeAll => app.cursor_size_all,
                        ShellCursor::SizeNS => app.cursor_size_ns,
                        ShellCursor::SizeWE => app.cursor_size_we,
                        ShellCursor::SizeNWSE => app.cursor_size_nwse,
                        ShellCursor::SizeNESW => app.cursor_size_nesw,
                    };
                    unsafe {
                        SetCursor(Some(cursor));
                    }
                    return LRESULT(1);
                }
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_KEYDOWN => {
            let vk = (wparam.0 & 0xFFFF) as u16;
            let ctrl = is_key_down(VK_CONTROL.0 as i32);
            let shift = is_key_down(VK_SHIFT.0 as i32);
            let (dirty, cmd) = app.shell.on_key_down(vk, ctrl, shift, hwnd);
            if cmd != ShellCommand::None {
                app.execute_command(hwnd, cmd);
            } else {
                app.flush_bg_reloads(hwnd);
                app.sync_timers(hwnd);
                if dirty {
                    request_repaint(hwnd);
                }
            }
            LRESULT(0)
        }
        WM_APP_BG_LOADED => {
            let raw_ptr = lparam.0 as *mut BgLoadResult;
            if !raw_ptr.is_null() {
                let result = unsafe { Box::from_raw(raw_ptr) };
                let wallpaper_bmp = match &result.wallpaper_img {
                    Some(Some(img)) => Some(app.renderer.as_ref().and_then(|ren| {
                        ren.create_bitmap_from_bgra(img.width, img.height, &img.premul_bgra)
                            .ok()
                    })),
                    Some(None) => Some(None),
                    None => None,
                };
                if let Some(widgets) = result.custom_widgets {
                    app.shell.apply_custom_widgets(widgets);
                }
                app.shell.apply_bg_load(
                    result.entries,
                    result.snapshot,
                    result.wallpaper_img,
                    wallpaper_bmp,
                );
                app.sync_timers(hwnd);
                request_repaint(hwnd);
            }
            LRESULT(0)
        }
        WM_APP_SETTINGS_STATUS => {
            let raw_ptr = lparam.0 as *mut SettingsRuntimeStatus;
            if !raw_ptr.is_null() {
                let status = unsafe { Box::from_raw(raw_ptr) };
                app.shell.apply_settings_runtime_status(*status);
                app.sync_timers(hwnd);
                request_repaint(hwnd);
            }
            LRESULT(0)
        }
        WM_APP_WALLPAPERS_LOADED => {
            let raw_ptr = lparam.0 as *mut WallpapersScanResult;
            if !raw_ptr.is_null() {
                let scan = unsafe { Box::from_raw(raw_ptr) };
                app.shell.apply_wallpapers_scan(
                    scan.entries,
                    scan.native_packs,
                    scan.active_library_file,
                    scan.engine_settings,
                    scan.native_stats,
                );
                app.sync_timers(hwnd);
                request_repaint(hwnd);
            }
            LRESULT(0)
        }
        WM_APP_COVER_DECODED => {
            let raw_ptr = lparam.0 as *mut DecodedCoverBatch;
            if !raw_ptr.is_null() {
                let batch = unsafe { Box::from_raw(raw_ptr) };
                let mut uploaded = false;
                if let Some(ren) = app.renderer.as_ref() {
                    for (path, img) in batch.items {
                        let byte_len = img.premul_bgra.len();
                        if let Ok(bmp) =
                            ren.create_bitmap_from_bgra(img.width, img.height, &img.premul_bgra)
                        {
                            app.shell.cover_cache.insert(
                                cover_cache_key(&path),
                                bmp,
                                img.width,
                                img.height,
                                byte_len,
                            );
                            uploaded = true;
                        }
                    }
                }
                if uploaded {
                    request_repaint(hwnd);
                }
            }
            LRESULT(0)
        }
        WM_APP_WORKSHOP_BROWSE => {
            let raw_ptr = lparam.0 as *mut WorkshopBrowseMsg;
            if !raw_ptr.is_null() {
                let msg_box = unsafe { Box::from_raw(raw_ptr) };
                if !msg_box.cancel.load(Ordering::Acquire) {
                    app.shell.workshop_view.on_browse_loaded(msg_box.result);
                    app.flush_bg_reloads(hwnd);
                    app.sync_timers(hwnd);
                    request_repaint(hwnd);
                }
            }
            LRESULT(0)
        }
        WM_APP_WORKSHOP_THUMB => {
            let raw_ptr = lparam.0 as *mut WorkshopThumbMsg;
            if !raw_ptr.is_null() {
                let thumb = unsafe { Box::from_raw(raw_ptr) };
                if let Some(ren) = app.renderer.as_ref() {
                    let byte_len = thumb.img.premul_bgra.len();
                    if let Ok(bmp) = ren.create_bitmap_from_bgra(
                        thumb.img.width,
                        thumb.img.height,
                        &thumb.img.premul_bgra,
                    ) {
                        app.shell.workshop_cover_cache.insert(
                            thumb.url,
                            bmp,
                            thumb.img.width,
                            thumb.img.height,
                            byte_len,
                        );
                        let cover_bytes = app.shell.workshop_cover_cache.total_bytes();
                        let junk_bytes = app.shell.workshop_view.transient_junk_bytes;
                        app.shell
                            .workshop_view
                            .set_cache_metrics(cover_bytes, junk_bytes);
                        request_repaint(hwnd);
                    }
                }
            }
            LRESULT(0)
        }
        WM_APP_WORKSHOP_PREVIEW => {
            let raw_ptr = lparam.0 as *mut WorkshopPreviewMsg;
            if !raw_ptr.is_null() {
                let preview = unsafe { Box::from_raw(raw_ptr) };
                // 0-second retention check BEFORE any GPU bitmap upload!
                if !preview.cancel.load(Ordering::Acquire)
                    && app.shell.workshop_view.is_preview_open_for(&preview.item_id)
                {
                    match preview.result {
                        Ok(media) => {
                            let mut gpu_frames = Vec::with_capacity(media.frames.len());
                            if let Some(ren) = app.renderer.as_ref() {
                                for frame in media.frames {
                                    if let Ok(bmp) = ren.create_bitmap_from_bgra(
                                        frame.width,
                                        frame.height,
                                        &frame.rgba_bgra_premul,
                                    ) {
                                        gpu_frames.push(PreviewGpuFrame {
                                            bmp,
                                            delay_ms: frame.delay_ms,
                                        });
                                    }
                                }
                            }
                            if gpu_frames.is_empty() {
                                app.shell
                                    .workshop_view
                                    .on_preview_media_failed(&preview.item_id);
                            } else {
                                app.shell.workshop_view.on_preview_media_loaded(
                                    &preview.item_id,
                                    gpu_frames,
                                    media.is_animated,
                                    media.width,
                                    media.height,
                                );
                            }
                        }
                        Err(_) => {
                            app.shell
                                .workshop_view
                                .on_preview_media_failed(&preview.item_id);
                        }
                    }
                    app.sync_timers(hwnd);
                    request_repaint(hwnd);
                }
            }
            LRESULT(0)
        }
        WM_APP_WORKSHOP_PROGRESS => {
            let raw_ptr = lparam.0 as *mut WorkshopProgressMsg;
            if !raw_ptr.is_null() {
                let prog = unsafe { Box::from_raw(raw_ptr) };
                app.shell
                    .on_workshop_op_progress(prog.for_settings, prog.progress);
                app.sync_timers(hwnd);
                request_repaint(hwnd);
            }
            LRESULT(0)
        }
        WM_APP_WORKSHOP_DONE => {
            let raw_ptr = lparam.0 as *mut WorkshopDoneMsg;
            if !raw_ptr.is_null() {
                let msg_box = unsafe { Box::from_raw(raw_ptr) };
                app.shell.on_workshop_op_done(msg_box.done);
                app.flush_bg_reloads(hwnd);
                app.sync_timers(hwnd);
                request_repaint(hwnd);
            }
            LRESULT(0)
        }
        WM_APP_WORKSHOP_JUNK => {
            let raw_ptr = lparam.0 as *mut WorkshopJunkMsg;
            if !raw_ptr.is_null() {
                let junk = unsafe { Box::from_raw(raw_ptr) };
                let cover_bytes = app.shell.workshop_cover_cache.total_bytes();
                app.shell
                    .workshop_view
                    .set_cache_metrics(cover_bytes, junk.bytes);
                request_repaint(hwnd);
            }
            LRESULT(0)
        }
        WM_APP_CLEANUP_SCANNED => {
            let raw_ptr = lparam.0 as *mut CleanupScanMsg;
            if !raw_ptr.is_null() {
                let msg_box = unsafe { Box::from_raw(raw_ptr) };
                if !msg_box.cancel.load(Ordering::Acquire) {
                    app.shell.apply_cleanup_scan(msg_box.payload);
                    app.flush_bg_reloads(hwnd);
                    app.sync_timers(hwnd);
                    request_repaint(hwnd);
                }
            }
            LRESULT(0)
        }
        WM_APP_CLEANUP_DONE => {
            let raw_ptr = lparam.0 as *mut CleanupDoneMsg;
            if !raw_ptr.is_null() {
                let msg_box = unsafe { Box::from_raw(raw_ptr) };
                app.shell.on_cleanup_op_done(msg_box.done);
                app.flush_bg_reloads(hwnd);
                app.sync_timers(hwnd);
                request_repaint(hwnd);
            }
            LRESULT(0)
        }
        WM_APP_MAINT_SCANNED => {
            let raw_ptr = lparam.0 as *mut MaintScanMsg;
            if !raw_ptr.is_null() {
                let msg_box = unsafe { Box::from_raw(raw_ptr) };
                if !msg_box.cancel.load(Ordering::Acquire) {
                    app.shell.apply_maint_scan(msg_box.payload);
                    app.flush_bg_reloads(hwnd);
                    app.sync_timers(hwnd);
                    request_repaint(hwnd);
                }
            }
            LRESULT(0)
        }
        WM_APP_MAINT_MOVE_PROGRESS => {
            let raw_ptr = lparam.0 as *mut MaintMoveProgressMsg;
            if !raw_ptr.is_null() {
                let msg_box = unsafe { Box::from_raw(raw_ptr) };
                app.shell.on_maint_move_progress(msg_box.progress);
                app.sync_timers(hwnd);
                request_repaint(hwnd);
            }
            LRESULT(0)
        }
        WM_APP_MAINT_DONE => {
            let raw_ptr = lparam.0 as *mut MaintDoneMsg;
            if !raw_ptr.is_null() {
                let msg_box = unsafe { Box::from_raw(raw_ptr) };
                app.shell.on_maint_op_done(msg_box.done);
                app.flush_bg_reloads(hwnd);
                app.sync_timers(hwnd);
                request_repaint(hwnd);
            }
            LRESULT(0)
        }
        WM_APP_AI_TRANSLATE_EVENT => {
            let raw_ptr = lparam.0 as *mut AiTranslateEventMsg;
            if !raw_ptr.is_null() {
                let msg_box = unsafe { Box::from_raw(raw_ptr) };
                if Arc::ptr_eq(&msg_box.cancel, &app.ai_translate_cancel)
                    && !msg_box.cancel.load(Ordering::Acquire)
                {
                    match msg_box.event {
                        TranslateStreamEvent::Reasoning => {
                            app.shell.ai_translate_view.on_stream_reasoning();
                        }
                        TranslateStreamEvent::Delta(delta) => {
                            app.shell.ai_translate_view.on_stream_delta(&delta);
                        }
                    }
                    app.sync_timers(hwnd);
                    request_repaint(hwnd);
                }
            }
            LRESULT(0)
        }
        WM_APP_AI_TRANSLATE_DONE => {
            let raw_ptr = lparam.0 as *mut AiTranslateDoneMsg;
            if !raw_ptr.is_null() {
                let msg_box = unsafe { Box::from_raw(raw_ptr) };
                if Arc::ptr_eq(&msg_box.cancel, &app.ai_translate_cancel) {
                    app.shell
                        .ai_translate_view
                        .on_stream_finished(msg_box.result);
                    app.sync_timers(hwnd);
                    request_repaint(hwnd);
                }
            }
            LRESULT(0)
        }
        WM_APP_AI_TEST_DONE => {
            let raw_ptr = lparam.0 as *mut AiTestDoneMsg;
            if !raw_ptr.is_null() {
                let msg_box = unsafe { Box::from_raw(raw_ptr) };
                app.shell
                    .ai_translate_view
                    .on_test_connection_finished(msg_box.result);
                app.sync_timers(hwnd);
                request_repaint(hwnd);
            }
            LRESULT(0)
        }
        WM_APP_AI_HOTKEY_STATUS => {
            let raw_ptr = lparam.0 as *mut AiHotkeyStatusMsg;
            if !raw_ptr.is_null() {
                let msg_box = unsafe { Box::from_raw(raw_ptr) };
                if let Some(snap) = msg_box.snapshot {
                    app.shell.ai_translate_view.set_hotkey_status(
                        snap.translate_registered,
                        (!snap.translate_error.trim().is_empty()).then_some(snap.translate_error),
                        (!snap.translate_hotkey.trim().is_empty()).then_some(snap.translate_hotkey),
                    );
                } else {
                    app.shell.ai_translate_view.set_hotkey_status(
                        false,
                        Some("常驻宿主未连接（热键不可用）".to_string()),
                        None,
                    );
                }
                app.sync_timers(hwnd);
                request_repaint(hwnd);
            }
            LRESULT(0)
        }
        WM_APP_AUTOWATCH_STATUS => {
            let raw_ptr = lparam.0 as *mut AutoWatchStatusMsg;
            if !raw_ptr.is_null() {
                let msg_box = unsafe { Box::from_raw(raw_ptr) };
                app.shell.autowatch_view.set_daemon_status(msg_box.status);
                app.sync_timers(hwnd);
                request_repaint(hwnd);
            }
            LRESULT(0)
        }
        WM_APP_AI_DIAG_DONE => {
            let raw_ptr = lparam.0 as *mut AiDiagDoneMsg;
            if !raw_ptr.is_null() {
                let msg_box = unsafe { Box::from_raw(raw_ptr) };
                app.shell
                    .autowatch_view
                    .apply_ai_suggestions(msg_box.result);
                app.sync_timers(hwnd);
                request_repaint(hwnd);
            }
            LRESULT(0)
        }
        WM_APP_WIDGET_PACKAGES => {
            let raw_ptr = lparam.0 as *mut WidgetPackagesMsg;
            if !raw_ptr.is_null() {
                let msg_box = unsafe { Box::from_raw(raw_ptr) };
                app.shell.widget_studio_view.set_packages(msg_box.packages);
                app.sync_timers(hwnd);
                request_repaint(hwnd);
            }
            LRESULT(0)
        }
        WM_APP_WIDGET_GEN_DONE => {
            let raw_ptr = lparam.0 as *mut WidgetGenDoneMsg;
            if !raw_ptr.is_null() {
                let msg_box = unsafe { Box::from_raw(raw_ptr) };
                if Arc::ptr_eq(&msg_box.cancel, &app.widget_gen_cancel) {
                    app.shell
                        .widget_studio_view
                        .on_generate_finished(msg_box.result);
                    app.sync_timers(hwnd);
                    request_repaint(hwnd);
                }
            }
            LRESULT(0)
        }
        WM_APP_IPC_CMD => {
            let raw_ptr = lparam.0 as *mut ConsoleIpcCommand;
            if !raw_ptr.is_null() {
                let cmd = unsafe { *Box::from_raw(raw_ptr) };
                match cmd {
                    ConsoleIpcCommand::OpenTab { tab } | ConsoleIpcCommand::Activate { tab } => {
                        let target_tab = tab.and_then(ConsoleTab::from_index);
                        app.shell.reload_from_host_notification(target_tab);
                        if let Some(t) = target_tab {
                            app.shell.select_tab(t);
                        }
                        restore_and_activate_window(hwnd);
                        app.flush_bg_reloads(hwnd);
                        app.sync_timers(hwnd);
                        request_repaint(hwnd);
                    }
                    ConsoleIpcCommand::RefreshTab { tab, action: _ } => {
                        let tab_hint = tab.and_then(ConsoleTab::from_index);
                        app.shell.reload_from_host_notification(tab_hint);
                        app.flush_bg_reloads(hwnd);
                        app.sync_timers(hwnd);
                        request_repaint(hwnd);
                    }
                    ConsoleIpcCommand::NotifyDesktopChanged { action: _ } => {
                        app.shell
                            .reload_from_host_notification(Some(ConsoleTab::ZonesMap));
                        app.flush_bg_reloads(hwnd);
                        app.sync_timers(hwnd);
                        request_repaint(hwnd);
                    }
                    ConsoleIpcCommand::ExitAll => {
                        app.ipc_exiting.store(true, Ordering::Release);
                        unsafe {
                            let _ = DestroyWindow(hwnd);
                        }
                    }
                    ConsoleIpcCommand::Ping | ConsoleIpcCommand::Unknown(_) => {}
                }
            }
            LRESULT(0)
        }
        WM_APP_HOST_IPC_RESULT => {
            let raw_ptr = lparam.0 as *mut HostIpcOpResult;
            if !raw_ptr.is_null() {
                let res = unsafe { *Box::from_raw(raw_ptr) };
                app.shell.on_host_ipc_result(res);
                app.flush_bg_reloads(hwnd);
                app.sync_timers(hwnd);
                request_repaint(hwnd);
            }
            LRESULT(0)
        }
        WM_CHAR => {
            if app.shell.on_wm_char(wparam.0) {
                app.sync_timers(hwnd);
                request_repaint(hwnd);
            }
            LRESULT(0)
        }
        WM_IME_SETCONTEXT => {
            let stripped = strip_ime_composition_window_flag(lparam.0);
            unsafe { DefWindowProcW(hwnd, msg, wparam, LPARAM(stripped)) }
        }
        WM_IME_STARTCOMPOSITION => {
            if app.shell.on_ime_start(hwnd) {
                app.sync_timers(hwnd);
                request_repaint(hwnd);
                return LRESULT(0);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_IME_COMPOSITION => {
            let changed = app.shell.on_ime_composition(hwnd, lparam.0);
            if changed {
                app.sync_timers(hwnd);
                request_repaint(hwnd);
            }
            let has_result = (lparam.0 & (GCS_RESULTSTR.0 as isize)) != 0;
            if has_result {
                // Suppress DefWindowProcW on committed result to avoid duplicate WM_CHAR insertion.
                return LRESULT(0);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_IME_ENDCOMPOSITION => {
            if app.shell.on_ime_end() {
                app.sync_timers(hwnd);
                request_repaint(hwnd);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_TIMER => {
            match wparam.0 {
                TIMER_ANIM => {
                    let now = Instant::now();
                    let dt = now
                        .saturating_duration_since(app.last_anim_tick)
                        .as_secs_f32()
                        .clamp(0.001, 0.05);
                    app.last_anim_tick = now;
                    let dirty = app.shell.step_animations(dt);
                    app.flush_bg_reloads(hwnd);
                    if dirty {
                        request_repaint(hwnd);
                    }
                    if !app.shell.has_active_animations() {
                        unsafe {
                            let _ = KillTimer(Some(hwnd), TIMER_ANIM);
                        }
                        app.anim_timer_active = false;
                    }
                }
                TIMER_CARET => {
                    if !app.shell.needs_caret_blink() {
                        unsafe {
                            let _ = KillTimer(Some(hwnd), TIMER_CARET);
                        }
                        app.caret_timer_active = false;
                    } else if app.shell.step_caret_blink(0.53) {
                        request_repaint(hwnd);
                    }
                }
                TIMER_MEM => {
                    let visible =
                        unsafe { IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool() };
                    if visible && app.shell.refresh_memory() {
                        request_repaint(hwnd);
                    }
                }
                TIMER_IDLE_CLEANUP => {
                    unsafe {
                        let _ = KillTimer(Some(hwnd), TIMER_IDLE_CLEANUP);
                    }
                    app.idle_cleanup_timer_active = false;
                    if app.shell.can_trim_idle_caches() {
                        app.shell.trim_all_idle_caches();
                        if let Some(ren) = app.renderer.as_ref() {
                            ren.trim();
                        }
                        let cfg = app.shell.workshop_view.config.clone();
                        spawn_workshop_idle_disk_cleanup(hwnd, cfg);
                    }
                }
                _ => {}
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn main() {
    let args = parse_launch_args(std::env::args());

    // Direct double-click / tray launch (non `--console-host`): ensure sibling `deskpilot-host.exe`
    // is running silently before deciding whether to open the console window.
    if !args.console_host {
        ensure_resident_host_running();
        if args.tray {
            return;
        }
    }

    // Single-instance check: if another console instance is already online, forward OpenTab/Activate
    // over `\\.\pipe\DeskPilot_ConsoleIpc_<User>_Host` and exit cleanly without creating a second window.
    let Some(single_instance_mutex) = acquire_single_instance_or_forward(&args) else {
        return;
    };

    // Parent-process guard for `--console-host --parent-pid <PID>` (mirrors Program.ConsoleHost.cs).
    let parent_handle = if args.console_host {
        if let Some(ppid) = args.parent_pid {
            match open_alive_parent_process(ppid) {
                Some(h) => Some(h),
                None => return,
            }
        } else {
            None
        }
    } else {
        None
    };

    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let _com_guard = ComGuard::init();

    let hinstance = match unsafe { GetModuleHandleW(None) } {
        Ok(h) => h,
        Err(_) => return,
    };

    // Load embedded multi-frame executable icon (RT_GROUP_ICON ID = 1 from `win_res_embed.rs`).
    let cx_icon = unsafe { GetSystemMetrics(SM_CXICON) };
    let cy_icon = unsafe { GetSystemMetrics(SM_CYICON) };
    let cx_sm = unsafe { GetSystemMetrics(SM_CXSMICON) };
    let cy_sm = unsafe { GetSystemMetrics(SM_CYSMICON) };
    let icon_big = unsafe {
        LoadImageW(
            Some(hinstance.into()),
            PCWSTR(1usize as *const u16),
            IMAGE_ICON,
            cx_icon,
            cy_icon,
            LR_DEFAULTCOLOR,
        )
        .ok()
        .map(|h| HICON(h.0))
        .unwrap_or_default()
    };
    let icon_small = unsafe {
        LoadImageW(
            Some(hinstance.into()),
            PCWSTR(1usize as *const u16),
            IMAGE_ICON,
            cx_sm,
            cy_sm,
            LR_DEFAULTCOLOR,
        )
        .ok()
        .map(|h| HICON(h.0))
        .unwrap_or(icon_big)
    };

    let cursor_arrow = unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() };
    let cursor_hand = unsafe { LoadCursorW(None, IDC_HAND).unwrap_or_default() };
    let cursor_ibeam = unsafe { LoadCursorW(None, IDC_IBEAM).unwrap_or_default() };
    let cursor_size_all = unsafe { LoadCursorW(None, IDC_SIZEALL).unwrap_or_default() };
    let cursor_size_ns = unsafe { LoadCursorW(None, IDC_SIZENS).unwrap_or_default() };
    let cursor_size_we = unsafe { LoadCursorW(None, IDC_SIZEWE).unwrap_or_default() };
    let cursor_size_nwse = unsafe { LoadCursorW(None, IDC_SIZENWSE).unwrap_or_default() };
    let cursor_size_nesw = unsafe { LoadCursorW(None, IDC_SIZENESW).unwrap_or_default() };

    let class_name: PCWSTR = w!("DeskPilotRustConsoleWindow");
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
        lpfnWndProc: Some(wnd_proc),
        hInstance: hinstance.into(),
        hIcon: icon_big,
        hIconSm: icon_small,
        hCursor: cursor_arrow,
        lpszClassName: class_name,
        ..Default::default()
    };
    if unsafe { RegisterClassExW(&wc) } == 0 {
        return;
    }

    let sys_dpi = unsafe { GetDpiForSystem().max(96) as f32 };
    let (init_x, init_y, init_w, init_h) = query_initial_window_rect(sys_dpi);

    let style = WS_POPUP | WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_SYSMENU;
    let ex_style = WS_EX_NOREDIRECTIONBITMAP | WS_EX_APPWINDOW;

    let hwnd = match unsafe {
        CreateWindowExW(
            ex_style,
            class_name,
            w!("DeskPilot 控制台"),
            style,
            init_x,
            init_y,
            init_w,
            init_h,
            None,
            None,
            Some(hinstance.into()),
            None::<*const c_void>,
        )
    } {
        Ok(h) => h,
        Err(_) => return,
    };

    let _ = enable_ime_for_window(hwnd);

    let win_dpi = unsafe { GetDpiForWindow(hwnd) };
    let dpi = if win_dpi >= 48 {
        win_dpi as f32
    } else {
        sys_dpi
    };

    let mut cr = RECT::default();
    let (phys_w, phys_h) = if unsafe { GetClientRect(hwnd, &mut cr).is_ok() } {
        (
            (cr.right - cr.left).max(1) as u32,
            (cr.bottom - cr.top).max(1) as u32,
        )
    } else {
        (init_w.max(1) as u32, init_h.max(1) as u32)
    };

    let renderer = D2DRenderer::new(hwnd, phys_w, phys_h, dpi).ok();
    let mut shell = if args.theme_explicit {
        ConsoleShell::new(args.theme, args.tab)
    } else {
        ConsoleShell::from_config(args.tab)
    };
    let (lw, lh, is_warp) = if let Some(ren) = renderer.as_ref() {
        let (w, h) = ren.logical_size();
        (w, h, ren.is_warp())
    } else {
        let s = dpi / 96.0;
        (phys_w as f32 / s, phys_h as f32 / s, false)
    };
    shell.set_owner_hwnd(hwnd);
    shell.set_viewport(lw, lh, dpi, false, is_warp);

    let ipc_exiting = Arc::new(AtomicBool::new(false));
    let hwnd_raw = hwnd.0 as usize;
    let ipc_exiting_cb = Arc::clone(&ipc_exiting);
    let ipc_server = ConsoleIpcServer::start(
        console_child_pipe_name(),
        Arc::clone(&ipc_exiting),
        move |cmd| {
            if ipc_exiting_cb.load(Ordering::Acquire) {
                return IpcResponse {
                    ok: false,
                    message: "exiting".to_string(),
                    payload_json: String::new(),
                };
            }
            match cmd {
                ConsoleIpcCommand::Ping => IpcResponse {
                    ok: true,
                    message: "Pong".to_string(),
                    payload_json: String::new(),
                },
                ConsoleIpcCommand::Unknown(name) => IpcResponse {
                    ok: false,
                    message: format!("Unknown command: {name}"),
                    payload_json: String::new(),
                },
                ConsoleIpcCommand::ExitAll => {
                    ipc_exiting_cb.store(true, Ordering::Release);
                    let _ = try_post_boxed(hwnd_raw, WM_APP_IPC_CMD, ConsoleIpcCommand::ExitAll);
                    IpcResponse {
                        ok: true,
                        message: "closing".to_string(),
                        payload_json: String::new(),
                    }
                }
                other => {
                    let msg = match &other {
                        ConsoleIpcCommand::OpenTab { .. } => "opened",
                        ConsoleIpcCommand::Activate { .. } => "activated",
                        ConsoleIpcCommand::RefreshTab { .. } => "refreshed",
                        ConsoleIpcCommand::NotifyDesktopChanged { .. } => "notified",
                        _ => "ok",
                    };
                    if try_post_boxed(hwnd_raw, WM_APP_IPC_CMD, other) {
                        IpcResponse {
                            ok: true,
                            message: msg.to_string(),
                            payload_json: String::new(),
                        }
                    } else {
                        IpcResponse {
                            ok: false,
                            message: "exiting".to_string(),
                            payload_json: String::new(),
                        }
                    }
                }
            }
        },
    );
    let parent_watchdog = parent_handle.and_then(|h| ParentWatchdog::start(h, hwnd));

    let app = Box::new(AppState {
        renderer,
        shell,
        dpi,
        phys_w,
        phys_h,
        tracking_mouse: false,
        anim_timer_active: false,
        caret_timer_active: false,
        mem_timer_active: false,
        idle_cleanup_timer_active: false,
        last_anim_tick: Instant::now(),
        workshop_browse_cancel: Arc::new(AtomicBool::new(false)),
        workshop_preview_cancel: Arc::new(AtomicBool::new(false)),
        workshop_op_cancel: Arc::new(AtomicBool::new(false)),
        workshop_thumb_inflight: Arc::new(AtomicUsize::new(0)),
        cleanup_scan_cancel: Arc::new(AtomicBool::new(false)),
        maint_scan_cancel: Arc::new(AtomicBool::new(false)),
        ai_translate_cancel: Arc::new(AtomicBool::new(false)),
        widget_gen_cancel: Arc::new(AtomicBool::new(false)),
        ai_aux_cancel: Arc::new(AtomicBool::new(false)),
        ipc_exiting,
        ipc_server: Some(ipc_server),
        single_instance_mutex: Some(single_instance_mutex),
        parent_watchdog,
        cursor_arrow,
        cursor_hand,
        cursor_ibeam,
        cursor_size_all,
        cursor_size_ns,
        cursor_size_we,
        cursor_size_nwse,
        cursor_size_nesw,
    });
    let app_ptr = Box::into_raw(app);
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, app_ptr as isize);
        let _ = ShowWindow(hwnd, SW_SHOW);
    }

    // Paint initial frame immediately and arm lightweight idle-safe timers.
    let mut need_initial_settings_probe = false;
    let mut need_initial_wallpaper_scan = false;
    if let Some(state) = unsafe { get_state(hwnd) } {
        state.render_frame(hwnd);
        state.sync_timers(hwnd);
        need_initial_settings_probe = state.shell.take_pending_settings_runtime_refresh();
        need_initial_wallpaper_scan = state.shell.take_pending_wallpaper_scan();
        state.flush_bg_reloads(hwnd);
    }

    // Kick off non-blocking background load for live desktop layout, desktop entries, and wallpaper.
    spawn_bg_load(hwnd, BgReloadKind::Full);
    if need_initial_settings_probe {
        spawn_settings_runtime_probe(hwnd, 0);
    }
    if need_initial_wallpaper_scan {
        spawn_wallpapers_scan(hwnd);
    }

    let mut msg = MSG::default();
    while unsafe { GetMessageW(&mut msg, None, 0, 0).as_bool() } {
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_launch_args_parse_theme_and_tab_safely() {
        let defaults = parse_launch_args(["deskpilot-console"]);
        assert_eq!(defaults.theme, ThemeMode::LumeDark);
        assert_eq!(defaults.tab, ConsoleTab::ZonesMap);
        assert!(!defaults.tab_explicit);
        assert!(!defaults.console_host);
        assert_eq!(defaults.parent_pid, None);
        assert!(!defaults.tray);

        let spaced = parse_launch_args(["deskpilot-console", "--theme", "lume_glass", "--tab", "8"]);
        assert_eq!(spaced.theme, ThemeMode::LumeGlass);
        assert_eq!(spaced.tab, ConsoleTab::AiTranslate);
        assert!(spaced.tab_explicit);

        let equals = parse_launch_args(["deskpilot-console", "--theme=lume_light", "--tab=10"]);
        assert_eq!(equals.theme, ThemeMode::LumeLight);
        assert_eq!(equals.tab, ConsoleTab::WidgetStudio);
        assert!(equals.tab_explicit);

        let invalid = parse_launch_args(["deskpilot-console", "--theme", "unknown", "--tab", "99"]);
        assert_eq!(invalid.theme, ThemeMode::LumeDark);
        assert_eq!(invalid.tab, ConsoleTab::ZonesMap);
        assert!(!invalid.tab_explicit);
    }

    #[test]
    fn cli_launch_args_parse_open_tab_clamped_console_host_parent_pid_and_tray() {
        let host_spaced = parse_launch_args([
            "DeskPilot.exe",
            "--console-host",
            "--open-tab",
            "7",
            "--parent-pid",
            "12345",
        ]);
        assert!(host_spaced.console_host);
        assert_eq!(host_spaced.tab, ConsoleTab::Wallpapers);
        assert!(host_spaced.tab_explicit);
        assert_eq!(host_spaced.parent_pid, Some(12345));
        assert!(!host_spaced.tray);

        let host_equals = parse_launch_args([
            "DeskPilot.exe",
            "--CONSOLE-HOST",
            "--open-tab=99",
            "--parent-pid=6789",
        ]);
        assert!(host_equals.console_host);
        assert_eq!(host_equals.tab, ConsoleTab::WidgetStudio);
        assert!(host_equals.tab_explicit);
        assert_eq!(host_equals.parent_pid, Some(6789));

        let neg_clamped = parse_launch_args(["DeskPilot.exe", "--open-tab", "-4"]);
        assert_eq!(neg_clamped.tab, ConsoleTab::ZonesMap);
        assert!(neg_clamped.tab_explicit);

        let zero_pid_and_tray = parse_launch_args([
            "DeskPilot.exe",
            "--tray",
            "--parent-pid=0",
            "--open-tab=not_a_number",
        ]);
        assert!(zero_pid_and_tray.tray);
        assert_eq!(zero_pid_and_tray.parent_pid, None);
        assert_eq!(zero_pid_and_tray.tab, ConsoleTab::ZonesMap);
        assert!(!zero_pid_and_tray.tab_explicit);
    }
}
