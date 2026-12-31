//! Pure Win32 desktop interop for `deskpilot-host`:
//! - O(1) WinRust topbar / ClipboardX detection
//! - Synchronous desktop surface hit-test (excluding topbar, tray flyouts, taskbar & #32768 popup menus)
//! - Instant SysListView32 desktop icon visibility toggle (zero-overhead empty-desktop double-click)
//! - Live process memory telemetry via `GetProcessMemoryInfo`

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::ptr::{null, null_mut};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use windows_sys::core::BOOL;
use windows_sys::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
use windows_sys::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DwmSetWindowAttribute};
use windows_sys::Win32::Graphics::Gdi::ScreenToClient;
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::ProcessStatus::{
    GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, EnumWindows, FindWindowExW, FindWindowW, GA_ROOT, GWL_EXSTYLE, GetAncestor,
    GetClassNameW, GetParent, GetWindowLongPtrW, GetWindowRect, HWND_TOP, IsWindowVisible,
    PostMessageW, SMTO_ABORTIFHUNG, SMTO_NORMAL, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SWP_NOZORDER, SendMessageTimeoutW, SetWindowPos, WINDOWPOS, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WindowFromPoint,
};

const WM_COMMAND: u32 = 0x0111;
const IDM_TOGGLE_DESKTOP_ICONS: usize = 0x7402;
const DWMWA_EXCLUDED_FROM_PEEK: u32 = 12;
const DWMWA_CLOAKED: u32 = 14;

pub fn to_wide_z(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

pub fn is_winrust_topbar_active() -> bool {
    let cls = to_wide_z("topbar");
    unsafe { !FindWindowW(cls.as_ptr(), null()).is_null() }
}

pub fn is_clipboardx_running() -> bool {
    let c1 = to_wide_z("ClipboardXLifecycle");
    let c2 = to_wide_z("ClipboardXHkPump");
    unsafe {
        !FindWindowW(c1.as_ptr(), null()).is_null() || !FindWindowW(c2.as_ptr(), null()).is_null()
    }
}

fn get_class_name_lower(hwnd: HWND) -> String {
    if hwnd.is_null() {
        return String::new();
    }
    let mut buf = [0u16; 64];
    let len = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    if len <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..len as usize]).to_ascii_lowercase()
}

struct BlockerProbe {
    pt: POINT,
    blocked: bool,
}

unsafe extern "system" fn enum_blocker_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let probe = unsafe { &mut *(lparam as *mut BlockerProbe) };
    if unsafe { IsWindowVisible(hwnd) == 0 } {
        return 1;
    }
    let mut rc: RECT = unsafe { core::mem::zeroed() };
    if unsafe { GetWindowRect(hwnd, &mut rc) == 0 } {
        return 1;
    }
    if probe.pt.x < rc.left
        || probe.pt.x >= rc.right
        || probe.pt.y < rc.top
        || probe.pt.y >= rc.bottom
    {
        return 1;
    }
    let cls = get_class_name_lower(hwnd);
    const BLOCKED: &[&str] = &[
        "topbar",
        "topbar_trayfly",
        "topbar_preview",
        "shell_traywnd",
        "shell_secondarytraywnd",
        "notifyiconoverflowwindow",
        "topleveloverflowwindow",
        "#32768",
    ];
    if BLOCKED.iter().any(|b| cls == *b) {
        probe.blocked = true;
        return 0;
    }
    1
}

/// Synchronous (<0.05ms, zero blocking) empty-desktop surface check:
/// - Excludes tray/taskbar/WinRust/#32768 blockers across all monitors
/// - Recognizes live wallpaper child windows hosted inside `WorkerW` / `Progman`
///   so double-click recovery still works when a live wallpaper is active
/// - Uses `LVM_HITTEST` when `SysListView32` icons are visible so double-clicking a desktop icon
///   opens the file/app instead of hiding the desktop!
pub fn is_point_on_desktop_surface_sync(pt: POINT) -> bool {
    let mut probe = BlockerProbe { pt, blocked: false };
    unsafe {
        EnumWindows(Some(enum_blocker_proc), &mut probe as *mut BlockerProbe as LPARAM);
    }
    if probe.blocked {
        return false;
    }

    let hit = unsafe { WindowFromPoint(pt) };
    if hit.is_null() {
        return false;
    }
    let cls = get_class_name_lower(hit);
    let is_desktop_hwnd = if cls == "shelldll_defview" || cls == "workerw" || cls == "progman" {
        true
    } else if cls == "syslistview32" {
        let parent = unsafe { GetParent(hit) };
        get_class_name_lower(parent) == "shelldll_defview"
    } else {
        // Live wallpaper render children (DirectX / OpenGL / WebView2) inside WorkerW or Progman
        let parent = unsafe { GetParent(hit) };
        let pcls = get_class_name_lower(parent);
        let root = unsafe { GetAncestor(hit, GA_ROOT) };
        let rcls = get_class_name_lower(root);
        pcls == "workerw" || pcls == "progman" || rcls == "workerw" || rcls == "progman"
    };

    if !is_desktop_hwnd {
        return false;
    }

    // Prevent accidental hide when user double-clicks an actual desktop icon
    let lv = find_desktop_listview();
    if !lv.is_null() && unsafe { IsWindowVisible(lv) != 0 } {
        let mut client_pt = pt;
        unsafe {
            let _ = ScreenToClient(lv, &mut client_pt);
        }
        if deskpilot_core::icons::hittest_desktop_icon(lv as *mut _, client_pt.x, client_pt.y) >= 0 {
            return false;
        }
    }
    true
}

unsafe extern "system" fn find_defview_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let def_cls = to_wide_z("SHELLDLL_DefView");
    let def = unsafe { FindWindowExW(hwnd, null_mut(), def_cls.as_ptr(), null()) };
    if !def.is_null() {
        let slot = lparam as *mut HWND;
        unsafe { *slot = def };
        return 0;
    }
    1
}

pub fn find_desktop_defview() -> HWND {
    let prog_cls = to_wide_z("Progman");
    let def_cls = to_wide_z("SHELLDLL_DefView");
    unsafe {
        let prog = FindWindowW(prog_cls.as_ptr(), null());
        if !prog.is_null() {
            let def = FindWindowExW(prog, null_mut(), def_cls.as_ptr(), null());
            if !def.is_null() {
                return def;
            }
        }
        let mut found: HWND = null_mut();
        EnumWindows(Some(find_defview_proc), &mut found as *mut HWND as LPARAM);
        found
    }
}

pub fn find_desktop_listview() -> HWND {
    let def = find_desktop_defview();
    if def.is_null() {
        return null_mut();
    }
    let lv_cls = to_wide_z("SysListView32");
    unsafe { FindWindowExW(def, null_mut(), lv_cls.as_ptr(), null()) }
}

pub fn is_desktop_icons_visible() -> bool {
    let lv = find_desktop_listview();
    !lv.is_null() && unsafe { IsWindowVisible(lv) != 0 }
}

struct PendingFallbackIconToggle {
    target_visible: bool,
    posted_at: Instant,
}

static DESKTOP_ICON_TOGGLE_GUARD: Mutex<Option<PendingFallbackIconToggle>> = Mutex::new(None);

/// Toggles native Windows desktop icons (`SysListView32`) synchronously via `SHELLDLL_DefView`
/// (with `PostMessageW` fallback only if Explorer is temporarily unresponsive).
pub fn toggle_desktop_icons() -> bool {
    let def = find_desktop_defview();
    if def.is_null() {
        return false;
    }
    let mut result: usize = 0;
    let sent = unsafe {
        SendMessageTimeoutW(
            def,
            WM_COMMAND,
            IDM_TOGGLE_DESKTOP_ICONS,
            0,
            SMTO_ABORTIFHUNG | SMTO_NORMAL,
            400,
            &mut result,
        )
    };
    if sent != 0 {
        return true;
    }
    unsafe { PostMessageW(def, WM_COMMAND, IDM_TOGGLE_DESKTOP_ICONS, 0) != 0 }
}

/// Idempotently sets desktop icon visibility to `visible` using synchronous `SendMessageTimeoutW`
/// so back-to-back `WM_SYNC_OVERLAYS` calls can never double-toggle `SysListView32` off and back on.
pub fn set_desktop_icons_visible(visible: bool) -> bool {
    let mut guard = DESKTOP_ICON_TOGGLE_GUARD
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if is_desktop_icons_visible() == visible {
        *guard = None;
        return true;
    }
    let def = find_desktop_defview();
    if def.is_null() {
        return false;
    }
    if let Some(pending) = guard.as_ref() {
        if pending.target_visible == visible && pending.posted_at.elapsed().as_millis() < 600 {
            return is_desktop_icons_visible() == visible;
        }
    }
    let mut result: usize = 0;
    let sent = unsafe {
        SendMessageTimeoutW(
            def,
            WM_COMMAND,
            IDM_TOGGLE_DESKTOP_ICONS,
            0,
            SMTO_ABORTIFHUNG | SMTO_NORMAL,
            400,
            &mut result,
        )
    };
    if sent != 0 {
        *guard = None;
        return is_desktop_icons_visible() == visible;
    }
    if is_desktop_icons_visible() == visible {
        *guard = None;
        return true;
    }
    let posted = unsafe { PostMessageW(def, WM_COMMAND, IDM_TOGGLE_DESKTOP_ICONS, 0) != 0 };
    if posted {
        *guard = Some(PendingFallbackIconToggle {
            target_visible: visible,
            posted_at: Instant::now(),
        });
    }
    is_desktop_icons_visible() == visible
}

struct LiveWpProbe {
    best_hwnd: HWND,
    best_area: i64,
}

unsafe extern "system" fn enum_live_wp_child_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let probe = unsafe { &mut *(lparam as *mut LiveWpProbe) };
    if unsafe { IsWindowVisible(hwnd) == 0 } {
        return 1;
    }
    let cls = get_class_name_lower(hwnd);
    if matches!(
        cls.as_str(),
        "shelldll_defview" | "syslistview32" | "folderview" | "workerw" | "progman"
    ) {
        return 1;
    }
    let mut rc: RECT = unsafe { core::mem::zeroed() };
    if unsafe { GetWindowRect(hwnd, &mut rc) } == 0 {
        return 1;
    }
    let w = (rc.right - rc.left).max(0) as i64;
    let h = (rc.bottom - rc.top).max(0) as i64;
    if w >= 320 && h >= 200 {
        let area = w * h;
        if area > probe.best_area {
            probe.best_area = area;
            probe.best_hwnd = hwnd;
        }
    }
    1
}

unsafe extern "system" fn enum_live_wp_workerw_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let cls = get_class_name_lower(hwnd);
    if cls == "workerw" || cls == "progman" {
        unsafe {
            EnumChildWindows(hwnd, Some(enum_live_wp_child_proc), lparam);
        }
    }
    1
}

/// Locates the active live wallpaper render HWND (Scene / Video / Image / Web / App / Wallpaper Engine)
/// hosted inside `Progman` or `WorkerW`, ignoring `SHELLDLL_DefView` & `SysListView32`.
pub fn find_live_wallpaper_hwnd() -> HWND {
    let mut probe = LiveWpProbe {
        best_hwnd: null_mut(),
        best_area: 0,
    };
    unsafe {
        EnumWindows(
            Some(enum_live_wp_workerw_proc),
            &mut probe as *mut LiveWpProbe as LPARAM,
        );
    }
    probe.best_hwnd
}

pub fn find_desktop_host_hwnd() -> HWND {
    let def = find_desktop_defview();
    if def.is_null() {
        return null_mut();
    }
    unsafe { GetParent(def) }
}

/// Returns true if a Win32 window class belongs to a DeskPilot host/overlay surface.
pub fn is_deskpilot_overlay_class(cls: &str) -> bool {
    let lower = cls.to_ascii_lowercase();
    lower.starts_with("deskpilot.") || lower.starts_with("deskpilot_")
}

fn is_window_dwm_cloaked(hwnd: HWND) -> bool {
    if hwnd.is_null() {
        return false;
    }
    let mut cloaked: u32 = 0;
    let hr = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut _,
            core::mem::size_of::<u32>() as u32,
        )
    };
    hr == 0 && cloaked != 0
}

fn select_above_desktop_anchor(last_visible_non_topmost: HWND, last_non_topmost: HWND) -> HWND {
    if !last_visible_non_topmost.is_null() {
        last_visible_non_topmost
    } else if !last_non_topmost.is_null() {
        last_non_topmost
    } else {
        HWND_TOP
    }
}

struct DesktopAnchorScan {
    self_hwnd: HWND,
    host_hwnd: HWND,
    last_visible_non_topmost: HWND,
    last_non_topmost: HWND,
}

unsafe extern "system" fn enum_desktop_anchor_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let st = unsafe { &mut *(lparam as *mut DesktopAnchorScan) };
    if hwnd == st.host_hwnd {
        return 0;
    }
    if hwnd == st.self_hwnd {
        return 1;
    }
    let cls = get_class_name_lower(hwnd);
    if is_deskpilot_overlay_class(&cls) {
        return 1;
    }
    let ex = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } as u32;
    if (ex & (WS_EX_TOPMOST | WS_EX_TOOLWINDOW)) != 0 {
        return 1;
    }
    if unsafe { IsWindowVisible(hwnd) == 0 } || is_window_dwm_cloaked(hwnd) {
        return 1;
    }
    st.last_non_topmost = hwnd;
    st.last_visible_non_topmost = hwnd;
    1
}

/// Returns the `hwndInsertAfter` anchor placing a desktop-layer overlay directly ABOVE `WorkerW`/`Progman`
/// and strictly BELOW all visible normal non-topmost app windows. When no visible normal app windows sit
/// above the desktop (e.g. after `Win+D` minimizes/hides all apps and elevates `WorkerW`/`Progman`),
/// falls back to `HWND_TOP` (top of the non-topmost band, right above `WorkerW`/`Progman`), NEVER
/// `HWND_BOTTOM` (which would sink desktop overlays behind wallpaper) and NEVER `HWND_NOTOPMOST`.
pub fn resolve_above_desktop_anchor(self_hwnd: HWND) -> HWND {
    let host = find_desktop_host_hwnd();
    if host.is_null() {
        return HWND_TOP;
    }
    let mut scan = DesktopAnchorScan {
        self_hwnd,
        host_hwnd: host,
        last_visible_non_topmost: null_mut(),
        last_non_topmost: null_mut(),
    };
    unsafe {
        EnumWindows(
            Some(enum_desktop_anchor_proc),
            &mut scan as *mut DesktopAnchorScan as LPARAM,
        );
    }
    select_above_desktop_anchor(scan.last_visible_non_topmost, scan.last_non_topmost)
}

/// Excludes a desktop-layer overlay from Windows Aero Peek (`Win+D` corner preview).
#[allow(dead_code)]
pub fn apply_desktop_overlay_guards(hwnd: HWND) {
    if hwnd.is_null() {
        return;
    }
    let exclude: i32 = 1;
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_EXCLUDED_FROM_PEEK,
            &exclude as *const i32 as *const _,
            core::mem::size_of::<i32>() as u32,
        );
    }
}

/// Ensures a desktop-layer overlay stays pinned directly above `WorkerW`/`Progman` and blocks `(-32000,-32000)` Win+D moves.
#[allow(dead_code)]
pub fn handle_desktop_overlay_poschanging(hwnd: HWND, lparam: LPARAM, lock_to_desktop: bool) {
    if lparam == 0 {
        return;
    }
    let pos = unsafe { &mut *(lparam as *mut WINDOWPOS) };
    if (pos.flags & SWP_NOMOVE) == 0 && (pos.x <= -30000 || pos.y <= -30000) {
        pos.flags |= SWP_NOMOVE | SWP_NOSIZE;
    }
    let is_pure_move = (pos.flags & SWP_NOZORDER) != 0;
    if lock_to_desktop && !is_pure_move {
        pos.hwndInsertAfter = resolve_above_desktop_anchor(hwnd);
        pos.flags &= !SWP_NOZORDER;
        pos.flags |= SWP_NOACTIVATE;
    }
}

#[allow(dead_code)]
pub fn ensure_window_above_desktop(hwnd: HWND) {
    if hwnd.is_null() {
        return;
    }
    let anchor = resolve_above_desktop_anchor(hwnd);
    unsafe {
        SetWindowPos(
            hwnd,
            anchor,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
}

// --- Global Resource Governor (Lock Screen / Standby / Fullscreen Game Suspension) ---

static GOV_SESSION_LOCKED: AtomicBool = AtomicBool::new(false);
static GOV_POWER_SUSPENDED: AtomicBool = AtomicBool::new(false);

pub fn set_session_locked(locked: bool) {
    GOV_SESSION_LOCKED.store(locked, Ordering::Release);
}

pub fn set_power_suspended(suspended: bool) {
    GOV_POWER_SUSPENDED.store(suspended, Ordering::Release);
}

/// Returns `true` when the desktop is locked, suspended, or covered by an exclusive fullscreen app,
/// signalling resident timers/widgets/FFT/SMTC to drop to 0.0% idle CPU/GPU.
pub fn is_host_suspended() -> bool {
    GOV_SESSION_LOCKED.load(Ordering::Acquire)
        || GOV_POWER_SUSPENDED.load(Ordering::Acquire)
        || crate::dock::is_exclusive_fullscreen_foreground()
}

/// Registers `hwnd` for `WM_WTSSESSION_CHANGE` (`WTS_SESSION_LOCK` / `WTS_SESSION_UNLOCK`) dynamically
/// via `wtsapi32.dll` (zero hard link dependency).
pub fn register_session_notifications(hwnd: HWND) -> bool {
    if hwnd.is_null() {
        return false;
    }
    type WtsRegisterFn = unsafe extern "system" fn(HWND, u32) -> BOOL;
    let dll = to_wide_z("wtsapi32.dll");
    unsafe {
        let hmod = LoadLibraryW(dll.as_ptr());
        if hmod.is_null() {
            return false;
        }
        let Some(p) = GetProcAddress(hmod, b"WTSRegisterSessionNotification\0".as_ptr()) else {
            return false;
        };
        let func: WtsRegisterFn = core::mem::transmute(p);
        func(hwnd, 0) != 0 // NOTIFY_FOR_THIS_SESSION = 0
    }
}

pub fn unregister_session_notifications(hwnd: HWND) {
    if hwnd.is_null() {
        return;
    }
    type WtsUnregisterFn = unsafe extern "system" fn(HWND) -> BOOL;
    let dll = to_wide_z("wtsapi32.dll");
    unsafe {
        let hmod = LoadLibraryW(dll.as_ptr());
        if hmod.is_null() {
            return;
        }
        if let Some(p) = GetProcAddress(hmod, b"WTSUnRegisterSessionNotification\0".as_ptr()) {
            let func: WtsUnregisterFn = core::mem::transmute(p);
            let _ = func(hwnd);
        }
    }
}

/// Returns `(working_set_bytes, private_usage_bytes)` for the current pure-Rust host process.
pub fn query_self_memory_bytes() -> (u64, u64) {
    unsafe {
        let mut pmc: PROCESS_MEMORY_COUNTERS_EX = core::mem::zeroed();
        pmc.cb = core::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        if GetProcessMemoryInfo(
            GetCurrentProcess(),
            &mut pmc as *mut PROCESS_MEMORY_COUNTERS_EX as *mut _,
            pmc.cb,
        ) != 0
        {
            (pmc.WorkingSetSize as u64, pmc.PrivateUsage as u64)
        } else {
            (0, 0)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::UI::WindowsAndMessaging::{HWND_BOTTOM, HWND_NOTOPMOST};

    #[test]
    fn deskpilot_overlay_class_matches_dot_and_underscore_prefixes() {
        assert!(is_deskpilot_overlay_class("DeskPilot.RustHost.DesktopOrganizer"));
        assert!(is_deskpilot_overlay_class("DeskPilot.RustHost.SpatialZone"));
        assert!(is_deskpilot_overlay_class("deskpilot_glass_zone"));
        assert!(!is_deskpilot_overlay_class("Chrome_WidgetWin_1"));
        assert!(!is_deskpilot_overlay_class("CabinetWClass"));
    }

    #[test]
    fn above_desktop_anchor_falls_back_to_hwnd_top_never_bottom_or_notopmost() {
        let fallback = select_above_desktop_anchor(null_mut(), null_mut());
        assert_eq!(fallback, HWND_TOP);
        assert_ne!(fallback, HWND_BOTTOM);
        assert_ne!(fallback, HWND_NOTOPMOST);

        let fake_app = 0x1234usize as HWND;
        assert_eq!(select_above_desktop_anchor(fake_app, null_mut()), fake_app);
        assert_eq!(select_above_desktop_anchor(null_mut(), fake_app), fake_app);

        let live_anchor = resolve_above_desktop_anchor(null_mut());
        assert_ne!(live_anchor, HWND_BOTTOM);
        assert_ne!(live_anchor, HWND_NOTOPMOST);
    }
}
