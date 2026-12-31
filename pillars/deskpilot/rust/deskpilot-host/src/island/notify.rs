//! Dynamic Island WinEvent / ShellHook notification monitor & fullscreen suppression.

use super::*;

fn get_window_class_fast(hwnd: HWND) -> String {
    let mut buf = [0u16; 96];
    let n = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    if n > 0 {
        String::from_utf16_lossy(&buf[..n as usize])
    } else {
        String::new()
    }
}

fn get_window_title_fast(hwnd: HWND) -> String {
    let mut buf = [0u16; 160];
    let n = unsafe { InternalGetWindowText(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    if n > 0 {
        String::from_utf16_lossy(&buf[..n as usize]).trim().to_string()
    } else {
        String::new()
    }
}

pub fn should_suppress_for_fullscreen() -> bool {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_null() || IsWindowVisible(fg) == 0 || IsIconic(fg) != 0 {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(fg, &mut pid);
        if pid == GetCurrentProcessId() {
            return false;
        }
        let cls = get_window_class_fast(fg);
        if matches!(
            cls.as_str(),
            "Progman"
                | "WorkerW"
                | "Shell_TrayWnd"
                | "Shell_SecondaryTrayWnd"
                | "MultitaskingViewFrame"
                | "TaskSwitcherWnd"
                | "TaskSwitcherOverlayWnd"
                | "XamlExplorerHostIslandWindow"
                | "Windows.UI.Core.CoreWindow"
                | "Shell_LightDismissOverlay"
                | "ApplicationManager_DesktopShellWindow"
        ) {
            return false;
        }
        let mut cloaked = 0i32;
        if DwmGetWindowAttribute(
            fg,
            DWMWA_CLOAKED as u32,
            &mut cloaked as *mut i32 as *mut c_void,
            core::mem::size_of::<i32>() as u32,
        ) == 0
            && cloaked != 0
        {
            return false;
        }
        let mut r: RECT = core::mem::zeroed();
        if GetWindowRect(fg, &mut r) == 0 {
            return false;
        }
        let h_mon = MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST);
        if h_mon.is_null() {
            return false;
        }
        let mut mi: MONITORINFO = core::mem::zeroed();
        mi.cbSize = core::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(h_mon, &mut mi) == 0 {
            return false;
        }
        let covers_mon = r.left <= mi.rcMonitor.left + 2
            && r.top <= mi.rcMonitor.top + 2
            && r.right >= mi.rcMonitor.right - 2
            && r.bottom >= mi.rcMonitor.bottom - 2;
        let covers_work = r.left <= mi.rcWork.left + 2
            && r.top <= mi.rcWork.top + 2
            && r.right >= mi.rcWork.right - 2
            && r.bottom >= mi.rcWork.bottom - 2;
        covers_mon || covers_work
    }
}

pub fn app_key_exe_stems(app_key: &str) -> &'static [&'static str] {
    match app_key.trim().to_ascii_lowercase().as_str() {
        "wechat" => &["weixin", "wechat"],
        "qq" => &["qq", "qqnt", "tim"],
        "telegram" => &["telegram"],
        "dingtalk" => &["dingtalk"],
        "feishu" => &["feishu", "lark"],
        "discord" => &["discord"],
        "wxwork" => &["wxwork"],
        "teams" => &["slack", "ms-teams", "teams"],
        _ => &[],
    }
}

fn is_window_cloaked(hwnd: HWND) -> bool {
    let mut cloaked = 0i32;
    unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED as u32,
            &mut cloaked as *mut i32 as *mut c_void,
            core::mem::size_of::<i32>() as u32,
        ) == 0
            && cloaked != 0
    }
}

fn is_transient_or_helper_class(cls: &str) -> bool {
    let cls_l = cls.to_ascii_lowercase();
    cls_l.contains("traynotify")
        || cls_l.contains("trayicon")
        || cls_l.contains("messagewindow")
        || cls_l == "ime"
        || cls_l == "msctfime ui"
        || cls_l == "gdi+ hook window class"
}

fn query_proc_stem_direct(pid: u32) -> String {
    if pid == 0 {
        return String::new();
    }
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return String::new();
        }
        let mut buf = [0u16; 260];
        let mut sz = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut sz);
        CloseHandle(h);
        if ok == 0 || sz == 0 {
            return String::new();
        }
        let full = String::from_utf16_lossy(&buf[..sz as usize]);
        let fn_part = full.rsplit('\\').next().unwrap_or(&full);
        let stem = fn_part
            .strip_suffix(".exe")
            .or_else(|| fn_part.strip_suffix(".EXE"))
            .unwrap_or(fn_part);
        stem.to_ascii_lowercase()
    }
}

/// Validates whether `hwnd` is a genuine main application window (visible or tray-hidden)
/// rather than a transient `TrayNotify` popup, `WS_EX_TOOLWINDOW`, or tiny helper frame.
fn is_usable_alert_target_window(hwnd: HWND) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GWL_STYLE, WS_EX_TOOLWINDOW};

    if hwnd.is_null() || unsafe { IsWindow(hwnd) } == 0 {
        return false;
    }
    let ex = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) };
    if (ex as u32 & WS_EX_TOOLWINDOW) != 0 {
        return false;
    }
    let cls = get_window_class_fast(hwnd);
    if is_transient_or_helper_class(&cls) {
        return false;
    }
    let title = get_window_title_fast(hwnd);
    let mut rc: RECT = unsafe { core::mem::zeroed() };
    let has_rc = unsafe { GetWindowRect(hwnd, &mut rc) } != 0;
    let w = if has_rc { rc.right - rc.left } else { 0 };
    let h = if has_rc { rc.bottom - rc.top } else { 0 };

    if unsafe { IsWindowVisible(hwnd) } != 0 {
        if unsafe { IsIconic(hwnd) } != 0 {
            return true;
        }
        if is_window_cloaked(hwnd) {
            return false;
        }
        w >= 260 && h >= 200
    } else {
        if unsafe { IsIconic(hwnd) } != 0 && !title.is_empty() {
            return true;
        }
        let st = unsafe { GetWindowLongW(hwnd, GWL_STYLE) };
        crate::app_linker::is_likely_hidden_main_window(&cls, &title, w, h, st, ex)
    }
}

/// Reliably restores and raises `hwnd` (including minimized windows) without blocking the UI
/// thread on hung target windows, even when invoked from a `WS_EX_NOACTIVATE` overlay.
fn force_activate_window(hwnd: HWND) {
    use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        AllowSetForegroundWindow, BringWindowToTop, HWND_TOP, IsHungAppWindow, SWP_ASYNCWINDOWPOS,
        SW_SHOW, SwitchToThisWindow,
    };

    if hwnd.is_null() || unsafe { IsWindow(hwnd) } == 0 {
        return;
    }
    unsafe {
        let _ = AllowSetForegroundWindow(u32::MAX);
        if IsWindowVisible(hwnd) == 0 {
            ShowWindowAsync(hwnd, SW_SHOW);
        }
        if IsIconic(hwnd) != 0 {
            ShowWindowAsync(hwnd, SW_RESTORE);
        }

        let fg_init = GetForegroundWindow();
        if (fg_init.is_null() || IsHungAppWindow(fg_init) == 0) && IsHungAppWindow(hwnd) == 0 {
            let _ = BringWindowToTop(hwnd);
        }
        let _ = SetForegroundWindow(hwnd);
        if GetForegroundWindow() == hwnd {
            return;
        }

        let fg = GetForegroundWindow();
        if (fg.is_null() || IsHungAppWindow(fg) == 0) && IsHungAppWindow(hwnd) == 0 {
            let cur_tid = GetCurrentThreadId();
            let mut fg_pid = 0u32;
            let fg_tid = if !fg.is_null() {
                GetWindowThreadProcessId(fg, &mut fg_pid)
            } else {
                0
            };
            let mut target_pid = 0u32;
            let target_tid = GetWindowThreadProcessId(hwnd, &mut target_pid);

            let attached_fg =
                fg_tid != 0 && fg_tid != cur_tid && AttachThreadInput(cur_tid, fg_tid, 1) != 0;
            let attached_target = target_tid != 0
                && target_tid != cur_tid
                && target_tid != fg_tid
                && AttachThreadInput(cur_tid, target_tid, 1) != 0;

            let _ = SetWindowPos(
                hwnd,
                HWND_TOP,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_ASYNCWINDOWPOS,
            );
            let _ = BringWindowToTop(hwnd);
            let _ = SetForegroundWindow(hwnd);

            if attached_target {
                let _ = AttachThreadInput(cur_tid, target_tid, 0);
            }
            if attached_fg {
                let _ = AttachThreadInput(cur_tid, fg_tid, 0);
            }
        }

        if GetForegroundWindow() != hwnd {
            SwitchToThisWindow(hwnd, 1);
        }
    }
}

fn is_relaunch_wake_alert_app_key(app_key: &str) -> bool {
    matches!(
        app_key.trim().to_ascii_lowercase().as_str(),
        "wechat" | "qq" | "dingtalk" | "feishu" | "telegram" | "discord" | "wxwork" | "teams"
    )
}

fn normalize_wake_launch_target(resolved_path: &str, stem_lower: &str) -> String {
    let norm = resolved_path.replace('/', "\\").to_ascii_lowercase();
    if stem_lower == "ms-teams" && norm.contains("\\windowsapps\\") {
        return "ms-teams.exe".to_string();
    }
    resolved_path.to_string()
}

fn find_running_app_launch_target(app_key: &str) -> Option<String> {
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };

    let stems = app_key_exe_stems(app_key);
    if stems.is_empty() {
        return None;
    }

    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE || snap.is_null() {
            return None;
        }
        let mut entry: PROCESSENTRY32W = core::mem::zeroed();
        entry.dwSize = core::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut found: Option<String> = None;
        if Process32FirstW(snap, &mut entry) != 0 {
            loop {
                let end = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let raw_lower = String::from_utf16_lossy(&entry.szExeFile[..end]).to_ascii_lowercase();
                let stem = raw_lower.strip_suffix(".exe").unwrap_or(&raw_lower);
                if stems.iter().any(|s| s.eq_ignore_ascii_case(stem)) {
                    let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, entry.th32ProcessID);
                    if !h.is_null() {
                        let mut buf = [0u16; 512];
                        let mut sz = buf.len() as u32;
                        let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut sz);
                        CloseHandle(h);
                        if ok != 0 && sz > 0 {
                            let full = String::from_utf16_lossy(&buf[..sz as usize]);
                            found = Some(normalize_wake_launch_target(&full, stem));
                            break;
                        }
                    }
                }
                if Process32NextW(snap, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
        found
    }
}

/// Opens Windows 11 Notification Center (`Win+N`) or Windows 10 Action Center (`Win+A`).
fn open_windows_notification_center() {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput, VK_LWIN,
    };

    #[repr(C)]
    struct RtlOsVersionInfoW {
        dw_os_version_info_size: u32,
        dw_major_version: u32,
        dw_minor_version: u32,
        dw_build_number: u32,
        dw_platform_id: u32,
        sz_csd_version: [u16; 128],
    }

    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn RtlGetVersion(lp_version_information: *mut RtlOsVersionInfoW) -> i32;
    }

    let is_win11 = unsafe {
        let mut info: RtlOsVersionInfoW = core::mem::zeroed();
        info.dw_os_version_info_size = core::mem::size_of::<RtlOsVersionInfoW>() as u32;
        RtlGetVersion(&mut info) == 0 && info.dw_build_number >= 22000
    };
    let letter_vk: u16 = if is_win11 { b'N' as u16 } else { b'A' as u16 };

    let mk_key = |vk: u16, flags: u32| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    let inputs = [
        mk_key(VK_LWIN, 0),
        mk_key(letter_vk, 0),
        mk_key(letter_vk, KEYEVENTF_KEYUP),
        mk_key(VK_LWIN, KEYEVENTF_KEYUP),
    ];
    unsafe {
        SendInput(
            inputs.len() as u32,
            inputs.as_ptr(),
            core::mem::size_of::<INPUT>() as i32,
        );
    }
}

struct TargetSearchCtx {
    target_pid: u32,
    exe_stems: &'static [&'static str],
    self_pid: u32,
    pid_cache: HashMap<u32, String>,
    best_visible_pid: (HWND, i64),
    best_hidden_pid: (HWND, i64),
    best_visible_app: (HWND, i64),
    best_hidden_app: (HWND, i64),
}

unsafe extern "system" fn enum_alert_target_cb(hwnd: HWND, lparam: LPARAM) -> i32 {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GWL_STYLE, WS_EX_TOOLWINDOW};

    let ctx = unsafe { &mut *(lparam as *mut TargetSearchCtx) };
    let ex = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) };
    if (ex as u32 & WS_EX_TOOLWINDOW) != 0 {
        return 1;
    }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    if pid == 0 || pid == ctx.self_pid {
        return 1;
    }
    let pid_match = ctx.target_pid != 0 && pid == ctx.target_pid;
    let app_match = if !ctx.exe_stems.is_empty() {
        let stem = ctx
            .pid_cache
            .entry(pid)
            .or_insert_with(|| query_proc_stem_direct(pid));
        ctx.exe_stems.iter().any(|s| stem.eq_ignore_ascii_case(s))
    } else {
        false
    };
    if !pid_match && !app_match {
        return 1;
    }

    let cls = get_window_class_fast(hwnd);
    if is_transient_or_helper_class(&cls) {
        return 1;
    }
    let title = get_window_title_fast(hwnd);
    let mut rc: RECT = unsafe { core::mem::zeroed() };
    let has_rc = unsafe { GetWindowRect(hwnd, &mut rc) } != 0;
    let w = if has_rc { (rc.right - rc.left).max(0) } else { 0 };
    let h = if has_rc { (rc.bottom - rc.top).max(0) } else { 0 };
    let iconic = unsafe { IsIconic(hwnd) } != 0;
    let visible = unsafe { IsWindowVisible(hwnd) } != 0;

    if visible {
        if !iconic && (is_window_cloaked(hwnd) || w < 260 || h < 200) {
            return 1;
        }
        // Prefer non-iconic large main windows, while still allowing iconic main windows
        let score = if iconic {
            100_000i64
        } else {
            1_000_000i64 + (w as i64) * (h as i64)
        };
        if pid_match && score > ctx.best_visible_pid.1 {
            ctx.best_visible_pid = (hwnd, score);
        }
        if app_match && score > ctx.best_visible_app.1 {
            ctx.best_visible_app = (hwnd, score);
        }
    } else {
        let st = unsafe { GetWindowLongW(hwnd, GWL_STYLE) };
        let is_hidden_main = (iconic && !title.is_empty())
            || crate::app_linker::is_likely_hidden_main_window(&cls, &title, w, h, st, ex);
        if is_hidden_main {
            let score = if iconic {
                50_000i64
            } else {
                (w as i64) * (h as i64)
            };
            if pid_match && score > ctx.best_hidden_pid.1 {
                ctx.best_hidden_pid = (hwnd, score);
            }
            if app_match && score > ctx.best_hidden_app.1 {
                ctx.best_hidden_app = (hwnd, score);
            }
        }
    }
    1
}

pub(super) fn activate_alert_target(info: &IslandAlertInfo) {
    if info.app_key.eq_ignore_ascii_case("system") {
        let _ = crate::ipc::open_console_tab_on_demand(0);
        return;
    }
    if info.app_key.eq_ignore_ascii_case("toast") {
        open_windows_notification_center();
        return;
    }

    let relaunch_wake = is_relaunch_wake_alert_app_key(&info.app_key);

    // Stage 1: Direct HWND activation if it is a genuine main window (not a tiny/closed tray popup).
    // For single-instance Qt/Electron/CEF tray apps, never force-show a hidden HWND directly.
    if info.target_hwnd != 0 {
        let hwnd = info.target_hwnd as HWND;
        if is_usable_alert_target_window(hwnd)
            && (!relaunch_wake || unsafe { IsWindowVisible(hwnd) } != 0)
        {
            force_activate_window(hwnd);
            return;
        }
    }

    // Stage 2 & 3: Search all visible & tray-hidden main windows of `target_pid` and the whole
    // app process family (handles WeChat 4.x `Weixin.exe`, QQ NT, Electron apps)
    let exe_stems = app_key_exe_stems(&info.app_key);
    if info.target_pid != 0 || !exe_stems.is_empty() {
        let mut ctx = TargetSearchCtx {
            target_pid: info.target_pid,
            exe_stems,
            self_pid: unsafe { GetCurrentProcessId() },
            pid_cache: HashMap::new(),
            best_visible_pid: (null_mut(), -1),
            best_hidden_pid: (null_mut(), -1),
            best_visible_app: (null_mut(), -1),
            best_hidden_app: (null_mut(), -1),
        };
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::EnumWindows(
                Some(enum_alert_target_cb),
                &mut ctx as *mut TargetSearchCtx as LPARAM,
            );
        }
        let picked_visible = if !ctx.best_visible_pid.0.is_null() {
            ctx.best_visible_pid.0
        } else {
            ctx.best_visible_app.0
        };
        if !picked_visible.is_null() {
            force_activate_window(picked_visible);
            return;
        }

        if relaunch_wake {
            if let Some(launch_target) = find_running_app_launch_target(&info.app_key) {
                let _ = std::thread::Builder::new()
                    .name("dp-island-wake".to_string())
                    .spawn(move || {
                        let _ = crate::launcher::launch_detached(&launch_target, None, None);
                    });
                return;
            }
        } else {
            let picked_hidden = if !ctx.best_hidden_pid.0.is_null() {
                ctx.best_hidden_pid.0
            } else {
                ctx.best_hidden_app.0
            };
            if !picked_hidden.is_null() {
                force_activate_window(picked_hidden);
                return;
            }
        }
    }

    // Last-resort fallback if the notification window vanished before click
    open_windows_notification_center();
}

struct NotifyMonitorState {
    shell_hwnd: HWND,
    shell_msg: u32,
    show_hook: HWINEVENTHOOK,
    pid_cache: HashMap<u32, String>,
    last_alert_by_app: HashMap<String, Instant>,
}

impl NotifyMonitorState {
    fn resolve_proc_name_cached(&mut self, pid: u32) -> String {
        if let Some(cached) = self.pid_cache.get(&pid) {
            return cached.clone();
        }
        if self.pid_cache.len() > 128 {
            self.pid_cache.clear();
        }
        let mut name = String::new();
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if !h.is_null() {
                let mut buf = [0u16; 260];
                let mut sz = buf.len() as u32;
                if QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut sz) != 0 && sz > 0 {
                    let full = String::from_utf16_lossy(&buf[..sz as usize]);
                    let fn_part = full.rsplit('\\').next().unwrap_or(&full);
                    let stem = fn_part
                        .strip_suffix(".exe")
                        .or_else(|| fn_part.strip_suffix(".EXE"))
                        .unwrap_or(fn_part);
                    name = stem.to_ascii_lowercase();
                }
                CloseHandle(h);
            }
        }
        self.pid_cache.insert(pid, name.clone());
        name
    }

    fn should_emit_debounced(&mut self, app_key: &str) -> bool {
        let now = Instant::now();
        if let Some(prev) = self.last_alert_by_app.get(app_key) {
            if now.duration_since(*prev) < Duration::from_millis(3500) {
                return false;
            }
        }
        self.last_alert_by_app.insert(app_key.to_string(), now);
        true
    }
}

impl Drop for NotifyMonitorState {
    fn drop(&mut self) {
        unsafe {
            if !self.show_hook.is_null() {
                UnhookWinEvent(self.show_hook);
                self.show_hook = null_mut();
            }
            if !self.shell_hwnd.is_null() {
                DeregisterShellHookWindow(self.shell_hwnd);
                DestroyWindow(self.shell_hwnd);
                self.shell_hwnd = null_mut();
            }
        }
    }
}

thread_local! {
    static NOTIFY_MON: RefCell<Option<NotifyMonitorState>> = const { RefCell::new(None) };
}

fn handle_window_attention(target_hwnd: HWND, allow_any_known_app: bool) {
    if target_hwnd.is_null() || should_suppress_for_fullscreen() {
        return;
    }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(target_hwnd, &mut pid) };
    if pid == 0 {
        return;
    }
    unsafe {
        let fg = GetForegroundWindow();
        if !fg.is_null() {
            let mut fg_pid = 0u32;
            GetWindowThreadProcessId(fg, &mut fg_pid);
            if fg_pid == pid {
                return;
            }
        }
    }
    let proc_name = NOTIFY_MON.with(|c| {
        c.try_borrow_mut()
            .ok()
            .and_then(|mut g| g.as_mut().map(|m| m.resolve_proc_name_cached(pid)))
            .unwrap_or_default()
    });
    let title = get_window_title_fast(target_hwnd);
    let info = match_app_profile(&proc_name, &title, target_hwnd as usize, pid);
    if info.is_none() && allow_any_known_app {
        return;
    }
    if let Some(alert) = info {
        emit_island_alert(alert);
    }
}

fn emit_island_alert(info: IslandAlertInfo) {
    if should_suppress_for_fullscreen() {
        return;
    }
    let allowed = NOTIFY_MON.with(|c| {
        c.try_borrow_mut()
            .ok()
            .is_some_and(|mut g| g.as_mut().is_some_and(|m| m.should_emit_debounced(&info.app_key)))
    });
    if !allowed {
        return;
    }
    DynamicIslandManager::show_alert_info(info, 4500);
}

unsafe extern "system" fn notify_win_event_proc(
    _hook: HWINEVENTHOOK,
    event_type: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _thread: u32,
    _time: u32,
) {
    if hwnd.is_null() || id_object != OBJID_WINDOW || id_child != 0 {
        return;
    }
    if event_type != EVENT_OBJECT_SHOW || unsafe { IsWindowVisible(hwnd) } == 0 {
        return;
    }
    let cls = get_window_class_fast(hwnd);
    if cls.is_empty() {
        return;
    }
    if cls.eq_ignore_ascii_case("Windows.UI.Core.CoreWindow") {
        let title = get_window_title_fast(hwnd);
        if title.eq_ignore_ascii_case("新通知") || title.eq_ignore_ascii_case("New notification")
        {
            if should_suppress_for_fullscreen() {
                return;
            }
            emit_island_alert(IslandAlertInfo {
                app_key: "toast".to_string(),
                app_name: "系统通知".to_string(),
                title: "收到一条新通知".to_string(),
                subtitle: "点击打开 Windows 通知中心".to_string(),
                accent_hex: "#60A5FA".to_string(),
                glyph: "🔔".to_string(),
                target_hwnd: 0,
                target_pid: 0,
            });
        }
        return;
    }
    if cls.contains("WeChat")
        || cls.contains("wechat")
        || cls.contains("Weixin")
        || cls.contains("weixin")
        || cls.contains("TrayNotify")
        || cls.contains("TXGuiFoundation")
    {
        handle_window_attention(hwnd, false);
    }
}

unsafe extern "system" fn notify_shell_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let shell_msg = NOTIFY_MON.with(|c| {
        c.try_borrow()
            .ok()
            .and_then(|g| g.as_ref().map(|m| m.shell_msg))
            .unwrap_or(0)
    });
    if shell_msg != 0 && msg == shell_msg && wparam == HSHELL_FLASH && lparam != 0 {
        handle_window_attention(lparam as HWND, true);
        return 0;
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

pub(super) fn start_notification_monitor() {
    stop_notification_monitor();
    unsafe {
        let hinst = GetModuleHandleW(null());
        let cls = to_wide_z("DeskPilot.RustHost.IslandNotifyHost");
        let wc = WNDCLASSEXW {
            cbSize: core::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(notify_shell_wnd_proc),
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
        let shell_hwnd = CreateWindowExW(
            0,
            cls.as_ptr(),
            cls.as_ptr(),
            0x8000_0000, // WS_POPUP
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            hinst,
            null(),
        );
        let shell_msg = if !shell_hwnd.is_null() {
            RegisterShellHookWindow(shell_hwnd);
            RegisterWindowMessageW(to_wide_z("SHELLHOOK").as_ptr())
        } else {
            0
        };
        let show_hook = SetWinEventHook(
            EVENT_OBJECT_SHOW,
            EVENT_OBJECT_SHOW,
            null_mut(),
            Some(notify_win_event_proc),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        );
        let prev = NOTIFY_MON.with(|c| {
            c.try_borrow_mut().ok().and_then(|mut g| {
                g.replace(NotifyMonitorState {
                    shell_hwnd,
                    shell_msg,
                    show_hook,
                    pid_cache: HashMap::new(),
                    last_alert_by_app: HashMap::new(),
                })
            })
        });
        drop(prev);
    }
}

pub(super) fn stop_notification_monitor() {
    let old = NOTIFY_MON.with(|c| c.try_borrow_mut().ok().and_then(|mut g| g.take()));
    drop(old);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relaunch_wake_alert_app_keys_match_expected_set() {
        for key in [
            "wechat", "WeChat", "qq", "dingtalk", "feishu", "telegram", "discord", "wxwork",
            "teams",
        ] {
            assert!(is_relaunch_wake_alert_app_key(key), "expected {key}");
        }
        for other in ["system", "toast", "obs64", "chrome", ""] {
            assert!(!is_relaunch_wake_alert_app_key(other), "unexpected {other}");
        }
    }

    #[test]
    fn normalize_wake_launch_target_uses_ms_teams_alias_for_windows_apps() {
        assert_eq!(
            normalize_wake_launch_target(
                r"C:\Program Files\WindowsApps\MSTeams_24102.2223.2870.9480_x64__8wekyb3d8bbwe\ms-teams.exe",
                "ms-teams"
            ),
            "ms-teams.exe"
        );
        assert_eq!(
            normalize_wake_launch_target(r"C:\Program Files\Tencent\Weixin\Weixin.exe", "weixin"),
            r"C:\Program Files\Tencent\Weixin\Weixin.exe"
        );
    }
}
