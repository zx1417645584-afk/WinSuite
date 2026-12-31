//! Win32 NamedPipe JSON IPC speaking DeskPilot's exact `ConsoleHostIpc.cs` wire protocol,
//! plus on-demand `.NET 8 --console-host` child process spawning so `.NET 8` stays at 0 MB while idle.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;
use std::process::{Child, Command};
use std::ptr::{null, null_mut};
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_IO_PENDING, ERROR_PIPE_CONNECTED, GENERIC_READ, GENERIC_WRITE, GetLastError,
    HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_OVERLAPPED, FlushFileBuffers, OPEN_EXISTING, PIPE_ACCESS_DUPLEX,
    ReadFile, WriteFile,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE,
    PIPE_UNLIMITED_INSTANCES, PIPE_WAIT, WaitNamedPipeW,
};
use windows_sys::Win32::System::Threading::{CreateEventW, ResetEvent, WaitForSingleObject};

#[derive(Debug, Clone, Default)]
pub struct IpcMessage {
    pub command: String,
    pub tab_index: i32,
    pub action: String,
    pub value: String,
    pub arg0: String,
    pub arg1: String,
    pub payload_json: String,
}

impl IpcMessage {
    pub fn value_f64(&self) -> Option<f64> {
        let trimmed = self.value.trim();
        if trimmed.is_empty() {
            return None;
        }
        trimmed.parse::<f64>().ok().filter(|v| v.is_finite())
    }
}

/// Real global hotkey registration status returned by `QueryHotkeyStatus`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HotkeyStatusReport {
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

impl HotkeyStatusReport {
    pub fn to_payload_json(&self) -> String {
        format!(
            "{{\"TranslateRegistered\":{},\"TranslateError\":\"{}\",\"TranslateHotkey\":\"{}\",\"RadialRegistered\":{},\"RadialError\":\"{}\",\"RadialHotkey\":\"{}\",\"ClipboardRegistered\":{},\"ClipboardError\":\"{}\",\"ClipboardHotkey\":\"{}\",\"QuickSearchRegistered\":{},\"QuickSearchError\":\"{}\",\"QuickSearchHotkey\":\"{}\",\"DockRegistered\":{}}}",
            if self.translate_registered { "true" } else { "false" },
            escape_json(&self.translate_error),
            escape_json(&self.translate_hotkey),
            if self.radial_registered { "true" } else { "false" },
            escape_json(&self.radial_error),
            escape_json(&self.radial_hotkey),
            if self.clipboard_registered { "true" } else { "false" },
            escape_json(&self.clipboard_error),
            escape_json(&self.clipboard_hotkey),
            if self.quick_search_registered { "true" } else { "false" },
            escape_json(&self.quick_search_error),
            escape_json(&self.quick_search_hotkey),
            if self.dock_registered { "true" } else { "false" },
        )
    }
}

/// Builds JSON payload matching C# `NativeWallpaperRuntimeStats` for `NativeWallpaperAction("stats")`.
pub fn build_native_wallpaper_stats_json(
    is_running: bool,
    is_paused: bool,
    pause_reason: &str,
    active_id: &str,
    renderer_info: &str,
    actual_fps: f64,
    last_error: &str,
) -> String {
    let safe_fps = if actual_fps.is_finite() && actual_fps >= 0.0 {
        actual_fps
    } else {
        0.0
    };
    format!(
        "{{\"IsRunning\":{},\"IsPaused\":{},\"PauseReason\":\"{}\",\"ActiveId\":\"{}\",\"RendererInfo\":\"{}\",\"ActualFps\":{:.1},\"LastError\":\"{}\",\"Engine\":\"Rust\"}}",
        if is_running { "true" } else { "false" },
        if is_paused { "true" } else { "false" },
        escape_json(pause_reason),
        escape_json(active_id),
        escape_json(renderer_info),
        safe_fps,
        escape_json(last_error),
    )
}

#[inline]
fn sanitize_dip_1dp(v: f64) -> f64 {
    if !v.is_finite() {
        return 0.0;
    }
    let rounded = (v * 10.0).round() / 10.0;
    if rounded.abs() < 0.05 { 0.0 } else { rounded }
}

fn surface_kind_str(kind: crate::desktop_layout::SurfaceKind) -> &'static str {
    use crate::desktop_layout::SurfaceKind;
    match kind {
        SurfaceKind::SpatialZone => "spatial_zone",
        SurfaceKind::SingleTile => "single_tile",
        SurfaceKind::BuiltinWidget => "builtin_widget",
        SurfaceKind::CustomWidget => "custom_widget",
        SurfaceKind::SystemReserved => "system_reserved",
    }
}

/// Builds a read-only PascalCase JSON snapshot of the desktop work area and all registered
/// `DesktopObstacle` rectangles converted to logical DIPs relative to `(work_left, work_top)`.
pub fn build_desktop_layout_snapshot_json(
    metrics: &crate::config::DesktopGridMetrics,
    obstacles: &[crate::desktop_layout::DesktopObstacle],
) -> String {
    let dpi_x = if metrics.dpi_scale_x.is_finite() {
        metrics.dpi_scale_x.max(0.5) as f64
    } else {
        1.0
    };
    let dpi_y = if metrics.dpi_scale_y.is_finite() {
        metrics.dpi_scale_y.max(0.5) as f64
    } else {
        1.0
    };
    let work_left_px = metrics.work_left as f64;
    let work_top_px = metrics.work_top as f64;
    let work_left_dip = sanitize_dip_1dp(work_left_px / dpi_x);
    let work_top_dip = sanitize_dip_1dp(work_top_px / dpi_y);
    let work_w_dip = sanitize_dip_1dp(metrics.work_w as f64 / dpi_x);
    let work_h_dip = sanitize_dip_1dp(metrics.work_h as f64 / dpi_y);

    let mut out = String::with_capacity(128 + obstacles.len() * 96);
    use std::fmt::Write;
    let _ = write!(
        out,
        "{{\"WorkLeft\":{:.1},\"WorkTop\":{:.1},\"WorkWidth\":{:.1},\"WorkHeight\":{:.1},\"DpiX\":{:.2},\"DpiY\":{:.2},\"Items\":[",
        work_left_dip, work_top_dip, work_w_dip, work_h_dip, dpi_x, dpi_y
    );
    for (idx, obs) in obstacles.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        let x = sanitize_dip_1dp((obs.rect.x as f64 - work_left_px) / dpi_x);
        let y = sanitize_dip_1dp((obs.rect.y as f64 - work_top_px) / dpi_y);
        let w = sanitize_dip_1dp(obs.rect.w as f64 / dpi_x);
        let h = sanitize_dip_1dp(obs.rect.h as f64 / dpi_y);
        let _ = write!(
            out,
            "{{\"Id\":\"{}\",\"Kind\":\"{}\",\"X\":{:.1},\"Y\":{:.1},\"W\":{:.1},\"H\":{:.1}}}",
            escape_json(&obs.id),
            surface_kind_str(obs.kind),
            x,
            y,
            w,
            h
        );
    }
    out.push_str("]}");
    out
}

/// Extracts and clamps a `LiveDock`/`LiveTopBar` `"tilt"` angle (`-45.0..=45.0`).
pub fn parse_live_tilt_value(msg: &IpcMessage) -> Option<f64> {
    if !msg.action.trim().eq_ignore_ascii_case("tilt") {
        return None;
    }
    msg.value_f64().map(|v| v.clamp(-45.0, 45.0))
}

/// Strongly-typed, strictly-clamped live visual/spatial update parsed from `LiveSpatial` IPC messages.
#[derive(Debug, Clone, PartialEq)]
#[allow(dead_code)]
pub enum LiveSpatialUpdate {
    MaxAngle(f64),
    RimIntensity(f64),
    FlatCenterRatio(f64),
    HoverFlattenRatio(f64),
    IconSize(i32),
    LabelFontSize(f64),
    CornerRadius(i32),
    CardOpacity(f64),
    MagneticGapPx(i32),
    ShowMagneticSeams(bool),
    ShowCardHeaders(bool),
    FoldEnabled(bool),
    HoverFlatten(bool),
    FoldMode(String),
}

fn parse_strict_f64(raw: &str) -> Option<f64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    trimmed.parse::<f64>().ok().filter(|v| v.is_finite())
}

fn parse_strict_i32_clamped(raw: &str, min: i32, max: i32) -> Option<i32> {
    let v = parse_strict_f64(raw)?;
    Some((v.round() as i32).clamp(min, max))
}

fn parse_strict_bool(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Some(true),
        "false" | "0" | "no" | "off" => Some(false),
        _ => None,
    }
}

fn parse_strict_fold_mode(raw: &str) -> Option<String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "adaptive" => Some("adaptive".to_string()),
        "trifold" | "tri_fold" | "tri-fold" | "wings" | "three_fold" => Some("trifold".to_string()),
        _ => None,
    }
}

/// Strictly parses and clamps a `LiveSpatial` `(action, value)` pair.
pub fn parse_live_spatial_update(action: &str, value: &str) -> Option<LiveSpatialUpdate> {
    match action.trim().to_ascii_lowercase().as_str() {
        "max_angle" => parse_strict_f64(value).map(|v| LiveSpatialUpdate::MaxAngle(v.clamp(0.0, 22.0))),
        "rim_intensity" => {
            parse_strict_f64(value).map(|v| LiveSpatialUpdate::RimIntensity(v.clamp(0.0, 1.0)))
        }
        "flat_center" => {
            parse_strict_f64(value).map(|v| LiveSpatialUpdate::FlatCenterRatio(v.clamp(0.10, 0.50)))
        }
        "hover_flatten_ratio" => {
            parse_strict_f64(value).map(|v| LiveSpatialUpdate::HoverFlattenRatio(v.clamp(0.0, 0.60)))
        }
        "icon_size" => parse_strict_i32_clamped(value, 22, 52).map(LiveSpatialUpdate::IconSize),
        "label_font_size" => {
            parse_strict_f64(value).map(|v| LiveSpatialUpdate::LabelFontSize(v.clamp(8.0, 14.0)))
        }
        "corner_radius" => {
            parse_strict_i32_clamped(value, 0, 28).map(LiveSpatialUpdate::CornerRadius)
        }
        "card_opacity" => {
            parse_strict_f64(value).map(|v| LiveSpatialUpdate::CardOpacity(v.clamp(0.50, 1.0)))
        }
        "magnetic_gap" => {
            parse_strict_i32_clamped(value, 4, 24).map(LiveSpatialUpdate::MagneticGapPx)
        }
        "show_seams" => parse_strict_bool(value).map(LiveSpatialUpdate::ShowMagneticSeams),
        "show_headers" => parse_strict_bool(value).map(LiveSpatialUpdate::ShowCardHeaders),
        "fold_enabled" => parse_strict_bool(value).map(LiveSpatialUpdate::FoldEnabled),
        "hover_flatten" => parse_strict_bool(value).map(LiveSpatialUpdate::HoverFlatten),
        "fold_mode" => parse_strict_fold_mode(value).map(LiveSpatialUpdate::FoldMode),
        _ => None,
    }
}

/// Parses a `LiveSpatial` `IpcMessage`, prioritizing C#'s `Arg0` raw string (used for booleans,
/// enums like `"adaptive"`/`"trifold"`, and numeric strings) and falling back to `Value`.
#[allow(dead_code)]
pub fn parse_live_spatial_message(msg: &IpcMessage) -> Option<LiveSpatialUpdate> {
    let primary = msg.arg0.trim();
    if !primary.is_empty() {
        if let Some(parsed) = parse_live_spatial_update(&msg.action, primary) {
            return Some(parsed);
        }
    }
    let fallback = msg.value.trim();
    if !fallback.is_empty() {
        return parse_live_spatial_update(&msg.action, fallback);
    }
    None
}

#[derive(Debug, Clone)]
pub struct IpcResponse {
    pub ok: bool,
    pub message: String,
    pub payload_json: String,
}

impl IpcResponse {
    pub fn ok(msg: &str) -> Self {
        Self {
            ok: true,
            message: msg.to_string(),
            payload_json: String::new(),
        }
    }

    pub fn to_json_line(&self) -> String {
        format!(
            "{{\"Ok\":{},\"Message\":\"{}\",\"PayloadJson\":\"{}\"}}\n",
            if self.ok { "true" } else { "false" },
            escape_json(&self.message),
            escape_json(&self.payload_json)
        )
    }
}

fn escape_json(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '"' => out.push_str(r#"\""#),
            '\\' => out.push_str(r"\\"),
            '\n' => out.push_str(r"\n"),
            '\r' => out.push_str(r"\r"),
            '\t' => out.push_str(r"\t"),
            c if (c as u32) < 0x20 => {}
            c => out.push(c),
        }
    }
    out
}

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
    if out.is_empty() { "User".to_string() } else { out }
}

pub fn get_resident_pipe_name() -> String {
    let user = std::env::var("USERNAME").unwrap_or_else(|_| "User".to_string());
    format!("DeskPilot_ConsoleIpc_{}", sanitize_pipe_user(&user))
}

pub fn get_console_child_pipe_name() -> String {
    format!("{}_Host", get_resident_pipe_name())
}

fn pipe_full_path(pipe_name: &str) -> Vec<u16> {
    let full = format!(r"\\.\pipe\{}", pipe_name);
    OsStr::new(&full).encode_wide().chain(Some(0)).collect()
}

/// Minimal zero-dependency JSON extractor matching DeskPilot `ConsoleIpcMessage` fields.
/// Supports both JSON strings (`"Value":"12.5"`) and JSON numbers/booleans (`"Value":12.5`).
pub fn parse_ipc_message(json: &str) -> IpcMessage {
    let mut msg = IpcMessage {
        tab_index: -1,
        ..Default::default()
    };
    if let Some(cmd) = extract_json_string(json, "Command") {
        msg.command = cmd;
    }
    if let Some(act) = extract_json_string(json, "Action") {
        msg.action = act;
    }
    if let Some(val) = extract_json_scalar_as_string(json, "Value") {
        msg.value = val;
    }
    if let Some(arg0) = extract_json_scalar_as_string(json, "Arg0") {
        msg.arg0 = arg0;
    }
    if let Some(arg1) = extract_json_string(json, "Arg1") {
        msg.arg1 = arg1;
    }
    if let Some(payload) = extract_json_string(json, "PayloadJson") {
        msg.payload_json = payload;
    }
    if let Some(tab) = extract_json_i32(json, "TabIndex") {
        msg.tab_index = tab;
    }
    msg
}

fn extract_json_scalar_as_string(json: &str, key: &str) -> Option<String> {
    if let Some(s) = extract_json_string(json, key) {
        return Some(s);
    }
    let needle = format!("\"{}\"", key);
    let idx = json.find(&needle)?;
    let rest = &json[idx + needle.len()..];
    let colon = rest.find(':')?;
    let after_colon = rest[colon + 1..].trim_start();
    if after_colon.starts_with('"') || after_colon.starts_with('{') || after_colon.starts_with('[') {
        return None;
    }
    let end = after_colon
        .find(|c: char| c == ',' || c == '}' || c == ']' || c.is_whitespace())
        .unwrap_or(after_colon.len());
    let token = after_colon[..end].trim();
    if token.is_empty() || token.eq_ignore_ascii_case("null") {
        None
    } else {
        Some(token.to_string())
    }
}

fn extract_json_string(json: &str, key: &str) -> Option<String> {
    let needle = format!("\"{}\"", key);
    let idx = json.find(&needle)?;
    let rest = &json[idx + needle.len()..];
    let colon = rest.find(':')?;
    let after_colon = rest[colon + 1..].trim_start();
    if !after_colon.starts_with('"') {
        return None;
    }
    let mut out = String::new();
    let mut esc = false;
    for ch in after_colon[1..].chars() {
        if esc {
            match ch {
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                other => out.push(other),
            }
            esc = false;
            continue;
        }
        if ch == '\\' {
            esc = true;
            continue;
        }
        if ch == '"' {
            return Some(out);
        }
        out.push(ch);
    }
    None
}

fn extract_json_i32(json: &str, key: &str) -> Option<i32> {
    let needle = format!("\"{}\"", key);
    let idx = json.find(&needle)?;
    let rest = &json[idx + needle.len()..];
    let colon = rest.find(':')?;
    let after_colon = rest[colon + 1..].trim_start();
    let end = after_colon
        .find(|c: char| !c.is_ascii_digit() && c != '-')
        .unwrap_or(after_colon.len());
    after_colon[..end].parse::<i32>().ok()
}

const ERROR_PIPE_BUSY: u32 = 231;

/// Sends a single newline-delimited JSON IPC message to a DeskPilot NamedPipe server.
pub fn send_pipe_json(pipe_name: &str, json_line: &str, timeout_ms: u32) -> Option<String> {
    let path = pipe_full_path(pipe_name);
    let start = std::time::Instant::now();
    unsafe {
        let h = loop {
            let elapsed = start.elapsed().as_millis() as u32;
            let remaining = timeout_ms.saturating_sub(elapsed);
            let cand = CreateFileW(
                path.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                null(),
                OPEN_EXISTING,
                0,
                null_mut(),
            );
            if cand != INVALID_HANDLE_VALUE && !cand.is_null() {
                break cand;
            }
            if remaining == 0 {
                return None;
            }
            let err = GetLastError();
            if err == ERROR_PIPE_BUSY {
                let _ = WaitNamedPipeW(path.as_ptr(), remaining.min(100));
            } else {
                // Pipe does not exist yet or server is offline — return immediately on non-busy error
                // unless WaitNamedPipeW succeeds.
                if WaitNamedPipeW(path.as_ptr(), remaining.min(40)) == 0 {
                    return None;
                }
            }
        };

        let payload = if json_line.ends_with('\n') {
            json_line.to_string()
        } else {
            format!("{}\n", json_line)
        };
        let mut written = 0u32;
        let ok_w = WriteFile(
            h,
            payload.as_ptr(),
            payload.len() as u32,
            &mut written,
            null_mut(),
        );
        if ok_w == 0 {
            CloseHandle(h);
            return None;
        }
        let _ = FlushFileBuffers(h);

        let mut buf = [0u8; 4096];
        let mut read_n = 0u32;
        let ok_r = ReadFile(
            h,
            buf.as_mut_ptr(),
            buf.len() as u32,
            &mut read_n,
            null_mut(),
        );
        CloseHandle(h);
        if ok_r == 0 || read_n == 0 {
            return None;
        }
        Some(String::from_utf8_lossy(&buf[..read_n as usize]).trim().to_string())
    }
}

fn wait_overlapped_or_cancel(h_pipe: HANDLE, ov: &OVERLAPPED, ev: HANDLE, timeout_ms: u32, stop_flag: &AtomicBool) -> Option<u32> {
    let start = std::time::Instant::now();
    loop {
        if stop_flag.load(Ordering::Relaxed) {
            unsafe { CancelIoEx(h_pipe, ov) };
            return None;
        }
        let elapsed = start.elapsed().as_millis() as u32;
        if elapsed >= timeout_ms {
            unsafe { CancelIoEx(h_pipe, ov) };
            return None;
        }
        let slice_ms = (timeout_ms - elapsed).min(120);
        let wr = unsafe { WaitForSingleObject(ev, slice_ms) };
        if wr == WAIT_OBJECT_0 {
            let mut bytes = 0u32;
            let ok = unsafe { GetOverlappedResult(h_pipe, ov, &mut bytes, 0) };
            return if ok != 0 { Some(bytes) } else { None };
        }
    }
}

unsafe fn create_overlapped_pipe_instance(path: &[u16]) -> HANDLE {
    unsafe {
        CreateNamedPipeW(
            path.as_ptr(),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
            PIPE_UNLIMITED_INSTANCES,
            8192,
            8192,
            0,
            null(),
        )
    }
}

/// Starts an overlapped NamedPipe JSON server compatible with `ConsoleHostIpc.cs`,
/// pre-creating the next pipe instance before closing the current one so rapid
/// back-to-back IPC calls never hit a transient `ERROR_FILE_NOT_FOUND` gap.
pub fn start_pipe_server<F>(
    pipe_name: String,
    stop_flag: Arc<AtomicBool>,
    handler: Arc<F>,
) -> thread::JoinHandle<()>
where
    F: Fn(IpcMessage) -> IpcResponse + Send + Sync + 'static,
{
    thread::spawn(move || {
        let path = pipe_full_path(&pipe_name);
        let ev = unsafe { CreateEventW(null(), 1, 0, null()) };
        if ev.is_null() {
            return;
        }
        let mut standby: HANDLE = INVALID_HANDLE_VALUE;
        while !stop_flag.load(Ordering::Relaxed) {
            unsafe {
                let h = if standby != INVALID_HANDLE_VALUE && !standby.is_null() {
                    let cur = standby;
                    standby = INVALID_HANDLE_VALUE;
                    cur
                } else {
                    create_overlapped_pipe_instance(&path)
                };
                if h == INVALID_HANDLE_VALUE || h.is_null() {
                    thread::sleep(std::time::Duration::from_millis(80));
                    continue;
                }

                let _ = ResetEvent(ev);
                let mut ov_conn: OVERLAPPED = core::mem::zeroed();
                ov_conn.hEvent = ev;
                let rc = ConnectNamedPipe(h, &mut ov_conn);
                let connected = if rc != 0 {
                    true
                } else {
                    match GetLastError() {
                        ERROR_PIPE_CONNECTED => true,
                        ERROR_IO_PENDING => {
                            let mut ok_conn = false;
                            while !stop_flag.load(Ordering::Relaxed) {
                                if WaitForSingleObject(ev, 120) == WAIT_OBJECT_0 {
                                    let mut dummy = 0u32;
                                    ok_conn = GetOverlappedResult(h, &ov_conn, &mut dummy, 0) != 0;
                                    break;
                                }
                            }
                            if !ok_conn {
                                CancelIoEx(h, &ov_conn);
                            }
                            ok_conn
                        }
                        _ => false,
                    }
                };

                if !connected || stop_flag.load(Ordering::Relaxed) {
                    CloseHandle(h);
                    continue;
                }

                // Pre-create next listening instance BEFORE servicing/closing `h` so clients
                // connecting back-to-back NEVER see a zero-instance pipe gap.
                if !stop_flag.load(Ordering::Relaxed) && (standby == INVALID_HANDLE_VALUE || standby.is_null()) {
                    standby = create_overlapped_pipe_instance(&path);
                }

                let _ = ResetEvent(ev);
                let mut ov_rd: OVERLAPPED = core::mem::zeroed();
                ov_rd.hEvent = ev;
                let mut buf = [0u8; 8192];
                let mut read_n = 0u32;
                let rd_rc = ReadFile(h, buf.as_mut_ptr(), buf.len() as u32, &mut read_n, &mut ov_rd);
                let got_bytes = if rd_rc != 0 {
                    Some(read_n)
                } else if GetLastError() == ERROR_IO_PENDING {
                    wait_overlapped_or_cancel(h, &ov_rd, ev, 2000, &stop_flag)
                } else {
                    None
                };

                if let Some(n) = got_bytes.filter(|&n| n > 0) {
                    let req = String::from_utf8_lossy(&buf[..n as usize]);
                    let msg = parse_ipc_message(&req);
                    let resp = handler(msg).to_json_line();

                    let _ = ResetEvent(ev);
                    let mut ov_wr: OVERLAPPED = core::mem::zeroed();
                    ov_wr.hEvent = ev;
                    let mut written = 0u32;
                    let wr_rc = WriteFile(h, resp.as_ptr(), resp.len() as u32, &mut written, &mut ov_wr);
                    if wr_rc == 0 && GetLastError() == ERROR_IO_PENDING {
                        let _ = wait_overlapped_or_cancel(h, &ov_wr, ev, 1500, &stop_flag);
                    }
                    let _ = FlushFileBuffers(h);
                }
                DisconnectNamedPipe(h);
                CloseHandle(h);
            }
        }
        unsafe {
            if standby != INVALID_HANDLE_VALUE && !standby.is_null() {
                CloseHandle(standby);
            }
            CloseHandle(ev);
        }
    })
}

struct ConsoleSpawnState {
    child: Option<Child>,
    last_spawn_ms: u64,
}

impl ConsoleSpawnState {
    const fn new() -> Self {
        Self {
            child: None,
            last_spawn_ms: 0,
        }
    }

    /// Probes the tracked child via `try_wait()`. If no child is tracked or the child has exited,
    /// clears `child` and resets `last_spawn_ms = 0` so rapid reopen is never blocked by debounce.
    fn poll_child_alive(&mut self) -> bool {
        let exited = match self.child.as_mut() {
            None => true,
            Some(ch) => match ch.try_wait() {
                Ok(Some(_)) => true,
                Ok(None) => false,
                Err(_) => true,
            },
        };
        if exited {
            self.child = None;
            self.last_spawn_ms = 0;
            false
        } else {
            true
        }
    }

    fn decide(&mut self, now_ms: u64, pipe_said_exiting: bool) -> ConsoleSpawnDecision {
        if !self.poll_child_alive() {
            if pipe_said_exiting {
                return ConsoleSpawnDecision::WaitExitingThenSpawn;
            }
            return ConsoleSpawnDecision::SpawnNow;
        }
        let elapsed = now_ms.saturating_sub(self.last_spawn_ms);
        if elapsed < CONSOLE_WARMUP_WINDOW_MS && !pipe_said_exiting {
            ConsoleSpawnDecision::RetryWarmup
        } else {
            ConsoleSpawnDecision::WaitExitingThenSpawn
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConsoleSpawnDecision {
    SpawnNow,
    RetryWarmup,
    WaitExitingThenSpawn,
}

const CONSOLE_WARMUP_WINDOW_MS: u64 = 2000;
const CONSOLE_WARMUP_RETRY_INTERVAL_MS: u64 = 70;
const CONSOLE_WARMUP_RETRY_MAX_ATTEMPTS: usize = 25;
const CONSOLE_EXITING_WAIT_INITIAL_MS: u64 = 80;
const CONSOLE_EXITING_WAIT_STEP_MS: u64 = 65;
const CONSOLE_EXITING_WAIT_MAX_MS: u64 = 600;

static CONSOLE_SPAWN_STATE: Mutex<ConsoleSpawnState> = Mutex::new(ConsoleSpawnState::new());
static CONSOLE_WARMUP_RETRY_ACTIVE: AtomicBool = AtomicBool::new(false);
static CONSOLE_WARMUP_TARGET_TAB: AtomicI32 = AtomicI32::new(-1);

struct AtomicFlagResetGuard(&'static AtomicBool);
impl Drop for AtomicFlagResetGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn is_pipe_exiting_response(resp: &str) -> bool {
    resp.to_ascii_lowercase().contains("exiting")
}

fn is_pipe_ok_alive_response(resp: &str) -> bool {
    resp.contains("\"Ok\":true") && !is_pipe_exiting_response(resp)
}

/// Asynchronously notifies an active `--console-host` child window without blocking the host UI thread.
pub fn notify_console_child(command: &str, action: &str) {
    let pipe = get_console_child_pipe_name();
    let payload = if command.eq_ignore_ascii_case("RefreshTab") {
        let tab_opt = action
            .trim()
            .parse::<i32>()
            .ok()
            .filter(|t| (0..=10).contains(t))
            .or_else(|| resolve_refresh_tab_index(action));
        if let Some(tab) = tab_opt {
            format!(
                "{{\"Command\":\"RefreshTab\",\"TabIndex\":{},\"Action\":\"{}\"}}\n",
                tab,
                escape_json(action)
            )
        } else {
            format!(
                "{{\"Command\":\"{}\",\"Action\":\"{}\"}}\n",
                escape_json(command),
                escape_json(action)
            )
        }
    } else {
        format!(
            "{{\"Command\":\"{}\",\"Action\":\"{}\"}}\n",
            escape_json(command),
            escape_json(action)
        )
    };
    thread::spawn(move || {
        let _ = send_pipe_json(&pipe, &payload, 120);
    });
}

fn resolve_refresh_tab_index(tab_or_reason: &str) -> Option<i32> {
    let key = tab_or_reason.trim().to_ascii_lowercase();
    if let Ok(n) = key.parse::<i32>() {
        if (0..=10).contains(&n) {
            return Some(n);
        }
    }
    match key.as_str() {
        "zones" | "zone" => Some(0),
        "beauty" | "dock" | "topbar" | "widgets" | "widget" | "island" | "organizer" => Some(4),
        "wallpaper" | "wallpapers" | "native_wallpaper" => Some(7),
        "translate" | "ocr" => Some(8),
        _ => None,
    }
}

/// Builds the reverse IPC JSON payload sent to `DeskPilot_ConsoleIpc_<User>_Host`
/// so an open `--console-host` reloads `config.json` before saving and refreshes its active tab.
pub fn build_console_host_refresh_payload(tab_or_reason: &str) -> String {
    let reason = tab_or_reason.trim();
    if let Some(tab) = resolve_refresh_tab_index(reason) {
        format!(
            "{{\"Command\":\"RefreshTab\",\"TabIndex\":{},\"Action\":\"{}\"}}\n",
            tab,
            escape_json(if reason.is_empty() { "refresh" } else { reason })
        )
    } else {
        format!(
            "{{\"Command\":\"NotifyDesktopChanged\",\"TabIndex\":0,\"Action\":\"{}\"}}\n",
            escape_json(if reason.is_empty() { "config" } else { reason })
        )
    }
}

/// Returns whether a refresh reason affects desktop-surface obstacle layout (so Tab 0 `ZonesMap`
/// should also refresh its `DesktopLayoutSnapshot` alongside the feature's own tab).
fn reason_affects_desktop_layout(tab_or_reason: &str) -> bool {
    matches!(
        tab_or_reason.trim().to_ascii_lowercase().as_str(),
        "beauty" | "dock" | "topbar" | "widgets" | "widget" | "island" | "organizer" | "4"
    )
}

/// Non-blocking reverse notification to `DeskPilot_ConsoleIpc_<User>_Host`:
/// whenever the Rust host modifies `config.json` (auto-archive, zone/dock/widget drag,
/// wallpaper/translate update), this notifies an open `--console-host` to reload config
/// so the console never overwrites Rust's fresh changes.
pub fn notify_console_host_refresh(tab_or_reason: &str) {
    let pipe = get_console_child_pipe_name();
    let payload = build_console_host_refresh_payload(tab_or_reason);
    let zones_payload = if reason_affects_desktop_layout(tab_or_reason) {
        let reason = tab_or_reason.trim();
        Some(format!(
            "{{\"Command\":\"RefreshTab\",\"TabIndex\":0,\"Action\":\"{}\"}}\n",
            escape_json(if reason.is_empty() { "layout" } else { reason })
        ))
    } else {
        None
    };
    thread::spawn(move || {
        let _ = send_pipe_json(&pipe, &payload, 100);
        if let Some(zp) = zones_payload {
            let _ = send_pipe_json(&pipe, &zp, 100);
        }
    });
}

fn build_open_tab_ipc_payload(tab_index: i32) -> String {
    let tab = if tab_index < 0 { -1 } else { tab_index.clamp(0, 10) };
    format!("{{\"Command\":\"OpenTab\",\"TabIndex\":{}}}\n", tab)
}

fn spawn_console_child_locked(state: &mut ConsoleSpawnState, safe_tab: i32) -> bool {
    let Some(console_exe) = find_console_exe() else {
        return false;
    };
    let self_pid = std::process::id().to_string();
    match Command::new(console_exe)
        .args([
            "--console-host",
            "--open-tab",
            &safe_tab.to_string(),
            "--parent-pid",
            &self_pid,
        ])
        .spawn()
    {
        Ok(child) => {
            state.child = Some(child);
            state.last_spawn_ms = now_epoch_ms();
            true
        }
        Err(_) => false,
    }
}

fn start_console_warmup_retry_thread(pipe_tab: i32) {
    CONSOLE_WARMUP_TARGET_TAB.store(pipe_tab, Ordering::Release);
    if CONSOLE_WARMUP_RETRY_ACTIVE.swap(true, Ordering::AcqRel) {
        return;
    }
    let _ = thread::Builder::new()
        .name("dp-console-retry".to_string())
        .spawn(move || {
            let _reset_guard = AtomicFlagResetGuard(&CONSOLE_WARMUP_RETRY_ACTIVE);
            let child_pipe = get_console_child_pipe_name();
            for _ in 0..CONSOLE_WARMUP_RETRY_MAX_ATTEMPTS {
                thread::sleep(Duration::from_millis(CONSOLE_WARMUP_RETRY_INTERVAL_MS));
                let target_tab = CONSOLE_WARMUP_TARGET_TAB.load(Ordering::Acquire);
                let req = build_open_tab_ipc_payload(target_tab);
                if let Some(resp) = send_pipe_json(&child_pipe, &req, 120) {
                    if is_pipe_ok_alive_response(&resp) {
                        return;
                    }
                    if is_pipe_exiting_response(&resp) {
                        let _ = wait_exiting_then_spawn(target_tab, target_tab.max(0));
                        return;
                    }
                }
                if let Ok(mut st) = CONSOLE_SPAWN_STATE.lock() {
                    if !st.poll_child_alive() {
                        let _ = spawn_console_child_locked(&mut st, target_tab.max(0));
                        return;
                    }
                }
            }
        });
}

fn wait_exiting_then_spawn(pipe_tab: i32, spawn_tab: i32) -> bool {
    let child_pipe = get_console_child_pipe_name();
    let req = build_open_tab_ipc_payload(pipe_tab);
    let started = Instant::now();
    let mut first_wait = true;
    loop {
        let sleep_ms = if first_wait {
            first_wait = false;
            CONSOLE_EXITING_WAIT_INITIAL_MS
        } else {
            CONSOLE_EXITING_WAIT_STEP_MS
        };
        thread::sleep(Duration::from_millis(sleep_ms));

        let mut pipe_disconnected = false;
        match send_pipe_json(&child_pipe, &req, 50) {
            Some(resp) if is_pipe_ok_alive_response(&resp) => return true,
            Some(_) => {}
            None => pipe_disconnected = true,
        }

        if let Ok(mut st) = CONSOLE_SPAWN_STATE.lock() {
            if !st.poll_child_alive() {
                return spawn_console_child_locked(&mut st, spawn_tab);
            }
            let elapsed = started.elapsed().as_millis() as u64;
            if elapsed >= CONSOLE_EXITING_WAIT_MAX_MS
                || (pipe_disconnected && elapsed >= CONSOLE_EXITING_WAIT_INITIAL_MS + CONSOLE_EXITING_WAIT_STEP_MS)
            {
                st.child = None;
                st.last_spawn_ms = 0;
                return spawn_console_child_locked(&mut st, spawn_tab);
            }
        } else {
            return false;
        }
    }
}

fn spawn_console_host_with_debounce(pipe_tab: i32, spawn_tab: i32, pipe_said_exiting: bool) -> bool {
    let decision = {
        let Ok(mut st) = CONSOLE_SPAWN_STATE.lock() else {
            return false;
        };
        let dec = st.decide(now_epoch_ms(), pipe_said_exiting);
        if dec == ConsoleSpawnDecision::SpawnNow {
            return spawn_console_child_locked(&mut st, spawn_tab);
        }
        dec
    };

    match decision {
        ConsoleSpawnDecision::SpawnNow => true,
        ConsoleSpawnDecision::RetryWarmup => {
            start_console_warmup_retry_thread(pipe_tab);
            true
        }
        ConsoleSpawnDecision::WaitExitingThenSpawn => wait_exiting_then_spawn(pipe_tab, spawn_tab),
    }
}

fn open_or_restore_console_on_demand(pipe_tab: i32, spawn_tab: i32) -> bool {
    let child_pipe = get_console_child_pipe_name();
    let req = build_open_tab_ipc_payload(pipe_tab);
    let mut pipe_said_exiting = false;
    if let Some(resp) = send_pipe_json(&child_pipe, &req, 160) {
        if is_pipe_ok_alive_response(&resp) {
            return true;
        }
        if is_pipe_exiting_response(&resp) {
            pipe_said_exiting = true;
        }
    }
    spawn_console_host_with_debounce(pipe_tab, spawn_tab, pipe_said_exiting)
}

/// Locates sibling `DeskPilot.exe` / `deskpilot-console.exe` and opens the on-demand
/// `--console-host` process (or activates the already-open child console via `_Host` NamedPipe),
/// handling instant close-and-reopen races without false-debounce drops or double launches.
pub fn open_console_tab_on_demand(tab_index: i32) -> bool {
    let safe_tab = tab_index.clamp(0, 10);
    open_or_restore_console_on_demand(safe_tab, safe_tab)
}

/// Restores an already-running `--console-host` `MainWindow` via NamedPipe (`TabIndex = -1`,
/// keeping the active tab while restoring window visibility), or spawns a fresh
/// `--console-host` if the idle console process was already recycled/exited.
pub fn restore_console_window_on_demand() -> bool {
    open_or_restore_console_on_demand(-1, 0)
}

fn find_console_exe_from_dir(dir: &std::path::Path) -> Option<PathBuf> {
    let direct = dir.join("DeskPilot.exe");
    if direct.is_file() {
        return Some(direct);
    }
    let sibling_console = dir.join("deskpilot-console.exe");
    if sibling_console.is_file() {
        return Some(sibling_console);
    }
    // Development workspace fallback:
    // - `rust/target/<profile>/deps` -> `rust/target/<profile>/deskpilot-console.exe`
    // - `rust/target/<profile>` -> repo root `DeskPilot.exe` / `deskpilot-console.exe`
    if let Some(parent) = dir.parent() {
        let parent_console = parent.join("deskpilot-console.exe");
        if parent_console.is_file() {
            return Some(parent_console);
        }
    }
    if let Some(root) = dir.parent().and_then(|p| p.parent()).and_then(|p| p.parent()) {
        let root_direct = root.join("DeskPilot.exe");
        if root_direct.is_file() {
            return Some(root_direct);
        }
        let root_console = root.join("deskpilot-console.exe");
        if root_console.is_file() {
            return Some(root_console);
        }
    }
    None
}

pub fn find_console_exe() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    find_console_exe_from_dir(dir)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn parses_trigger_launchpad_clear_clipboard_and_query_hotkey_status() {
        let lp = parse_ipc_message(r#"{"Command":"TriggerLaunchpad","TabIndex":-1,"Action":"","Value":0}"#);
        assert_eq!(lp.command, "TriggerLaunchpad");
        assert_eq!(lp.value_f64(), Some(0.0));

        let cb_unpinned = parse_ipc_message(r#"{"Command":"ClearClipboardHistory","Action":"unpinned"}"#);
        assert_eq!(cb_unpinned.command, "ClearClipboardHistory");
        assert_eq!(cb_unpinned.action, "unpinned");

        let cb_all = parse_ipc_message(r#"{"Command":"ClearClipboardHistory","Action":"all"}"#);
        assert_eq!(cb_all.command, "ClearClipboardHistory");
        assert_eq!(cb_all.action, "all");

        let hk = parse_ipc_message(r#"{"Command":"QueryHotkeyStatus"}"#);
        assert_eq!(hk.command, "QueryHotkeyStatus");

        let report = HotkeyStatusReport {
            translate_registered: true,
            translate_error: String::new(),
            translate_hotkey: "Alt+Q".into(),
            radial_registered: true,
            radial_error: String::new(),
            radial_hotkey: "Alt+W".into(),
            clipboard_registered: false,
            clipboard_error: "快捷键 Alt+V 已被占用".into(),
            clipboard_hotkey: "Alt+V".into(),
            quick_search_registered: true,
            quick_search_error: String::new(),
            quick_search_hotkey: "Alt+D".into(),
            dock_registered: false,
        };
        let payload = report.to_payload_json();
        assert!(payload.contains("\"TranslateRegistered\":true"));
        assert!(payload.contains("\"RadialRegistered\":true"));
        assert!(payload.contains("\"ClipboardRegistered\":false"));
        assert!(payload.contains("\"QuickSearchRegistered\":true"));
        assert!(payload.contains("\"QuickSearchHotkey\":\"Alt+D\""));
        assert!(payload.contains("\"ClipboardError\":\"快捷键 Alt+V 已被占用\""));
    }

    #[test]
    fn preserves_live_dock_and_topbar_tilt_numeric_and_string_values() {
        let dock_num = parse_ipc_message(r#"{"Command":"LiveDock","Action":"tilt","Value":-14.5,"TabIndex":-1}"#);
        assert_eq!(dock_num.command, "LiveDock");
        assert_eq!(dock_num.action, "tilt");
        assert_eq!(dock_num.value, "-14.5");
        assert_eq!(parse_live_tilt_value(&dock_num), Some(-14.5));

        let top_num = parse_ipc_message(r#"{"Command":"LiveTopBar","Action":"tilt","Value":22,"TabIndex":-1}"#);
        assert_eq!(top_num.command, "LiveTopBar");
        assert_eq!(top_num.action, "tilt");
        assert_eq!(parse_live_tilt_value(&top_num), Some(22.0));

        let dock_str = parse_ipc_message(r#"{"Command":"LiveDock","Action":"tilt","Value":"18.25"}"#);
        assert_eq!(parse_live_tilt_value(&dock_str), Some(18.25));

        let clamped = parse_ipc_message(r#"{"Command":"LiveTopBar","Action":"tilt","Value":99.0}"#);
        assert_eq!(parse_live_tilt_value(&clamped), Some(45.0));

        let non_tilt = parse_ipc_message(r#"{"Command":"LiveDock","Action":"refresh","Value":12.0}"#);
        assert_eq!(parse_live_tilt_value(&non_tilt), None);
    }

    #[test]
    fn parses_and_clamps_live_spatial_updates_from_value_and_arg0() {
        assert_eq!(
            parse_live_spatial_update("max_angle", "30.0"),
            Some(LiveSpatialUpdate::MaxAngle(22.0))
        );
        assert_eq!(
            parse_live_spatial_update("max_angle", "-3.0"),
            Some(LiveSpatialUpdate::MaxAngle(0.0))
        );
        assert_eq!(
            parse_live_spatial_update("rim_intensity", "1.4"),
            Some(LiveSpatialUpdate::RimIntensity(1.0))
        );
        assert_eq!(
            parse_live_spatial_update("flat_center", "0.02"),
            Some(LiveSpatialUpdate::FlatCenterRatio(0.10))
        );
        assert_eq!(
            parse_live_spatial_update("hover_flatten_ratio", "0.85"),
            Some(LiveSpatialUpdate::HoverFlattenRatio(0.60))
        );
        assert_eq!(
            parse_live_spatial_update("icon_size", "12"),
            Some(LiveSpatialUpdate::IconSize(22))
        );
        assert_eq!(
            parse_live_spatial_update("icon_size", "40.0"),
            Some(LiveSpatialUpdate::IconSize(40))
        );
        assert_eq!(
            parse_live_spatial_update("icon_size", "88"),
            Some(LiveSpatialUpdate::IconSize(52))
        );
        assert_eq!(
            parse_live_spatial_update("label_font_size", "16.5"),
            Some(LiveSpatialUpdate::LabelFontSize(14.0))
        );
        assert_eq!(
            parse_live_spatial_update("corner_radius", "-5"),
            Some(LiveSpatialUpdate::CornerRadius(0))
        );
        assert_eq!(
            parse_live_spatial_update("corner_radius", "2"),
            Some(LiveSpatialUpdate::CornerRadius(2))
        );
        assert_eq!(
            parse_live_spatial_update("card_opacity", "0.20"),
            Some(LiveSpatialUpdate::CardOpacity(0.50))
        );
        assert_eq!(
            parse_live_spatial_update("magnetic_gap", "40"),
            Some(LiveSpatialUpdate::MagneticGapPx(24))
        );
        assert_eq!(
            parse_live_spatial_update("show_seams", "false"),
            Some(LiveSpatialUpdate::ShowMagneticSeams(false))
        );
        assert_eq!(
            parse_live_spatial_update("fold_enabled", "1"),
            Some(LiveSpatialUpdate::FoldEnabled(true))
        );
        assert_eq!(
            parse_live_spatial_update("hover_flatten", "off"),
            Some(LiveSpatialUpdate::HoverFlatten(false))
        );
        assert_eq!(
            parse_live_spatial_update("fold_mode", "TRIFOLD"),
            Some(LiveSpatialUpdate::FoldMode("trifold".to_string()))
        );
        assert_eq!(
            parse_live_spatial_update("fold_mode", "adaptive"),
            Some(LiveSpatialUpdate::FoldMode("adaptive".to_string()))
        );
        assert_eq!(parse_live_spatial_update("fold_mode", "unknown_mode"), None);
        assert_eq!(parse_live_spatial_update("max_angle", "NaN"), None);
        assert_eq!(parse_live_spatial_update("unknown_action", "10"), None);

        // C# NotifyLiveSpatial wire format: Value = double placeholder (0), Arg0 = string payload
        let msg_mode = parse_ipc_message(
            r#"{"Command":"LiveSpatial","Action":"fold_mode","Value":0,"Arg0":"trifold"}"#,
        );
        assert_eq!(
            parse_live_spatial_message(&msg_mode),
            Some(LiveSpatialUpdate::FoldMode("trifold".to_string()))
        );

        let msg_bool = parse_ipc_message(
            r#"{"Command":"LiveSpatial","Action":"fold_enabled","Value":0,"Arg0":"true"}"#,
        );
        assert_eq!(
            parse_live_spatial_message(&msg_bool),
            Some(LiveSpatialUpdate::FoldEnabled(true))
        );

        let msg_bool_false = parse_ipc_message(
            r#"{"Command":"LiveSpatial","Action":"show_seams","Value":0,"Arg0":"false"}"#,
        );
        assert_eq!(
            parse_live_spatial_message(&msg_bool_false),
            Some(LiveSpatialUpdate::ShowMagneticSeams(false))
        );

        assert_eq!(
            parse_live_spatial_update("corner_radius", "0"),
            Some(LiveSpatialUpdate::CornerRadius(0))
        );
        assert_eq!(
            parse_live_spatial_update("show_headers", "true"),
            Some(LiveSpatialUpdate::ShowCardHeaders(true))
        );
        assert_eq!(
            parse_live_spatial_update("show_headers", "1"),
            Some(LiveSpatialUpdate::ShowCardHeaders(true))
        );
        assert_eq!(
            parse_live_spatial_update("show_headers", "false"),
            Some(LiveSpatialUpdate::ShowCardHeaders(false))
        );
        assert_eq!(
            parse_live_spatial_update("show_headers", "0"),
            Some(LiveSpatialUpdate::ShowCardHeaders(false))
        );
        let msg_headers_off = parse_ipc_message(
            r#"{"Command":"LiveSpatial","Action":"show_headers","Value":0,"Arg0":"false"}"#,
        );
        assert_eq!(
            parse_live_spatial_message(&msg_headers_off),
            Some(LiveSpatialUpdate::ShowCardHeaders(false))
        );

        // Numeric action with both Value and Arg0, and numeric action with only Value
        let msg_both = parse_ipc_message(
            r#"{"Command":"LiveSpatial","Action":"max_angle","Value":15.5,"Arg0":"15.5"}"#,
        );
        assert_eq!(
            parse_live_spatial_message(&msg_both),
            Some(LiveSpatialUpdate::MaxAngle(15.5))
        );

        let msg_val_only = parse_ipc_message(
            r#"{"Command":"LiveSpatial","Action":"card_opacity","Value":0.82}"#,
        );
        assert_eq!(
            parse_live_spatial_message(&msg_val_only),
            Some(LiveSpatialUpdate::CardOpacity(0.82))
        );

        // Invalid Arg0 with placeholder Value=0 for fold_mode must return None
        let msg_bad_mode = parse_ipc_message(
            r#"{"Command":"LiveSpatial","Action":"fold_mode","Value":0,"Arg0":"bogus"}"#,
        );
        assert_eq!(parse_live_spatial_message(&msg_bad_mode), None);
    }

    #[test]
    fn builds_native_wallpaper_stats_and_reverse_refresh_payloads() {
        let stats = build_native_wallpaper_stats_json(
            true,
            false,
            "",
            "shinkai_starry",
            "DeskPilot Pure-Rust OpenGL 4K Engine (60 FPS)",
            60.0,
            "",
        );
        assert!(stats.contains("\"IsRunning\":true"));
        assert!(stats.contains("\"IsPaused\":false"));
        assert!(stats.contains("\"RendererInfo\":\"DeskPilot Pure-Rust OpenGL 4K Engine (60 FPS)\""));
        assert!(stats.contains("\"ActualFps\":60.0"));
        assert!(stats.contains("\"ActiveId\":\"shinkai_starry\""));

        let r_zones = build_console_host_refresh_payload("zones");
        assert!(r_zones.contains("\"Command\":\"RefreshTab\""));
        assert!(r_zones.contains("\"TabIndex\":0"));

        let r_dock = build_console_host_refresh_payload("dock");
        assert!(r_dock.contains("\"Command\":\"RefreshTab\""));
        assert!(r_dock.contains("\"TabIndex\":4"));

        let r_wp = build_console_host_refresh_payload("wallpaper");
        assert!(r_wp.contains("\"Command\":\"RefreshTab\""));
        assert!(r_wp.contains("\"TabIndex\":7"));

        let r_tr = build_console_host_refresh_payload("translate");
        assert!(r_tr.contains("\"Command\":\"RefreshTab\""));
        assert!(r_tr.contains("\"TabIndex\":8"));

        let r_watch = build_console_host_refresh_payload("auto_archive");
        assert!(r_watch.contains("\"Command\":\"NotifyDesktopChanged\""));

        let restore_payload = build_open_tab_ipc_payload(-1);
        assert_eq!(restore_payload, "{\"Command\":\"OpenTab\",\"TabIndex\":-1}\n");
        let parsed_restore = parse_ipc_message(&restore_payload);
        assert_eq!(parsed_restore.command, "OpenTab");
        assert_eq!(parsed_restore.tab_index, -1);

        let tab10_payload = build_open_tab_ipc_payload(10);
        assert_eq!(tab10_payload, "{\"Command\":\"OpenTab\",\"TabIndex\":10}\n");

        let clamped_tab = build_open_tab_ipc_payload(99);
        assert_eq!(clamped_tab, "{\"Command\":\"OpenTab\",\"TabIndex\":10}\n");

        assert_eq!(resolve_refresh_tab_index("10"), Some(10));
        assert_eq!(resolve_refresh_tab_index("11"), None);
        assert_eq!(resolve_refresh_tab_index("-1"), None);
        let r_tab10 = build_console_host_refresh_payload("10");
        assert!(r_tab10.contains("\"Command\":\"RefreshTab\""));
        assert!(r_tab10.contains("\"TabIndex\":10"));

        for reason in ["beauty", "dock", "topbar", "widgets", "widget", "island", "organizer", "4"] {
            assert!(
                reason_affects_desktop_layout(reason),
                "expected {reason} to also refresh ZonesMap Tab 0"
            );
        }
        for reason in ["zones", "wallpaper", "translate", "0", "7"] {
            assert!(!reason_affects_desktop_layout(reason));
        }
    }

    #[test]
    fn find_console_exe_prefers_deskpilot_then_rust_console_then_dev_fallback() {
        let base = std::env::temp_dir().join(format!("dp_ipc_find_console_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let exe_dir = base.join("rust").join("target").join("release");
        std::fs::create_dir_all(&exe_dir).unwrap();

        // 1. Empty workspace -> None
        assert_eq!(find_console_exe_from_dir(&exe_dir), None);

        // 2. Repo-root DeskPilot.exe fallback
        let root_dp = base.join("DeskPilot.exe");
        std::fs::write(&root_dp, b"ROOT_DP").unwrap();
        assert_eq!(find_console_exe_from_dir(&exe_dir), Some(root_dp.clone()));

        // 3. Sibling deskpilot-console.exe beats repo-root fallback
        let sibling_console = exe_dir.join("deskpilot-console.exe");
        std::fs::write(&sibling_console, b"RUST_CONSOLE").unwrap();
        assert_eq!(find_console_exe_from_dir(&exe_dir), Some(sibling_console));

        // 4. Sibling DeskPilot.exe beats sibling deskpilot-console.exe
        let sibling_dp = exe_dir.join("DeskPilot.exe");
        std::fs::write(&sibling_dp, b"SIBLING_DP").unwrap();
        assert_eq!(find_console_exe_from_dir(&exe_dir), Some(sibling_dp));

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn roundtrips_new_commands_over_live_named_pipe() {
        let pipe = format!("DeskPilot_IpcWave3B_Test_{}", std::process::id());
        let stop = Arc::new(AtomicBool::new(false));
        let handler = Arc::new(|msg: IpcMessage| {
            if msg.command.eq_ignore_ascii_case("TriggerLaunchpad") {
                return IpcResponse::ok("launchpad");
            }
            if msg.command.eq_ignore_ascii_case("ClearClipboardHistory") {
                return IpcResponse::ok(if msg.action.eq_ignore_ascii_case("all") {
                    "cleared_all"
                } else {
                    "cleared_unpinned"
                });
            }
            if msg.command.eq_ignore_ascii_case("QueryHotkeyStatus") {
                let rep = HotkeyStatusReport {
                    translate_registered: true,
                    translate_hotkey: "Alt+Q".into(),
                    radial_registered: true,
                    radial_hotkey: "Alt+W".into(),
                    clipboard_registered: true,
                    clipboard_hotkey: "Alt+V".into(),
                    quick_search_registered: true,
                    quick_search_hotkey: "Alt+D".into(),
                    ..Default::default()
                };
                return IpcResponse {
                    ok: true,
                    message: "hotkeys".into(),
                    payload_json: rep.to_payload_json(),
                };
            }
            if msg.command.eq_ignore_ascii_case("LiveDock") || msg.command.eq_ignore_ascii_case("LiveTopBar") {
                if let Some(deg) = parse_live_tilt_value(&msg) {
                    return IpcResponse::ok(&format!("tilt:{:.1}", deg));
                }
            }
            IpcResponse::ok("ack")
        });
        let srv = start_pipe_server(pipe.clone(), Arc::clone(&stop), handler);
        thread::sleep(Duration::from_millis(40));

        let r_lp = send_pipe_json(&pipe, "{\"Command\":\"TriggerLaunchpad\"}\n", 500).unwrap();
        assert!(r_lp.contains("\"Ok\":true") && r_lp.contains("launchpad"));

        let r_cb = send_pipe_json(&pipe, "{\"Command\":\"ClearClipboardHistory\",\"Action\":\"all\"}\n", 500).unwrap();
        assert!(r_cb.contains("\"Ok\":true") && r_cb.contains("cleared_all"));

        let r_hk = send_pipe_json(&pipe, "{\"Command\":\"QueryHotkeyStatus\"}\n", 500).unwrap();
        assert!(r_hk.contains("\"Ok\":true") && r_hk.contains("QuickSearchRegistered") && r_hk.contains("Alt+D"));

        let r_dock = send_pipe_json(&pipe, "{\"Command\":\"LiveDock\",\"Action\":\"tilt\",\"Value\":-12.5}\n", 500).unwrap();
        assert!(r_dock.contains("\"Ok\":true") && r_dock.contains("tilt:-12.5"));

        let r_top = send_pipe_json(&pipe, "{\"Command\":\"LiveTopBar\",\"Action\":\"tilt\",\"Value\":9.5}\n", 500).unwrap();
        assert!(r_top.contains("\"Ok\":true") && r_top.contains("tilt:9.5"));

        stop.store(true, Ordering::Relaxed);
        let _ = send_pipe_json(&pipe, "{\"Command\":\"Ping\"}\n", 100);
        let _ = srv.join();
    }

    #[test]
    fn console_spawn_state_allows_instant_reopen_after_prior_child_exits() {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;

        // 1. Short-lived process exits immediately: even 100ms after last_spawn_ms (well inside
        //    the old 3000ms debounce window), decide() must clear debounce and return SpawnNow.
        let mut quick_child = Command::new("cmd.exe")
            .args(["/C", "exit", "0"])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .expect("spawn short-lived cmd.exe");
        let _ = quick_child.wait();

        let base_ms = 1_700_000_000_000u64;
        let mut st = ConsoleSpawnState {
            child: Some(quick_child),
            last_spawn_ms: base_ms,
        };
        assert_eq!(st.decide(base_ms + 100, false), ConsoleSpawnDecision::SpawnNow);
        assert!(st.child.is_none());
        assert_eq!(st.last_spawn_ms, 0);

        // 2. Alive child spawned <2000ms ago -> RetryWarmup (no double launch); once elapsed
        //    >=2000ms or pipe says "exiting" -> WaitExitingThenSpawn; once killed & exited -> SpawnNow.
        let alive_child = Command::new("cmd.exe")
            .args(["/C", "ping", "-n", "6", "127.0.0.1", ">nul"])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .expect("spawn temporary alive cmd.exe");
        st.child = Some(alive_child);
        st.last_spawn_ms = base_ms;

        assert_eq!(st.decide(base_ms + 250, false), ConsoleSpawnDecision::RetryWarmup);
        assert_eq!(
            st.decide(base_ms + 250, true),
            ConsoleSpawnDecision::WaitExitingThenSpawn
        );
        assert_eq!(
            st.decide(base_ms + 2500, true),
            ConsoleSpawnDecision::WaitExitingThenSpawn
        );

        if let Some(ch) = st.child.as_mut() {
            let _ = ch.kill();
            let _ = ch.wait();
        }
        assert_eq!(st.decide(base_ms + 300, false), ConsoleSpawnDecision::SpawnNow);
        assert!(st.child.is_none());
        assert_eq!(st.last_spawn_ms, 0);

        // 3. Verify response classification helpers
        assert!(is_pipe_ok_alive_response(r#"{"Ok":true,"Message":"opened"}"#));
        assert!(!is_pipe_ok_alive_response(r#"{"Ok":false,"Message":"exiting"}"#));
        assert!(!is_pipe_ok_alive_response(r#"{"Ok":true,"Message":"exiting"}"#));
        assert!(is_pipe_exiting_response(r#"{"Ok":false,"Message":"Exiting"}"#));
        assert!(!is_pipe_exiting_response(r#"{"Ok":true,"Message":"opened"}"#));
    }

    #[test]
    fn builds_desktop_layout_snapshot_json_with_dip_conversion_and_escaping() {
        use crate::config::DesktopGridMetrics;
        use crate::desktop_layout::{DesktopObstacle, RectF, SurfaceKind};

        let metrics = DesktopGridMetrics {
            work_left: 150,
            work_top: 60,
            work_w: 2880,
            work_h: 1560,
            screen_w: 3030,
            screen_h: 1620,
            dpi_scale_x: 1.5,
            dpi_scale_y: 1.5,
            ..DesktopGridMetrics::default()
        };
        let obstacles = vec![
            DesktopObstacle {
                id: "zone:\"A\\1\"".into(),
                kind: SurfaceKind::SpatialZone,
                rect: RectF::new(300.0, 135.0, 450.0, 300.0),
            },
            DesktopObstacle {
                id: "tile:notes".into(),
                kind: SurfaceKind::SingleTile,
                rect: RectF::new(150.0, 60.0, 102.0, 102.0),
            },
            DesktopObstacle {
                id: "widget:clock".into(),
                kind: SurfaceKind::BuiltinWidget,
                rect: RectF::new(900.0, 210.0, 225.0, 150.0),
            },
            DesktopObstacle {
                id: "custom:pomodoro".into(),
                kind: SurfaceKind::CustomWidget,
                rect: RectF::new(1200.0, 360.0, 300.0, 225.0),
            },
            DesktopObstacle {
                id: "system:floating_dock".into(),
                kind: SurfaceKind::SystemReserved,
                rect: RectF::new(1050.0, 1470.0, 900.0, 120.0),
            },
        ];

        let json = build_desktop_layout_snapshot_json(&metrics, &obstacles);
        assert!(json.contains("\"WorkLeft\":100.0"));
        assert!(json.contains("\"WorkTop\":40.0"));
        assert!(json.contains("\"WorkWidth\":1920.0"));
        assert!(json.contains("\"WorkHeight\":1040.0"));
        assert!(json.contains("\"DpiX\":1.50"));
        assert!(json.contains("\"DpiY\":1.50"));
        // Escaped ID & exact DIP conversion relative to (work_left=150, work_top=60)
        assert!(json.contains(r#"{"Id":"zone:\"A\\1\"","Kind":"spatial_zone","X":100.0,"Y":50.0,"W":300.0,"H":200.0}"#));
        assert!(json.contains(r#"{"Id":"tile:notes","Kind":"single_tile","X":0.0,"Y":0.0,"W":68.0,"H":68.0}"#));
        assert!(json.contains(r#"{"Id":"widget:clock","Kind":"builtin_widget","X":500.0,"Y":100.0,"W":150.0,"H":100.0}"#));
        assert!(json.contains(r#"{"Id":"custom:pomodoro","Kind":"custom_widget","X":700.0,"Y":200.0,"W":200.0,"H":150.0}"#));
        assert!(json.contains(r#"{"Id":"system:floating_dock","Kind":"system_reserved","X":600.0,"Y":940.0,"W":600.0,"H":80.0}"#));

        // Zero / sub-0.5 DPI guard clamps safely to 0.5 without division by zero or NaN
        let zero_dpi = DesktopGridMetrics {
            work_left: 0,
            work_top: 0,
            work_w: 1000,
            work_h: 500,
            dpi_scale_x: 0.0,
            dpi_scale_y: -1.0,
            ..DesktopGridMetrics::default()
        };
        let guard_json = build_desktop_layout_snapshot_json(
            &zero_dpi,
            &[DesktopObstacle {
                id: "z0".into(),
                kind: SurfaceKind::SpatialZone,
                rect: RectF::new(50.0, 25.0, 100.0, 80.0),
            }],
        );
        assert!(guard_json.contains("\"DpiX\":0.50"));
        assert!(guard_json.contains("\"DpiY\":0.50"));
        assert!(guard_json.contains(r#"{"Id":"z0","Kind":"spatial_zone","X":100.0,"Y":50.0,"W":200.0,"H":160.0}"#));
    }
}
