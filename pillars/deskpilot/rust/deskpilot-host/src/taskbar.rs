//! Pure-Rust Native Windows Taskbar Beautifier (`Shell_TrayWnd` / `Shell_SecondaryTrayWnd`):
//!
//! 1:1 ultra-lean port of DeskPilot's flicker-free WCA accent, UIA icon centering, adaptive contrast,
//! reversible Auto-Hide (`ABM_GETSTATE`/`ABM_SETSTATE`), and non-intrusive Fullscreen Edge Reveal:
//! - Applies `SetWindowCompositionAttribute(WCA_ACCENT_POLICY)` (`transparent`, `blur`, `acrylic`, `translucent`, `default`)
//! - Respects `OpaqueOnMaximize` via local User32 `EnumWindows` + `IsZoomed`
//! - Adaptive contrast scrim over bright windows using 1px GDI scanline luminance + Schmitt-trigger hysteresis (152..182)
//! - MTA COM `IUIAutomation` + `IUIAutomationCacheRequest` + 400ms circuit breaker (excludes Win10 empty trailing `ControlType.Custom`)
//! - Smooth `SetWindowPos` centering & 100% reversible restore (`X=0` + original `ABS_AUTOHIDE`)
//! - Fullscreen edge reveal (zero `Win+B` focus hijack; game suppression via `QUNS_RUNNING_D3D_FULL_SCREEN` + cursor + classes)
//! - Automatically yields to WinRust `topbar` when active (0% CPU, zero contention).

use std::collections::HashMap;
use std::ffi::c_void;
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::HWND as WinHWND;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationCacheRequest, IUIAutomationCondition,
    IUIAutomationElement, TreeScope_Children, UIA_BoundingRectanglePropertyId,
    UIA_ButtonControlTypeId, UIA_ControlTypePropertyId, UIA_MenuItemControlTypeId,
    UIA_NamePropertyId,
};
use windows_sys::core::BOOL;
use windows_sys::Win32::Foundation::{CloseHandle, HWND, LPARAM, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleDC, CreateDIBSection,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY,
    MONITORINFO, MonitorFromRect, ReleaseDC, SRCCOPY, SelectObject,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::Registry::{
    HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_DWORD, REG_OPTION_NON_VOLATILE, RegCloseKey,
    RegCreateKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_CONTROL, VK_LBUTTON, VK_LWIN, VK_MENU, VK_RBUTTON, VK_RWIN, VK_SHIFT,
};
use windows_sys::Win32::UI::Shell::{
    ABM_GETSTATE, ABM_SETSTATE, ABS_AUTOHIDE, APPBARDATA, QUNS_RUNNING_D3D_FULL_SCREEN,
    SHAppBarMessage, SHQueryUserNotificationState,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CURSOR_SHOWING, CURSORINFO, EnumWindows, FindWindowExW, FindWindowW, GWL_EXSTYLE,
    GetClassNameW, GetCursorInfo, GetCursorPos, GetForegroundWindow, GetWindowLongW,
    GetWindowRect, GetWindowThreadProcessId, HWND_TOPMOST, IsHungAppWindow, IsIconic, IsWindow,
    IsWindowVisible, IsZoomed, PostMessageW, SMTO_ABORTIFHUNG, SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SendMessageTimeoutW, SetForegroundWindow, SetWindowPos,
    WM_MOUSEMOVE, WS_EX_TOOLWINDOW,
};

use crate::config::{TaskbarBeautyConfig, save_taskbar_original_i32};
use crate::desktop::{
    is_desktop_icons_visible, is_winrust_topbar_active, set_desktop_icons_visible, to_wide_z,
};
use crate::watchdog::publish_global_taskbar_restore_info;

const WCA_ACCENT_POLICY: i32 = 19;
const ACCENT_DISABLED: i32 = 0;
const ACCENT_ENABLE_GRADIENT: i32 = 1;
const ACCENT_ENABLE_TRANSPARENTGRADIENT: i32 = 2;
const ACCENT_ENABLE_BLURBEHIND: i32 = 3;
const ACCENT_ENABLE_ACRYLICBLURBEHIND: i32 = 4;
const WM_THEMECHANGED: u32 = 0x031A;

const ADAPTIVE_BRIGHT_ON: f64 = 182.0;
const ADAPTIVE_BRIGHT_OFF: f64 = 152.0;
const ADAPTIVE_INIT_MID: f64 = 168.0;
const ADAPTIVE_SCRIM_ALPHA: f64 = 34.0;

const WM_SETTINGCHANGE: u32 = 0x001A;
const HWND_BROADCAST_VAL: isize = 0xFFFF;

const SUBKEY_SEARCH: &str = r"Software\Microsoft\Windows\CurrentVersion\Search";
const SUBKEY_ADV: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced";
const SUBKEY_PERSONALIZE: &str = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";

#[derive(Default)]
struct TaskbarOsBackups {
    auto_hide: Option<bool>,
    search_mode: Option<i32>,
    taskview_state: Option<i32>,
    light_theme: Option<i32>,
    desktop_icons_visible: Option<bool>,
    any_modified: bool,
}

static OS_BACKUPS: Mutex<TaskbarOsBackups> = Mutex::new(TaskbarOsBackups {
    auto_hide: None,
    search_mode: None,
    taskview_state: None,
    light_theme: None,
    desktop_icons_visible: None,
    any_modified: false,
});

#[repr(C)]
struct AccentPolicy {
    accent_state: i32,
    accent_flags: i32,
    gradient_color: u32,
    animation_id: i32,
}

#[repr(C)]
struct WindowCompositionAttributeData {
    attribute: i32,
    data: *mut c_void,
    size_of_data: i32,
}

type SetWindowCompositionAttributeFn =
    unsafe extern "system" fn(HWND, *mut WindowCompositionAttributeData) -> i32;

fn resolve_set_wca() -> Option<SetWindowCompositionAttributeFn> {
    unsafe {
        let user32 = GetModuleHandleW(to_wide_z("user32.dll").as_ptr());
        if user32.is_null() {
            return None;
        }
        let p = GetProcAddress(user32, b"SetWindowCompositionAttribute\0".as_ptr())?;
        Some(core::mem::transmute::<
            unsafe extern "system" fn() -> isize,
            SetWindowCompositionAttributeFn,
        >(p))
    }
}

/// Computes `(accent_state, accent_flags, gradient_color_abgr)` matching `TaskbarBeautifier.ApplyAccent`.
pub fn compute_accent_policy(style: &str, alpha_percent: i32) -> (i32, i32, u32) {
    let clamped = alpha_percent.clamp(0, 100);
    let a = ((clamped as f64) * 2.55).round().clamp(0.0, 255.0) as u32;
    let dark_tint: u32 = (a << 24) | 0x001B_100B; // AABBGGRR

    match style.to_ascii_lowercase().as_str() {
        "transparent" => (
            ACCENT_ENABLE_TRANSPARENTGRADIENT,
            2,
            if a > 0 { dark_tint } else { 0 },
        ),
        "blur" => (ACCENT_ENABLE_BLURBEHIND, 2, dark_tint),
        "acrylic" => {
            let eff_a = a.max(16);
            (ACCENT_ENABLE_ACRYLICBLURBEHIND, 2, (eff_a << 24) | 0x001B_100B)
        }
        "translucent" => (ACCENT_ENABLE_GRADIENT, 2, dark_tint),
        _ => (ACCENT_DISABLED, 0, 0),
    }
}

/// Schmitt-trigger hysteresis preventing rapid flicker on borderline bright backdrops.
pub fn resolve_adaptive_bright(luminance: f64, currently_bright: bool, initialized: bool) -> bool {
    if luminance >= ADAPTIVE_BRIGHT_ON {
        return true;
    }
    if luminance <= ADAPTIVE_BRIGHT_OFF {
        return false;
    }
    if initialized {
        currently_bright
    } else {
        luminance >= ADAPTIVE_INIT_MID
    }
}

pub fn resolve_effective_style_and_alpha(
    base_style: &str,
    configured_alpha: i32,
    scrim_alpha: f64,
) -> (&'static str, i32) {
    let scrim = scrim_alpha.clamp(0.0, 85.0).round() as i32;
    let norm = match base_style.to_ascii_lowercase().as_str() {
        "transparent" => "transparent",
        "blur" => "blur",
        "acrylic" => "acrylic",
        "translucent" => "translucent",
        _ => "default",
    };
    if norm == "transparent" && scrim >= 4 {
        return ("blur", scrim);
    }
    if norm == "transparent" {
        return ("transparent", scrim);
    }
    (norm, configured_alpha.clamp(0, 100).max(scrim))
}

/// Pure smoothing interpolation for `MSTaskListWClass` X centering.
pub fn compute_next_centered_x(
    cur_x: f64,
    target_rel_x: i32,
    smooth: bool,
    speed: f64,
    just_emerged: bool,
) -> (f64, bool) {
    let target = target_rel_x as f64;
    let diff = target - cur_x;
    if just_emerged || !smooth || diff.abs() > 650.0 || diff.abs() <= 1.2 {
        return (target, false);
    }
    let sp = speed.clamp(0.10, 0.60);
    let next = cur_x + diff * sp;
    if (target - next).abs() < 1.5 {
        (target, false)
    } else {
        (next, true)
    }
}

fn apply_accent_to_hwnd(hwnd: HWND, style: &str, alpha_percent: i32) {
    if hwnd.is_null() {
        return;
    }
    let Some(set_wca) = resolve_set_wca() else {
        return;
    };
    let (state, flags, color) = compute_accent_policy(style, alpha_percent);
    let mut policy = AccentPolicy {
        accent_state: state,
        accent_flags: flags,
        gradient_color: color,
        animation_id: 0,
    };
    let mut data = WindowCompositionAttributeData {
        attribute: WCA_ACCENT_POLICY,
        data: &mut policy as *mut AccentPolicy as *mut c_void,
        size_of_data: core::mem::size_of::<AccentPolicy>() as i32,
    };
    unsafe {
        let _ = set_wca(hwnd, &mut data);
    }
}

#[derive(Clone, Copy)]
struct TaskbarHandles {
    tray_hwnd: HWND,
    parent_hwnd: HWND,    // MSTaskSwWClass or WorkerW
    task_list_hwnd: HWND, // MSTaskListWClass
}

fn find_all_taskbar_handles() -> Vec<TaskbarHandles> {
    let mut list = Vec::with_capacity(4);
    unsafe {
        let primary = FindWindowW(to_wide_z("Shell_TrayWnd").as_ptr(), null());
        if !primary.is_null() {
            let rebar = FindWindowExW(primary, null_mut(), to_wide_z("ReBarWindow32").as_ptr(), null());
            let ms_task = if !rebar.is_null() {
                FindWindowExW(rebar, null_mut(), to_wide_z("MSTaskSwWClass").as_ptr(), null())
            } else {
                null_mut()
            };
            let task_list = if !ms_task.is_null() {
                FindWindowExW(ms_task, null_mut(), to_wide_z("MSTaskListWClass").as_ptr(), null())
            } else {
                null_mut()
            };
            list.push(TaskbarHandles {
                tray_hwnd: primary,
                parent_hwnd: ms_task,
                task_list_hwnd: task_list,
            });
        }

        unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
            let out = unsafe { &mut *(lparam as *mut Vec<TaskbarHandles>) };
            let mut buf = [0u16; 48];
            let n = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) } as usize;
            if n > 0 && String::from_utf16_lossy(&buf[..n]) == "Shell_SecondaryTrayWnd" {
                let worker = unsafe {
                    FindWindowExW(hwnd, null_mut(), to_wide_z("WorkerW").as_ptr(), null())
                };
                let t_list = if !worker.is_null() {
                    unsafe {
                        FindWindowExW(worker, null_mut(), to_wide_z("MSTaskListWClass").as_ptr(), null())
                    }
                } else {
                    null_mut()
                };
                out.push(TaskbarHandles {
                    tray_hwnd: hwnd,
                    parent_hwnd: worker,
                    task_list_hwnd: t_list,
                });
            }
            1
        }
        EnumWindows(Some(enum_cb), &mut list as *mut Vec<TaskbarHandles> as LPARAM);
    }
    list
}

/// Z-order-invariant commutative window topology hash + maximized check (zero COM / zero explorer IPC).
fn compute_window_topology(check_maximized: bool) -> (i64, bool) {
    struct TopoCtx {
        check_max: bool,
        found_max: bool,
        xor_hash: i64,
        sum_hash: i64,
        visible_count: i64,
    }
    unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = unsafe { &mut *(lparam as *mut TopoCtx) };
        if unsafe { IsWindowVisible(hwnd) == 0 } {
            return 1;
        }
        let ex = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32;
        if (ex & WS_EX_TOOLWINDOW) != 0 {
            return 1;
        }
        let mut buf = [0u16; 48];
        let n = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) } as usize;
        let cls = String::from_utf16_lossy(&buf[..n]);
        if matches!(
            cls.as_str(),
            "TaskListThumbnailWnd"
                | "NotifyIconOverflowWindow"
                | "#32768"
                | "Shell_TrayWnd"
                | "Shell_SecondaryTrayWnd"
                | "tooltips_class32"
                | "Windows.UI.Core.CoreWindow"
                | "Shell_InputSwitchTopLevelWindow"
                | "Progman"
                | "WorkerW"
                | "MultitaskingViewFrame"
        ) {
            return 1;
        }

        ctx.visible_count += 1;
        let h64 = hwnd as isize as i64;
        ctx.xor_hash ^= h64;
        ctx.sum_hash = ctx.sum_hash.wrapping_add(h64.wrapping_mul(2_654_435_761));
        if ctx.check_max
            && !ctx.found_max
            && unsafe { IsIconic(hwnd) == 0 && IsZoomed(hwnd) != 0 }
            && cls != "ApplicationFrameWindow"
        {
            ctx.found_max = true;
        }
        1
    }

    let mut ctx = TopoCtx {
        check_max: check_maximized,
        found_max: false,
        xor_hash: 0,
        sum_hash: 0,
        visible_count: 0,
    };
    unsafe {
        EnumWindows(Some(enum_cb), &mut ctx as *mut TopoCtx as LPARAM);
    }
    let topo = ctx.xor_hash ^ ctx.sum_hash.wrapping_mul(31) ^ (ctx.visible_count << 48);
    (topo, ctx.found_max)
}

pub fn get_system_taskbar_auto_hide() -> bool {
    let mut abd: APPBARDATA = unsafe { core::mem::zeroed() };
    abd.cbSize = core::mem::size_of::<APPBARDATA>() as u32;
    let state = unsafe { SHAppBarMessage(ABM_GETSTATE, &mut abd) };
    (state & (ABS_AUTOHIDE as usize)) != 0
}

fn set_system_taskbar_auto_hide(enable: bool) {
    let tray = unsafe { FindWindowW(to_wide_z("Shell_TrayWnd").as_ptr(), null()) };
    let mut abd: APPBARDATA = unsafe { core::mem::zeroed() };
    abd.cbSize = core::mem::size_of::<APPBARDATA>() as u32;
    abd.hWnd = tray;
    abd.lParam = if enable { ABS_AUTOHIDE as isize } else { 0 };
    unsafe {
        SHAppBarMessage(ABM_SETSTATE, &mut abd);
    }
}

fn read_hkcu_dword(subkey: &str, name: &str, default_val: i32) -> i32 {
    let sk_w = to_wide_z(subkey);
    let mut hkey = null_mut();
    let rc = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            sk_w.as_ptr(),
            0,
            null(),
            REG_OPTION_NON_VOLATILE,
            KEY_READ,
            null(),
            &mut hkey,
            null_mut(),
        )
    };
    if rc != 0 || hkey.is_null() {
        return default_val;
    }
    let val_w = to_wide_z(name);
    let mut val: u32 = 0;
    let mut sz: u32 = 4;
    let mut ty: u32 = 0;
    let ok = unsafe {
        RegQueryValueExW(
            hkey,
            val_w.as_ptr(),
            null(),
            &mut ty,
            &mut val as *mut u32 as *mut u8,
            &mut sz,
        )
    };
    unsafe { RegCloseKey(hkey) };
    if ok == 0 { val as i32 } else { default_val }
}

fn write_hkcu_dword_if_changed(subkey: &str, name: &str, new_val: i32) -> bool {
    let sk_w = to_wide_z(subkey);
    let mut hkey = null_mut();
    let rc = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            sk_w.as_ptr(),
            0,
            null(),
            REG_OPTION_NON_VOLATILE,
            KEY_READ | KEY_WRITE,
            null(),
            &mut hkey,
            null_mut(),
        )
    };
    if rc != 0 || hkey.is_null() {
        return false;
    }
    let val_w = to_wide_z(name);
    let mut cur: u32 = 0;
    let mut sz: u32 = 4;
    let mut ty: u32 = 0;
    let exists = unsafe {
        RegQueryValueExW(
            hkey,
            val_w.as_ptr(),
            null(),
            &mut ty,
            &mut cur as *mut u32 as *mut u8,
            &mut sz,
        ) == 0
    };
    let mut changed = false;
    if !exists || cur as i32 != new_val {
        let v = new_val as u32;
        unsafe {
            if RegSetValueExW(
                hkey,
                val_w.as_ptr(),
                0,
                REG_DWORD,
                &v as *const u32 as *const u8,
                4,
            ) == 0
            {
                changed = true;
            }
        }
    }
    unsafe { RegCloseKey(hkey) };
    changed
}

fn broadcast_setting_change(section: &str) {
    let w = to_wide_z(section);
    unsafe {
        let mut res = 0usize;
        let _ = SendMessageTimeoutW(
            HWND_BROADCAST_VAL as HWND,
            WM_SETTINGCHANGE,
            0,
            w.as_ptr() as LPARAM,
            SMTO_ABORTIFHUNG,
            180,
            &mut res,
        );
    }
}

fn publish_backups_to_shm(b: &TaskbarOsBackups) {
    publish_global_taskbar_restore_info(
        b.any_modified,
        b.auto_hide,
        b.search_mode.map(|v| (true, v)),
        b.taskview_state.map(|v| (true, v)),
        b.light_theme.map(|v| (true, v)),
    );
}

fn sync_reversible_os_tweaks(cfg: &TaskbarBeautyConfig) {
    let Ok(mut b) = OS_BACKUPS.lock() else {
        return;
    };
    if cfg.enabled {
        b.any_modified = true;
    }

    // 1. AutoHideTaskbar
    if cfg.enabled && cfg.auto_hide_taskbar {
        let cur = get_system_taskbar_auto_hide();
        if b.auto_hide.is_none() {
            let orig = if cfg.original_auto_hide_state >= 0 {
                cfg.original_auto_hide_state == 1
            } else {
                cur
            };
            b.auto_hide = Some(orig);
            save_taskbar_original_i32(None, "OriginalAutoHideState", if orig { 1 } else { 0 });
        }
        if !cur {
            set_system_taskbar_auto_hide(true);
        }
    } else if let Some(orig) = b.auto_hide.take() {
        if get_system_taskbar_auto_hide() != orig {
            set_system_taskbar_auto_hide(orig);
        }
        save_taskbar_original_i32(None, "OriginalAutoHideState", -1);
    }

    let mut shell_changed = false;
    let mut theme_changed = false;

    // 2. HideTaskbarSearch
    if cfg.enabled && cfg.hide_taskbar_search {
        if b.search_mode.is_none() {
            let orig = if cfg.original_search_mode >= 0 {
                cfg.original_search_mode
            } else {
                read_hkcu_dword(SUBKEY_SEARCH, "SearchboxTaskbarMode", 1)
            };
            b.search_mode = Some(orig);
            save_taskbar_original_i32(None, "OriginalSearchMode", orig);
        }
        if write_hkcu_dword_if_changed(SUBKEY_SEARCH, "SearchboxTaskbarMode", 0) {
            shell_changed = true;
        }
    } else if let Some(orig) = b.search_mode.take() {
        if write_hkcu_dword_if_changed(SUBKEY_SEARCH, "SearchboxTaskbarMode", orig) {
            shell_changed = true;
        }
        save_taskbar_original_i32(None, "OriginalSearchMode", -1);
    }

    // 3. HideTaskbarTaskView
    if cfg.enabled && cfg.hide_taskbar_task_view {
        if b.taskview_state.is_none() {
            let orig = if cfg.original_task_view_state >= 0 {
                cfg.original_task_view_state
            } else {
                read_hkcu_dword(SUBKEY_ADV, "ShowTaskViewButton", 1)
            };
            b.taskview_state = Some(orig);
            save_taskbar_original_i32(None, "OriginalTaskViewState", orig);
        }
        if write_hkcu_dword_if_changed(SUBKEY_ADV, "ShowTaskViewButton", 0) {
            shell_changed = true;
        }
    } else if let Some(orig) = b.taskview_state.take() {
        if write_hkcu_dword_if_changed(SUBKEY_ADV, "ShowTaskViewButton", orig) {
            shell_changed = true;
        }
        save_taskbar_original_i32(None, "OriginalTaskViewState", -1);
    }

    // 4. TaskbarContrastMode == "white" (force dark taskbar theme -> crisp white icons)
    if cfg.enabled && cfg.taskbar_contrast_mode.eq_ignore_ascii_case("white") {
        if b.light_theme.is_none() {
            let orig = if cfg.original_system_uses_light_theme >= 0 {
                cfg.original_system_uses_light_theme
            } else {
                read_hkcu_dword(SUBKEY_PERSONALIZE, "SystemUsesLightTheme", 1)
            };
            b.light_theme = Some(orig);
            save_taskbar_original_i32(None, "OriginalSystemUsesLightTheme", orig);
        }
        if write_hkcu_dword_if_changed(SUBKEY_PERSONALIZE, "SystemUsesLightTheme", 0) {
            theme_changed = true;
        }
    } else if let Some(orig) = b.light_theme.take() {
        if write_hkcu_dword_if_changed(SUBKEY_PERSONALIZE, "SystemUsesLightTheme", orig) {
            theme_changed = true;
        }
        save_taskbar_original_i32(None, "OriginalSystemUsesLightTheme", -1);
    }

    // 5. HideDesktopIcons
    if cfg.enabled && cfg.hide_desktop_icons {
        if b.desktop_icons_visible.is_none() {
            let orig = if cfg.original_desktop_icons_visible >= 0 {
                cfg.original_desktop_icons_visible == 1
            } else {
                is_desktop_icons_visible()
            };
            b.desktop_icons_visible = Some(orig);
            save_taskbar_original_i32(None, "OriginalDesktopIconsVisible", if orig { 1 } else { 0 });
        }
        let _ = set_desktop_icons_visible(false);
    } else if let Some(orig) = b.desktop_icons_visible.take() {
        if orig {
            let _ = set_desktop_icons_visible(true);
        }
        save_taskbar_original_i32(None, "OriginalDesktopIconsVisible", -1);
    }

    publish_backups_to_shm(&b);
    drop(b);

    if shell_changed {
        broadcast_setting_change("TraySettings");
    }
    if theme_changed {
        broadcast_setting_change("ImmersiveColorSet");
    }
}

fn restore_all_reversible_os_tweaks() {
    let Ok(mut b) = OS_BACKUPS.lock() else {
        return;
    };
    if let Some(orig) = b.auto_hide.take() {
        if get_system_taskbar_auto_hide() != orig {
            set_system_taskbar_auto_hide(orig);
        }
        save_taskbar_original_i32(None, "OriginalAutoHideState", -1);
    }
    let mut shell_changed = false;
    let mut theme_changed = false;
    if let Some(orig) = b.search_mode.take() {
        if write_hkcu_dword_if_changed(SUBKEY_SEARCH, "SearchboxTaskbarMode", orig) {
            shell_changed = true;
        }
        save_taskbar_original_i32(None, "OriginalSearchMode", -1);
    }
    if let Some(orig) = b.taskview_state.take() {
        if write_hkcu_dword_if_changed(SUBKEY_ADV, "ShowTaskViewButton", orig) {
            shell_changed = true;
        }
        save_taskbar_original_i32(None, "OriginalTaskViewState", -1);
    }
    if let Some(orig) = b.light_theme.take() {
        if write_hkcu_dword_if_changed(SUBKEY_PERSONALIZE, "SystemUsesLightTheme", orig) {
            theme_changed = true;
        }
        save_taskbar_original_i32(None, "OriginalSystemUsesLightTheme", -1);
    }
    if let Some(orig) = b.desktop_icons_visible.take() {
        if orig {
            let _ = set_desktop_icons_visible(true);
        }
        save_taskbar_original_i32(None, "OriginalDesktopIconsVisible", -1);
    }
    b.any_modified = false;
    publish_backups_to_shm(&b);
    drop(b);

    if shell_changed {
        broadcast_setting_change("TraySettings");
    }
    if theme_changed {
        broadcast_setting_change("ImmersiveColorSet");
    }
}

fn monitor_bounds_for_rect(rc: RECT) -> RECT {
    unsafe {
        let hmon = MonitorFromRect(&rc, MONITOR_DEFAULTTOPRIMARY);
        let mut mi: MONITORINFO = core::mem::zeroed();
        mi.cbSize = core::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(hmon, &mut mi) != 0 {
            return mi.rcMonitor;
        }
    }
    RECT {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1080,
    }
}

fn is_taskbar_fully_visible(tr: RECT, mon: RECT) -> bool {
    let w = tr.right - tr.left;
    let h = tr.bottom - tr.top;
    if w <= 0 || h <= 0 {
        return false;
    }
    if w > h {
        // Horizontal bottom or top taskbar
        if tr.top >= mon.bottom - 10 || tr.bottom <= mon.top + 10 {
            return false;
        }
        tr.bottom <= mon.bottom + 2 && tr.top >= mon.top - 2
    } else {
        // Vertical left or right taskbar
        if tr.left >= mon.right - 10 || tr.right <= mon.left + 10 {
            return false;
        }
        true
    }
}

fn is_taskbar_hidden(tr: RECT, mon: RECT) -> bool {
    tr.top >= mon.bottom - 6
        || tr.bottom <= mon.top + 6
        || tr.left >= mon.right - 6
        || tr.right <= mon.left + 6
}

struct UiaMeasurer {
    uia: Option<IUIAutomation>,
    cache_req: Option<IUIAutomationCacheRequest>,
    true_cond: Option<IUIAutomationCondition>,
    roots: HashMap<usize, IUIAutomationElement>,
}

impl UiaMeasurer {
    fn new() -> Self {
        Self {
            uia: None,
            cache_req: None,
            true_cond: None,
            roots: HashMap::new(),
        }
    }

    fn clear(&mut self) {
        self.roots.clear();
    }

    fn prune_dead(&mut self) {
        self.roots
            .retain(|&hwnd_raw, _| hwnd_raw != 0 && unsafe { IsWindow(hwnd_raw as HWND) } != 0);
    }

    fn ensure_init(&mut self) -> bool {
        if self.uia.is_some() && self.cache_req.is_some() && self.true_cond.is_some() {
            return true;
        }
        unsafe {
            let Ok(uia): Result<IUIAutomation, _> =
                CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)
            else {
                return false;
            };
            let Ok(req) = uia.CreateCacheRequest() else {
                return false;
            };
            let _ = req.SetTreeScope(TreeScope_Children);
            let _ = req.AddProperty(UIA_BoundingRectanglePropertyId);
            let _ = req.AddProperty(UIA_ControlTypePropertyId);
            let _ = req.AddProperty(UIA_NamePropertyId);
            let Ok(cond) = uia.CreateTrueCondition() else {
                return false;
            };
            self.uia = Some(uia);
            self.cache_req = Some(req);
            self.true_cond = Some(cond);
            true
        }
    }

    fn measure(&mut self, task_list_hwnd: HWND, list_rect: RECT) -> (i32, bool) {
        if task_list_hwnd.is_null() || unsafe { IsHungAppWindow(task_list_hwnd) } != 0 {
            return (0, true);
        }
        if !self.ensure_init() {
            return (0, true);
        }
        let t0 = Instant::now();
        let (Some(uia), Some(req), Some(cond)) = (
            self.uia.as_ref(),
            self.cache_req.as_ref(),
            self.true_cond.as_ref(),
        ) else {
            return (0, true);
        };
        let key = task_list_hwnd as usize;

        unsafe {
            let root = if let Some(cached) = self.roots.get(&key) {
                cached.clone()
            } else {
                let Ok(el) = uia.ElementFromHandle(WinHWND(task_list_hwnd as *mut c_void)) else {
                    return (0, true);
                };
                self.roots.insert(key, el.clone());
                el
            };

            let Ok(children) = root.FindAllBuildCache(TreeScope_Children, cond, req) else {
                self.roots.remove(&key);
                return (0, true);
            };
            let sluggish = t0.elapsed() > Duration::from_millis(400);
            let count = children.Length().unwrap_or(0).min(80);
            if count <= 0 {
                return (0, sluggish);
            }

            let mut min_left = f64::MAX;
            let mut max_right = f64::MIN;
            let mut fb_min_left = f64::MAX;
            let mut fb_max_right = f64::MIN;

            for i in 0..count {
                let Ok(child) = children.GetElement(i) else {
                    continue;
                };
                let Ok(r) = child.CachedBoundingRectangle() else {
                    continue;
                };
                let rw = r.right - r.left;
                let rh = r.bottom - r.top;
                if rw >= 8
                    && rw <= 420
                    && rh >= 16
                    && r.left >= list_rect.left - 8
                    && r.right <= list_rect.right + 8
                    && r.top >= list_rect.top - 8
                    && r.bottom <= list_rect.bottom + 8
                {
                    let fl = r.left as f64;
                    let fr = r.right as f64;
                    if fl < fb_min_left {
                        fb_min_left = fl;
                    }
                    if fr > fb_max_right {
                        fb_max_right = fr;
                    }

                    // Exclude Win10 trailing empty ControlType.Custom placeholder so icons center accurately!
                    let ct = child.CachedControlType().unwrap_or_default();
                    let nm = child
                        .CachedName()
                        .map(|b| b.to_string())
                        .unwrap_or_default();
                    let is_real_btn = (ct == UIA_ButtonControlTypeId || ct == UIA_MenuItemControlTypeId)
                        && !nm.trim().is_empty();
                    if is_real_btn {
                        if fl < min_left {
                            min_left = fl;
                        }
                        if fr > max_right {
                            max_right = fr;
                        }
                    }
                }
            }

            if !(max_right > min_left && min_left < f64::MAX) {
                min_left = fb_min_left;
                max_right = fb_max_right;
            }
            if max_right > min_left && min_left < f64::MAX {
                let w = (max_right - min_left).round() as i32;
                let max_allowed = (list_rect.right - list_rect.left).max(48);
                return (w.min(max_allowed), sluggish);
            }
            (0, sluggish)
        }
    }
}

fn is_any_modifier_or_mouse_held() -> bool {
    unsafe {
        (GetAsyncKeyState(VK_LBUTTON as i32) as u16 & 0x8000) != 0
            || (GetAsyncKeyState(VK_RBUTTON as i32) as u16 & 0x8000) != 0
            || (GetAsyncKeyState(VK_SHIFT as i32) as u16 & 0x8000) != 0
            || (GetAsyncKeyState(VK_CONTROL as i32) as u16 & 0x8000) != 0
            || (GetAsyncKeyState(VK_MENU as i32) as u16 & 0x8000) != 0
            || (GetAsyncKeyState(VK_LWIN as i32) as u16 & 0x8000) != 0
            || (GetAsyncKeyState(VK_RWIN as i32) as u16 & 0x8000) != 0
    }
}

fn is_desktop_host_class(hwnd: HWND) -> bool {
    if hwnd.is_null() {
        return false;
    }
    let mut buf = [0u16; 48];
    let n = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) } as usize;
    let cls = String::from_utf16_lossy(&buf[..n]);
    matches!(cls.as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd")
}

fn is_foreground_covering_screen_edge(tray_hwnd: HWND, mon: RECT) -> bool {
    let fg = unsafe { GetForegroundWindow() };
    if fg.is_null() || fg == tray_hwnd || is_desktop_host_class(fg) {
        return false;
    }
    let mut r: RECT = unsafe { core::mem::zeroed() };
    if unsafe { GetWindowRect(fg, &mut r) } == 0 {
        return false;
    }
    r.left <= mon.left + 2
        && r.top <= mon.top + 2
        && r.right >= mon.right - 2
        && r.bottom >= mon.bottom - 2
}

fn is_game_fullscreen_suppressing(mon: RECT) -> bool {
    unsafe {
        let mut quns: i32 = 0;
        if SHQueryUserNotificationState(&mut quns) == 0 && quns == QUNS_RUNNING_D3D_FULL_SCREEN {
            return true;
        }
        let fg = GetForegroundWindow();
        if fg.is_null() || is_desktop_host_class(fg) {
            return false;
        }
        let mut r: RECT = core::mem::zeroed();
        if GetWindowRect(fg, &mut r) == 0 {
            return false;
        }
        let covers = r.left <= mon.left + 2
            && r.top <= mon.top + 2
            && r.right >= mon.right - 2
            && r.bottom >= mon.bottom - 2;
        if !covers {
            return false;
        }
        let mut ci: CURSORINFO = core::mem::zeroed();
        ci.cbSize = core::mem::size_of::<CURSORINFO>() as u32;
        if GetCursorInfo(&mut ci) != 0 && (ci.flags & CURSOR_SHOWING) == 0 {
            return true;
        }
        let mut cls_buf = [0u16; 96];
        let n = GetClassNameW(fg, cls_buf.as_mut_ptr(), cls_buf.len() as i32) as usize;
        let cls = String::from_utf16_lossy(&cls_buf[..n]);
        if matches!(
            cls.as_str(),
            "UnrealWindow" | "UnityWndClass" | "SDL_app" | "CryENGINE" | "RiotWindowClass"
        ) {
            return true;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(fg, &mut pid);
        if pid != 0 {
            let hproc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if !hproc.is_null() {
                let mut pbuf = [0u16; 512];
                let mut len = pbuf.len() as u32;
                let ok = QueryFullProcessImageNameW(hproc, 0, pbuf.as_mut_ptr(), &mut len) != 0;
                CloseHandle(hproc);
                if ok && len > 0 {
                    let path_str = String::from_utf16_lossy(&pbuf[..len as usize]).to_ascii_lowercase();
                    if ["\\steamapps\\", "\\wegame\\", "\\epic games\\", "\\riot games\\"]
                        .iter()
                        .any(|m| path_str.contains(m))
                    {
                        return true;
                    }
                    if let Some(stem) = Path::new(&path_str).file_stem().and_then(|s| s.to_str()) {
                        if matches!(
                            stem,
                            "valorant-win64-shipping"
                                | "cs2"
                                | "dota2"
                                | "genshinimpact"
                                | "yuanshen"
                                | "league of legends"
                                | "overwatch"
                                | "apex_legends"
                        ) {
                            return true;
                        }
                    }
                }
            }
        }
    }
    false
}

fn is_point_in_popup(cls_name: &str, pt: POINT, margin: i32) -> bool {
    let w = unsafe { FindWindowW(to_wide_z(cls_name).as_ptr(), null()) };
    if w.is_null() || unsafe { IsWindowVisible(w) } == 0 {
        return false;
    }
    let mut rc: RECT = unsafe { core::mem::zeroed() };
    if unsafe { GetWindowRect(w, &mut rc) } == 0 {
        return false;
    }
    pt.x >= rc.left - margin
        && pt.x <= rc.right + margin
        && pt.y >= rc.top - margin
        && pt.y <= rc.bottom + margin
}

struct EdgeRevealState {
    edge_hover_start: Option<Instant>,
    edge_reveal_triggered: bool,
    revealed_by_us: bool,
    revealed_at: Option<Instant>,
    outside_since: Option<Instant>,
    revealed_prev_fg: HWND,
    last_game_check: Option<Instant>,
    game_suppressing: bool,
    cursor_near_edge: bool,
}

impl EdgeRevealState {
    fn new() -> Self {
        Self {
            edge_hover_start: None,
            edge_reveal_triggered: false,
            revealed_by_us: false,
            revealed_at: None,
            outside_since: None,
            revealed_prev_fg: null_mut(),
            last_game_check: None,
            game_suppressing: false,
            cursor_near_edge: false,
        }
    }

    fn reset(&mut self) {
        self.edge_hover_start = None;
        self.edge_reveal_triggered = false;
        self.revealed_by_us = false;
        self.outside_since = None;
        self.game_suppressing = false;
        self.cursor_near_edge = false;
    }

    fn tick(&mut self, tray_hwnd: HWND, cfg: &TaskbarBeautyConfig, now: Instant) {
        if tray_hwnd.is_null() || !cfg.reveal_on_fullscreen_edge {
            self.reset();
            return;
        }
        let auto_hide = cfg.auto_hide_taskbar || get_system_taskbar_auto_hide();
        if !auto_hide {
            self.reset();
            return;
        }
        let mut tr: RECT = unsafe { core::mem::zeroed() };
        if unsafe { GetWindowRect(tray_hwnd, &mut tr) } == 0 {
            return;
        }
        let mon = monitor_bounds_for_rect(tr);
        let mut pt = POINT { x: 0, y: 0 };
        if unsafe { GetCursorPos(&mut pt) } == 0 {
            return;
        }

        let is_hidden = is_taskbar_hidden(tr, mon);
        let inside_x = pt.x >= mon.left && pt.x <= mon.right;
        let inside_y = pt.y >= mon.top && pt.y <= mon.bottom;
        let (at_edge, near_edge, far_from_edge) =
            if tr.bottom >= mon.bottom - 2 && tr.top > mon.top + (mon.bottom - mon.top) / 2 {
                (
                    inside_x && pt.y >= mon.bottom - 2 && pt.y <= mon.bottom + 1,
                    inside_x && pt.y >= mon.bottom - 72,
                    pt.y < mon.bottom - 76,
                )
            } else if tr.top <= mon.top + 2 && tr.bottom < mon.top + (mon.bottom - mon.top) / 2 {
                (
                    inside_x && pt.y <= mon.top + 2 && pt.y >= mon.top - 1,
                    inside_x && pt.y <= mon.top + 72,
                    pt.y > mon.top + 76,
                )
            } else if tr.left <= mon.left + 2 && tr.right < mon.left + (mon.right - mon.left) / 2 {
                (
                    inside_y && pt.x <= mon.left + 2 && pt.x >= mon.left - 1,
                    inside_y && pt.x <= mon.left + 72,
                    pt.x > mon.left + 76,
                )
            } else {
                (
                    inside_y && pt.x >= mon.right - 2 && pt.x <= mon.right + 1,
                    inside_y && pt.x >= mon.right - 72,
                    pt.x < mon.right - 76,
                )
            };

        self.cursor_near_edge = is_hidden && near_edge;
        if !cfg.skip_edge_reveal_in_games {
            self.game_suppressing = false;
        } else if self
            .last_game_check
            .is_none_or(|t| now.duration_since(t) >= Duration::from_millis(600))
        {
            self.last_game_check = Some(now);
            self.game_suppressing = is_game_fullscreen_suppressing(mon);
        }

        if self.revealed_by_us {
            if is_hidden {
                self.revealed_by_us = false;
                self.outside_since = None;
            } else if self
                .revealed_at
                .is_some_and(|t| now.duration_since(t) >= Duration::from_millis(350))
            {
                let cur_fg = unsafe { GetForegroundWindow() };
                if cur_fg != tray_hwnd {
                    self.revealed_by_us = false;
                    self.outside_since = None;
                } else {
                    let on_bar = pt.x >= tr.left - 12
                        && pt.x <= tr.right + 12
                        && pt.y >= tr.top - 14
                        && pt.y <= tr.bottom + 14;
                    let on_popup = is_point_in_popup("TaskListThumbnailWnd", pt, 16)
                        || is_point_in_popup("NotifyIconOverflowWindow", pt, 16)
                        || is_point_in_popup("#32768", pt, 16);
                    if on_bar || on_popup || is_any_modifier_or_mouse_held() {
                        self.outside_since = None;
                    } else {
                        match self.outside_since {
                            None => self.outside_since = Some(now),
                            Some(t) if now.duration_since(t) >= Duration::from_millis(160) => {
                                if !self.revealed_prev_fg.is_null()
                                    && unsafe { IsWindow(self.revealed_prev_fg) } != 0
                                {
                                    unsafe { SetForegroundWindow(self.revealed_prev_fg) };
                                }
                                self.revealed_by_us = false;
                                self.outside_since = None;
                            }
                            _ => {}
                        }
                    }
                }
            }
        }

        if far_from_edge {
            self.edge_reveal_triggered = false;
        }
        if !is_hidden || !at_edge || self.edge_reveal_triggered || is_any_modifier_or_mouse_held() {
            self.edge_hover_start = None;
            return;
        }
        let hover_start = *self.edge_hover_start.get_or_insert(now);
        let delay = Duration::from_millis(cfg.edge_reveal_delay_ms.clamp(0, 500) as u64);
        if now.duration_since(hover_start) < delay {
            return;
        }
        if cfg.skip_edge_reveal_in_games && is_game_fullscreen_suppressing(mon) {
            self.game_suppressing = true;
            self.last_game_check = Some(now);
            self.edge_hover_start = None;
            return;
        }
        self.game_suppressing = false;

        if !is_foreground_covering_screen_edge(tray_hwnd, mon) {
            self.edge_reveal_triggered = true;
            self.edge_hover_start = None;
            return;
        }

        // Lift Shell_TrayWnd cleanly above fullscreen app WITHOUT Win+B focus hijack!
        let prev_fg = unsafe { GetForegroundWindow() };
        self.revealed_prev_fg = if prev_fg != tray_hwnd { prev_fg } else { null_mut() };
        self.revealed_by_us = true;
        self.revealed_at = Some(now);
        self.outside_since = None;
        self.edge_reveal_triggered = true;
        self.edge_hover_start = None;
        unsafe {
            SetWindowPos(
                tray_hwnd,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
            );
            let rel_x = (pt.x - tr.left).max(1);
            let rel_y = (pt.y - tr.top).max(1);
            let lp = ((rel_y as isize) << 16) | ((rel_x as isize) & 0xFFFF);
            PostMessageW(tray_hwnd, WM_MOUSEMOVE, 0, lp);
        }
    }
}

/// Samples a single 1px horizontal scanline right above the taskbar to estimate backdrop luminance (0..255).
fn sample_taskbar_edge_luminance(tray_hwnd: HWND) -> Option<f64> {
    let mut rc: RECT = unsafe { core::mem::zeroed() };
    unsafe {
        if GetWindowRect(tray_hwnd, &mut rc) == 0 {
            return None;
        }
        let w = (rc.right - rc.left).clamp(16, 4096);
        let sample_y = (rc.top - 2).max(0);
        let screen_dc = GetDC(null_mut());
        if screen_dc.is_null() {
            return None;
        }
        let mem_dc = CreateCompatibleDC(screen_dc);
        if mem_dc.is_null() {
            ReleaseDC(null_mut(), screen_dc);
            return None;
        }
        let mut bmi: BITMAPINFO = core::mem::zeroed();
        bmi.bmiHeader.biSize = core::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = w;
        bmi.bmiHeader.biHeight = -1;
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB;

        let mut bits: *mut c_void = null_mut();
        let hbmp = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        let mut avg_lum = None;
        if !hbmp.is_null() {
            if !bits.is_null() {
                let old = SelectObject(mem_dc, hbmp as _);
                if BitBlt(mem_dc, 0, 0, w, 1, screen_dc, rc.left, sample_y, SRCCOPY) != 0 {
                    let slice = core::slice::from_raw_parts(bits as *const u8, (w as usize) * 4);
                    let step = ((w as usize) / 32).max(1);
                    let mut sum = 0.0f64;
                    let mut cnt = 0usize;
                    let mut x = 0usize;
                    while x < w as usize {
                        let o = x * 4;
                        let b = slice[o] as f64;
                        let g = slice[o + 1] as f64;
                        let r = slice[o + 2] as f64;
                        sum += 0.2126 * r + 0.7152 * g + 0.0722 * b;
                        cnt += 1;
                        x += step;
                    }
                    if cnt > 0 {
                        avg_lum = Some(sum / cnt as f64);
                    }
                }
                SelectObject(mem_dc, old);
            }
            DeleteObject(hbmp as _);
        }
        DeleteDC(mem_dc);
        ReleaseDC(null_mut(), screen_dc);
        avg_lum
    }
}

/// Restores all Windows taskbars (accent, X=0 centering, original AutoHide/Search/TaskView/Theme/DesktopIcons) without blocking `explorer.exe`.
pub fn restore_native_taskbars() {
    restore_all_reversible_os_tweaks();
    for bar in find_all_taskbar_handles() {
        if !bar.task_list_hwnd.is_null() && unsafe { IsWindow(bar.task_list_hwnd) } != 0 {
            unsafe {
                SetWindowPos(
                    bar.task_list_hwnd,
                    null_mut(),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
                );
            }
        }
        apply_accent_to_hwnd(bar.tray_hwnd, "default", 0);
        unsafe {
            PostMessageW(bar.tray_hwnd, WM_THEMECHANGED, 0, 0);
        }
    }
}

struct SharedTaskbarCfg {
    cfg: TaskbarBeautyConfig,
    dirty: bool,
}

pub struct TaskbarBeautifierHandle {
    stop: Arc<AtomicBool>,
    shared: Arc<(Mutex<SharedTaskbarCfg>, Condvar)>,
    thread: Option<JoinHandle<()>>,
}

impl TaskbarBeautifierHandle {
    pub fn start(initial_cfg: TaskbarBeautyConfig) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let shared = Arc::new((
            Mutex::new(SharedTaskbarCfg {
                cfg: initial_cfg,
                dirty: true,
            }),
            Condvar::new(),
        ));
        let stop_bg = Arc::clone(&stop);
        let shared_bg = Arc::clone(&shared);

        let thread = thread::Builder::new()
            .name("dp-host-taskbar".into())
            .spawn(move || {
                // CRITICAL: MTA COM initialization required by Windows UIAutomation to avoid STA proxy leaks!
                unsafe {
                    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                }

                let mut last_apply = Instant::now() - Duration::from_secs(10);
                let mut last_discover = Instant::now() - Duration::from_secs(10);
                let mut cached_bars: Vec<TaskbarHandles> = Vec::new();
                let mut last_key = String::new();
                let mut bright_active = false;
                let mut bright_inited = false;
                let mut applied_once = false;
                let mut prev_center_enabled = false;
                let mut last_topo: i64 = 0;
                let mut uia = UiaMeasurer::new();
                let mut cached_widths: HashMap<usize, i32> = HashMap::new();
                let mut last_uia_measure: HashMap<usize, Instant> = HashMap::new();
                let mut current_x_map: HashMap<usize, f64> = HashMap::new();
                let mut was_fully_vis: HashMap<usize, bool> = HashMap::new();
                let mut circuit_open_until: Option<Instant> = None;
                let mut edge_reveal = EdgeRevealState::new();
                let mut next_wait_ms = 2400u64;

                while !stop_bg.load(Ordering::Acquire) {
                    let (cfg, dirty) = {
                        let (lock, cv) = &*shared_bg;
                        let mut g = lock.lock().unwrap_or_else(|e| e.into_inner());
                        if !g.dirty {
                            let (guard, _) = cv
                                .wait_timeout(g, Duration::from_millis(next_wait_ms))
                                .unwrap_or_else(|e| e.into_inner());
                            g = guard;
                        }
                        let d = g.dirty;
                        g.dirty = false;
                        (g.cfg.clone(), d)
                    };

                    if stop_bg.load(Ordering::Acquire) {
                        break;
                    }

                    if !cfg.enabled || is_winrust_topbar_active() {
                        if applied_once {
                            if is_winrust_topbar_active() {
                                // Yield visual accent to WinRust without clearing WinRust's own bar,
                                // while still restoring any DeskPilot-exclusive OS registry/auto-hide tweaks.
                                restore_all_reversible_os_tweaks();
                            } else {
                                restore_native_taskbars();
                            }
                            applied_once = false;
                            prev_center_enabled = false;
                            last_key.clear();
                            cached_widths.clear();
                            last_uia_measure.clear();
                            current_x_map.clear();
                            was_fully_vis.clear();
                            uia.clear();
                            edge_reveal.reset();
                        }
                        next_wait_ms = 2400;
                        continue;
                    }

                    let now = Instant::now();
                    sync_reversible_os_tweaks(&cfg);

                    let stale = cached_bars.is_empty()
                        || last_discover.elapsed() >= Duration::from_secs(4)
                        || cached_bars.iter().any(|b| unsafe { IsWindow(b.tray_hwnd) == 0 });
                    if stale {
                        cached_bars = find_all_taskbar_handles();
                        last_discover = now;
                        uia.prune_dead();
                        cached_widths.retain(|&h, _| h != 0 && unsafe { IsWindow(h as HWND) } != 0);
                        last_uia_measure.retain(|&h, _| h != 0 && unsafe { IsWindow(h as HWND) } != 0);
                        current_x_map.retain(|&h, _| h != 0 && unsafe { IsWindow(h as HWND) } != 0);
                        was_fully_vis.retain(|&h, _| h != 0 && unsafe { IsWindow(h as HWND) } != 0);
                    }
                    if cached_bars.is_empty() {
                        next_wait_ms = 2000;
                        continue;
                    }

                    let (topo, has_max) = compute_window_topology(cfg.opaque_on_maximize);
                    let topo_changed = topo != last_topo;
                    if topo_changed {
                        last_topo = topo;
                    }

                    let base_style = if cfg.opaque_on_maximize && has_max {
                        "blur"
                    } else {
                        cfg.style.as_str()
                    };

                    let use_auto_contrast = cfg.taskbar_contrast_mode.eq_ignore_ascii_case("auto")
                        || (cfg.taskbar_contrast_mode.is_empty() && cfg.highlight_taskbar_icons);
                    let scrim_alpha =
                        if use_auto_contrast && !base_style.eq_ignore_ascii_case("default") {
                            if let Some(lum) = sample_taskbar_edge_luminance(cached_bars[0].tray_hwnd) {
                                bright_active =
                                    resolve_adaptive_bright(lum, bright_active, bright_inited);
                                bright_inited = true;
                            }
                            if bright_active {
                                ADAPTIVE_SCRIM_ALPHA
                            } else {
                                0.0
                            }
                        } else {
                            0.0
                        };

                    let (eff_style, eff_alpha) = resolve_effective_style_and_alpha(
                        base_style,
                        cfg.background_alpha,
                        scrim_alpha,
                    );
                    let key = format!("{}|{}", eff_style, eff_alpha);

                    if dirty || key != last_key || last_apply.elapsed() >= Duration::from_millis(2400) {
                        for b in &cached_bars {
                            if unsafe { IsWindow(b.tray_hwnd) } != 0 {
                                apply_accent_to_hwnd(b.tray_hwnd, eff_style, eff_alpha);
                            }
                        }
                        last_key = key;
                        last_apply = now;
                        applied_once = true;
                    }

                    // Taskbar icon centering via MTA UIAutomation (400ms circuit breaker)
                    let mut centering_animating = false;
                    if cfg.center_icons {
                        let uia_allowed = circuit_open_until.is_none_or(|until| now >= until);
                        for b in &cached_bars {
                            if b.task_list_hwnd.is_null() || b.parent_hwnd.is_null() {
                                continue;
                            }
                            let mut tray_rc: RECT = unsafe { core::mem::zeroed() };
                            let mut parent_rc: RECT = unsafe { core::mem::zeroed() };
                            let mut list_rc: RECT = unsafe { core::mem::zeroed() };
                            if unsafe {
                                GetWindowRect(b.tray_hwnd, &mut tray_rc) == 0
                                    || GetWindowRect(b.parent_hwnd, &mut parent_rc) == 0
                                    || GetWindowRect(b.task_list_hwnd, &mut list_rc) == 0
                            } {
                                continue;
                            }
                            let mon = monitor_bounds_for_rect(tray_rc);
                            let fully_vis = is_taskbar_fully_visible(tray_rc, mon);
                            let tkey = b.tray_hwnd as usize;
                            let prev_vis = was_fully_vis.insert(tkey, fully_vis);
                            if !fully_vis {
                                continue;
                            }
                            let just_emerged = prev_vis == Some(false);
                            let tray_w = tray_rc.right - tray_rc.left;
                            let tray_h = tray_rc.bottom - tray_rc.top;
                            if tray_w <= tray_h || tray_w < 300 {
                                continue;
                            }

                            let lkey = b.task_list_hwnd as usize;
                            let ms_since = last_uia_measure
                                .get(&lkey)
                                .map(|t| now.duration_since(*t).as_millis() as u64)
                                .unwrap_or(99_999);
                            let has_w = cached_widths.contains_key(&lkey);
                            let need_measure = uia_allowed
                                && (!has_w
                                    || (topo_changed && ms_since >= 350)
                                    || ms_since >= 8000);
                            if need_measure {
                                let (w, fault) = uia.measure(b.task_list_hwnd, list_rc);
                                if fault {
                                    circuit_open_until = Some(now + Duration::from_secs(5));
                                }
                                if w > 0 {
                                    cached_widths.insert(lkey, w);
                                }
                                last_uia_measure.insert(lkey, now);
                            }

                            let Some(&icons_w) = cached_widths.get(&lkey) else {
                                continue;
                            };
                            if icons_w <= 0 {
                                continue;
                            }
                            let tray_cx = tray_rc.left + tray_w / 2;
                            let desired_left = tray_cx - icons_w / 2 + cfg.horizontal_offset_px;
                            let min_l = parent_rc.left;
                            let max_l = (parent_rc.right - icons_w - 4).max(min_l);
                            let clamped_l = desired_left.clamp(min_l, max_l);
                            let target_rel_x = (clamped_l - parent_rc.left).max(0);
                            let actual_rel_x = list_rc.left - parent_rc.left;

                            let cur_x = *current_x_map.get(&lkey).unwrap_or(&(actual_rel_x as f64));
                            let (next_x, anim) = compute_next_centered_x(
                                cur_x,
                                target_rel_x,
                                cfg.smooth_animation,
                                cfg.animation_speed,
                                just_emerged,
                            );
                            if anim {
                                centering_animating = true;
                            }
                            current_x_map.insert(lkey, next_x);
                            let next_i = next_x.round() as i32;
                            if (actual_rel_x - next_i).abs() > 1 || anim {
                                unsafe {
                                    SetWindowPos(
                                        b.task_list_hwnd,
                                        null_mut(),
                                        next_i,
                                        0,
                                        0,
                                        0,
                                        SWP_NOSIZE
                                            | SWP_NOZORDER
                                            | SWP_NOACTIVATE
                                            | SWP_ASYNCWINDOWPOS,
                                    );
                                }
                            }
                        }
                        prev_center_enabled = true;
                    } else if prev_center_enabled {
                        prev_center_enabled = false;
                        current_x_map.clear();
                        for b in &cached_bars {
                            if !b.task_list_hwnd.is_null() && unsafe { IsWindow(b.task_list_hwnd) } != 0 {
                                unsafe {
                                    SetWindowPos(
                                        b.task_list_hwnd,
                                        null_mut(),
                                        0,
                                        0,
                                        0,
                                        0,
                                        SWP_NOSIZE
                                            | SWP_NOZORDER
                                            | SWP_NOACTIVATE
                                            | SWP_ASYNCWINDOWPOS,
                                    );
                                }
                            }
                        }
                    }

                    // Fullscreen edge reveal for primary taskbar
                    edge_reveal.tick(cached_bars[0].tray_hwnd, &cfg, now);

                    next_wait_ms = if centering_animating {
                        16
                    } else if edge_reveal.game_suppressing {
                        350
                    } else if edge_reveal.cursor_near_edge || edge_reveal.revealed_by_us {
                        32
                    } else if cfg.auto_hide_taskbar || get_system_taskbar_auto_hide() {
                        120
                    } else {
                        1500
                    };
                }

                if applied_once {
                    restore_native_taskbars();
                }
                unsafe {
                    CoUninitialize();
                }
            })
            .ok();

        Self {
            stop,
            shared,
            thread,
        }
    }

    pub fn update_config(&self, cfg: TaskbarBeautyConfig) {
        let (lock, cv) = &*self.shared;
        if let Ok(mut g) = lock.lock() {
            g.cfg = cfg;
            g.dirty = true;
            cv.notify_all();
        }
    }

    pub fn stop_and_restore(&mut self) {
        self.stop.store(true, Ordering::Release);
        let (_, cv) = &*self.shared;
        cv.notify_all();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        let had_mod = OS_BACKUPS.lock().map(|b| b.any_modified).unwrap_or(false);
        if had_mod {
            if is_winrust_topbar_active() {
                restore_all_reversible_os_tweaks();
            } else {
                restore_native_taskbars();
            }
        }
    }
}

impl Drop for TaskbarBeautifierHandle {
    fn drop(&mut self) {
        self.stop_and_restore();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accent_policy_maps_all_styles_accurately() {
        assert_eq!(compute_accent_policy("transparent", 0), (ACCENT_ENABLE_TRANSPARENTGRADIENT, 2, 0));
        let (st, fl, col) = compute_accent_policy("acrylic", 0);
        assert_eq!((st, fl), (ACCENT_ENABLE_ACRYLICBLURBEHIND, 2));
        assert_eq!(col >> 24, 16);
        assert_eq!(compute_accent_policy("default", 50), (ACCENT_DISABLED, 0, 0));
    }

    #[test]
    fn adaptive_contrast_hysteresis_avoids_oscillation() {
        assert!(resolve_adaptive_bright(190.0, false, true));
        assert!(!resolve_adaptive_bright(140.0, true, true));
        // Inside deadband 152..182 preserves prior state
        assert!(resolve_adaptive_bright(165.0, true, true));
        assert!(!resolve_adaptive_bright(165.0, false, true));
        assert_eq!(resolve_effective_style_and_alpha("transparent", 45, 34.0), ("blur", 34));
        assert_eq!(resolve_effective_style_and_alpha("transparent", 45, 0.0), ("transparent", 0));
    }

    #[test]
    fn taskbar_centering_interpolates_and_snaps_on_emerge() {
        let (nx1, anim1) = compute_next_centered_x(0.0, 400, true, 0.34, false);
        assert!(anim1);
        assert!((nx1 - 136.0).abs() < 0.1);

        let (nx2, anim2) = compute_next_centered_x(0.0, 400, true, 0.34, true);
        assert!(!anim2);
        assert_eq!(nx2, 400.0);

        let (nx3, anim3) = compute_next_centered_x(399.0, 400, true, 0.34, false);
        assert!(!anim3);
        assert_eq!(nx3, 400.0);
    }
}
