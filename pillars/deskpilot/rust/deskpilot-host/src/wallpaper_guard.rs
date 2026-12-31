//! Pure-Rust Wallpaper Auto-Restore & Crash-Proof Supervisor for `deskpilot-host`.
//!
//! Ensures live wallpapers (`deskpilot-wallpaper.exe`) survive cold boots, installer upgrades,
//! and transient GPU/driver exits without ever polling in a hot loop or fighting the on-demand
//! `.NET 8 --console-host` settings window:
//! - Reads `%AppData%\DeskPilot\config.json` (`NativeWallpaper`) and `<install_dir>\DeskPilotRuntime\Renderer\config.json`
//!   (`selectedwallpapers.Monitor0.file`) to build exact `deskpilot-wallpaper.exe` launch arguments.
//! - Spawns with `CREATE_NO_WINDOW`, `--parent-pid <self_pid>`, and shared stop event `DeskPilot_RustWpStop_Active`.
//! - Monitors child exit cleanly; if the user switched wallpaper via Console (a new `deskpilot-wallpaper.exe`
//!   is running) or requested stop, yields immediately; if it crashed unexpectedly, auto-restarts with backoff.

use std::fs;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, EVENT_MODIFY_STATE, OpenEventW, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, ResetEvent, SetEvent, TerminateProcess,
    WaitForSingleObject,
};

use crate::config::default_config_path;
use crate::custom_widget::{JsonVal, parse_json_val};
use crate::desktop::to_wide_z;

pub const SHARED_WP_STOP_EVENT: &str = "DeskPilot_RustWpStop_Active";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Persistent RAII owner of a Windows manual-reset named kernel event
/// (`DeskPilot_RustWpStop_Active`). Keeping this handle open for the entire
/// lifetime of `WallpaperSupervisorHandle` prevents the OS kernel from
/// destroying the event object immediately after `CreateEventW` + `ResetEvent`.
struct SharedStopEventGuard {
    handle: HANDLE,
}

// SAFETY: Win32 kernel event handles are thread-safe for SetEvent/ResetEvent/WaitForSingleObject
// and closed once on Drop.
unsafe impl Send for SharedStopEventGuard {}
unsafe impl Sync for SharedStopEventGuard {}

impl SharedStopEventGuard {
    fn create_named(name: &str) -> Option<Self> {
        let name_w = to_wide_z(name);
        let h = unsafe { CreateEventW(std::ptr::null(), 1, 0, name_w.as_ptr()) };
        if h.is_null() {
            None
        } else {
            Some(Self { handle: h })
        }
    }

    fn signal(&self) {
        if !self.handle.is_null() {
            unsafe {
                let _ = SetEvent(self.handle);
            }
        }
    }

    fn reset(&self) {
        if !self.handle.is_null() {
            unsafe {
                let _ = ResetEvent(self.handle);
            }
        }
    }

    #[cfg(test)]
    fn is_signaled(&self) -> bool {
        if self.handle.is_null() {
            return false;
        }
        unsafe { WaitForSingleObject(self.handle, 0) == WAIT_OBJECT_0 }
    }
}

impl Drop for SharedStopEventGuard {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                CloseHandle(self.handle);
            }
            self.handle = std::ptr::null_mut();
        }
    }
}

/// Returns `true` if a `deskpilot-wallpaper.exe` command line belongs to a headless probe,
/// offscreen render, or synthetic-host short-lived process that must NEVER be stopped/killed.
pub(crate) fn is_probe_or_oneshot_cmdline(cmdline: &str) -> bool {
    cmdline.split_whitespace().any(|tok| {
        let lower = tok.trim_matches('"').to_ascii_lowercase();
        lower.starts_with("--check-")
            || lower == "--render-out"
            || lower == "--out"
            || lower == "--synthetic"
            || lower == "--synthetic-host"
    })
}

fn query_process_command_line(process_handle: HANDLE) -> Option<String> {
    #[repr(C)]
    struct UnicodeString {
        length: u16,
        maximum_length: u16,
        buffer: *const u16,
    }
    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtQueryInformationProcess(
            process_handle: HANDLE,
            process_information_class: u32,
            process_information: *mut core::ffi::c_void,
            process_information_length: u32,
            return_length: *mut u32,
        ) -> i32;
    }
    const PROCESS_COMMAND_LINE_INFORMATION: u32 = 60;
    const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004u32 as i32;
    const STATUS_BUFFER_TOO_SMALL: i32 = 0xC000_0023u32 as i32;
    const STATUS_BUFFER_OVERFLOW: i32 = 0x8000_0005u32 as i32;

    if process_handle.is_null() {
        return None;
    }
    let mut words = vec![0u64; 256];
    let mut ret_len: u32 = 0;
    let mut status = unsafe {
        NtQueryInformationProcess(
            process_handle,
            PROCESS_COMMAND_LINE_INFORMATION,
            words.as_mut_ptr().cast(),
            (words.len() * core::mem::size_of::<u64>()) as u32,
            &mut ret_len,
        )
    };
    if matches!(
        status,
        STATUS_INFO_LENGTH_MISMATCH | STATUS_BUFFER_TOO_SMALL | STATUS_BUFFER_OVERFLOW
    ) && ret_len > 0
        && (ret_len as usize) <= 128 * 1024
    {
        words.resize((ret_len as usize).div_ceil(core::mem::size_of::<u64>()), 0);
        status = unsafe {
            NtQueryInformationProcess(
                process_handle,
                PROCESS_COMMAND_LINE_INFORMATION,
                words.as_mut_ptr().cast(),
                (words.len() * core::mem::size_of::<u64>()) as u32,
                &mut ret_len,
            )
        };
    }
    if status < 0 {
        return None;
    }
    let byte_len = words.len() * core::mem::size_of::<u64>();
    if byte_len < core::mem::size_of::<UnicodeString>() {
        return None;
    }
    let buf_start = words.as_ptr() as usize;
    let buf_end = buf_start.checked_add(byte_len)?;
    let us = unsafe { &*(words.as_ptr().cast::<UnicodeString>()) };
    if us.buffer.is_null() || us.length == 0 {
        return Some(String::new());
    }
    let str_start = us.buffer as usize;
    let str_bytes = usize::from(us.length);
    let str_end = str_start.checked_add(str_bytes)?;
    if str_start < buf_start || str_end > buf_end || (str_start & 1) != 0 {
        return None;
    }
    let utf16_len = str_bytes / 2;
    let slice = unsafe { core::slice::from_raw_parts(us.buffer, utf16_len) };
    Some(String::from_utf16_lossy(slice))
}

/// Enumerates PIDs of all currently running non-probe, resident `deskpilot-wallpaper.exe` processes.
fn find_resident_wallpaper_pids() -> Vec<u32> {
    let mut pids = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE || snap.is_null() {
            return pids;
        }
        let mut pe: PROCESSENTRY32W = core::mem::zeroed();
        pe.dwSize = core::mem::size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(snap, &mut pe) != 0 {
            loop {
                let len = pe.szExeFile.iter().position(|&c| c == 0).unwrap_or(0);
                let name = String::from_utf16_lossy(&pe.szExeFile[..len]);
                if name.eq_ignore_ascii_case("deskpilot-wallpaper.exe") {
                    let pid = pe.th32ProcessID;
                    let query_h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
                    if !query_h.is_null() {
                        if let Some(cmdline) = query_process_command_line(query_h)
                            && !is_probe_or_oneshot_cmdline(&cmdline)
                        {
                            pids.push(pid);
                        }
                        CloseHandle(query_h);
                    }
                }
                if Process32NextW(snap, &mut pe) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
    }
    pids
}

/// Returns `true` if any resident (non-probe) `deskpilot-wallpaper.exe` process is currently alive.
pub fn is_wallpaper_process_running() -> bool {
    !find_resident_wallpaper_pids().is_empty()
}

pub fn signal_shared_wallpaper_stop() {
    let name_w = to_wide_z(SHARED_WP_STOP_EVENT);
    unsafe {
        let h = OpenEventW(EVENT_MODIFY_STATE, 0, name_w.as_ptr());
        if !h.is_null() {
            let _ = SetEvent(h);
            CloseHandle(h);
        }
    }
}

fn signal_stop_event(stop_event: Option<&SharedStopEventGuard>) {
    if let Some(ev) = stop_event {
        ev.signal();
    } else {
        signal_shared_wallpaper_stop();
    }
}

fn reset_stop_event(stop_event: Option<&SharedStopEventGuard>) {
    if let Some(ev) = stop_event {
        ev.reset();
    } else {
        let name_w = to_wide_z(SHARED_WP_STOP_EVENT);
        unsafe {
            let h = OpenEventW(EVENT_MODIFY_STATE, 0, name_w.as_ptr());
            if !h.is_null() {
                let _ = ResetEvent(h);
                CloseHandle(h);
            }
        }
    }
}

fn find_host_dir() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
}

fn find_wallpaper_exe(host_dir: &Path) -> Option<PathBuf> {
    let direct = host_dir.join("deskpilot-wallpaper.exe");
    if direct.is_file() {
        return Some(direct);
    }
    None
}

fn find_we_assets_dir(host_dir: &Path) -> Option<PathBuf> {
    let candidates = [
        host_dir.join("DeskPilotRuntime").join("Renderer").join("assets"),
        host_dir.join("assets"),
    ];
    for c in candidates {
        if c.join("shaders").is_dir() && c.join("materials").is_dir() {
            return Some(c);
        }
    }
    None
}

struct RendererSavedPrefs {
    active_file: Option<String>,
    fps: i32,
    volume: i32,
    video_audio_output: bool,
    high_perf_gpu: bool,
    low_priority: bool,
    high_precision_timer: bool,
    pause_occluded: bool,
    free_vram: bool,
    render_scale: u8,
    bloom_enabled: bool,
    shadow_tile_dim: u32,
    reflections_enabled: bool,
    ssao_enabled: bool,
}

impl Default for RendererSavedPrefs {
    fn default() -> Self {
        Self {
            active_file: None,
            fps: 60,
            volume: 100,
            video_audio_output: true,
            high_perf_gpu: true,
            low_priority: false,
            high_precision_timer: true,
            pause_occluded: true,
            free_vram: false,
            render_scale: 100,
            bloom_enabled: true,
            shadow_tile_dim: 1024,
            reflections_enabled: true,
            ssao_enabled: true,
        }
    }
}

fn extract_renderer_saved_prefs(renderer_cfg: &JsonVal) -> RendererSavedPrefs {
    let mut prefs = RendererSavedPrefs::default();

    let JsonVal::Obj(entries) = renderer_cfg else {
        return prefs;
    };

    for (k, v) in entries {
        if k.starts_with('?') || k.eq_ignore_ascii_case("version") || k.eq_ignore_ascii_case("wproperties") {
            continue;
        }
        let Some(general) = v.get("general") else {
            continue;
        };
        if let Some(user) = general.get("user") {
            if let Some(f) = user.get("fps").and_then(JsonVal::as_f64) {
                let fi = f.round() as i32;
                if (10..=240).contains(&fi) {
                    prefs.fps = fi;
                }
            }
            if let Some(vol) = user
                .get("wallpapervolume")
                .or_else(|| user.get("audioinputvolume"))
                .and_then(JsonVal::as_f64)
            {
                prefs.volume = (vol.round() as i32).clamp(0, 100);
            }
            if let Some(vao) = user.get("videoaudiooutput").and_then(JsonVal::as_bool) {
                prefs.video_audio_output = vao;
            }
            if let Some(gpu) = user.get("gpupreference").and_then(JsonVal::as_str) {
                prefs.high_perf_gpu = !gpu.trim().eq_ignore_ascii_case("lowpower");
            }
            if let Some(prio) = user.get("processpriority").and_then(JsonVal::as_str) {
                let p = prio.trim().to_ascii_lowercase();
                prefs.low_priority = p == "belownormal" || p == "low";
            }
            if let Some(hpt) = user.get("highprecisiontimer").and_then(JsonVal::as_bool) {
                prefs.high_precision_timer = hpt;
            }
            if let Some(pv) = user.get("pausevram").and_then(JsonVal::as_bool) {
                prefs.free_vram = pv;
            }
            if let Some(po) = user.get("pauseonoccluded").and_then(JsonVal::as_bool) {
                prefs.pause_occluded = po;
            } else if let Some(pf) = user.get("playbackfullscreen").and_then(JsonVal::as_str) {
                prefs.pause_occluded = !pf.eq_ignore_ascii_case("run");
            }
            let mut scale = user
                .get("renderscale")
                .and_then(JsonVal::as_f64)
                .map(|s| s.round() as i32)
                .unwrap_or(100);
            if let Some(res) = user.get("resolution").and_then(JsonVal::as_str) {
                if res.trim().eq_ignore_ascii_case("half") && scale > 65 {
                    scale = 60;
                }
            }
            prefs.render_scale = scale.clamp(50, 100) as u8;

            if let Some(pp) = user.get("postprocessing").and_then(JsonVal::as_str) {
                let p = pp.trim().to_ascii_lowercase();
                prefs.bloom_enabled = p != "disabled" && p != "off" && p != "0";
            }
            if let Some(sh) = user.get("shadows").and_then(JsonVal::as_str) {
                let s = sh.trim().to_ascii_lowercase();
                prefs.shadow_tile_dim = if s == "disabled" || s == "off" {
                    0
                } else if s == "low" || s == "medium" {
                    512
                } else {
                    1024
                };
            }
            if let Some(refl) = user.get("reflection").and_then(JsonVal::as_bool) {
                prefs.reflections_enabled = refl;
            }
            if let Some(volu) = user.get("volumetrics").and_then(JsonVal::as_str) {
                let vl = volu.trim().to_ascii_lowercase();
                prefs.ssao_enabled = vl != "disabled" && vl != "off" && vl != "0";
            }
        }
        if let Some(file_str) = general
            .get("wallpaperconfig")
            .and_then(|wc| wc.get("selectedwallpapers"))
            .and_then(|sw| sw.get("Monitor0"))
            .and_then(|m0| m0.get("file"))
            .and_then(JsonVal::as_str)
        {
            let trimmed = file_str.trim();
            if !trimmed.is_empty() {
                prefs.active_file = Some(trimmed.to_string());
                break;
            }
        }
    }

    prefs
}

/// Resolves exact `deskpilot-wallpaper.exe` CLI args from saved DeskPilot & Renderer configs.
pub fn resolve_saved_wallpaper_launch_args(
    host_dir: &Path,
    host_cfg_json: &str,
    renderer_cfg_json: Option<&str>,
    self_pid: u32,
) -> Option<Vec<String>> {
    let host_val = parse_json_val(host_cfg_json);
    let glass_quality = host_val
        .as_ref()
        .and_then(|v| v.get("GlassBackdropQuality"))
        .and_then(JsonVal::as_str)
        .unwrap_or("balanced");
    let (glass_max_w, glass_max_h) = crate::config::glass_backdrop_dims_for_quality(glass_quality);
    let glass_max_size_arg = format!("{}x{}", glass_max_w, glass_max_h);
    let nw = host_val.as_ref().and_then(|v| v.get("NativeWallpaper"));
    let native_enabled = nw
        .and_then(|n| n.get("Enabled"))
        .and_then(JsonVal::as_bool)
        .unwrap_or(false);
    let suppress_we = nw
        .and_then(|n| n.get("SuppressWeAutoRestore"))
        .and_then(JsonVal::as_bool)
        .unwrap_or(false);
    let native_fps = nw
        .and_then(|n| n.get("TargetFps"))
        .and_then(JsonVal::as_f64)
        .map(|f| (f.round() as i32).clamp(15, 144))
        .unwrap_or(30);
    let native_pause = nw
        .and_then(|n| n.get("PauseOnOccluded").or_else(|| n.get("PauseOnFullscreen")))
        .and_then(JsonVal::as_bool)
        .unwrap_or(true);

    // Path A: Built-in pure-Rust OpenGL shader pack
    if native_enabled {
        let wp_id = nw
            .and_then(|n| n.get("ActiveWallpaperId").or_else(|| n.get("WallpaperId")))
            .and_then(JsonVal::as_str)
            .unwrap_or("")
            .trim();
        if !wp_id.is_empty() {
            let mut candidates = vec![
                host_dir.join("DeskPilotRuntime").join("NativeWallpapers").join(wp_id),
                host_dir.join("wallpapers").join(wp_id),
            ];
            if let Some(appdata) = std::env::var_os("APPDATA") {
                candidates.push(PathBuf::from(appdata).join("DeskPilot").join("wallpapers").join(wp_id));
            }
            if let Some(pack_dir) = candidates.into_iter().find(|p| p.is_dir()) {
                return Some(vec![
                    "--pack".into(),
                    pack_dir.to_string_lossy().into_owned(),
                    "--fps".into(),
                    native_fps.to_string(),
                    "--parent-pid".into(),
                    self_pid.to_string(),
                    "--stop-event".into(),
                    SHARED_WP_STOP_EVENT.into(),
                    "--glass-max-size".into(),
                    glass_max_size_arg,
                    if native_pause { "--pause-occluded" } else { "--no-pause-occluded" }.into(),
                ]);
            }
        }
        return None;
    }

    // Path B: Saved Wallpaper Engine Scene / Video / Web / App wallpaper
    if suppress_we {
        return None;
    }
    let r_json = renderer_cfg_json?;
    let r_val = parse_json_val(r_json)?;
    let prefs = extract_renderer_saved_prefs(&r_val);
    let active_file = prefs.active_file?;
    let active_path = PathBuf::from(&active_file);
    if !active_path.exists() {
        return None;
    }

    let mut kind = "scene".to_string();
    let mut target = active_path.clone();
    let mut props_path: Option<PathBuf> = None;

    let file_name_lower = active_path
        .file_name()
        .and_then(|n| n.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    if file_name_lower == "project.json" && active_path.is_file() {
        let project_dir = active_path.parent()?.to_path_buf();
        props_path = Some(active_path.clone());
        let proj_raw = fs::read_to_string(&active_path).ok()?;
        if let Some(pv) = parse_json_val(&proj_raw) {
            if let Some(t) = pv.get("type").and_then(JsonVal::as_str) {
                kind = t.trim().to_ascii_lowercase();
            }
            let content_rel = pv.get("file").and_then(JsonVal::as_str).unwrap_or("").trim();
            if kind == "scene" {
                target = project_dir;
            } else if !content_rel.is_empty() {
                target = project_dir.join(content_rel);
            } else {
                target = project_dir;
            }
        } else {
            target = project_dir;
        }
    } else {
        let ext = active_path
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();
        kind = match ext.as_str() {
            "mp4" | "webm" | "mkv" | "mov" | "avi" | "wmv" | "gif" | "jpg" | "jpeg" | "png" => {
                "video".into()
            }
            "html" | "htm" => "web".into(),
            "exe" => "application".into(),
            _ => "scene".into(),
        };
    }

    if !target.exists() {
        return None;
    }

    let mut args: Vec<String> = Vec::with_capacity(28);
    let is_scene = !matches!(kind.as_str(), "video" | "web" | "application" | "app");
    let is_video = kind.as_str() == "video";
    match kind.as_str() {
        "video" => {
            args.push("--video".into());
            args.push(target.to_string_lossy().into_owned());
            args.push("--fit".into());
            args.push("cover".into());
        }
        "web" => {
            args.push("--web".into());
            args.push(target.to_string_lossy().into_owned());
            if let Some(pp) = props_path {
                args.push("--props".into());
                args.push(pp.to_string_lossy().into_owned());
            }
        }
        "application" | "app" => {
            args.push("--app".into());
            args.push(target.to_string_lossy().into_owned());
        }
        _ => {
            let assets_dir = find_we_assets_dir(host_dir)?;
            args.push("--scene".into());
            args.push(target.to_string_lossy().into_owned());
            args.push("--assets".into());
            args.push(assets_dir.to_string_lossy().into_owned());
            if let Some(pp) = props_path {
                args.push("--props".into());
                args.push(pp.to_string_lossy().into_owned());
            }
        }
    }

    args.push("--fps".into());
    args.push(prefs.fps.to_string());
    args.push("--parent-pid".into());
    args.push(self_pid.to_string());
    args.push("--stop-event".into());
    args.push(SHARED_WP_STOP_EVENT.into());
    args.push("--volume".into());
    args.push(prefs.volume.to_string());
    args.push(if prefs.pause_occluded { "--pause-occluded" } else { "--no-pause-occluded" }.into());
    args.push(if prefs.free_vram { "--free-vram-pause" } else { "--no-free-vram-pause" }.into());
    args.push(if prefs.high_perf_gpu { "--high-perf" } else { "--low-power" }.into());
    args.push(if prefs.low_priority { "--low-priority" } else { "--normal-priority" }.into());
    args.push(if prefs.high_precision_timer { "--high-precision-timer" } else { "--no-high-precision-timer" }.into());
    args.push("--render-scale".into());
    args.push(prefs.render_scale.to_string());
    args.push("--glass-max-size".into());
    args.push(glass_max_size_arg);
    if is_scene {
        args.push(if prefs.bloom_enabled { "--bloom" } else { "--no-bloom" }.into());
        args.push("--shadow-dim".into());
        args.push(prefs.shadow_tile_dim.to_string());
        args.push(if prefs.reflections_enabled { "--reflections" } else { "--no-reflections" }.into());
        args.push(if prefs.ssao_enabled { "--ssao" } else { "--no-ssao" }.into());
    }
    if prefs.volume == 0 || (is_video && !prefs.video_audio_output) {
        args.push("--mute".into());
    }
    Some(args)
}

/// Windows Kernel Job Object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`.
/// Guarantees `deskpilot-wallpaper.exe` is immediately terminated by the OS kernel
/// if `deskpilot-host.exe` exits, crashes, or is force-killed (0 orphan processes).
struct ChildKillJob {
    handle: HANDLE,
}

impl ChildKillJob {
    fn create() -> Option<Self> {
        unsafe {
            let h = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if h.is_null() {
                return None;
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = core::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = SetInformationJobObject(
                h,
                JobObjectExtendedLimitInformation,
                (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                core::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if ok == 0 {
                CloseHandle(h);
                return None;
            }
            Some(Self { handle: h })
        }
    }

    fn assign_child(&self, child: &Child) {
        let raw = child.as_raw_handle() as HANDLE;
        if !self.handle.is_null() && !raw.is_null() {
            unsafe {
                let _ = AssignProcessToJobObject(self.handle, raw);
            }
        }
    }
}

impl Drop for ChildKillJob {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                CloseHandle(self.handle);
            }
            self.handle = std::ptr::null_mut();
        }
    }
}

fn spawn_saved_wallpaper_once(
    job: Option<&ChildKillJob>,
    stop_event: Option<&SharedStopEventGuard>,
) -> Option<Child> {
    let host_dir = find_host_dir()?;
    let wp_exe = find_wallpaper_exe(&host_dir)?;
    let host_cfg = default_config_path()
        .and_then(|p| fs::read_to_string(p).ok())
        .unwrap_or_default();
    let renderer_cfg_path = host_dir.join("DeskPilotRuntime").join("Renderer").join("config.json");
    let renderer_cfg = fs::read_to_string(&renderer_cfg_path).ok();

    let args = resolve_saved_wallpaper_launch_args(
        &host_dir,
        &host_cfg,
        renderer_cfg.as_deref(),
        std::process::id(),
    )?;

    reset_stop_event(stop_event);
    let child = Command::new(&wp_exe)
        .args(&args)
        .current_dir(&host_dir)
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .ok()?;
    if let Some(j) = job {
        j.assign_child(&child);
    }
    Some(child)
}

fn stop_child_with_timeout(
    mut ch: Child,
    stop_event: Option<&SharedStopEventGuard>,
    max_wait_ms: u64,
) {
    signal_stop_event(stop_event);
    let deadline = Instant::now() + Duration::from_millis(max_wait_ms);
    loop {
        if matches!(ch.try_wait(), Ok(Some(_))) {
            return;
        }
        if Instant::now() >= deadline {
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    let _ = ch.kill();
    let _ = ch.wait();
}

/// Waits for any remaining non-probe resident `deskpilot-wallpaper.exe` processes to exit
/// after `DeskPilot_RustWpStop_Active` has been signaled; force-terminates stragglers after
/// `max_wait_ms` so dual wallpaper processes can never overlap.
fn stop_straggler_resident_wallpapers(max_wait_ms: u64) {
    let pids = find_resident_wallpaper_pids();
    if pids.is_empty() {
        return;
    }
    let mut handles: Vec<HANDLE> = Vec::with_capacity(pids.len());
    for pid in pids {
        let h = unsafe { OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_TERMINATE, 0, pid) };
        if !h.is_null() {
            handles.push(h);
        }
    }
    if handles.is_empty() {
        return;
    }
    let deadline = Instant::now() + Duration::from_millis(max_wait_ms);
    loop {
        handles.retain(|&h| unsafe {
            if WaitForSingleObject(h, 0) == WAIT_OBJECT_0 {
                CloseHandle(h);
                false
            } else {
                true
            }
        });
        if handles.is_empty() || Instant::now() >= deadline {
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    for h in handles {
        unsafe {
            let _ = TerminateProcess(h, 0);
            let _ = WaitForSingleObject(h, 250);
            CloseHandle(h);
        }
    }
}

fn stop_all_resident_wallpapers(
    managed_child: &mut Option<Child>,
    stop_event: Option<&SharedStopEventGuard>,
    max_wait_ms: u64,
) {
    let start = Instant::now();
    signal_stop_event(stop_event);
    if let Some(ch) = managed_child.take() {
        stop_child_with_timeout(ch, stop_event, max_wait_ms);
    }
    let remaining_ms = max_wait_ms.saturating_sub(start.elapsed().as_millis() as u64);
    stop_straggler_resident_wallpapers(remaining_ms.max(150));
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct SupervisorState {
    exit_worker: bool,
    suppressed: bool,
    stop_requested: bool,
    apply_requested: bool,
    quality_reapply_requested: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IpcActionSignal {
    None,
    SignalStopAndWake,
    WakeOnly,
}

impl SupervisorState {
    fn apply_ipc_action(&mut self, action: &str) -> IpcActionSignal {
        let act = action.trim().to_ascii_lowercase();
        match act.as_str() {
            "stop" | "stop_for_we" => {
                self.suppressed = true;
                self.stop_requested = true;
                self.apply_requested = false;
                self.quality_reapply_requested = false;
                IpcActionSignal::SignalStopAndWake
            }
            "apply" | "start" | "restore" => {
                self.suppressed = false;
                self.stop_requested = false;
                self.apply_requested = true;
                self.quality_reapply_requested = false;
                IpcActionSignal::WakeOnly
            }
            _ => IpcActionSignal::None,
        }
    }

    fn request_quality_reapply(&mut self) -> bool {
        if self.suppressed || self.exit_worker {
            return false;
        }
        self.quality_reapply_requested = true;
        true
    }

    fn has_pending_command(&self) -> bool {
        self.exit_worker
            || self.stop_requested
            || self.apply_requested
            || self.quality_reapply_requested
    }
}

pub struct WallpaperSupervisorHandle {
    state: Arc<(Mutex<SupervisorState>, Condvar)>,
    stop_event: Option<Arc<SharedStopEventGuard>>,
    worker: Option<thread::JoinHandle<()>>,
}

impl WallpaperSupervisorHandle {
    pub fn start_with_refresh_notifier<F>(on_wallpaper_started: F) -> Self
    where
        F: Fn() + Send + Sync + 'static,
    {
        let state = Arc::new((Mutex::new(SupervisorState::default()), Condvar::new()));
        let stop_event = SharedStopEventGuard::create_named(SHARED_WP_STOP_EVENT).map(Arc::new);
        let notify = Arc::new(on_wallpaper_started);

        let st_bg = Arc::clone(&state);
        let ev_bg = stop_event.clone();
        let notify_bg = Arc::clone(&notify);

        let worker = thread::spawn(move || {
            let (lock, cv) = &*st_bg;
            // Brief boot settle so desktop overlays & WorkerW initialize cleanly first,
            // waking immediately if an IPC command or shutdown arrives early.
            {
                let Ok(mut guard) = lock.lock() else {
                    return;
                };
                let settle_deadline = Instant::now() + Duration::from_millis(480);
                while !guard.has_pending_command() {
                    let Some(rem) = settle_deadline.checked_duration_since(Instant::now()) else {
                        break;
                    };
                    match cv.wait_timeout(guard, rem) {
                        Ok((g, _)) => guard = g,
                        Err(_) => return,
                    }
                }
                if guard.exit_worker {
                    return;
                }
            }

            let kill_job = ChildKillJob::create();
            let mut managed_child: Option<Child> = None;
            let mut crash_window_start = Instant::now();
            let mut recent_restarts: u32 = 0;

            let initial_can_spawn = lock
                .lock()
                .map(|g| !g.exit_worker && !g.suppressed && !g.stop_requested && !g.apply_requested)
                .unwrap_or(false);
            if initial_can_spawn && !is_wallpaper_process_running() {
                managed_child = spawn_saved_wallpaper_once(kill_job.as_ref(), ev_bg.as_deref());
                if managed_child.is_some() {
                    notify_bg();
                }
            }

            loop {
                let (exit_now, do_stop, do_apply, do_quality, is_suppressed) = {
                    let Ok(mut guard) = lock.lock() else {
                        break;
                    };
                    if guard.exit_worker {
                        (true, false, false, false, true)
                    } else if guard.stop_requested {
                        guard.stop_requested = false;
                        (false, true, false, false, guard.suppressed)
                    } else if guard.apply_requested {
                        guard.apply_requested = false;
                        guard.quality_reapply_requested = false;
                        (false, false, true, false, guard.suppressed)
                    } else if guard.quality_reapply_requested {
                        guard.quality_reapply_requested = false;
                        (false, false, false, true, guard.suppressed)
                    } else {
                        (false, false, false, false, guard.suppressed)
                    }
                };

                if exit_now {
                    break;
                }

                if do_stop {
                    stop_all_resident_wallpapers(&mut managed_child, ev_bg.as_deref(), 1000);
                    recent_restarts = 0;
                    continue;
                }

                if do_apply {
                    stop_all_resident_wallpapers(&mut managed_child, ev_bg.as_deref(), 800);
                    recent_restarts = 0;
                    let still_allowed = lock
                        .lock()
                        .map(|g| !g.exit_worker && !g.suppressed && !g.stop_requested)
                        .unwrap_or(false);
                    if still_allowed {
                        managed_child =
                            spawn_saved_wallpaper_once(kill_job.as_ref(), ev_bg.as_deref());
                        if managed_child.is_some() {
                            notify_bg();
                        }
                    }
                    continue;
                }

                if do_quality && !is_suppressed {
                    let was_running = managed_child.is_some() || is_wallpaper_process_running();
                    if was_running {
                        stop_all_resident_wallpapers(&mut managed_child, ev_bg.as_deref(), 800);
                        recent_restarts = 0;
                        let still_allowed = lock
                            .lock()
                            .map(|g| !g.exit_worker && !g.suppressed && !g.stop_requested)
                            .unwrap_or(false);
                        if still_allowed {
                            managed_child =
                                spawn_saved_wallpaper_once(kill_job.as_ref(), ev_bg.as_deref());
                            if managed_child.is_some() {
                                notify_bg();
                            }
                        }
                    }
                    continue;
                }

                if let Some(ch) = managed_child.as_mut() {
                    match ch.try_wait() {
                        Ok(Some(_exit_status)) => {
                            managed_child = None;
                            let can_heal = lock
                                .lock()
                                .map(|g| !g.exit_worker && !g.suppressed && !g.has_pending_command())
                                .unwrap_or(false);
                            // Only auto-heal if host isn't shutting down, wallpaper wasn't stopped,
                            // and Console didn't already hand over to a fresh `deskpilot-wallpaper.exe`.
                            if can_heal && !is_wallpaper_process_running() {
                                if crash_window_start.elapsed() > Duration::from_secs(60) {
                                    crash_window_start = Instant::now();
                                    recent_restarts = 0;
                                }
                                if recent_restarts < 3 {
                                    let backoff_ms = 1500u64 * (1u64 << recent_restarts);
                                    recent_restarts += 1;
                                    let deadline = Instant::now() + Duration::from_millis(backoff_ms);
                                    if let Ok(mut guard) = lock.lock() {
                                        while !guard.has_pending_command() && !guard.suppressed {
                                            let Some(rem) =
                                                deadline.checked_duration_since(Instant::now())
                                            else {
                                                break;
                                            };
                                            match cv.wait_timeout(guard, rem) {
                                                Ok((g, _)) => guard = g,
                                                Err(_) => break,
                                            }
                                        }
                                    }
                                    let still_heal = lock
                                        .lock()
                                        .map(|g| {
                                            !g.exit_worker
                                                && !g.suppressed
                                                && !g.has_pending_command()
                                        })
                                        .unwrap_or(false);
                                    if still_heal && !is_wallpaper_process_running() {
                                        managed_child = spawn_saved_wallpaper_once(
                                            kill_job.as_ref(),
                                            ev_bg.as_deref(),
                                        );
                                        if managed_child.is_some() {
                                            notify_bg();
                                        }
                                    }
                                }
                            }
                        }
                        Ok(None) => {}
                        Err(_) => {
                            managed_child = None;
                        }
                    }
                }

                // Wait for next IPC command or periodic child liveness check (0% CPU when idle
                // with no managed child).
                let Ok(mut guard) = lock.lock() else {
                    break;
                };
                if guard.has_pending_command() {
                    continue;
                }
                if managed_child.is_some() {
                    let _ = cv.wait_timeout(guard, Duration::from_millis(500));
                } else {
                    while !guard.has_pending_command() {
                        match cv.wait(guard) {
                            Ok(g) => guard = g,
                            Err(_) => return,
                        }
                    }
                }
            }

            if let Some(ch) = managed_child.take() {
                stop_child_with_timeout(ch, ev_bg.as_deref(), 800);
            }
        });

        Self {
            state,
            stop_event,
            worker: Some(worker),
        }
    }

    /// Relaunches an already-running `deskpilot-wallpaper.exe` so a new `--glass-max-size`
    /// SHM resolution takes effect cleanly (no-op if no live wallpaper is active).
    pub fn reapply_if_running(&self) {
        let (lock, cv) = &*self.state;
        if let Ok(mut guard) = lock.lock()
            && guard.request_quality_reapply()
        {
            cv.notify_all();
        }
    }

    pub fn handle_ipc_action(&self, action: &str) {
        let (lock, cv) = &*self.state;
        let sig = if let Ok(mut guard) = lock.lock() {
            guard.apply_ipc_action(action)
        } else {
            IpcActionSignal::None
        };
        match sig {
            IpcActionSignal::SignalStopAndWake => {
                signal_stop_event(self.stop_event.as_deref());
                cv.notify_all();
            }
            IpcActionSignal::WakeOnly => {
                cv.notify_all();
            }
            IpcActionSignal::None => {}
        }
    }
}

impl Drop for WallpaperSupervisorHandle {
    fn drop(&mut self) {
        {
            let (lock, cv) = &*self.state;
            if let Ok(mut guard) = lock.lock() {
                guard.exit_worker = true;
                guard.stop_requested = true;
            }
            cv.notify_all();
        }
        signal_stop_event(self.stop_event.as_deref());
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_saved_wallpaper_uses_active_wallpaper_id_and_pause_on_occluded() {
        let tmp = std::env::temp_dir().join(format!("dp_wp_guard_test_{}", std::process::id()));
        let pack = tmp.join("wallpapers").join("thousand_sunny_starry_sea");
        let _ = fs::create_dir_all(&pack);
        let cfg = r#"{
            "NativeWallpaper": {
                "Enabled": true,
                "ActiveWallpaperId": "thousand_sunny_starry_sea",
                "TargetFps": 60,
                "PauseOnOccluded": false
            }
        }"#;
        let args = resolve_saved_wallpaper_launch_args(&tmp, cfg, None, 1234)
            .expect("should resolve pack args");
        assert!(args.contains(&"--pack".to_string()));
        assert!(args.contains(&"--no-pause-occluded".to_string()));
        assert!(args.contains(&"60".to_string()));
        let gm_idx = args.iter().position(|a| a == "--glass-max-size").expect("--glass-max-size");
        assert_eq!(args.get(gm_idx + 1).map(String::as_str), Some("1280x720"));
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn resolve_saved_scene_propagates_all_engine_settings() {
        let tmp = std::env::temp_dir().join(format!("dp_wp_guard_scene_test_{}", std::process::id()));
        let assets = tmp.join("DeskPilotRuntime").join("Renderer").join("assets");
        let _ = fs::create_dir_all(assets.join("shaders"));
        let _ = fs::create_dir_all(assets.join("materials"));
        let wp_dir = tmp.join("workshop_demo");
        let _ = fs::create_dir_all(&wp_dir);
        let proj = wp_dir.join("project.json");
        let _ = fs::write(&proj, r#"{"type":"scene","file":"scene.json"}"#);

        let proj_escaped = proj.to_string_lossy().replace('\\', "\\\\");
        let renderer_cfg = format!(
            r#"{{
                "Administrator": {{
                    "general": {{
                        "user": {{
                            "fps": 30,
                            "wallpapervolume": 0,
                            "gpupreference": "lowpower",
                            "processpriority": "belownormal",
                            "highprecisiontimer": false,
                            "pauseonoccluded": false,
                            "pausevram": true,
                            "renderscale": 80,
                            "postprocessing": "disabled",
                            "shadows": "medium",
                            "reflection": false,
                            "volumetrics": "disabled"
                        }},
                        "wallpaperconfig": {{
                            "selectedwallpapers": {{
                                "Monitor0": {{ "file": "{}" }}
                            }}
                        }}
                    }}
                }}
            }}"#,
            proj_escaped
        );
        let args = resolve_saved_wallpaper_launch_args(
            &tmp,
            r#"{"GlassBackdropQuality":"performance"}"#,
            Some(&renderer_cfg),
            4321,
        )
            .expect("should resolve scene args");
        assert!(args.contains(&"--low-power".to_string()));
        assert!(args.contains(&"--low-priority".to_string()));
        assert!(args.contains(&"--no-high-precision-timer".to_string()));
        assert!(args.contains(&"--no-pause-occluded".to_string()));
        assert!(args.contains(&"--free-vram-pause".to_string()));
        assert!(args.contains(&"--render-scale".to_string()));
        assert!(args.contains(&"80".to_string()));
        let gm_idx = args.iter().position(|a| a == "--glass-max-size").expect("--glass-max-size");
        assert_eq!(args.get(gm_idx + 1).map(String::as_str), Some("640x360"));
        assert!(args.contains(&"--no-bloom".to_string()));
        assert!(args.contains(&"--shadow-dim".to_string()));
        assert!(args.contains(&"512".to_string()));
        assert!(args.contains(&"--no-reflections".to_string()));
        assert!(args.contains(&"--no-ssao".to_string()));
        assert!(args.contains(&"--mute".to_string()));
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn shared_stop_event_guard_persists_until_drop_and_tracks_signal_reset() {
        let ev_name = format!("DeskPilot_Test_StopGuard_{}", std::process::id());
        let ev_w = to_wide_z(&ev_name);
        {
            let guard = SharedStopEventGuard::create_named(&ev_name)
                .expect("should create persistent manual-reset event");
            assert!(!guard.is_signaled());

            // Must remain openable by another handle while guard is alive (not prematurely closed)
            let opened = unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, ev_w.as_ptr()) };
            assert!(!opened.is_null(), "kernel event must persist while guard is held");
            unsafe {
                CloseHandle(opened);
            }

            guard.signal();
            assert!(guard.is_signaled(), "manual-reset event must remain signaled");

            guard.reset();
            assert!(!guard.is_signaled(), "event must clear after reset");
        }

        // After RAII guard drops, the kernel event object is released cleanly
        let after_drop = unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, ev_w.as_ptr()) };
        if !after_drop.is_null() {
            unsafe {
                CloseHandle(after_drop);
            }
            panic!("kernel event handle leaked after SharedStopEventGuard drop");
        }
    }

    #[test]
    fn supervisor_state_apply_and_stop_transitions_clear_and_restore_suppression() {
        let mut st = SupervisorState::default();
        assert!(!st.suppressed);
        assert!(!st.has_pending_command());

        // Stop suppresses auto-healing, marks stop_requested, and clears any pending apply
        st.apply_requested = true;
        assert_eq!(st.apply_ipc_action("stop"), IpcActionSignal::SignalStopAndWake);
        assert!(st.suppressed);
        assert!(st.stop_requested);
        assert!(!st.apply_requested);
        assert!(!st.request_quality_reapply(), "quality reapply must no-op while suppressed");

        // stop_for_we behaves identically to stop
        assert_eq!(
            st.apply_ipc_action("stop_for_we"),
            IpcActionSignal::SignalStopAndWake
        );
        assert!(st.suppressed);
        assert!(st.stop_requested);

        // Apply clears suppression (restoring crash/resume auto-heal), cancels stop, sets apply
        assert_eq!(st.apply_ipc_action("apply"), IpcActionSignal::WakeOnly);
        assert!(!st.suppressed);
        assert!(!st.stop_requested);
        assert!(st.apply_requested);
        assert!(st.request_quality_reapply());
        assert!(st.quality_reapply_requested);

        // Unknown actions do nothing
        assert_eq!(st.apply_ipc_action("noop"), IpcActionSignal::None);
    }

    #[test]
    fn probe_or_oneshot_cmdline_filter_protects_probes_and_targets_resident() {
        assert!(is_probe_or_oneshot_cmdline(
            r#""deskpilot-wallpaper.exe" --check-scene "D:\demo\scene.pkg""#
        ));
        assert!(is_probe_or_oneshot_cmdline(
            r#"deskpilot-wallpaper.exe --check-pack "D:\pack""#
        ));
        assert!(is_probe_or_oneshot_cmdline(
            r#"deskpilot-wallpaper.exe --scene "D:\demo" --render-out out.png"#
        ));
        assert!(is_probe_or_oneshot_cmdline(
            r#"deskpilot-wallpaper.exe --synthetic-host"#
        ));

        assert!(!is_probe_or_oneshot_cmdline(
            r#""deskpilot-wallpaper.exe" --scene "D:\demo" --fps 60 --stop-event DeskPilot_RustWpStop_Active"#
        ));
        assert!(!is_probe_or_oneshot_cmdline(
            r#"deskpilot-wallpaper.exe --video "D:\clip.mp4" --pause-occluded"#
        ));
    }
}
