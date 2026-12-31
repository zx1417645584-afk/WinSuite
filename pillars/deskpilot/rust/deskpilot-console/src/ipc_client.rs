//! Win32 NamedPipe JSON IPC client for real-time communication with the resident `deskpilot-host`.
//!
//! Speaks the exact newline-delimited PascalCase JSON wire protocol of `deskpilot-host/src/ipc.rs`
//! with strict deadline-bounded overlapped I/O and deterministic RAII `HandleGuard` cleanup.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::time::Instant;

use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_MORE_DATA, ERROR_PIPE_BUSY,
    GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_OVERLAPPED, FILE_SHARE_NONE, FlushFileBuffers, OPEN_EXISTING, ReadFile,
    WriteFile,
};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Pipes::WaitNamedPipeW;
use windows::Win32::System::Threading::{CreateEventW, ResetEvent, WaitForSingleObject};
use windows::core::PCWSTR;

const DEFAULT_IPC_TIMEOUT_MS: u32 = 250;
const MAX_RESPONSE_BYTES: usize = 256 * 1024;

/// Deterministic RAII wrapper around a Win32 `HANDLE`.
struct HandleGuard(HANDLE);

impl HandleGuard {
    #[inline]
    fn new(handle: HANDLE) -> Option<Self> {
        if handle.is_invalid() || handle == INVALID_HANDLE_VALUE {
            None
        } else {
            Some(Self(handle))
        }
    }

    #[inline]
    fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for HandleGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() && self.0 != INVALID_HANDLE_VALUE {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

fn default_tab_index() -> i32 {
    -1
}

fn default_dpi_scale() -> f64 {
    1.0
}

/// Outbound IPC request matching `ConsoleIpcMessage` / `deskpilot-host/src/ipc.rs`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct IpcRequest {
    pub command: String,
    #[serde(default = "default_tab_index")]
    pub tab_index: i32,
    #[serde(default)]
    pub action: String,
    #[serde(default)]
    pub value: f64,
    #[serde(default)]
    pub arg0: String,
    #[serde(default)]
    pub arg1: String,
    #[serde(default)]
    pub payload_json: String,
}

impl Default for IpcRequest {
    fn default() -> Self {
        Self {
            command: String::new(),
            tab_index: -1,
            action: String::new(),
            value: 0.0,
            arg0: String::new(),
            arg1: String::new(),
            payload_json: String::new(),
        }
    }
}

impl IpcRequest {
    pub fn new(command: impl Into<String>) -> Self {
        Self {
            command: command.into(),
            ..Default::default()
        }
    }

    pub fn with_tab_index(mut self, tab_index: i32) -> Self {
        self.tab_index = tab_index;
        self
    }

    pub fn with_action(mut self, action: impl Into<String>) -> Self {
        self.action = action.into();
        self
    }

    pub fn with_value(mut self, value: f64) -> Self {
        self.value = if value.is_finite() { value } else { 0.0 };
        self
    }

    pub fn with_arg0(mut self, arg0: impl Into<String>) -> Self {
        self.arg0 = arg0.into();
        self
    }

    pub fn with_arg1(mut self, arg1: impl Into<String>) -> Self {
        self.arg1 = arg1.into();
        self
    }

    pub fn with_payload_json(mut self, payload: impl Into<String>) -> Self {
        self.payload_json = payload.into();
        self
    }
}

/// Inbound IPC response matching `deskpilot-host/src/ipc.rs::IpcResponse`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct IpcResponse {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub payload_json: String,
}

/// A single desktop obstacle / surface rectangle in logical DIP relative to work-area origin.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct DesktopLayoutItem {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub x: f64,
    #[serde(default)]
    pub y: f64,
    #[serde(default)]
    pub w: f64,
    #[serde(default)]
    pub h: f64,
}

/// Full read-only snapshot returned by `QueryDesktopLayout`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct DesktopLayoutSnapshot {
    #[serde(default)]
    pub work_left: f64,
    #[serde(default)]
    pub work_top: f64,
    #[serde(default)]
    pub work_width: f64,
    #[serde(default)]
    pub work_height: f64,
    #[serde(default = "default_dpi_scale")]
    pub dpi_x: f64,
    #[serde(default = "default_dpi_scale")]
    pub dpi_y: f64,
    #[serde(default)]
    pub items: Vec<DesktopLayoutItem>,
}

impl Default for DesktopLayoutSnapshot {
    fn default() -> Self {
        Self {
            work_left: 0.0,
            work_top: 0.0,
            work_width: 0.0,
            work_height: 0.0,
            dpi_x: 1.0,
            dpi_y: 1.0,
            items: Vec::new(),
        }
    }
}

/// Real global hotkey registration status snapshot returned by `QueryHotkeyStatus`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct HotkeyStatusSnapshot {
    pub translate_registered: bool,
    pub translate_error: String,
    pub translate_hotkey: String,
    pub radial_registered: bool,
    pub radial_error: String,
    pub radial_hotkey: String,
    pub clipboard_registered: bool,
    pub clipboard_error: String,
    pub clipboard_hotkey: String,
    pub quick_search_registered: bool,
    pub quick_search_error: String,
    pub quick_search_hotkey: String,
    pub dock_registered: bool,
}

/// Live native wallpaper runtime statistics returned by `NativeWallpaperAction("stats")`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct NativeWallpaperStats {
    pub is_running: bool,
    pub is_paused: bool,
    pub pause_reason: String,
    pub active_id: String,
    pub renderer_info: String,
    pub actual_fps: f64,
    pub last_error: String,
    pub engine: String,
}

/// Sanitizes a Windows username identically to `deskpilot-host/src/ipc.rs::sanitize_pipe_user`:
/// keeps ASCII alphanumeric, `_`, `-`; replaces everything else with `_`; blank -> `"User"`.
pub fn sanitize_pipe_user(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "User".to_string();
    }
    let out: String = trimmed
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if out.is_empty() {
        "User".to_string()
    } else {
        out
    }
}

/// Returns the full Win32 NamedPipe path for the resident `deskpilot-host` IPC server
/// for a given raw Windows username: `\\.\pipe\DeskPilot_ConsoleIpc_<SanitizedUser>`.
pub fn resident_pipe_name_for_user(raw_user: &str) -> String {
    format!(
        r"\\.\pipe\DeskPilot_ConsoleIpc_{}",
        sanitize_pipe_user(raw_user)
    )
}

/// Returns the full Win32 NamedPipe path for the resident `deskpilot-host` IPC server:
/// `\\.\pipe\DeskPilot_ConsoleIpc_<SanitizedUser>`.
pub fn resident_pipe_name() -> String {
    let user = std::env::var("USERNAME").unwrap_or_else(|_| "User".to_string());
    resident_pipe_name_for_user(&user)
}

/// Returns the full Win32 NamedPipe path for the reverse console IPC server
/// for a given raw Windows username: `\\.\pipe\DeskPilot_ConsoleIpc_<SanitizedUser>_Host`.
pub fn console_child_pipe_name_for_user(raw_user: &str) -> String {
    format!("{}_Host", resident_pipe_name_for_user(raw_user))
}

/// Returns the full Win32 NamedPipe path for the reverse console IPC server:
/// `\\.\pipe\DeskPilot_ConsoleIpc_<SanitizedUser>_Host`.
pub fn console_child_pipe_name() -> String {
    let user = std::env::var("USERNAME").unwrap_or_else(|_| "User".to_string());
    console_child_pipe_name_for_user(&user)
}

/// Returns the single-instance Mutex name for the console process matching `Program.ConsoleHost.cs`:
/// `Global\DeskPilot_ConsoleHost_<SanitizedUser>`.
pub fn console_host_mutex_name_for_user(raw_user: &str) -> String {
    format!(r"Global\DeskPilot_ConsoleHost_{}", sanitize_pipe_user(raw_user))
}

/// Returns the single-instance Mutex name for the current user's console process.
pub fn console_host_mutex_name() -> String {
    let user = std::env::var("USERNAME").unwrap_or_else(|_| "User".to_string());
    console_host_mutex_name_for_user(&user)
}

/// Probes whether the resident `deskpilot-host` IPC pipe is currently online and responsive.
pub fn ping_resident_host(timeout_ms: u32) -> bool {
    send_request(&IpcRequest::new("Ping"), timeout_ms).is_some_and(|r| r.ok)
}

/// Best-effort sends `ExitAll` to the resident `deskpilot-host` pipe so it restores OS state
/// and exits gracefully.
pub fn send_exit_all_to_resident(timeout_ms: u32) -> bool {
    send_request(&IpcRequest::new("ExitAll"), timeout_ms).is_some_and(|r| r.ok)
}

/// Forwards an `OpenTab` (when `tab_index` is `Some`) or `Activate` (when `None`) message to an
/// already-running console instance over `\\.\pipe\DeskPilot_ConsoleIpc_<User>_Host`.
/// Returns `true` only when the existing instance accepted the message and is NOT exiting.
pub fn forward_to_existing_console(tab_index: Option<i32>, timeout_ms: u32) -> bool {
    let req = match tab_index {
        Some(idx) => IpcRequest::new("OpenTab").with_tab_index(idx.clamp(0, 10)),
        None => IpcRequest::new("Activate").with_tab_index(-1),
    };
    let pipe = console_child_pipe_name();
    send_request_to_pipe(&pipe, &req, timeout_ms)
        .is_some_and(|r| r.ok && !r.message.to_ascii_lowercase().contains("exiting"))
}

/// Sends a single newline-delimited JSON request to the resident host pipe and waits for one
/// JSON response line, strictly bounded by `timeout_ms`.
pub fn send_request(req: &IpcRequest, timeout_ms: u32) -> Option<IpcResponse> {
    let pipe = resident_pipe_name();
    send_request_to_pipe(&pipe, req, timeout_ms)
}

/// Sends `req` to a specific full pipe path (`\\.\pipe\...`), bounded by `timeout_ms`.
pub fn send_request_to_pipe(
    pipe_full_path: &str,
    req: &IpcRequest,
    timeout_ms: u32,
) -> Option<IpcResponse> {
    let mut payload = serde_json::to_string(req).ok()?;
    payload.push('\n');
    let raw_resp = send_raw_line_overlapped(pipe_full_path, payload.as_bytes(), timeout_ms)?;
    serde_json::from_str::<IpcResponse>(raw_resp.trim()).ok()
}

/// Queries live desktop work-area metrics and registered obstacle rectangles from `deskpilot-host`.
pub fn query_desktop_layout(timeout_ms: u32) -> Option<DesktopLayoutSnapshot> {
    let resp = send_request(&IpcRequest::new("QueryDesktopLayout"), timeout_ms)?;
    if !resp.ok || resp.payload_json.trim().is_empty() {
        return None;
    }
    serde_json::from_str::<DesktopLayoutSnapshot>(&resp.payload_json).ok()
}

/// Queries live global hotkey registration status from `deskpilot-host`.
pub fn query_hotkey_status(timeout_ms: u32) -> Option<HotkeyStatusSnapshot> {
    let resp = send_request(&IpcRequest::new("QueryHotkeyStatus"), timeout_ms)?;
    if !resp.ok || resp.payload_json.trim().is_empty() {
        return None;
    }
    serde_json::from_str::<HotkeyStatusSnapshot>(&resp.payload_json).ok()
}

fn build_taskbar_action_request(action: &str) -> IpcRequest {
    IpcRequest::new("TaskbarAction").with_action(action)
}

/// Triggers a host taskbar beautifier action (`"restore"`, `"sync"`, `"notify"`).
pub fn taskbar_action(action: &str) -> Option<IpcResponse> {
    send_request(&build_taskbar_action_request(action), DEFAULT_IPC_TIMEOUT_MS)
}

fn build_daemon_action_request(action: &str) -> IpcRequest {
    IpcRequest::new("DaemonAction").with_action(action)
}

/// Triggers a host auto-watcher daemon action (`"summary"`, `"trigger"`, `"cooldown"`, `"restart"`).
pub fn daemon_action(action: &str) -> Option<IpcResponse> {
    send_request(&build_daemon_action_request(action), DEFAULT_IPC_TIMEOUT_MS)
}

fn build_native_wallpaper_action_request(action: &str) -> IpcRequest {
    IpcRequest::new("NativeWallpaperAction").with_action(action)
}

/// Triggers a host native wallpaper action (`"apply"`, `"stop"`, `"stop_for_we"`, `"stats"`).
pub fn native_wallpaper_action(action: &str) -> Option<IpcResponse> {
    send_request(
        &build_native_wallpaper_action_request(action),
        DEFAULT_IPC_TIMEOUT_MS,
    )
}

/// Queries live native wallpaper engine stats from `deskpilot-host`.
pub fn query_native_wallpaper_stats(timeout_ms: u32) -> Option<NativeWallpaperStats> {
    let resp = send_request(&build_native_wallpaper_action_request("stats"), timeout_ms)?;
    if !resp.ok || resp.payload_json.trim().is_empty() {
        return None;
    }
    serde_json::from_str::<NativeWallpaperStats>(&resp.payload_json).ok()
}

pub fn sync_translate_hotkey() -> Option<IpcResponse> {
    send_request(
        &IpcRequest::new("SyncTranslateHotkey"),
        DEFAULT_IPC_TIMEOUT_MS,
    )
}

pub fn trigger_screenshot_translate() -> Option<IpcResponse> {
    send_request(
        &IpcRequest::new("TriggerScreenshotTranslate"),
        DEFAULT_IPC_TIMEOUT_MS,
    )
}

pub fn trigger_launchpad() -> Option<IpcResponse> {
    send_request(&IpcRequest::new("TriggerLaunchpad"), DEFAULT_IPC_TIMEOUT_MS)
}

pub fn trigger_radial_menu() -> Option<IpcResponse> {
    send_request(&IpcRequest::new("TriggerRadialMenu"), DEFAULT_IPC_TIMEOUT_MS)
}

pub fn open_clipboard() -> Option<IpcResponse> {
    send_request(&IpcRequest::new("OpenClipboard"), DEFAULT_IPC_TIMEOUT_MS)
}

fn build_clear_clipboard_request(clear_all: bool) -> IpcRequest {
    IpcRequest::new("ClearClipboardHistory").with_action(if clear_all {
        "all"
    } else {
        "unpinned"
    })
}

pub fn clear_clipboard_history(clear_all: bool) -> Option<IpcResponse> {
    send_request(
        &build_clear_clipboard_request(clear_all),
        DEFAULT_IPC_TIMEOUT_MS,
    )
}

pub fn open_quick_search() -> Option<IpcResponse> {
    send_request(&IpcRequest::new("OpenQuickSearch"), DEFAULT_IPC_TIMEOUT_MS)
}

pub fn sync_zones() -> Option<IpcResponse> {
    send_request(&IpcRequest::new("SyncZones"), DEFAULT_IPC_TIMEOUT_MS)
}

fn build_sync_zones_arrange_only_request() -> IpcRequest {
    IpcRequest::new("SyncZones").with_action("arrange_only")
}

/// Triggers host icon arrangement only (saves layout snapshot and arranges icons without
/// altering zone geometry).
pub fn sync_zones_arrange_only() -> Option<IpcResponse> {
    send_request(
        &build_sync_zones_arrange_only_request(),
        DEFAULT_IPC_TIMEOUT_MS,
    )
}

fn build_restore_icon_layout_request() -> IpcRequest {
    IpcRequest::new("RestoreIconLayout").with_action("restore")
}

/// Requests the resident host to restore desktop icon positions from the last saved snapshot.
pub fn restore_icon_layout() -> Option<IpcResponse> {
    send_request(
        &build_restore_icon_layout_request(),
        DEFAULT_IPC_TIMEOUT_MS,
    )
}

pub fn sync_beauty() -> Option<IpcResponse> {
    send_request(&IpcRequest::new("SyncBeauty"), DEFAULT_IPC_TIMEOUT_MS)
}

pub fn refresh_glass() -> Option<IpcResponse> {
    send_request(
        &IpcRequest::new("ConfigChanged").with_action("refresh_glass"),
        DEFAULT_IPC_TIMEOUT_MS,
    )
}

pub fn refresh_tray() -> Option<IpcResponse> {
    send_request(&IpcRequest::new("RefreshTray"), DEFAULT_IPC_TIMEOUT_MS)
}

pub fn live_spatial(action: &str, value_str: &str) -> Option<IpcResponse> {
    let mut req = IpcRequest::new("LiveSpatial")
        .with_action(action)
        .with_arg0(value_str);
    if let Ok(num) = value_str.trim().parse::<f64>() {
        if num.is_finite() {
            req.value = num;
        }
    }
    send_request(&req, DEFAULT_IPC_TIMEOUT_MS)
}

pub fn toggle_spatial_edit() -> Option<IpcResponse> {
    send_request(
        &IpcRequest::new("ToggleSpatialEdit"),
        DEFAULT_IPC_TIMEOUT_MS,
    )
}

pub fn live_dock_tilt(deg: f64) -> Option<IpcResponse> {
    let safe_deg = if deg.is_finite() {
        deg.clamp(-45.0, 45.0)
    } else {
        0.0
    };
    send_request(
        &IpcRequest::new("LiveDock")
            .with_action("tilt")
            .with_value(safe_deg),
        DEFAULT_IPC_TIMEOUT_MS,
    )
}

pub fn live_topbar_tilt(deg: f64) -> Option<IpcResponse> {
    let safe_deg = if deg.is_finite() {
        deg.clamp(-45.0, 45.0)
    } else {
        0.0
    };
    send_request(
        &IpcRequest::new("LiveTopBar")
            .with_action("tilt")
            .with_value(safe_deg),
        DEFAULT_IPC_TIMEOUT_MS,
    )
}

pub fn live_dock_refresh() -> Option<IpcResponse> {
    send_request(
        &IpcRequest::new("LiveDock").with_action("refresh"),
        DEFAULT_IPC_TIMEOUT_MS,
    )
}

pub fn live_topbar_refresh() -> Option<IpcResponse> {
    send_request(
        &IpcRequest::new("LiveTopBar").with_action("refresh"),
        DEFAULT_IPC_TIMEOUT_MS,
    )
}

fn build_live_dock_reposition_request() -> IpcRequest {
    IpcRequest::new("LiveDock").with_action("reposition")
}

pub fn live_dock_reposition() -> Option<IpcResponse> {
    send_request(&build_live_dock_reposition_request(), DEFAULT_IPC_TIMEOUT_MS)
}

fn build_live_topbar_reposition_request() -> IpcRequest {
    IpcRequest::new("LiveTopBar").with_action("reposition")
}

pub fn live_topbar_reposition() -> Option<IpcResponse> {
    send_request(
        &build_live_topbar_reposition_request(),
        DEFAULT_IPC_TIMEOUT_MS,
    )
}

pub fn trigger_host_action(cmd: &str, action: &str) -> Option<IpcResponse> {
    send_request(
        &IpcRequest::new(cmd).with_action(action),
        DEFAULT_IPC_TIMEOUT_MS,
    )
}

fn to_wide_z(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

fn remaining_ms(start: Instant, timeout_ms: u32) -> u32 {
    let elapsed = start.elapsed().as_millis();
    if elapsed >= timeout_ms as u128 {
        0
    } else {
        timeout_ms - (elapsed as u32)
    }
}

fn send_raw_line_overlapped(
    pipe_full_path: &str,
    payload: &[u8],
    timeout_ms: u32,
) -> Option<String> {
    let budget_ms = timeout_ms.max(1);
    let start = Instant::now();
    let wide_path = to_wide_z(pipe_full_path);

    let pipe_handle = connect_pipe_with_deadline(&wide_path, start, budget_ms)?;
    let event_handle = HandleGuard::new(unsafe {
        CreateEventW(None, true, false, PCWSTR::null()).ok()?
    })?;

    write_all_overlapped(
        pipe_handle.raw(),
        event_handle.raw(),
        payload,
        start,
        budget_ms,
    )?;

    unsafe {
        let _ = FlushFileBuffers(pipe_handle.raw());
    }

    let resp_bytes = read_line_overlapped(pipe_handle.raw(), event_handle.raw(), start, budget_ms)?;
    if resp_bytes.is_empty() {
        return None;
    }
    Some(String::from_utf8_lossy(&resp_bytes).into_owned())
}

fn connect_pipe_with_deadline(
    wide_path: &[u16],
    start: Instant,
    timeout_ms: u32,
) -> Option<HandleGuard> {
    loop {
        let open_res = unsafe {
            CreateFileW(
                PCWSTR(wide_path.as_ptr()),
                GENERIC_READ.0 | GENERIC_WRITE.0,
                FILE_SHARE_NONE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                None,
            )
        };
        match open_res {
            Ok(h) => return HandleGuard::new(h),
            Err(err) => {
                let rem = remaining_ms(start, timeout_ms);
                if rem == 0 {
                    return None;
                }
                let win32_code = (err.code().0 as u32) & 0xFFFF;
                if win32_code == ERROR_PIPE_BUSY.0 {
                    let wait_slice = rem.min(80);
                    let _ = unsafe { WaitNamedPipeW(PCWSTR(wide_path.as_ptr()), wait_slice) };
                } else {
                    // Server offline or pipe absent: probe briefly once, otherwise fail fast.
                    let wait_slice = rem.min(40);
                    let waited = unsafe { WaitNamedPipeW(PCWSTR(wide_path.as_ptr()), wait_slice) };
                    if !waited.as_bool() {
                        return None;
                    }
                }
            }
        }
    }
}

fn wait_overlapped(
    pipe: HANDLE,
    ov: &OVERLAPPED,
    event: HANDLE,
    start: Instant,
    timeout_ms: u32,
) -> Option<u32> {
    let rem = remaining_ms(start, timeout_ms);
    if rem == 0 {
        unsafe {
            let _ = CancelIoEx(pipe, Some(ov));
        }
        return None;
    }
    let wr = unsafe { WaitForSingleObject(event, rem) };
    if wr != WAIT_OBJECT_0 {
        unsafe {
            let _ = CancelIoEx(pipe, Some(ov));
        }
        // Drain cancellation briefly so `ov` is no longer referenced by kernel before returning.
        let mut dummy = 0u32;
        unsafe {
            let _ = GetOverlappedResult(pipe, ov, &mut dummy, true);
        }
        return None;
    }
    let mut transferred = 0u32;
    match unsafe { GetOverlappedResult(pipe, ov, &mut transferred, false) } {
        Ok(()) => Some(transferred),
        Err(err) => {
            let code = (err.code().0 as u32) & 0xFFFF;
            if code == ERROR_MORE_DATA.0 {
                Some(transferred)
            } else {
                None
            }
        }
    }
}

fn write_all_overlapped(
    pipe: HANDLE,
    event: HANDLE,
    mut data: &[u8],
    start: Instant,
    timeout_ms: u32,
) -> Option<()> {
    while !data.is_empty() {
        if remaining_ms(start, timeout_ms) == 0 {
            return None;
        }
        unsafe {
            let _ = ResetEvent(event);
        }
        let mut ov = OVERLAPPED {
            hEvent: event,
            ..Default::default()
        };
        let mut written = 0u32;
        let res = unsafe { WriteFile(pipe, Some(data), Some(&mut written), Some(&mut ov)) };
        let n = match res {
            Ok(()) => written,
            Err(err) => {
                let code = (err.code().0 as u32) & 0xFFFF;
                if code == ERROR_IO_PENDING.0 {
                    wait_overlapped(pipe, &ov, event, start, timeout_ms)?
                } else {
                    return None;
                }
            }
        };
        if n == 0 {
            return None;
        }
        data = &data[n as usize..];
    }
    Some(())
}

fn read_line_overlapped(
    pipe: HANDLE,
    event: HANDLE,
    start: Instant,
    timeout_ms: u32,
) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(512);
    let mut chunk = [0u8; 4096];

    while out.len() < MAX_RESPONSE_BYTES {
        if remaining_ms(start, timeout_ms) == 0 {
            break;
        }
        unsafe {
            let _ = ResetEvent(event);
        }
        let mut ov = OVERLAPPED {
            hEvent: event,
            ..Default::default()
        };
        let mut read_n = 0u32;
        let res = unsafe { ReadFile(pipe, Some(&mut chunk), Some(&mut read_n), Some(&mut ov)) };
        let n = match res {
            Ok(()) => read_n,
            Err(err) => {
                let code = (err.code().0 as u32) & 0xFFFF;
                if code == ERROR_IO_PENDING.0 {
                    match wait_overlapped(pipe, &ov, event, start, timeout_ms) {
                        Some(v) => v,
                        None => break,
                    }
                } else if code == ERROR_MORE_DATA.0 {
                    read_n
                } else if code == ERROR_BROKEN_PIPE.0 {
                    break;
                } else {
                    return None;
                }
            }
        };
        if n == 0 {
            break;
        }
        let slice = &chunk[..n as usize];
        out.extend_from_slice(slice);
        if slice.contains(&b'\n') {
            break;
        }
    }

    if out.is_empty() { None } else { Some(out) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_pipe_user_matches_host_rules() {
        assert_eq!(sanitize_pipe_user("Administrator"), "Administrator");
        assert_eq!(sanitize_pipe_user("  "), "User");
        assert_eq!(sanitize_pipe_user(""), "User");
        assert_eq!(sanitize_pipe_user("alice-01_dev"), "alice-01_dev");
        assert_eq!(sanitize_pipe_user("张三 Bob@PC!"), "___Bob_PC_");
    }

    #[test]
    fn resident_and_console_pipe_names_align_with_host_protocol() {
        let name = resident_pipe_name();
        assert!(
            name.starts_with(r"\\.\pipe\DeskPilot_ConsoleIpc_"),
            "unexpected pipe name: {name}"
        );
        let child = console_child_pipe_name();
        assert_eq!(child, format!("{name}_Host"));

        assert_eq!(
            resident_pipe_name_for_user("Alice Bob@PC"),
            r"\\.\pipe\DeskPilot_ConsoleIpc_Alice_Bob_PC"
        );
        assert_eq!(
            console_child_pipe_name_for_user("Alice Bob@PC"),
            r"\\.\pipe\DeskPilot_ConsoleIpc_Alice_Bob_PC_Host"
        );
        assert_eq!(
            console_child_pipe_name_for_user("   "),
            r"\\.\pipe\DeskPilot_ConsoleIpc_User_Host"
        );
        assert_eq!(
            console_host_mutex_name_for_user("张三-01"),
            r"Global\DeskPilot_ConsoleHost___-01"
        );
    }

    #[test]
    fn ipc_request_and_response_pascal_case_json_roundtrip() {
        let req = IpcRequest::new("LiveSpatial")
            .with_action("max_angle")
            .with_value(12.5)
            .with_arg0("12.5");
        let serialized = serde_json::to_string(&req).expect("serialize request");
        assert!(serialized.contains(r#""Command":"LiveSpatial""#));
        assert!(serialized.contains(r#""Action":"max_angle""#));
        assert!(serialized.contains(r#""Value":12.5"#));
        assert!(serialized.contains(r#""Arg0":"12.5""#));
        assert!(serialized.contains(r#""TabIndex":-1"#));

        let resp_json = r#"{"Ok":true,"Message":"layout","PayloadJson":"{\"WorkWidth\":1920.0}"}"#;
        let resp: IpcResponse = serde_json::from_str(resp_json).expect("deserialize response");
        assert!(resp.ok);
        assert_eq!(resp.message, "layout");
        assert_eq!(resp.payload_json, r#"{"WorkWidth":1920.0}"#);
    }

    #[test]
    fn desktop_layout_snapshot_deserializes_exact_host_payload() {
        let host_payload = r#"{
            "WorkLeft": 0.0,
            "WorkTop": 0.0,
            "WorkWidth": 1920.0,
            "WorkHeight": 1032.0,
            "DpiX": 1.25,
            "DpiY": 1.25,
            "Items": [
                {"Id": "spatial::dev", "Kind": "spatial_zone", "X": 16.0, "Y": 420.5, "W": 320.0, "H": 240.0},
                {"Id": "widget:calendar", "Kind": "builtin_widget", "X": 820.0, "Y": 80.0, "W": 280.0, "H": 120.0},
                {"Id": "system:floating_dock", "Kind": "system_reserved", "X": 600.0, "Y": 940.0, "W": 600.0, "H": 80.0},
                {"Id": "custom_widget:weather_pro", "Kind": "custom_widget", "X": 1120.0, "Y": 120.0, "W": 240.0, "H": 140.0}
            ]
        }"#;
        let snap: DesktopLayoutSnapshot =
            serde_json::from_str(host_payload).expect("parse snapshot");
        assert!((snap.work_width - 1920.0).abs() < 1e-6);
        assert!((snap.work_height - 1032.0).abs() < 1e-6);
        assert!((snap.dpi_x - 1.25).abs() < 1e-6);
        assert_eq!(snap.items.len(), 4);
        assert_eq!(snap.items[0].id, "spatial::dev");
        assert_eq!(snap.items[0].kind, "spatial_zone");
        assert!((snap.items[0].y - 420.5).abs() < 1e-6);
        assert_eq!(snap.items[1].id, "widget:calendar");
        assert_eq!(snap.items[1].kind, "builtin_widget");
        assert_eq!(snap.items[2].id, "system:floating_dock");
        assert_eq!(snap.items[2].kind, "system_reserved");
        assert_eq!(snap.items[3].id, "custom_widget:weather_pro");
        assert_eq!(snap.items[3].kind, "custom_widget");
    }

    #[test]
    fn missing_pipe_returns_none_quickly_within_timeout() {
        let start = Instant::now();
        let resp = send_request_to_pipe(
            r"\\.\pipe\DeskPilot_NonExistent_UnitTest_Pipe_99999",
            &IpcRequest::new("Ping"),
            80,
        );
        assert!(resp.is_none());
        assert!(
            start.elapsed().as_millis() < 500,
            "missing pipe took too long: {:?}",
            start.elapsed()
        );
    }

    #[test]
    fn hotkey_status_snapshot_pascal_case_roundtrip_and_defaults() {
        let host_payload = r#"{
            "TranslateRegistered": true,
            "TranslateError": "",
            "TranslateHotkey": "Alt+Q",
            "RadialRegistered": true,
            "RadialError": "",
            "RadialHotkey": "Alt+W",
            "ClipboardRegistered": false,
            "ClipboardError": "快捷键 Alt+V 已被占用",
            "ClipboardHotkey": "Alt+V",
            "QuickSearchRegistered": true,
            "QuickSearchError": "",
            "QuickSearchHotkey": "Alt+D",
            "DockRegistered": true
        }"#;
        let snap: HotkeyStatusSnapshot =
            serde_json::from_str(host_payload).expect("deserialize hotkey status");
        assert!(snap.translate_registered);
        assert_eq!(snap.translate_hotkey, "Alt+Q");
        assert!(snap.radial_registered);
        assert_eq!(snap.radial_hotkey, "Alt+W");
        assert!(!snap.clipboard_registered);
        assert_eq!(snap.clipboard_error, "快捷键 Alt+V 已被占用");
        assert_eq!(snap.clipboard_hotkey, "Alt+V");
        assert!(snap.quick_search_registered);
        assert_eq!(snap.quick_search_hotkey, "Alt+D");
        assert!(snap.dock_registered);

        let serialized = serde_json::to_string(&snap).expect("serialize hotkey status");
        assert!(serialized.contains(r#""TranslateRegistered":true"#));
        assert!(serialized.contains(r#""ClipboardRegistered":false"#));
        assert!(serialized.contains(r#""QuickSearchHotkey":"Alt+D""#));
        assert!(serialized.contains(r#""DockRegistered":true"#));
        let roundtrip: HotkeyStatusSnapshot =
            serde_json::from_str(&serialized).expect("roundtrip hotkey status");
        assert_eq!(roundtrip, snap);

        // Partial payloads fill missing fields cleanly via #[serde(default)]
        let partial: HotkeyStatusSnapshot =
            serde_json::from_str(r#"{"DockRegistered":true}"#).expect("partial payload");
        assert!(partial.dock_registered);
        assert!(!partial.translate_registered);
        assert!(partial.translate_hotkey.is_empty());
    }

    #[test]
    fn module2_ipc_request_payloads_match_host_protocol() {
        let cases = [
            (
                build_taskbar_action_request("restore"),
                "TaskbarAction",
                "restore",
            ),
            (
                build_taskbar_action_request("sync"),
                "TaskbarAction",
                "sync",
            ),
            (
                build_taskbar_action_request("notify"),
                "TaskbarAction",
                "notify",
            ),
            (
                build_daemon_action_request("summary"),
                "DaemonAction",
                "summary",
            ),
            (
                build_daemon_action_request("trigger"),
                "DaemonAction",
                "trigger",
            ),
            (
                build_daemon_action_request("cooldown"),
                "DaemonAction",
                "cooldown",
            ),
            (
                build_daemon_action_request("restart"),
                "DaemonAction",
                "restart",
            ),
            (
                build_clear_clipboard_request(true),
                "ClearClipboardHistory",
                "all",
            ),
            (
                build_clear_clipboard_request(false),
                "ClearClipboardHistory",
                "unpinned",
            ),
            (
                build_live_dock_reposition_request(),
                "LiveDock",
                "reposition",
            ),
            (
                build_live_topbar_reposition_request(),
                "LiveTopBar",
                "reposition",
            ),
            (
                build_sync_zones_arrange_only_request(),
                "SyncZones",
                "arrange_only",
            ),
            (
                build_restore_icon_layout_request(),
                "RestoreIconLayout",
                "restore",
            ),
            (
                IpcRequest::new("ToggleSpatialEdit"),
                "ToggleSpatialEdit",
                "",
            ),
            (IpcRequest::new("RefreshTray"), "RefreshTray", ""),
            (
                IpcRequest::new("QueryHotkeyStatus"),
                "QueryHotkeyStatus",
                "",
            ),
            (
                IpcRequest::new("SyncTranslateHotkey"),
                "SyncTranslateHotkey",
                "",
            ),
            (
                IpcRequest::new("TriggerScreenshotTranslate"),
                "TriggerScreenshotTranslate",
                "",
            ),
            (
                IpcRequest::new("TriggerLaunchpad"),
                "TriggerLaunchpad",
                "",
            ),
            (
                IpcRequest::new("TriggerRadialMenu"),
                "TriggerRadialMenu",
                "",
            ),
            (IpcRequest::new("OpenClipboard"), "OpenClipboard", ""),
            (IpcRequest::new("OpenQuickSearch"), "OpenQuickSearch", ""),
        ];

        for (req, expected_cmd, expected_action) in cases {
            let json = serde_json::to_string(&req).expect("serialize module2 request");
            assert!(
                json.contains(&format!(r#""Command":"{expected_cmd}""#)),
                "missing Command {expected_cmd} in {json}"
            );
            assert!(
                json.contains(&format!(r#""Action":"{expected_action}""#)),
                "missing Action {expected_action} in {json}"
            );
        }
    }

    #[test]
    fn native_wallpaper_stats_pascal_case_parse_and_request_serialization() {
        for action in ["apply", "stop", "stop_for_we", "stats"] {
            let req = build_native_wallpaper_action_request(action);
            let json = serde_json::to_string(&req).expect("serialize native wallpaper request");
            assert!(json.contains(r#""Command":"NativeWallpaperAction""#));
            assert!(json.contains(&format!(r#""Action":"{action}""#)));
        }

        let host_payload = r#"{
            "IsRunning": true,
            "IsPaused": false,
            "PauseReason": "",
            "ActiveId": "aurora_4k",
            "RendererInfo": "OpenGL 4.6 · NVIDIA",
            "ActualFps": 59.8,
            "LastError": "",
            "Engine": "Rust"
        }"#;
        let stats: NativeWallpaperStats =
            serde_json::from_str(host_payload).expect("deserialize native wallpaper stats");
        assert!(stats.is_running);
        assert!(!stats.is_paused);
        assert_eq!(stats.pause_reason, "");
        assert_eq!(stats.active_id, "aurora_4k");
        assert_eq!(stats.renderer_info, "OpenGL 4.6 · NVIDIA");
        assert!((stats.actual_fps - 59.8).abs() < 1e-6);
        assert_eq!(stats.last_error, "");
        assert_eq!(stats.engine, "Rust");

        let partial: NativeWallpaperStats =
            serde_json::from_str(r#"{"IsRunning":true,"ActualFps":30.0}"#)
                .expect("deserialize partial stats");
        assert!(partial.is_running);
        assert!(!partial.is_paused);
        assert!((partial.actual_fps - 30.0).abs() < 1e-6);
        assert!(partial.active_id.is_empty());
        assert!(partial.engine.is_empty());
    }
}
