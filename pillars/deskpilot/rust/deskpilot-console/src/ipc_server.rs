//! Overlapped Win32 NamedPipe reverse IPC server for `deskpilot-console`.
//!
//! Listens on `\\.\pipe\DeskPilot_ConsoleIpc_<SanitizedUser>_Host`, speaking the exact
//! newline-delimited PascalCase JSON wire protocol of `deskpilot-host/src/ipc.rs` and
//! `src/Core/ConsoleHostIpc.cs`. Pre-creates a standby pipe instance before servicing
//! each client so rapid back-to-back IPC calls never hit a zero-instance gap.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::Deserialize;
use windows::Win32::Foundation::{
    CloseHandle, ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_MORE_DATA, ERROR_PIPE_CONNECTED,
    HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
};
use windows::Win32::Storage::FileSystem::{
    FILE_FLAG_OVERLAPPED, FlushFileBuffers, PIPE_ACCESS_DUPLEX, ReadFile, WriteFile,
};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE,
    PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};
use windows::Win32::System::Threading::{CreateEventW, ResetEvent, WaitForSingleObject};
use windows::core::PCWSTR;

use crate::ipc_client::{IpcRequest, IpcResponse, send_request_to_pipe};

const MAX_REQUEST_BYTES: usize = 16 * 1024;
const MAX_CONSOLE_TAB_INDEX: i32 = 10;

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

/// Parsed reverse IPC command delivered to the console instance over
/// `\\.\pipe\DeskPilot_ConsoleIpc_<SanitizedUser>_Host`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConsoleIpcCommand {
    Ping,
    OpenTab { tab: Option<usize> },
    Activate { tab: Option<usize> },
    RefreshTab { tab: Option<usize>, action: String },
    NotifyDesktopChanged { action: String },
    ExitAll,
    Unknown(String),
}

fn default_tab_index() -> i32 {
    -1
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct IncomingIpcMessage {
    #[serde(default, alias = "command")]
    command: String,
    #[serde(default = "default_tab_index", alias = "tabIndex", alias = "tab_index")]
    tab_index: i32,
    #[serde(default, alias = "action")]
    action: String,
}

fn clamp_opt_tab(raw: i32) -> Option<usize> {
    if raw < 0 {
        None
    } else {
        Some(raw.clamp(0, MAX_CONSOLE_TAB_INDEX) as usize)
    }
}

fn resolve_refresh_tab_from_action(action: &str) -> Option<usize> {
    let key = action.trim().to_ascii_lowercase();
    if key.is_empty() {
        return None;
    }
    if let Ok(n) = key.parse::<i32>() {
        return clamp_opt_tab(n);
    }
    match key.as_str() {
        "zones" | "zone" => Some(0),
        "cleanup" | "radar" => Some(1),
        "loose" => Some(2),
        "storage" => Some(3),
        "beauty" | "dock" | "topbar" | "widgets" | "widget" | "island" | "organizer" => Some(4),
        "maintenance" | "uninstall" => Some(5),
        "autowatch" | "daemon" => Some(6),
        "wallpaper" | "wallpapers" | "native_wallpaper" => Some(7),
        "translate" | "ocr" => Some(8),
        "settings" => Some(9),
        "widget_studio" | "studio" => Some(10),
        _ => None,
    }
}

/// Parses a single newline-delimited JSON line sent to the console reverse NamedPipe.
pub fn parse_console_ipc_line(line: &str) -> Result<ConsoleIpcCommand, String> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Err("Empty IPC payload".to_string());
    }
    let msg: IncomingIpcMessage =
        serde_json::from_str(trimmed).map_err(|_| "Invalid IPC JSON".to_string())?;
    let cmd = msg.command.trim();
    if cmd.is_empty() {
        return Err("Missing IPC Command".to_string());
    }
    if cmd.eq_ignore_ascii_case("Ping") {
        Ok(ConsoleIpcCommand::Ping)
    } else if cmd.eq_ignore_ascii_case("OpenTab") {
        Ok(ConsoleIpcCommand::OpenTab {
            tab: clamp_opt_tab(msg.tab_index),
        })
    } else if cmd.eq_ignore_ascii_case("Activate") {
        Ok(ConsoleIpcCommand::Activate {
            tab: clamp_opt_tab(msg.tab_index),
        })
    } else if cmd.eq_ignore_ascii_case("RefreshTab") {
        let tab = clamp_opt_tab(msg.tab_index)
            .or_else(|| resolve_refresh_tab_from_action(&msg.action));
        Ok(ConsoleIpcCommand::RefreshTab {
            tab,
            action: msg.action,
        })
    } else if cmd.eq_ignore_ascii_case("NotifyDesktopChanged") {
        Ok(ConsoleIpcCommand::NotifyDesktopChanged { action: msg.action })
    } else if cmd.eq_ignore_ascii_case("ExitAll") {
        Ok(ConsoleIpcCommand::ExitAll)
    } else {
        Ok(ConsoleIpcCommand::Unknown(cmd.to_string()))
    }
}

/// Formats an [`IpcResponse`] as a single newline-delimited PascalCase JSON line compatible
/// with `deskpilot-host/src/ipc.rs` (`"Ok":true`) and `ConsoleHostIpc.cs`.
pub fn format_ipc_response_line(resp: &IpcResponse) -> String {
    let mut s = serde_json::to_string(resp).unwrap_or_else(|_| {
        r#"{"Ok":false,"Message":"Serialization error","PayloadJson":""}"#.to_string()
    });
    s.push('\n');
    s
}

/// Running background reverse NamedPipe server handle with graceful shutdown.
pub struct ConsoleIpcServer {
    pipe_full_path: String,
    stop_flag: Arc<AtomicBool>,
    exiting_flag: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl ConsoleIpcServer {
    /// Starts the overlapped reverse NamedPipe server on `pipe_full_path` (e.g.
    /// `\\.\pipe\DeskPilot_ConsoleIpc_<User>_Host`).
    pub fn start<F>(pipe_full_path: String, exiting_flag: Arc<AtomicBool>, handler: F) -> Self
    where
        F: Fn(ConsoleIpcCommand) -> IpcResponse + Send + Sync + 'static,
    {
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop_flag);
        let exiting_bg = Arc::clone(&exiting_flag);
        let pipe_bg = pipe_full_path.clone();
        let handler = Arc::new(handler);

        let worker = thread::Builder::new()
            .name("dp-console-ipc".to_string())
            .spawn(move || {
                run_server_loop(&pipe_bg, &stop_bg, &exiting_bg, &handler);
            })
            .ok();

        Self {
            pipe_full_path,
            stop_flag,
            exiting_flag,
            worker,
        }
    }

    /// Marks the console as shutting down so any late in-flight IPC calls immediately receive
    /// `{"Ok":false,"Message":"exiting","PayloadJson":""}` matching `deskpilot-host/src/ipc.rs`.
    pub fn mark_exiting(&self) {
        self.exiting_flag.store(true, Ordering::Release);
    }

    /// Stops the server thread deterministically and closes the listening pipe instances.
    pub fn stop(&mut self) {
        self.exiting_flag.store(true, Ordering::Release);
        self.stop_flag.store(true, Ordering::Release);
        if let Some(handle) = self.worker.take() {
            // Wake any pending ConnectNamedPipe immediately so shutdown is near-instant.
            let _ = send_request_to_pipe(&self.pipe_full_path, &IpcRequest::new("Ping"), 60);
            let _ = handle.join();
        }
    }
}

impl Drop for ConsoleIpcServer {
    fn drop(&mut self) {
        self.stop();
    }
}

fn to_wide_z(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

fn create_overlapped_pipe_instance(wide_path: &[u16]) -> Option<HandleGuard> {
    let raw = unsafe {
        CreateNamedPipeW(
            PCWSTR(wide_path.as_ptr()),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
            PIPE_UNLIMITED_INSTANCES,
            8192,
            8192,
            0,
            None,
        )
    };
    HandleGuard::new(raw)
}

fn wait_overlapped_or_cancel(
    pipe: HANDLE,
    ov: &OVERLAPPED,
    event: HANDLE,
    timeout_ms: u32,
    stop_flag: &AtomicBool,
) -> Option<u32> {
    let start = Instant::now();
    loop {
        if stop_flag.load(Ordering::Acquire) {
            unsafe {
                let _ = CancelIoEx(pipe, Some(ov));
                let mut dummy = 0u32;
                let _ = GetOverlappedResult(pipe, ov, &mut dummy, true);
            }
            return None;
        }
        let elapsed = start.elapsed().as_millis() as u32;
        if elapsed >= timeout_ms {
            unsafe {
                let _ = CancelIoEx(pipe, Some(ov));
                let mut dummy = 0u32;
                let _ = GetOverlappedResult(pipe, ov, &mut dummy, true);
            }
            return None;
        }
        let slice_ms = (timeout_ms - elapsed).min(100);
        if unsafe { WaitForSingleObject(event, slice_ms) } == WAIT_OBJECT_0 {
            let mut bytes = 0u32;
            return match unsafe { GetOverlappedResult(pipe, ov, &mut bytes, false) } {
                Ok(()) => Some(bytes),
                Err(err) => {
                    let code = (err.code().0 as u32) & 0xFFFF;
                    if code == ERROR_MORE_DATA.0 {
                        Some(bytes)
                    } else {
                        None
                    }
                }
            };
        }
    }
}

fn connect_client_overlapped(
    pipe: HANDLE,
    event: HANDLE,
    stop_flag: &AtomicBool,
) -> bool {
    unsafe {
        let _ = ResetEvent(event);
    }
    let mut ov = OVERLAPPED {
        hEvent: event,
        ..Default::default()
    };
    match unsafe { ConnectNamedPipe(pipe, Some(&mut ov)) } {
        Ok(()) => true,
        Err(err) => {
            let code = (err.code().0 as u32) & 0xFFFF;
            if code == ERROR_PIPE_CONNECTED.0 {
                true
            } else if code == ERROR_IO_PENDING.0 {
                while !stop_flag.load(Ordering::Acquire) {
                    if unsafe { WaitForSingleObject(event, 100) } == WAIT_OBJECT_0 {
                        let mut dummy = 0u32;
                        return unsafe { GetOverlappedResult(pipe, &ov, &mut dummy, false) }.is_ok();
                    }
                }
                unsafe {
                    let _ = CancelIoEx(pipe, Some(&ov));
                    let mut dummy = 0u32;
                    let _ = GetOverlappedResult(pipe, &ov, &mut dummy, true);
                }
                false
            } else {
                false
            }
        }
    }
}

fn read_request_line_overlapped(
    pipe: HANDLE,
    event: HANDLE,
    stop_flag: &AtomicBool,
) -> Option<String> {
    let mut out = Vec::with_capacity(512);
    let mut chunk = [0u8; 4096];
    let start = Instant::now();
    const READ_BUDGET_MS: u32 = 2000;

    while out.len() < MAX_REQUEST_BYTES {
        let elapsed = start.elapsed().as_millis() as u32;
        if elapsed >= READ_BUDGET_MS || stop_flag.load(Ordering::Acquire) {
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
                    match wait_overlapped_or_cancel(
                        pipe,
                        &ov,
                        event,
                        READ_BUDGET_MS.saturating_sub(elapsed),
                        stop_flag,
                    ) {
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

    if out.is_empty() {
        None
    } else {
        Some(String::from_utf8_lossy(&out).into_owned())
    }
}

fn write_response_overlapped(
    pipe: HANDLE,
    event: HANDLE,
    mut data: &[u8],
    stop_flag: &AtomicBool,
) {
    let start = Instant::now();
    const WRITE_BUDGET_MS: u32 = 1500;
    while !data.is_empty() {
        let elapsed = start.elapsed().as_millis() as u32;
        if elapsed >= WRITE_BUDGET_MS || stop_flag.load(Ordering::Acquire) {
            return;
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
                    match wait_overlapped_or_cancel(
                        pipe,
                        &ov,
                        event,
                        WRITE_BUDGET_MS.saturating_sub(elapsed),
                        stop_flag,
                    ) {
                        Some(v) => v,
                        None => return,
                    }
                } else {
                    return;
                }
            }
        };
        if n == 0 {
            return;
        }
        data = &data[n as usize..];
    }
    unsafe {
        let _ = FlushFileBuffers(pipe);
    }
}

fn run_server_loop<F>(
    pipe_full_path: &str,
    stop_flag: &AtomicBool,
    exiting_flag: &AtomicBool,
    handler: &Arc<F>,
) where
    F: Fn(ConsoleIpcCommand) -> IpcResponse + Send + Sync + 'static,
{
    let wide_path = to_wide_z(pipe_full_path);
    let Some(event) =
        HandleGuard::new(unsafe { CreateEventW(None, true, false, PCWSTR::null()).unwrap_or(INVALID_HANDLE_VALUE) })
    else {
        return;
    };

    let mut standby: Option<HandleGuard> = None;

    while !stop_flag.load(Ordering::Acquire) {
        let Some(pipe) = standby
            .take()
            .or_else(|| create_overlapped_pipe_instance(&wide_path))
        else {
            thread::sleep(Duration::from_millis(80));
            continue;
        };

        if !connect_client_overlapped(pipe.raw(), event.raw(), stop_flag) {
            continue;
        }

        // Pre-create next listening instance BEFORE servicing/closing `pipe` so rapid back-to-back
        // IPC clients NEVER hit a transient zero-instance gap.
        if !stop_flag.load(Ordering::Acquire) && standby.is_none() {
            standby = create_overlapped_pipe_instance(&wide_path);
        }

        if let Some(req_line) = read_request_line_overlapped(pipe.raw(), event.raw(), stop_flag) {
            let resp = if exiting_flag.load(Ordering::Acquire) {
                IpcResponse {
                    ok: false,
                    message: "exiting".to_string(),
                    payload_json: String::new(),
                }
            } else {
                match parse_console_ipc_line(&req_line) {
                    Ok(ConsoleIpcCommand::Ping) => IpcResponse {
                        ok: true,
                        message: "Pong".to_string(),
                        payload_json: String::new(),
                    },
                    Ok(cmd) => handler(cmd),
                    Err(err_msg) => IpcResponse {
                        ok: false,
                        message: err_msg,
                        payload_json: String::new(),
                    },
                }
            };
            let line = format_ipc_response_line(&resp);
            write_response_overlapped(pipe.raw(), event.raw(), line.as_bytes(), stop_flag);
        }

        unsafe {
            let _ = DisconnectNamedPipe(pipe.raw());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::sync::atomic::AtomicU32;

    static PIPE_TEST_SEQ: AtomicU32 = AtomicU32::new(1);

    #[test]
    fn parses_console_reverse_ipc_commands_and_clamps_tabs() {
        assert_eq!(
            parse_console_ipc_line(r#"{"Command":"Ping"}"#),
            Ok(ConsoleIpcCommand::Ping)
        );
        assert_eq!(
            parse_console_ipc_line(r#"{"Command":"OpenTab","TabIndex":7}"#),
            Ok(ConsoleIpcCommand::OpenTab { tab: Some(7) })
        );
        assert_eq!(
            parse_console_ipc_line(r#"{"Command":"OpenTab","TabIndex":99}"#),
            Ok(ConsoleIpcCommand::OpenTab { tab: Some(10) })
        );
        assert_eq!(
            parse_console_ipc_line(r#"{"Command":"OpenTab","TabIndex":-1}"#),
            Ok(ConsoleIpcCommand::OpenTab { tab: None })
        );
        assert_eq!(
            parse_console_ipc_line(r#"{"Command":"Activate"}"#),
            Ok(ConsoleIpcCommand::Activate { tab: None })
        );
        assert_eq!(
            parse_console_ipc_line(r#"{"Command":"Activate","TabIndex":10}"#),
            Ok(ConsoleIpcCommand::Activate { tab: Some(10) })
        );
        assert_eq!(
            parse_console_ipc_line(r#"{"Command":"RefreshTab","TabIndex":4,"Action":"dock"}"#),
            Ok(ConsoleIpcCommand::RefreshTab {
                tab: Some(4),
                action: "dock".to_string(),
            })
        );
        assert_eq!(
            parse_console_ipc_line(r#"{"Command":"RefreshTab","Action":"wallpaper"}"#),
            Ok(ConsoleIpcCommand::RefreshTab {
                tab: Some(7),
                action: "wallpaper".to_string(),
            })
        );
        assert_eq!(
            parse_console_ipc_line(
                r#"{"Command":"NotifyDesktopChanged","TabIndex":0,"Action":"auto_archive"}"#
            ),
            Ok(ConsoleIpcCommand::NotifyDesktopChanged {
                action: "auto_archive".to_string(),
            })
        );
        assert_eq!(
            parse_console_ipc_line(r#"{"Command":"ExitAll"}"#),
            Ok(ConsoleIpcCommand::ExitAll)
        );
        assert_eq!(
            parse_console_ipc_line(r#"{"Command":"CustomOp","Value":"12.5"}"#),
            Ok(ConsoleIpcCommand::Unknown("CustomOp".to_string()))
        );
        assert!(parse_console_ipc_line("").is_err());
        assert!(parse_console_ipc_line("not json").is_err());
        assert!(parse_console_ipc_line(r#"{"TabIndex":1}"#).is_err());
    }

    #[test]
    fn roundtrips_reverse_pipe_commands_and_exiting_state() {
        let seq = PIPE_TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let pipe = format!(
            r"\\.\pipe\DeskPilot_ConsoleReverseIpc_UnitTest_{}_{}",
            std::process::id(),
            seq
        );
        let seen = Arc::new(Mutex::new(Vec::<ConsoleIpcCommand>::new()));
        let seen_cb = Arc::clone(&seen);
        let exiting = Arc::new(AtomicBool::new(false));

        let mut server = ConsoleIpcServer::start(pipe.clone(), Arc::clone(&exiting), move |cmd| {
            if let Ok(mut guard) = seen_cb.lock() {
                guard.push(cmd.clone());
            }
            match cmd {
                ConsoleIpcCommand::Unknown(name) => IpcResponse {
                    ok: false,
                    message: format!("Unknown command: {name}"),
                    payload_json: String::new(),
                },
                _ => IpcResponse {
                    ok: true,
                    message: "ok".to_string(),
                    payload_json: String::new(),
                },
            }
        });

        thread::sleep(Duration::from_millis(40));

        // 1. Ping -> Pong directly
        let ping = send_request_to_pipe(&pipe, &IpcRequest::new("Ping"), 500).expect("ping resp");
        assert!(ping.ok);
        assert_eq!(ping.message, "Pong");

        // 2. OpenTab with out-of-range tab index -> clamped to 10
        let open = send_request_to_pipe(
            &pipe,
            &IpcRequest::new("OpenTab").with_tab_index(42),
            500,
        )
        .expect("open resp");
        assert!(open.ok);

        // 3. RefreshTab & NotifyDesktopChanged & ExitAll
        let refresh = send_request_to_pipe(
            &pipe,
            &IpcRequest::new("RefreshTab")
                .with_tab_index(7)
                .with_action("wallpaper"),
            500,
        )
        .expect("refresh resp");
        assert!(refresh.ok);

        let notify = send_request_to_pipe(
            &pipe,
            &IpcRequest::new("NotifyDesktopChanged").with_action("auto_archive"),
            500,
        )
        .expect("notify resp");
        assert!(notify.ok);

        let exit = send_request_to_pipe(&pipe, &IpcRequest::new("ExitAll"), 500).expect("exit resp");
        assert!(exit.ok);

        // 4. After mark_exiting(), subsequent OpenTab receives Ok=false, Message="exiting"
        server.mark_exiting();
        let after_exit = send_request_to_pipe(
            &pipe,
            &IpcRequest::new("OpenTab").with_tab_index(0),
            500,
        )
        .expect("exiting resp");
        assert!(!after_exit.ok);
        assert_eq!(after_exit.message, "exiting");

        server.stop();

        let recorded = seen.lock().expect("lock seen");
        assert_eq!(
            *recorded,
            vec![
                ConsoleIpcCommand::OpenTab { tab: Some(10) },
                ConsoleIpcCommand::RefreshTab {
                    tab: Some(7),
                    action: "wallpaper".to_string(),
                },
                ConsoleIpcCommand::NotifyDesktopChanged {
                    action: "auto_archive".to_string(),
                },
                ConsoleIpcCommand::ExitAll,
            ]
        );
    }
}
