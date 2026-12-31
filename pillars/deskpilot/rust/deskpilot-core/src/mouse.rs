//! Asynchronous 2-thread Raw Input (`WM_INPUT + RIDEV_INPUTSINK`) mouse watcher.
//!
//! 1:1 pure-Rust replacement for `NativeCore.cpp`'s zero-blocking mouse watcher:
//! - Dedicated Raw Input message-only window thread (never blocks OS input pipeline)
//! - Dedicated callback dispatch thread so managed/native callbacks never stall `WM_INPUT`
//! - Synchronous desktop-surface verification excluding WinRust `topbar`, tray flyouts & `#32768` menus

use std::ffi::c_void;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicUsize, Ordering};
use std::thread::{self, JoinHandle};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::System::Threading::{
    CreateEventW, GetCurrentThreadId, SetEvent, WaitForSingleObject,
};
use windows::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime;
use windows::Win32::UI::Input::{
    GetRawInputData, HRAWINPUT, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER, RAWMOUSE, RID_INPUT,
    RIDEV_INPUTSINK, RIDEV_REMOVE, RIM_TYPEMOUSE, RegisterRawInputDevices,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, EnumWindows, GetClassNameW,
    GetCursorPos, GetMessageW, GetParent, GetWindowRect, HWND_MESSAGE, IsWindow, IsWindowVisible,
    MSG, PM_NOREMOVE, PeekMessageW, PostMessageW, PostQuitMessage, PostThreadMessageW,
    RegisterClassExW, TranslateMessage, UnregisterClassW, WM_APP, WM_CLOSE, WM_DESTROY, WM_INPUT,
    WM_QUIT, WM_USER, WNDCLASSEXW, WINDOW_EX_STYLE, WINDOW_STYLE, WindowFromPoint,
};
use windows::core::{BOOL, PCWSTR, w};

pub type MouseDoubleClickCallback = unsafe extern "system" fn(i32, i32);
pub type MouseInputCallback = unsafe extern "system" fn();

const WM_DP_DBLCLICK: u32 = WM_APP + 0x101;
const WM_DP_INPUTWAKE: u32 = WM_APP + 0x102;
const RI_MOUSE_LEFT_BUTTON_DOWN: u16 = 0x0001;
const RI_MOUSE_RIGHT_BUTTON_DOWN: u16 = 0x0004;
const RI_MOUSE_MIDDLE_BUTTON_DOWN: u16 = 0x0010;

struct HookLifecycle {
    hook_thread: Option<JoinHandle<()>>,
    hook_tid: u32,
    dispatch_thread: Option<JoinHandle<()>>,
    dispatch_tid: u32,
}

static LIFECYCLE: Mutex<HookLifecycle> = Mutex::new(HookLifecycle {
    hook_thread: None,
    hook_tid: 0,
    dispatch_thread: None,
    dispatch_tid: 0,
});

static RAW_HWND: AtomicUsize = AtomicUsize::new(0);
static HOOK_ACTIVE: AtomicBool = AtomicBool::new(false);
static NOTIFY_MOVE: AtomicBool = AtomicBool::new(false);
static MOVE_THROTTLE_MS: AtomicI32 = AtomicI32::new(160);
static DISPATCH_TID: AtomicU32 = AtomicU32::new(0);
static ON_DBLCLICK_FN: AtomicUsize = AtomicUsize::new(0);
static ON_INPUTWAKE_FN: AtomicUsize = AtomicUsize::new(0);

// Accessed strictly on the dedicated Raw Input thread
thread_local! {
    static RAW_STATE: core::cell::Cell<RawClickState> = const {
        core::cell::Cell::new(RawClickState {
            last_click_tick: 0,
            last_click_x: 0,
            last_click_y: 0,
            last_move_signal_tick: 0,
            cached_dbl_click_ms: 500,
            last_dbl_cache_tick: 0,
        })
    };
}

#[derive(Clone, Copy)]
struct RawClickState {
    last_click_tick: u64,
    last_click_x: i32,
    last_click_y: i32,
    last_move_signal_tick: u64,
    cached_dbl_click_ms: u32,
    last_dbl_cache_tick: u64,
}

struct BlockerProbe {
    pt: POINT,
    blocked: bool,
}

unsafe extern "system" fn enum_blocker_windows_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let probe = unsafe { &mut *(lparam.0 as *mut BlockerProbe) };
    if unsafe { !IsWindowVisible(hwnd).as_bool() } {
        return BOOL(1);
    }
    let mut rc = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut rc).is_err() } {
        return BOOL(1);
    }
    if probe.pt.x < rc.left || probe.pt.x >= rc.right || probe.pt.y < rc.top || probe.pt.y >= rc.bottom {
        return BOOL(1);
    }
    let mut buf = [0u16; 64];
    let len = unsafe { GetClassNameW(hwnd, &mut buf) } as usize;
    if len == 0 {
        return BOOL(1);
    }
    let cls = String::from_utf16_lossy(&buf[..len]);
    const BLOCKERS: [&str; 8] = [
        "topbar",
        "topbar_trayfly",
        "topbar_preview",
        "Shell_TrayWnd",
        "Shell_SecondaryTrayWnd",
        "NotifyIconOverflowWindow",
        "TopLevelOverflowWindow",
        "#32768",
    ];
    if BLOCKERS.iter().any(|b| cls.eq_ignore_ascii_case(b)) {
        probe.blocked = true;
        return BOOL(0);
    }
    BOOL(1)
}

fn is_point_inside_any_blocker(pt: POINT) -> bool {
    let mut probe = BlockerProbe { pt, blocked: false };
    unsafe {
        let _ = EnumWindows(
            Some(enum_blocker_windows_proc),
            LPARAM(&mut probe as *mut BlockerProbe as isize),
        );
    }
    probe.blocked
}

fn class_name_eq_ci(hwnd: HWND, target: &str) -> bool {
    let mut buf = [0u16; 64];
    let len = unsafe { GetClassNameW(hwnd, &mut buf) } as usize;
    if len == 0 {
        return false;
    }
    String::from_utf16_lossy(&buf[..len]).eq_ignore_ascii_case(target)
}

fn is_desktop_class_match(hwnd: HWND) -> bool {
    if hwnd.0.is_null() {
        return false;
    }
    if class_name_eq_ci(hwnd, "SHELLDLL_DefView")
        || class_name_eq_ci(hwnd, "WorkerW")
        || class_name_eq_ci(hwnd, "Progman")
    {
        return true;
    }
    let Ok(parent) = (unsafe { GetParent(hwnd) }) else {
        return false;
    };
    if parent.0.is_null() {
        return false;
    }
    if class_name_eq_ci(hwnd, "SysListView32") {
        return class_name_eq_ci(parent, "SHELLDLL_DefView");
    }
    // Live wallpaper render children hosted inside WorkerW / Progman (e.g. WPEDesktopDX11Window,
    // DeskPilotNativeWallpaper, FrameRustWallpaperWindow_*) are part of the desktop surface.
    class_name_eq_ci(parent, "WorkerW") || class_name_eq_ci(parent, "Progman")
}

fn is_point_on_desktop_surface_sync(pt: POINT) -> bool {
    if is_point_inside_any_blocker(pt) {
        return false;
    }
    let hit = unsafe { WindowFromPoint(pt) };
    is_desktop_class_match(hit)
}

fn handle_raw_mouse_packet(mouse: &RAWMOUSE) {
    if !HOOK_ACTIVE.load(Ordering::Relaxed) {
        return;
    }

    let flags = unsafe { mouse.Anonymous.Anonymous.usButtonFlags };
    if (flags & (RI_MOUSE_RIGHT_BUTTON_DOWN | RI_MOUSE_MIDDLE_BUTTON_DOWN)) != 0 {
        RAW_STATE.with(|c| {
            let mut s = c.get();
            s.last_click_tick = 0;
            c.set(s);
        });
        return;
    }

    if (flags & RI_MOUSE_LEFT_BUTTON_DOWN) != 0 {
        let mut pt = POINT::default();
        if unsafe { GetCursorPos(&mut pt) }.is_err() || !is_point_on_desktop_surface_sync(pt) {
            RAW_STATE.with(|c| {
                let mut s = c.get();
                s.last_click_tick = 0;
                c.set(s);
            });
            return;
        }

        let now = unsafe { GetTickCount64() };
        RAW_STATE.with(|c| {
            let mut s = c.get();
            if now.saturating_sub(s.last_dbl_cache_tick) >= 5000 || s.last_dbl_cache_tick == 0 {
                let dbl = unsafe { GetDoubleClickTime() };
                s.cached_dbl_click_ms = if (180..=1200).contains(&dbl) { dbl } else { 500 };
                s.last_dbl_cache_tick = now;
            }
            let dx = (pt.x - s.last_click_x).abs();
            let dy = (pt.y - s.last_click_y).abs();
            let dt = now.saturating_sub(s.last_click_tick);
            let disp_tid = DISPATCH_TID.load(Ordering::Acquire);

            if s.last_click_tick != 0
                && dt >= 40
                && dt <= s.cached_dbl_click_ms as u64
                && dx <= 8
                && dy <= 8
            {
                s.last_click_tick = 0;
                if disp_tid != 0 {
                    unsafe {
                        let _ = PostThreadMessageW(
                            disp_tid,
                            WM_DP_DBLCLICK,
                            WPARAM(pt.x as isize as usize),
                            LPARAM(pt.y as isize),
                        );
                    }
                }
            } else {
                s.last_click_tick = now;
                s.last_click_x = pt.x;
                s.last_click_y = pt.y;
                if NOTIFY_MOVE.load(Ordering::Relaxed) && disp_tid != 0 {
                    unsafe {
                        let _ = PostThreadMessageW(disp_tid, WM_DP_INPUTWAKE, WPARAM(0), LPARAM(0));
                    }
                }
            }
            c.set(s);
        });
        return;
    }

    if (mouse.lLastX != 0 || mouse.lLastY != 0) && NOTIFY_MOVE.load(Ordering::Relaxed) {
        let now = unsafe { GetTickCount64() };
        let throttle = MOVE_THROTTLE_MS.load(Ordering::Relaxed).max(20) as u64;
        RAW_STATE.with(|c| {
            let mut s = c.get();
            if now.saturating_sub(s.last_move_signal_tick) >= throttle {
                let mut pt = POINT::default();
                if unsafe { GetCursorPos(&mut pt) }.is_ok() && is_point_on_desktop_surface_sync(pt)
                {
                    s.last_move_signal_tick = now;
                    let disp_tid = DISPATCH_TID.load(Ordering::Acquire);
                    if disp_tid != 0 {
                        unsafe {
                            let _ =
                                PostThreadMessageW(disp_tid, WM_DP_INPUTWAKE, WPARAM(0), LPARAM(0));
                        }
                    }
                }
            }
            c.set(s);
        });
    }
}

unsafe extern "system" fn raw_mouse_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_INPUT => {
            let mut raw: RAWINPUT = unsafe { core::mem::zeroed() };
            let mut cb_size = core::mem::size_of::<RAWINPUT>() as u32;
            let got = unsafe {
                GetRawInputData(
                    HRAWINPUT(lparam.0 as *mut c_void),
                    RID_INPUT,
                    Some(&mut raw as *mut RAWINPUT as *mut c_void),
                    &mut cb_size,
                    core::mem::size_of::<RAWINPUTHEADER>() as u32,
                )
            };
            if got != u32::MAX && raw.header.dwType == RIM_TYPEMOUSE.0 {
                handle_raw_mouse_packet(unsafe { &raw.data.mouse });
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_CLOSE => {
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            let rid_remove = RAWINPUTDEVICE {
                usUsagePage: 0x01,
                usUsage: 0x02,
                dwFlags: RIDEV_REMOVE,
                hwndTarget: HWND::default(),
            };
            unsafe {
                let _ = RegisterRawInputDevices(
                    &[rid_remove],
                    core::mem::size_of::<RAWINPUTDEVICE>() as u32,
                );
            }
            RAW_HWND.store(0, Ordering::Release);
            HOOK_ACTIVE.store(false, Ordering::Release);
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

pub fn mouse_hook_start(
    on_double_click: Option<MouseDoubleClickCallback>,
    on_input_wake: Option<MouseInputCallback>,
    move_throttle_ms: i32,
) -> bool {
    let mut guard = match LIFECYCLE.lock() {
        Ok(g) => g,
        Err(_) => return false,
    };

    let dbl_ptr = on_double_click.map(|f| f as usize).unwrap_or(0);
    let wake_ptr = on_input_wake.map(|f| f as usize).unwrap_or(0);
    let eff_throttle = if move_throttle_ms > 20 { move_throttle_ms } else { 160 };

    if HOOK_ACTIVE.load(Ordering::Acquire) && guard.hook_thread.is_some() {
        ON_DBLCLICK_FN.store(dbl_ptr, Ordering::Release);
        ON_INPUTWAKE_FN.store(wake_ptr, Ordering::Release);
        MOVE_THROTTLE_MS.store(eff_throttle, Ordering::Release);
        return true;
    }

    // CRITICAL: stop_locked zeroes ON_DBLCLICK_FN / ON_INPUTWAKE_FN, so ALWAYS stop first
    // and publish the new callbacks AFTER cleanup!
    stop_locked(&mut guard);

    ON_DBLCLICK_FN.store(dbl_ptr, Ordering::Release);
    ON_INPUTWAKE_FN.store(wake_ptr, Ordering::Release);
    MOVE_THROTTLE_MS.store(eff_throttle, Ordering::Release);

    let Ok(disp_ready) = (unsafe { CreateEventW(None, true, false, PCWSTR::null()) }) else {
        return false;
    };
    let Ok(hook_ready) = (unsafe { CreateEventW(None, true, false, PCWSTR::null()) }) else {
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(disp_ready);
        }
        return false;
    };

    let disp_ev_raw = disp_ready.0 as usize;
    let disp_handle = thread::Builder::new()
        .name("dp-core-mouse-disp".into())
        .spawn(move || unsafe {
            let mut msg = MSG::default();
            let _ = PeekMessageW(&mut msg, None, WM_USER, WM_USER, PM_NOREMOVE);
            DISPATCH_TID.store(GetCurrentThreadId(), Ordering::Release);
            let _ = SetEvent(windows::Win32::Foundation::HANDLE(disp_ev_raw as *mut c_void));

            while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                if msg.message == WM_DP_DBLCLICK {
                    let ptr = ON_DBLCLICK_FN.load(Ordering::Acquire);
                    if ptr != 0 {
                        let cb: MouseDoubleClickCallback = core::mem::transmute(ptr);
                        cb(msg.wParam.0 as isize as i32, msg.lParam.0 as i32);
                    }
                } else if msg.message == WM_DP_INPUTWAKE {
                    let ptr = ON_INPUTWAKE_FN.load(Ordering::Acquire);
                    if ptr != 0 {
                        let cb: MouseInputCallback = core::mem::transmute(ptr);
                        cb();
                    }
                }
            }
            DISPATCH_TID.store(0, Ordering::Release);
        });

    let Ok(disp_thread) = disp_handle else {
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(disp_ready);
            let _ = windows::Win32::Foundation::CloseHandle(hook_ready);
        }
        return false;
    };
    unsafe {
        WaitForSingleObject(disp_ready, 2000);
    }
    let disp_tid = DISPATCH_TID.load(Ordering::Acquire);

    let hook_ev_raw = hook_ready.0 as usize;
    let hook_tid_slot = std::sync::Arc::new(AtomicU32::new(0));
    let hook_tid_writer = std::sync::Arc::clone(&hook_tid_slot);
    let hook_handle = thread::Builder::new()
        .name("dp-core-mouse-raw".into())
        .spawn(move || unsafe {
            let mut msg = MSG::default();
            let _ = PeekMessageW(&mut msg, None, WM_USER, WM_USER, PM_NOREMOVE);
            hook_tid_writer.store(GetCurrentThreadId(), Ordering::Release);

            let hinst = GetModuleHandleW(None).unwrap_or_default();
            let cls_name = w!("DeskPilot.NativeCore.RawMouseHost");
            let wc = WNDCLASSEXW {
                cbSize: core::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(raw_mouse_wnd_proc),
                hInstance: hinst.into(),
                lpszClassName: cls_name,
                ..Default::default()
            };
            let _ = RegisterClassExW(&wc);

            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                cls_name,
                w!(""),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                Some(hinst.into()),
                None,
            )
            .unwrap_or_default();

            let mut reg_ok = false;
            if !hwnd.0.is_null() {
                let rid = RAWINPUTDEVICE {
                    usUsagePage: 0x01,
                    usUsage: 0x02,
                    dwFlags: RIDEV_INPUTSINK,
                    hwndTarget: hwnd,
                };
                if RegisterRawInputDevices(&[rid], core::mem::size_of::<RAWINPUTDEVICE>() as u32)
                    .is_ok()
                {
                    reg_ok = true;
                } else {
                    let _ = DestroyWindow(hwnd);
                }
            }

            let ok = !hwnd.0.is_null() && reg_ok;
            RAW_HWND.store(if ok { hwnd.0 as usize } else { 0 }, Ordering::Release);
            HOOK_ACTIVE.store(ok, Ordering::Release);
            let _ = SetEvent(windows::Win32::Foundation::HANDLE(hook_ev_raw as *mut c_void));

            if !ok {
                let _ = UnregisterClassW(cls_name, Some(hinst.into()));
                return;
            }

            while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            let rem = RAW_HWND.swap(0, Ordering::AcqRel);
            if rem != 0 {
                let rem_hwnd = HWND(rem as *mut c_void);
                if IsWindow(Some(rem_hwnd)).as_bool() {
                    let _ = DestroyWindow(rem_hwnd);
                }
            }
            let _ = UnregisterClassW(cls_name, Some(hinst.into()));
            HOOK_ACTIVE.store(false, Ordering::Release);
        });

    let Ok(hook_thread) = hook_handle else {
        if disp_tid != 0 {
            unsafe {
                let _ = PostThreadMessageW(disp_tid, WM_QUIT, WPARAM(0), LPARAM(0));
            }
        }
        let _ = disp_thread.join();
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(disp_ready);
            let _ = windows::Win32::Foundation::CloseHandle(hook_ready);
        }
        return false;
    };

    unsafe {
        WaitForSingleObject(hook_ready, 2000);
        let _ = windows::Win32::Foundation::CloseHandle(disp_ready);
        let _ = windows::Win32::Foundation::CloseHandle(hook_ready);
    }

    guard.dispatch_thread = Some(disp_thread);
    guard.dispatch_tid = disp_tid;
    guard.hook_thread = Some(hook_thread);
    guard.hook_tid = hook_tid_slot.load(Ordering::Acquire);

    if !HOOK_ACTIVE.load(Ordering::Acquire) {
        stop_locked(&mut guard);
        return false;
    }
    true
}

fn stop_locked(guard: &mut HookLifecycle) {
    HOOK_ACTIVE.store(false, Ordering::Release);
    NOTIFY_MOVE.store(false, Ordering::Release);
    ON_DBLCLICK_FN.store(0, Ordering::Release);
    ON_INPUTWAKE_FN.store(0, Ordering::Release);

    if let Some(h_thread) = guard.hook_thread.take() {
        let raw = RAW_HWND.load(Ordering::Acquire);
        let posted = if raw != 0 {
            unsafe {
                PostMessageW(Some(HWND(raw as *mut c_void)), WM_CLOSE, WPARAM(0), LPARAM(0)).is_ok()
            }
        } else {
            false
        };
        if !posted && guard.hook_tid != 0 {
            unsafe {
                let _ = PostThreadMessageW(guard.hook_tid, WM_QUIT, WPARAM(0), LPARAM(0));
            }
        }
        let _ = h_thread.join();
        guard.hook_tid = 0;
    }

    if let Some(d_thread) = guard.dispatch_thread.take() {
        let dtid = if guard.dispatch_tid != 0 {
            guard.dispatch_tid
        } else {
            DISPATCH_TID.load(Ordering::Acquire)
        };
        if dtid != 0 {
            unsafe {
                let _ = PostThreadMessageW(dtid, WM_QUIT, WPARAM(0), LPARAM(0));
            }
        }
        let _ = d_thread.join();
        guard.dispatch_tid = 0;
    }
}

pub fn mouse_hook_set_notify_move(enable: bool) {
    NOTIFY_MOVE.store(enable, Ordering::Release);
}

pub fn mouse_hook_stop() {
    if let Ok(mut guard) = LIFECYCLE.lock() {
        stop_locked(&mut guard);
    }
}

pub fn mouse_hook_is_active() -> bool {
    HOOK_ACTIVE.load(Ordering::Acquire)
}

#[cfg(test)]
pub(crate) fn mouse_hook_has_callbacks_for_test() -> (bool, bool) {
    (
        ON_DBLCLICK_FN.load(Ordering::Acquire) != 0,
        ON_INPUTWAKE_FN.load(Ordering::Acquire) != 0,
    )
}
