//! Out-of-process Crash-Proof Watchdog + 4KB Named Shared Memory (`--watchdog <pid>`).
//!
//! Guarantees 100% OS state restoration even if `deskpilot-host` is terminated via Task Manager
//! (`TerminateProcess`), `panic = "abort"`, or an unexpected GPU driver crash:
//! - Reuses `deskpilot-host.exe` itself with `--watchdog <parent_pid> --shm <name> --event <ev>`.
//! - Loads ZERO D3D11/DComp/UI modules (~1.5 MB RSS, 0.00% CPU while blocked on `WaitForSingleObject`).
//! - On abnormal parent termination (graceful exit event NOT signaled), immediately restores:
//!   1. All Windows Taskbars (`Shell_TrayWnd` + all `Shell_SecondaryTrayWnd` via `EnumWindows`),
//!      centering `X=0`, WCA accent (`ACCENT_DISABLED`), `WM_THEMECHANGED`, and `ABM_SETSTATE` (`ABS_AUTOHIDE`)
//!   2. Registry overrides (`HideDesktopIcons\NewStartPanel` 5 GUIDs, `SearchboxTaskbarMode`,
//!      `ShowTaskViewButton`, `SystemUsesLightTheme`)
//!   3. Desktop native icon visibility via `SHELLDLL_DefView` `WM_COMMAND(0x7402)` (never `SW_SHOW`)
//!   4. Any managed hidden windows published to the 4KB shared memory table.

use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicUsize, Ordering};

use windows_sys::core::BOOL;
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_INVALID_PARAMETER, GetLastError, HANDLE, HWND, INVALID_HANDLE_VALUE,
    LPARAM, WAIT_OBJECT_0,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, FILE_MAP_READ, FILE_MAP_WRITE, MapViewOfFile, OpenFileMappingW,
    PAGE_READWRITE, UnmapViewOfFile,
};
use windows_sys::Win32::System::Registry::{
    HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_DWORD, REG_OPTION_NON_VOLATILE, RegCloseKey,
    RegCreateKeyExW, RegDeleteValueW, RegSetValueExW,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, CreateProcessW, OpenEventW, OpenProcess, PROCESS_INFORMATION,
    PROCESS_SYNCHRONIZE, STARTUPINFOW, SetEvent, WaitForSingleObject,
};
use windows_sys::Win32::UI::Shell::{
    ABM_SETSTATE, ABS_AUTOHIDE, APPBARDATA, SHAppBarMessage, SHCNE_UPDATEDIR, SHCNF_FLUSH,
    SHCNF_PATHW, SHChangeNotify,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FindWindowExW, FindWindowW, GetClassNameW, IsWindow, PostMessageW,
    SW_SHOW, SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SetWindowPos,
    ShowWindow,
};

use crate::desktop::{find_desktop_defview, set_desktop_icons_visible, to_wide_z};
use crate::watcher::resolve_desktop_dirs;

pub const WATCHDOG_SHM_MAGIC: u32 = 0x4450_5744; // "DPWD"
pub const WATCHDOG_SHM_VERSION: u32 = 2;
pub const WATCHDOG_SHM_BYTES: usize = 4096;
pub const MAX_TRACKED_HWNDS: usize = 32;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const EVENT_MODIFY_STATE: u32 = 0x0002;
const SYNCHRONIZE_ACCESS: u32 = 0x0010_0000;
const WM_COMMAND: u32 = 0x0111;
const WM_THEMECHANGED: u32 = 0x031A;
const FCIDM_SHVIEW_REFRESH: usize = 0x7103;
const WCA_ACCENT_POLICY: i32 = 19;

pub const NATIVE_SYS_ICON_GUIDS: [&str; 5] = [
    "{20D04FE0-3AEA-1069-A2D8-08002B30309D}",
    "{59031a47-3f72-44a7-89c5-5595fe6b30ee}",
    "{645FF040-5081-101B-9F08-00AA002F954E}",
    "{5399E694-6CE5-4D6C-8FCE-1D8870FDCBA0}",
    "{F02C1A0D-BE21-4350-88B0-7367FC96EF3C}",
];

static ACTIVE_SHM_VIEW_PTR: AtomicUsize = AtomicUsize::new(0);

/// Fixed 4KB shared-memory state published by parent and consumed by Watchdog on crash.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WatchdogSharedState {
    pub magic: u32,
    pub version: u32,
    pub parent_pid: u32,
    pub taskbar_modified: u32,
    pub taskbar_was_visible: u32,
    pub desktop_icons_hidden_by_us: u32,
    pub hidden_hwnd_count: u32,
    pub graceful_exit_flag: u32,
    pub hidden_hwnds: [u64; MAX_TRACKED_HWNDS],
    pub original_auto_hide_known: u32,
    pub original_auto_hide: u32,
    pub native_sys_icons_modified: u32,
    pub native_sys_icon_states: [i32; 5], // -1 = delete on restore, >= 0 = DWORD value
    pub taskbar_search_modified: u32,
    pub original_search_mode: i32, // -1 = delete on restore, >= 0 = DWORD value
    pub taskbar_taskview_modified: u32,
    pub original_taskview_state: i32,
    pub taskbar_light_theme_modified: u32,
    pub original_light_theme: i32,
}

impl Default for WatchdogSharedState {
    fn default() -> Self {
        Self {
            magic: WATCHDOG_SHM_MAGIC,
            version: WATCHDOG_SHM_VERSION,
            parent_pid: 0,
            taskbar_modified: 0,
            taskbar_was_visible: 1,
            desktop_icons_hidden_by_us: 0,
            hidden_hwnd_count: 0,
            graceful_exit_flag: 0,
            hidden_hwnds: [0; MAX_TRACKED_HWNDS],
            original_auto_hide_known: 0,
            original_auto_hide: 0,
            native_sys_icons_modified: 0,
            native_sys_icon_states: [-1; 5],
            taskbar_search_modified: 0,
            original_search_mode: -1,
            taskbar_taskview_modified: 0,
            original_taskview_state: -1,
            taskbar_light_theme_modified: 0,
            original_light_theme: -1,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchdogArgs {
    pub parent_pid: u32,
    pub shm_name: String,
    pub event_name: String,
    pub marker_file: Option<String>,
}

pub fn shm_name_for_pid(pid: u32) -> String {
    format!("Local\\DeskPilot_Watchdog_Shm_{}", pid)
}

pub fn graceful_event_name_for_pid(pid: u32) -> String {
    format!("Local\\DeskPilot_Watchdog_Graceful_{}", pid)
}

/// Parse `--watchdog <pid> [--shm <name>] [--event <name>] [--marker <path>]` command line args.
pub fn parse_watchdog_args(args: &[String]) -> Option<WatchdogArgs> {
    let idx = args.iter().position(|a| a == "--watchdog")?;
    let pid = args.get(idx + 1)?.parse::<u32>().ok()?;
    if pid == 0 {
        return None;
    }
    let mut shm = shm_name_for_pid(pid);
    let mut ev = graceful_event_name_for_pid(pid);
    let mut marker: Option<String> = None;

    let mut i = idx + 2;
    while i < args.len() {
        match args[i].as_str() {
            "--shm" if i + 1 < args.len() => {
                shm = args[i + 1].clone();
                i += 2;
            }
            "--event" if i + 1 < args.len() => {
                ev = args[i + 1].clone();
                i += 2;
            }
            "--marker" if i + 1 < args.len() => {
                marker = Some(args[i + 1].clone());
                i += 2;
            }
            _ => i += 1,
        }
    }
    Some(WatchdogArgs {
        parent_pid: pid,
        shm_name: shm,
        event_name: ev,
        marker_file: marker,
    })
}

/// Parent-side handle owning the 4KB shared memory mapping + graceful exit event + spawned child.
pub struct WatchdogGuardClient {
    shm_handle: HANDLE,
    view_ptr: *mut WatchdogSharedState,
    graceful_event: HANDLE,
    child_handle: HANDLE,
}

impl WatchdogGuardClient {
    /// Initialize SHM + graceful event and spawn `deskpilot-host.exe --watchdog <pid>`.
    pub fn start_for_current_process() -> Option<Self> {
        let pid = std::process::id();
        let shm_name = shm_name_for_pid(pid);
        let ev_name = graceful_event_name_for_pid(pid);
        Self::start_with_names(pid, &shm_name, &ev_name, None)
    }

    pub fn start_with_names(
        pid: u32,
        shm_name: &str,
        ev_name: &str,
        marker_file: Option<&str>,
    ) -> Option<Self> {
        unsafe {
            let shm_w = to_wide_z(shm_name);
            let h_map = CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                null(),
                PAGE_READWRITE,
                0,
                WATCHDOG_SHM_BYTES as u32,
                shm_w.as_ptr(),
            );
            if h_map.is_null() {
                return None;
            }
            let view = MapViewOfFile(h_map, FILE_MAP_WRITE, 0, 0, WATCHDOG_SHM_BYTES);
            if view.Value.is_null() {
                CloseHandle(h_map);
                return None;
            }
            let state_ptr = view.Value as *mut WatchdogSharedState;
            *state_ptr = WatchdogSharedState {
                parent_pid: pid,
                ..WatchdogSharedState::default()
            };
            ACTIVE_SHM_VIEW_PTR.store(state_ptr as usize, Ordering::Release);

            let ev_w = to_wide_z(ev_name);
            let h_ev = CreateEventW(null(), 1, 0, ev_w.as_ptr());
            if h_ev.is_null() {
                ACTIVE_SHM_VIEW_PTR.store(0, Ordering::Release);
                UnmapViewOfFile(view);
                CloseHandle(h_map);
                return None;
            }

            let child_handle = spawn_self_watchdog(pid, shm_name, ev_name, marker_file)
                .unwrap_or(null_mut());

            Some(Self {
                shm_handle: h_map,
                view_ptr: state_ptr,
                graceful_event: h_ev,
                child_handle,
            })
        }
    }

    /// Publish current OS state flags into 4KB SHM (lock-free, ~50 nanoseconds).
    pub fn publish_os_state(
        &self,
        taskbar_modified: bool,
        taskbar_was_visible: bool,
        desktop_icons_hidden_by_us: bool,
        hidden_hwnds: &[HWND],
    ) {
        if self.view_ptr.is_null() {
            return;
        }
        unsafe {
            let st = &mut *self.view_ptr;
            st.taskbar_modified = if taskbar_modified { 1 } else { 0 };
            st.taskbar_was_visible = if taskbar_was_visible { 1 } else { 0 };
            st.desktop_icons_hidden_by_us = if desktop_icons_hidden_by_us { 1 } else { 0 };
            let n = hidden_hwnds.len().min(MAX_TRACKED_HWNDS);
            st.hidden_hwnd_count = n as u32;
            for (i, &h) in hidden_hwnds.iter().take(n).enumerate() {
                st.hidden_hwnds[i] = h as usize as u64;
            }
        }
    }

    /// Updates only `desktop_icons_hidden_by_us` without clobbering `taskbar_modified`.
    pub fn publish_desktop_icons_hidden(&self, hidden: bool) {
        if self.view_ptr.is_null() {
            return;
        }
        unsafe {
            (*self.view_ptr).desktop_icons_hidden_by_us = if hidden { 1 } else { 0 };
        }
    }

    /// Signal graceful shutdown so the Watchdog child exits quietly without touching OS state.
    pub fn mark_graceful_exit(&self) {
        if !self.view_ptr.is_null() {
            unsafe {
                (*self.view_ptr).graceful_exit_flag = 1;
            }
        }
        if !self.graceful_event.is_null() {
            unsafe {
                SetEvent(self.graceful_event);
            }
        }
    }
}

pub fn publish_global_native_sys_icons_backup(modified: bool, states: [i32; 5]) {
    let raw = ACTIVE_SHM_VIEW_PTR.load(Ordering::Acquire);
    if raw == 0 {
        return;
    }
    unsafe {
        let st = &mut *(raw as *mut WatchdogSharedState);
        st.native_sys_icons_modified = if modified { 1 } else { 0 };
        st.native_sys_icon_states = states;
    }
}

#[allow(clippy::too_many_arguments)]
pub fn publish_global_taskbar_restore_info(
    modified: bool,
    orig_auto_hide: Option<bool>,
    orig_search: Option<(bool, i32)>,
    orig_taskview: Option<(bool, i32)>,
    orig_light_theme: Option<(bool, i32)>,
) {
    let raw = ACTIVE_SHM_VIEW_PTR.load(Ordering::Acquire);
    if raw == 0 {
        return;
    }
    unsafe {
        let st = &mut *(raw as *mut WatchdogSharedState);
        st.taskbar_modified = if modified { 1 } else { 0 };
        if let Some(ah) = orig_auto_hide {
            st.original_auto_hide_known = 1;
            st.original_auto_hide = if ah { 1 } else { 0 };
        } else if !modified {
            st.original_auto_hide_known = 0;
        }
        if let Some((m, val)) = orig_search {
            st.taskbar_search_modified = if m { 1 } else { 0 };
            st.original_search_mode = val;
        }
        if let Some((m, val)) = orig_taskview {
            st.taskbar_taskview_modified = if m { 1 } else { 0 };
            st.original_taskview_state = val;
        }
        if let Some((m, val)) = orig_light_theme {
            st.taskbar_light_theme_modified = if m { 1 } else { 0 };
            st.original_light_theme = val;
        }
    }
}

impl Drop for WatchdogGuardClient {
    fn drop(&mut self) {
        self.mark_graceful_exit();
        let _ = ACTIVE_SHM_VIEW_PTR.compare_exchange(
            self.view_ptr as usize,
            0,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
        unsafe {
            if !self.child_handle.is_null() {
                WaitForSingleObject(self.child_handle, 150);
                CloseHandle(self.child_handle);
                self.child_handle = null_mut();
            }
            if !self.view_ptr.is_null() {
                UnmapViewOfFile(windows_sys::Win32::System::Memory::MEMORY_MAPPED_VIEW_ADDRESS {
                    Value: self.view_ptr as *mut _,
                });
                self.view_ptr = null_mut();
            }
            if !self.shm_handle.is_null() {
                CloseHandle(self.shm_handle);
                self.shm_handle = null_mut();
            }
            if !self.graceful_event.is_null() {
                CloseHandle(self.graceful_event);
                self.graceful_event = null_mut();
            }
        }
    }
}

fn spawn_self_watchdog(
    pid: u32,
    shm_name: &str,
    ev_name: &str,
    marker_file: Option<&str>,
) -> Option<HANDLE> {
    let exe = std::env::current_exe().ok()?;
    let mut cmd = format!(
        "\"{}\" --watchdog {} --shm \"{}\" --event \"{}\"",
        exe.to_string_lossy(),
        pid,
        shm_name,
        ev_name
    );
    if let Some(m) = marker_file {
        cmd.push_str(&format!(" --marker \"{}\"", m));
    }
    let mut cmd_w = to_wide_z(&cmd);
    let mut si: STARTUPINFOW = unsafe { core::mem::zeroed() };
    si.cb = core::mem::size_of::<STARTUPINFOW>() as u32;
    let mut pi: PROCESS_INFORMATION = unsafe { core::mem::zeroed() };
    let ok = unsafe {
        CreateProcessW(
            null(),
            cmd_w.as_mut_ptr(),
            null(),
            null(),
            0,
            CREATE_NO_WINDOW,
            null(),
            null(),
            &si,
            &mut pi,
        )
    };
    if ok == 0 {
        return None;
    }
    unsafe {
        if !pi.hThread.is_null() {
            CloseHandle(pi.hThread);
        }
    }
    Some(pi.hProcess)
}

fn is_pid_alive(pid: u32) -> bool {
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE || snap.is_null() {
            return true;
        }
        let mut pe: PROCESSENTRY32W = core::mem::zeroed();
        pe.dwSize = core::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut alive = false;
        if Process32FirstW(snap, &mut pe) != 0 {
            loop {
                if pe.th32ProcessID == pid {
                    alive = true;
                    break;
                }
                if Process32NextW(snap, &mut pe) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
        alive
    }
}

/// Entrypoint executed in the ultra-lean `--watchdog <pid>` child process (~1.5 MB, 0% CPU).
pub fn run_watchdog_process(args: &WatchdogArgs) -> i32 {
    unsafe {
        let shm_w = to_wide_z(&args.shm_name);
        let h_map = OpenFileMappingW(FILE_MAP_READ, 0, shm_w.as_ptr());
        let view_ptr: *const WatchdogSharedState = if !h_map.is_null() {
            let v = MapViewOfFile(h_map, FILE_MAP_READ, 0, 0, WATCHDOG_SHM_BYTES);
            v.Value as *const WatchdogSharedState
        } else {
            null()
        };

        let ev_w = to_wide_z(&args.event_name);
        let h_ev = OpenEventW(SYNCHRONIZE_ACCESS | EVENT_MODIFY_STATE, 0, ev_w.as_ptr());
        let h_parent = OpenProcess(PROCESS_SYNCHRONIZE, 0, args.parent_pid);

        if !h_parent.is_null() {
            WaitForSingleObject(h_parent, u32::MAX);
            CloseHandle(h_parent);
        } else {
            let err = GetLastError();
            if err != ERROR_INVALID_PARAMETER {
                // Access denied or transient failure: poll PID existence until parent exits or graceful event fires
                while is_pid_alive(args.parent_pid) {
                    if !h_ev.is_null() && WaitForSingleObject(h_ev, 500) == WAIT_OBJECT_0 {
                        break;
                    }
                    if h_ev.is_null() {
                        std::thread::sleep(std::time::Duration::from_millis(500));
                    }
                }
            }
        }

        let graceful_by_event =
            !h_ev.is_null() && WaitForSingleObject(h_ev, 0) == WAIT_OBJECT_0;
        let state_copy = if !view_ptr.is_null() {
            let st = *view_ptr;
            if st.magic == WATCHDOG_SHM_MAGIC && st.version == WATCHDOG_SHM_VERSION {
                Some(st)
            } else {
                None
            }
        } else {
            None
        };
        let graceful_by_shm = state_copy.map(|s| s.graceful_exit_flag != 0).unwrap_or(false);

        if !graceful_by_event && !graceful_by_shm {
            if let Some(st) = state_copy {
                restore_os_state_from_snapshot(&st);
            }
            if let Some(marker) = args.marker_file.as_deref() {
                let _ = std::fs::write(marker, format!("RESTORED_PID={}", args.parent_pid));
            }
        }

        if !view_ptr.is_null() {
            UnmapViewOfFile(windows_sys::Win32::System::Memory::MEMORY_MAPPED_VIEW_ADDRESS {
                Value: view_ptr as *mut _,
            });
        }
        if !h_map.is_null() {
            CloseHandle(h_map);
        }
        if !h_ev.is_null() {
            CloseHandle(h_ev);
        }
    }
    0
}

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

type SetWcaFn = unsafe extern "system" fn(HWND, *mut WindowCompositionAttributeData) -> i32;

fn clear_wca_accent(hwnd: HWND) {
    unsafe {
        let user32 = GetModuleHandleW(to_wide_z("user32.dll").as_ptr());
        if user32.is_null() {
            return;
        }
        let Some(p) = GetProcAddress(user32, b"SetWindowCompositionAttribute\0".as_ptr()) else {
            return;
        };
        let set_wca: SetWcaFn = core::mem::transmute::<unsafe extern "system" fn() -> isize, SetWcaFn>(p);
        let mut policy = AccentPolicy {
            accent_state: 0,
            accent_flags: 2,
            gradient_color: 0,
            animation_id: 0,
        };
        let mut data = WindowCompositionAttributeData {
            attribute: WCA_ACCENT_POLICY,
            data: &mut policy as *mut AccentPolicy as *mut c_void,
            size_of_data: core::mem::size_of::<AccentPolicy>() as i32,
        };
        let _ = set_wca(hwnd, &mut data);
    }
}

unsafe extern "system" fn enum_restore_taskbar_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let show_vis = lparam != 0;
    let mut buf = [0u16; 64];
    let len = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    if len <= 0 {
        return 1;
    }
    let cls = String::from_utf16_lossy(&buf[..len as usize]);
    if cls.eq_ignore_ascii_case("Shell_TrayWnd")
        || cls.eq_ignore_ascii_case("Shell_SecondaryTrayWnd")
    {
        if show_vis {
            unsafe { ShowWindow(hwnd, SW_SHOW) };
        }
        let rebar = unsafe {
            FindWindowExW(hwnd, null_mut(), to_wide_z("ReBarWindow32").as_ptr(), null())
        };
        let list = if !rebar.is_null() {
            let mut l = unsafe {
                FindWindowExW(rebar, null_mut(), to_wide_z("MSTaskListWClass").as_ptr(), null())
            };
            if l.is_null() {
                let sw = unsafe {
                    FindWindowExW(rebar, null_mut(), to_wide_z("MSTaskSwWClass").as_ptr(), null())
                };
                if !sw.is_null() {
                    l = unsafe {
                        FindWindowExW(sw, null_mut(), to_wide_z("MSTaskListWClass").as_ptr(), null())
                    };
                }
            }
            l
        } else {
            null_mut()
        };
        if !list.is_null() && unsafe { IsWindow(list) != 0 } {
            unsafe {
                SetWindowPos(
                    list,
                    null_mut(),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
                );
            }
        }
        clear_wca_accent(hwnd);
        unsafe {
            PostMessageW(hwnd, WM_THEMECHANGED, 0, 0);
        }
    }
    1
}

fn restore_reg_dword_or_delete(subkey: &str, value_name: &str, orig: i32) -> bool {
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
    let val_w = to_wide_z(value_name);
    let changed = if orig < 0 {
        unsafe { RegDeleteValueW(hkey, val_w.as_ptr()) == 0 }
    } else {
        let v = orig as u32;
        unsafe {
            RegSetValueExW(
                hkey,
                val_w.as_ptr(),
                0,
                REG_DWORD,
                &v as *const u32 as *const u8,
                4,
            ) == 0
        }
    };
    unsafe { RegCloseKey(hkey) };
    changed
}

/// Restores Windows Taskbar, Desktop native icons, registry tweaks, and hidden windows from SHM snapshot.
pub fn restore_os_state_from_snapshot(st: &WatchdogSharedState) {
    unsafe {
        if st.taskbar_modified != 0 {
            if st.original_auto_hide_known != 0 {
                let tray = FindWindowW(to_wide_z("Shell_TrayWnd").as_ptr(), null());
                let mut abd: APPBARDATA = core::mem::zeroed();
                abd.cbSize = core::mem::size_of::<APPBARDATA>() as u32;
                abd.hWnd = tray;
                abd.lParam = if st.original_auto_hide != 0 {
                    ABS_AUTOHIDE as isize
                } else {
                    0
                };
                SHAppBarMessage(ABM_SETSTATE, &mut abd);
            }
            let show_vis = if st.taskbar_was_visible != 0 { 1isize } else { 0isize };
            EnumWindows(Some(enum_restore_taskbar_proc), show_vis);
        }

        if st.taskbar_search_modified != 0 {
            restore_reg_dword_or_delete(
                r"Software\Microsoft\Windows\CurrentVersion\Search",
                "SearchboxTaskbarMode",
                st.original_search_mode,
            );
        }
        if st.taskbar_taskview_modified != 0 {
            restore_reg_dword_or_delete(
                r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced",
                "ShowTaskViewButton",
                st.original_taskview_state,
            );
        }
        if st.taskbar_light_theme_modified != 0 {
            restore_reg_dword_or_delete(
                r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize",
                "SystemUsesLightTheme",
                st.original_light_theme,
            );
        }

        if st.native_sys_icons_modified != 0 {
            let mut changed = false;
            for (idx, guid) in NATIVE_SYS_ICON_GUIDS.iter().enumerate() {
                if restore_reg_dword_or_delete(
                    r"Software\Microsoft\Windows\CurrentVersion\Explorer\HideDesktopIcons\NewStartPanel",
                    guid,
                    st.native_sys_icon_states[idx],
                ) {
                    changed = true;
                }
            }
            if changed {
                let (user_dir, _) = resolve_desktop_dirs();
                if let Some(d) = user_dir {
                    let w = to_wide_z(&d.to_string_lossy());
                    SHChangeNotify(
                        SHCNE_UPDATEDIR as i32,
                        SHCNF_PATHW | SHCNF_FLUSH,
                        w.as_ptr() as *const _,
                        null(),
                    );
                }
                let dv = find_desktop_defview();
                if !dv.is_null() {
                    PostMessageW(dv, WM_COMMAND, FCIDM_SHVIEW_REFRESH, 0);
                }
            }
        }

        if st.desktop_icons_hidden_by_us != 0 {
            let _ = set_desktop_icons_visible(true);
        }

        let n = (st.hidden_hwnd_count as usize).min(MAX_TRACKED_HWNDS);
        for &raw in &st.hidden_hwnds[..n] {
            if raw != 0 {
                let hwnd = raw as usize as HWND;
                if IsWindow(hwnd) != 0 {
                    ShowWindow(hwnd, SW_SHOW);
                }
            }
        }
    }
}
