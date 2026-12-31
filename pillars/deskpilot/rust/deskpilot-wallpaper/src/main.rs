//! deskpilot-wallpaper — Zero-.NET standalone native Win32 + OpenGL 4K shader wallpaper process.
//!
//! Designed to run at ~10-18 MB RAM with zero WPF/Chromium overhead, embedding cleanly beneath
//! Windows 10 & Windows 11 24H2 desktop icons (`WorkerW` / `Progman`), watching its parent PID
//! so it never orphans, and supporting `--check-pack <dir>` headless validation for CI tests.

#![cfg_attr(not(test), windows_subsystem = "windows")]

mod app_host;
mod host_common;
mod image_host;
mod scene_host;
mod video_host;
mod web_host;

use std::ffi::{CStr, CString, OsStr};
use std::fs;
use std::io::Write;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows_sys::core::BOOL;
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, GetLastError, HANDLE, HWND, LPARAM, LRESULT, RECT,
    WAIT_ABANDONED, WAIT_OBJECT_0, WPARAM,
};
use windows_sys::Win32::Graphics::Gdi::{
    GetDC, ReleaseDC, ValidateRect,
};
use windows_sys::Win32::Graphics::OpenGL::{
    ChoosePixelFormat, GL_COLOR_BUFFER_BIT, GL_FLOAT, GL_LINEAR, GL_RGBA, GL_TEXTURE_2D,
    GL_TEXTURE_MAG_FILTER, GL_TEXTURE_MIN_FILTER, GL_TEXTURE_WRAP_S, GL_TEXTURE_WRAP_T,
    GL_TRIANGLES, GL_UNSIGNED_BYTE, PFD_DOUBLEBUFFER, PFD_DRAW_TO_WINDOW, PFD_MAIN_PLANE,
    PFD_SUPPORT_COMPOSITION, PFD_SUPPORT_OPENGL, PFD_TYPE_RGBA, PIXELFORMATDESCRIPTOR,
    SetPixelFormat, SwapBuffers, glBindTexture, glClear, glClearColor, glDrawArrays,
    glGenTextures, glTexImage2D, glTexParameteri, glViewport, wglCreateContext, wglDeleteContext,
    wglGetProcAddress, wglMakeCurrent,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::ProcessStatus::K32EnumProcesses;
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
    PROCESS_TERMINATE, QueryFullProcessImageNameW, ReleaseMutex, ResetEvent, SetEvent,
    TerminateProcess, WaitForSingleObject,
};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateEventW(
        event_attributes: *const core::ffi::c_void,
        manual_reset: i32,
        initial_state: i32,
        name: *const u16,
    ) -> HANDLE;
    fn CreateMutexW(
        mutex_attributes: *const core::ffi::c_void,
        initial_owner: i32,
        name: *const u16,
    ) -> HANDLE;
}
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, EnumWindows, FindWindowExW,
    FindWindowW, GWL_EXSTYLE, GWL_STYLE, GetClassNameW, GetForegroundWindow, GetSystemMetrics,
    GetWindowLongW, GetWindowRect, IsWindowVisible, MSG, PM_REMOVE, PeekMessageW, PostQuitMessage,
    RegisterClassExW, SM_CXSCREEN, SM_CYSCREEN, SMTO_NORMAL, SW_SHOWNOACTIVATE,
    SendMessageTimeoutW, SetParent, ShowWindow, TranslateMessage, WM_CLOSE, WM_DESTROY,
    WM_ERASEBKGND, WM_PAINT, WNDCLASSEXW, WS_CAPTION, WS_CHILD, WS_CLIPSIBLINGS, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
};

const GL_FRAGMENT_SHADER: u32 = 0x8B30;
const GL_VERTEX_SHADER: u32 = 0x8B31;
const GL_COMPILE_STATUS: u32 = 0x8B81;
const GL_LINK_STATUS: u32 = 0x8B82;
const GL_TEXTURE0: u32 = 0x84C0;
const GL_TEXTURE1: u32 = 0x84C1;
const GL_CLAMP_TO_EDGE: i32 = 0x812F;
const WORKER_LOG_MAX_BYTES: u64 = 256 * 1024;
const SINGLE_INSTANCE_MUTEX_NAME: &str = "Local\\DeskPilot_WallpaperProcess_SingleInstance";
const SHARED_WP_STOP_EVENT: &str = "DeskPilot_RustWpStop_Active";
const TAKEOVER_WAIT_MS: u64 = 800;

fn worker_log_path() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .or_else(|| std::env::var_os("LOCALAPPDATA"))
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("DeskPilot").join("wallpaper-worker.log")
}

fn replace_ascii_case_insensitive(haystack: &str, needle: &str, replacement: &str) -> String {
    if needle.is_empty() || haystack.len() < needle.len() {
        return haystack.to_string();
    }
    let h_low = haystack.to_ascii_lowercase();
    let n_low = needle.to_ascii_lowercase();
    let mut out = String::with_capacity(haystack.len());
    let mut idx = 0usize;
    while let Some(pos) = h_low[idx..].find(&n_low) {
        let abs = idx + pos;
        out.push_str(&haystack[idx..abs]);
        out.push_str(replacement);
        idx = abs + needle.len();
    }
    out.push_str(&haystack[idx..]);
    out
}

pub(crate) fn sanitize_log_text(raw: &str) -> String {
    let mut cleaned = raw.replace(['\r', '\n'], " ");
    for (var, placeholder) in [
        ("APPDATA", "%APPDATA%"),
        ("LOCALAPPDATA", "%LOCALAPPDATA%"),
        ("USERPROFILE", "%USERPROFILE%"),
    ] {
        if let Ok(val) = std::env::var(var)
            && !val.trim().is_empty()
        {
            cleaned = replace_ascii_case_insensitive(&cleaned, val.trim(), placeholder);
        }
    }
    const MAX_LEN: usize = 512;
    if cleaned.chars().count() > MAX_LEN {
        cleaned = cleaned.chars().take(MAX_LEN).collect::<String>();
        cleaned.push_str("...");
    }
    cleaned
}

fn append_sanitized_log_line(log_path: &Path, level: &str, category: &str, message: &str) {
    if let Some(parent) = log_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(meta) = fs::metadata(log_path)
        && meta.len() >= WORKER_LOG_MAX_BYTES
    {
        let backup = log_path.with_extension("log.1");
        let _ = fs::remove_file(&backup);
        if fs::rename(log_path, &backup).is_err() {
            let _ = fs::write(log_path, b"");
        }
    }
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let pid = std::process::id();
    let safe_msg = sanitize_log_text(message);
    if let Ok(mut file) = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path)
    {
        let _ = writeln!(file, "[ts={ts} pid={pid}] [{level}] [{category}] {safe_msg}");
    }
}

/// Appends a lightweight, sanitized critical error/warning line to `%AppData%\DeskPilot\wallpaper-worker.log`
/// with automatic 256 KB rotation.
pub(crate) fn log_worker_event(level: &str, category: &str, message: &str) {
    append_sanitized_log_line(&worker_log_path(), level, category, message);
}

#[derive(Debug, Clone, PartialEq)]
pub struct WallpaperCliArgs {
    pub pack_dir: Option<PathBuf>,
    pub check_pack: bool,
    pub scene_path: Option<PathBuf>,
    pub check_scene: bool,
    pub video_path: Option<PathBuf>,
    pub check_video: bool,
    pub web_path: Option<PathBuf>,
    pub check_web: bool,
    pub app_path: Option<PathBuf>,
    pub check_app: bool,
    pub props_path: Option<PathBuf>,
    pub fit: String,
    pub assets_dir: Option<PathBuf>,
    pub render_out: Option<PathBuf>,
    pub render_size: (u32, u32),
    pub render_time_sec: f32,
    pub target_fps: u32,
    pub max_seconds: Option<u64>,
    pub parent_pid: u32,
    pub stop_event: Option<String>,
    pub ready_event: Option<String>,
    pub pause_occluded: bool,
    pub free_vram_on_pause: bool,
    pub free_vram_delay_sec: u64,
    pub high_perf_gpu: bool,
    pub low_priority: bool,
    pub high_precision_timer: bool,
    pub render_scale_percent: u8,
    pub bloom_enabled: bool,
    pub shadow_tile_dim: u32,
    pub reflections_enabled: bool,
    pub ssao_enabled: bool,
    pub mute: bool,
    pub volume_pct: u32,
    pub synthetic_host: bool,
    pub span_all_monitors: bool,
    pub target_monitor: Option<String>,
    pub backend: Option<String>,
    pub presentation: Option<String>,
    pub glass_max_size: (u32, u32),
}

impl Default for WallpaperCliArgs {
    fn default() -> Self {
        Self {
            pack_dir: None,
            check_pack: false,
            scene_path: None,
            check_scene: false,
            video_path: None,
            check_video: false,
            web_path: None,
            check_web: false,
            app_path: None,
            check_app: false,
            props_path: None,
            fit: "cover".to_string(),
            assets_dir: None,
            render_out: None,
            render_size: (1920, 1080),
            render_time_sec: 1.0,
            target_fps: 60,
            max_seconds: None,
            parent_pid: 0,
            stop_event: None,
            ready_event: None,
            pause_occluded: true,
            free_vram_on_pause: false,
            free_vram_delay_sec: 2,
            high_perf_gpu: false,
            low_priority: false,
            high_precision_timer: true,
            render_scale_percent: 100,
            bloom_enabled: true,
            shadow_tile_dim: 1024,
            reflections_enabled: true,
            ssao_enabled: true,
            mute: false,
            volume_pct: 100,
            synthetic_host: false,
            span_all_monitors: false,
            target_monitor: None,
            backend: None,
            presentation: None,
            glass_max_size: (
                host_common::LIVE_WP_SHM_DEFAULT_MAX_W,
                host_common::LIVE_WP_SHM_DEFAULT_MAX_H,
            ),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ResolvedPack {
    pub folder: PathBuf,
    pub shader_path: PathBuf,
    pub bg_path: Option<PathBuf>,
    pub ship_path: Option<PathBuf>,
}

pub fn parse_args<I: IntoIterator<Item = String>>(args: I) -> WallpaperCliArgs {
    let mut out = WallpaperCliArgs::default();
    let vec: Vec<String> = args.into_iter().collect();
    let mut i = 1usize;
    while i < vec.len() {
        match vec[i].as_str() {
            "--pack" if i + 1 < vec.len() => {
                out.pack_dir = Some(PathBuf::from(&vec[i + 1]));
                i += 2;
            }
            "--check-pack" if i + 1 < vec.len() => {
                out.pack_dir = Some(PathBuf::from(&vec[i + 1]));
                out.check_pack = true;
                i += 2;
            }
            "--scene" if i + 1 < vec.len() => {
                out.scene_path = Some(PathBuf::from(&vec[i + 1]));
                i += 2;
            }
            "--check-scene" if i + 1 < vec.len() => {
                out.scene_path = Some(PathBuf::from(&vec[i + 1]));
                out.check_scene = true;
                i += 2;
            }
            "--video" if i + 1 < vec.len() => {
                out.video_path = Some(PathBuf::from(&vec[i + 1]));
                i += 2;
            }
            "--check-video" if i + 1 < vec.len() => {
                out.video_path = Some(PathBuf::from(&vec[i + 1]));
                out.check_video = true;
                i += 2;
            }
            "--web" if i + 1 < vec.len() => {
                out.web_path = Some(PathBuf::from(&vec[i + 1]));
                i += 2;
            }
            "--check-web" if i + 1 < vec.len() => {
                out.web_path = Some(PathBuf::from(&vec[i + 1]));
                out.check_web = true;
                i += 2;
            }
            "--app" if i + 1 < vec.len() => {
                out.app_path = Some(PathBuf::from(&vec[i + 1]));
                i += 2;
            }
            "--check-app" if i + 1 < vec.len() => {
                out.app_path = Some(PathBuf::from(&vec[i + 1]));
                out.check_app = true;
                i += 2;
            }
            "--props" if i + 1 < vec.len() => {
                out.props_path = Some(PathBuf::from(&vec[i + 1]));
                i += 2;
            }
            "--fit" if i + 1 < vec.len() => {
                out.fit = vec[i + 1].clone();
                i += 2;
            }
            "--assets" | "--we-assets" if i + 1 < vec.len() => {
                out.assets_dir = Some(PathBuf::from(&vec[i + 1]));
                i += 2;
            }
            "--render-out" | "--out" if i + 1 < vec.len() => {
                out.render_out = Some(PathBuf::from(&vec[i + 1]));
                i += 2;
            }
            "--size" if i + 1 < vec.len() => {
                if let Some(sz) = scene_host::parse_size_arg(&vec[i + 1]) {
                    out.render_size = sz;
                }
                i += 2;
            }
            "--glass-max-size" if i + 1 < vec.len() => {
                if let Some(sz) = host_common::parse_glass_max_size_arg(&vec[i + 1]) {
                    out.glass_max_size = sz;
                }
                i += 2;
            }
            "--time" if i + 1 < vec.len() => {
                if let Ok(t) = vec[i + 1].parse::<f32>() {
                    out.render_time_sec = t.max(0.0);
                }
                i += 2;
            }
            "--seconds" if i + 1 < vec.len() => {
                if let Ok(s) = vec[i + 1].parse::<u64>() {
                    out.max_seconds = Some(s);
                }
                i += 2;
            }
            "--fps" if i + 1 < vec.len() => {
                if let Ok(fps) = vec[i + 1].parse::<u32>() {
                    out.target_fps = fps.clamp(10, 240);
                }
                i += 2;
            }
            "--parent-pid" if i + 1 < vec.len() => {
                if let Ok(pid) = vec[i + 1].parse::<u32>() {
                    out.parent_pid = pid;
                }
                i += 2;
            }
            "--stop-event" if i + 1 < vec.len() => {
                out.stop_event = Some(vec[i + 1].clone());
                i += 2;
            }
            "--ready-event" if i + 1 < vec.len() => {
                out.ready_event = Some(vec[i + 1].clone());
                i += 2;
            }
            "--monitor" if i + 1 < vec.len() => {
                out.target_monitor = Some(vec[i + 1].clone());
                i += 2;
            }
            "--backend" if i + 1 < vec.len() => {
                out.backend = Some(vec[i + 1].clone());
                i += 2;
            }
            "--presentation" if i + 1 < vec.len() => {
                out.presentation = Some(vec[i + 1].clone());
                i += 2;
            }
            "--volume" if i + 1 < vec.len() => {
                if let Ok(v) = vec[i + 1].parse::<u32>() {
                    out.volume_pct = v.min(100);
                }
                i += 2;
            }
            "--no-pause-occluded" | "--no-pause" => {
                out.pause_occluded = false;
                i += 1;
            }
            "--pause-occluded" => {
                out.pause_occluded = true;
                i += 1;
            }
            "--no-free-vram-pause" => {
                out.free_vram_on_pause = false;
                i += 1;
            }
            "--free-vram-pause" => {
                out.free_vram_on_pause = true;
                i += 1;
            }
            "--free-vram-delay" if i + 1 < vec.len() => {
                if let Ok(sec) = vec[i + 1].parse::<u64>() {
                    out.free_vram_delay_sec = sec.clamp(1, 3600);
                }
                i += 2;
            }
            "--high-perf" => {
                out.high_perf_gpu = true;
                i += 1;
            }
            "--low-power" => {
                out.high_perf_gpu = false;
                i += 1;
            }
            "--low-priority" => {
                out.low_priority = true;
                i += 1;
            }
            "--normal-priority" => {
                out.low_priority = false;
                i += 1;
            }
            "--high-precision-timer" => {
                out.high_precision_timer = true;
                i += 1;
            }
            "--no-high-precision-timer" => {
                out.high_precision_timer = false;
                i += 1;
            }
            "--render-scale" if i + 1 < vec.len() => {
                if let Ok(pct) = vec[i + 1].parse::<u8>() {
                    out.render_scale_percent = pct.clamp(50, 100);
                }
                i += 2;
            }
            "--bloom" => {
                out.bloom_enabled = true;
                i += 1;
            }
            "--no-bloom" => {
                out.bloom_enabled = false;
                i += 1;
            }
            "--shadow-dim" if i + 1 < vec.len() => {
                if let Ok(dim) = vec[i + 1].parse::<u32>() {
                    out.shadow_tile_dim = match dim {
                        0 => 0,
                        1..=512 => 512,
                        _ => 1024,
                    };
                }
                i += 2;
            }
            "--reflections" => {
                out.reflections_enabled = true;
                i += 1;
            }
            "--no-reflections" => {
                out.reflections_enabled = false;
                i += 1;
            }
            "--ssao" => {
                out.ssao_enabled = true;
                i += 1;
            }
            "--no-ssao" => {
                out.ssao_enabled = false;
                i += 1;
            }
            "--mute" => {
                out.mute = true;
                i += 1;
            }
            "--synthetic" | "--synthetic-host" => {
                out.synthetic_host = true;
                i += 1;
            }
            "--span" => {
                out.span_all_monitors = true;
                i += 1;
            }
            _ => i += 1,
        }
    }
    out
}

pub fn resolve_pack(dir: &Path) -> Result<ResolvedPack, String> {
    if !dir.is_dir() {
        return Err(format!("Pack directory not found: {}", dir.display()));
    }
    let shader_path = dir.join("shader.frag");
    if !shader_path.is_file() {
        return Err(format!("Missing shader.frag in {}", dir.display()));
    }
    let bg_path = ["bg_4k.jpg", "bg.jpg", "bg.png", "sky_shinkai.jpg"]
        .iter()
        .map(|n| dir.join(n))
        .find(|p| p.is_file());
    let ship_path = ["ship_4k.png", "ship.png", "girl_shinkai.png"]
        .iter()
        .map(|n| dir.join(n))
        .find(|p| p.is_file());
    Ok(ResolvedPack {
        folder: dir.to_path_buf(),
        shader_path,
        bg_path,
        ship_path,
    })
}

fn to_wide_z(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

// Dynamic OpenGL 2.0+ shader function pointers resolved via wglGetProcAddress
struct GlProcs {
    create_shader: unsafe extern "system" fn(u32) -> u32,
    shader_source: unsafe extern "system" fn(u32, i32, *const *const i8, *const i32),
    compile_shader: unsafe extern "system" fn(u32),
    get_shader_iv: unsafe extern "system" fn(u32, u32, *mut i32),
    create_program: unsafe extern "system" fn() -> u32,
    attach_shader: unsafe extern "system" fn(u32, u32),
    link_program: unsafe extern "system" fn(u32),
    get_program_iv: unsafe extern "system" fn(u32, u32, *mut i32),
    use_program: unsafe extern "system" fn(u32),
    delete_shader: unsafe extern "system" fn(u32),
    get_uniform_location: unsafe extern "system" fn(u32, *const i8) -> i32,
    uniform1f: unsafe extern "system" fn(i32, f32),
    uniform2f: unsafe extern "system" fn(i32, f32, f32),
    uniform1i: unsafe extern "system" fn(i32, i32),
    active_texture: unsafe extern "system" fn(u32),
}

unsafe fn load_gl_proc(name: &CStr) -> Option<*const core::ffi::c_void> {
    let p = unsafe { wglGetProcAddress(name.as_ptr() as *const u8) };
    p.map(|f| f as *const core::ffi::c_void)
}

unsafe fn load_gl_procs() -> Option<GlProcs> {
    macro_rules! load {
        ($name:literal, $ty:ty) => {{
            let ptr = unsafe { load_gl_proc(CStr::from_bytes_with_nul_unchecked($name)) }?;
            unsafe { core::mem::transmute::<*const core::ffi::c_void, $ty>(ptr) }
        }};
    }
    Some(GlProcs {
        create_shader: load!(b"glCreateShader\0", unsafe extern "system" fn(u32) -> u32),
        shader_source: load!(b"glShaderSource\0", unsafe extern "system" fn(u32, i32, *const *const i8, *const i32)),
        compile_shader: load!(b"glCompileShader\0", unsafe extern "system" fn(u32)),
        get_shader_iv: load!(b"glGetShaderiv\0", unsafe extern "system" fn(u32, u32, *mut i32)),
        create_program: load!(b"glCreateProgram\0", unsafe extern "system" fn() -> u32),
        attach_shader: load!(b"glAttachShader\0", unsafe extern "system" fn(u32, u32)),
        link_program: load!(b"glLinkProgram\0", unsafe extern "system" fn(u32)),
        get_program_iv: load!(b"glGetProgramiv\0", unsafe extern "system" fn(u32, u32, *mut i32)),
        use_program: load!(b"glUseProgram\0", unsafe extern "system" fn(u32)),
        delete_shader: load!(b"glDeleteShader\0", unsafe extern "system" fn(u32)),
        get_uniform_location: load!(b"glGetUniformLocation\0", unsafe extern "system" fn(u32, *const i8) -> i32),
        uniform1f: load!(b"glUniform1f\0", unsafe extern "system" fn(i32, f32)),
        uniform2f: load!(b"glUniform2f\0", unsafe extern "system" fn(i32, f32, f32)),
        uniform1i: load!(b"glUniform1i\0", unsafe extern "system" fn(i32, i32)),
        active_texture: load!(b"glActiveTexture\0", unsafe extern "system" fn(u32)),
    })
}

unsafe extern "system" fn enum_workerw_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let defview_cls = to_wide_z("SHELLDLL_DefView");
    let worker_cls = to_wide_z("WorkerW");
    let def = unsafe { FindWindowExW(hwnd, null_mut(), defview_cls.as_ptr(), null()) };
    if !def.is_null() {
        let worker = unsafe { FindWindowExW(null_mut(), hwnd, worker_cls.as_ptr(), null()) };
        if !worker.is_null() {
            let slot = lparam as *mut HWND;
            unsafe { *slot = worker };
            return 0;
        }
    }
    1
}

unsafe fn find_desktop_wallpaper_host() -> HWND {
    let progman_cls = to_wide_z("Progman");
    let progman = unsafe { FindWindowW(progman_cls.as_ptr(), null()) };
    if !progman.is_null() {
        let mut _res: usize = 0;
        unsafe {
            SendMessageTimeoutW(progman, 0x052C, 0x0D, 0x01, SMTO_NORMAL, 500, &mut _res);
        }
    }
    let mut workerw: HWND = null_mut();
    unsafe {
        EnumWindows(Some(enum_workerw_proc), &mut workerw as *mut HWND as LPARAM);
    }
    if !workerw.is_null() {
        return workerw;
    }
    progman
}

unsafe fn is_primary_covered(screen_w: i32, screen_h: i32) -> bool {
    let fg = unsafe { GetForegroundWindow() };
    if fg.is_null() || unsafe { IsWindowVisible(fg) } == 0 {
        return false;
    }
    let style = unsafe { GetWindowLongW(fg, GWL_STYLE) } as u32;
    let ex = unsafe { GetWindowLongW(fg, GWL_EXSTYLE) } as u32;
    if (ex & (WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE)) != 0 {
        return false;
    }
    // Topmost borderless capture overlays (WeChat/QQ/SnippingTool/Snipaste/etc.) must not pause live wallpaper.
    if (ex & WS_EX_TOPMOST) != 0 && (style & WS_CAPTION) == 0 {
        return false;
    }
    let mut cls_buf = [0u16; 64];
    let len = unsafe { GetClassNameW(fg, cls_buf.as_mut_ptr(), cls_buf.len() as i32) };
    if len > 0 {
        let cls = String::from_utf16_lossy(&cls_buf[..len as usize]);
        let cls_l = cls.to_ascii_lowercase();
        if matches!(
            cls.as_str(),
            "Progman"
                | "WorkerW"
                | "SHELLDLL_DefView"
                | "SysListView32"
                | "Shell_TrayWnd"
                | "Shell_SecondaryTrayWnd"
        ) || cls_l.contains("screenshot")
            || cls_l.contains("screencapture")
            || cls_l.contains("screenclipping")
            || cls_l == "snapshotwnd"
        {
            return false;
        }
    }
    let mut rc: RECT = unsafe { core::mem::zeroed() };
    if unsafe { GetWindowRect(fg, &mut rc) } == 0 {
        return false;
    }
    let w = (rc.right - rc.left).max(0);
    let h = (rc.bottom - rc.top).max(0);
    w >= (screen_w * 94 / 100) && h >= (screen_h * 94 / 100)
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            unsafe { ValidateRect(hwnd, null()) };
            0
        }
        WM_CLOSE => {
            unsafe { DestroyWindow(hwnd) };
            0
        }
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn create_fallback_rgba_texture(r: u8, g: u8, b: u8, a: u8) -> u32 {
    let mut tex = 0u32;
    let px: [u8; 4] = [r, g, b, a];
    unsafe {
        glGenTextures(1, &mut tex);
        glBindTexture(GL_TEXTURE_2D, tex);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR as i32);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR as i32);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
        glTexImage2D(
            GL_TEXTURE_2D,
            0,
            GL_RGBA as i32,
            1,
            1,
            0,
            GL_RGBA,
            GL_UNSIGNED_BYTE,
            px.as_ptr() as *const core::ffi::c_void,
        );
    }
    tex
}

fn load_gl_texture_or_fallback(path: Option<&Path>, fallback_rgba: [u8; 4]) -> u32 {
    let Some(p) = path else {
        return create_fallback_rgba_texture(
            fallback_rgba[0],
            fallback_rgba[1],
            fallback_rgba[2],
            fallback_rgba[3],
        );
    };
    match image::open(p) {
        Ok(img) => {
            let rgba = img.to_rgba8();
            let (w, h) = rgba.dimensions();
            if w == 0 || h == 0 {
                return create_fallback_rgba_texture(
                    fallback_rgba[0],
                    fallback_rgba[1],
                    fallback_rgba[2],
                    fallback_rgba[3],
                );
            }
            let mut tex = 0u32;
            unsafe {
                glGenTextures(1, &mut tex);
                glBindTexture(GL_TEXTURE_2D, tex);
                glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR as i32);
                glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR as i32);
                glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
                glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
                glTexImage2D(
                    GL_TEXTURE_2D,
                    0,
                    GL_RGBA as i32,
                    w as i32,
                    h as i32,
                    0,
                    GL_RGBA,
                    GL_UNSIGNED_BYTE,
                    rgba.as_raw().as_ptr() as *const core::ffi::c_void,
                );
            }
            tex
        }
        Err(err) => {
            let msg = format!("pack texture decode failed ({}): {err}", p.display());
            eprintln!("[deskpilot-wallpaper] {msg}");
            log_worker_event("WARN", "pack", &msg);
            create_fallback_rgba_texture(
                fallback_rgba[0],
                fallback_rgba[1],
                fallback_rgba[2],
                fallback_rgba[3],
            )
        }
    }
}

fn build_shader_program(gl: &GlProcs, frag_src: &str) -> Option<u32> {
    let vert_src = CString::new(
        "#version 330 core\n\
         const vec2 POS[3] = vec2[3](vec2(-1.0,-1.0), vec2(3.0,-1.0), vec2(-1.0,3.0));\n\
         out vec2 vUv;\n\
         void main(){\n\
             vec2 p = POS[gl_VertexID];\n\
             vUv = p * 0.5 + 0.5;\n\
             gl_Position = vec4(p, 0.0, 1.0);\n\
         }\n",
    )
    .ok()?;
    let frag_c = CString::new(frag_src).ok()?;

    unsafe {
        let vs = (gl.create_shader)(GL_VERTEX_SHADER);
        let vs_ptr = vert_src.as_ptr();
        (gl.shader_source)(vs, 1, &vs_ptr, null());
        (gl.compile_shader)(vs);
        let mut ok = 0i32;
        (gl.get_shader_iv)(vs, GL_COMPILE_STATUS, &mut ok);
        if ok == 0 {
            (gl.delete_shader)(vs);
            return None;
        }

        let fs = (gl.create_shader)(GL_FRAGMENT_SHADER);
        let fs_ptr = frag_c.as_ptr();
        (gl.shader_source)(fs, 1, &fs_ptr, null());
        (gl.compile_shader)(fs);
        ok = 0;
        (gl.get_shader_iv)(fs, GL_COMPILE_STATUS, &mut ok);
        if ok == 0 {
            (gl.delete_shader)(vs);
            (gl.delete_shader)(fs);
            return None;
        }

        let prog = (gl.create_program)();
        (gl.attach_shader)(prog, vs);
        (gl.attach_shader)(prog, fs);
        (gl.link_program)(prog);
        (gl.delete_shader)(vs);
        (gl.delete_shader)(fs);
        ok = 0;
        (gl.get_program_iv)(prog, GL_LINK_STATUS, &mut ok);
        if ok == 0 {
            return None;
        }
        Some(prog)
    }
}

fn run_wallpaper(args: &WallpaperCliArgs, pack: &ResolvedPack) -> i32 {
    let frag_src = match fs::read_to_string(&pack.shader_path) {
        Ok(s) => s,
        Err(_) => return 2,
    };

    unsafe {
        let hinst = GetModuleHandleW(null());
        let cls = to_wide_z("DeskPilot_RustGLWallpaperHost");
        let wc = WNDCLASSEXW {
            cbSize: core::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0x0020, // CS_OWNDC
            lpfnWndProc: Some(wnd_proc),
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

        let screen_w = GetSystemMetrics(SM_CXSCREEN).max(640);
        let screen_h = GetSystemMetrics(SM_CYSCREEN).max(480);
        let host = find_desktop_wallpaper_host();
        let style = if host.is_null() {
            WS_POPUP | WS_VISIBLE | WS_CLIPSIBLINGS
        } else {
            WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS
        };
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            cls.as_ptr(),
            cls.as_ptr(),
            style,
            0,
            0,
            screen_w,
            screen_h,
            host,
            null_mut(),
            hinst,
            null(),
        );
        if hwnd.is_null() {
            return 3;
        }
        if !host.is_null() {
            SetParent(hwnd, host);
        }
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);

        let hdc = GetDC(hwnd);
        if hdc.is_null() {
            DestroyWindow(hwnd);
            return 4;
        }

        let pfd = PIXELFORMATDESCRIPTOR {
            nSize: core::mem::size_of::<PIXELFORMATDESCRIPTOR>() as u16,
            nVersion: 1,
            dwFlags: PFD_DRAW_TO_WINDOW
                | PFD_SUPPORT_OPENGL
                | PFD_DOUBLEBUFFER
                | PFD_SUPPORT_COMPOSITION,
            iPixelType: PFD_TYPE_RGBA,
            cColorBits: 24,
            cRedBits: 0,
            cRedShift: 0,
            cGreenBits: 0,
            cGreenShift: 0,
            cBlueBits: 0,
            cBlueShift: 0,
            cAlphaBits: 0,
            cAlphaShift: 0,
            cAccumBits: 0,
            cAccumRedBits: 0,
            cAccumGreenBits: 0,
            cAccumBlueBits: 0,
            cAccumAlphaBits: 0,
            cDepthBits: 0,
            cStencilBits: 0,
            cAuxBuffers: 0,
            iLayerType: PFD_MAIN_PLANE as u8,
            bReserved: 0,
            dwLayerMask: 0,
            dwVisibleMask: 0,
            dwDamageMask: 0,
        };
        let pf = ChoosePixelFormat(hdc, &pfd);
        if pf == 0 || SetPixelFormat(hdc, pf, &pfd) == 0 {
            ReleaseDC(hwnd, hdc);
            DestroyWindow(hwnd);
            return 5;
        }
        let hglrc = wglCreateContext(hdc);
        if hglrc.is_null() {
            ReleaseDC(hwnd, hdc);
            DestroyWindow(hwnd);
            return 6;
        }
        if wglMakeCurrent(hdc, hglrc) == 0 {
            wglDeleteContext(hglrc);
            ReleaseDC(hwnd, hdc);
            DestroyWindow(hwnd);
            return 6;
        }

        let Some(gl) = load_gl_procs() else {
            wglMakeCurrent(null_mut(), null_mut());
            wglDeleteContext(hglrc);
            ReleaseDC(hwnd, hdc);
            DestroyWindow(hwnd);
            return 7;
        };

        let prog = build_shader_program(&gl, &frag_src).unwrap_or_else(|| {
            let msg = format!("OpenGL shader compile/link failed: {}", pack.shader_path.display());
            eprintln!("[deskpilot-wallpaper] {msg}");
            log_worker_event("ERROR", "pack", &msg);
            0
        });
        let bg_tex = load_gl_texture_or_fallback(pack.bg_path.as_deref(), [12, 18, 32, 255]);
        let ship_tex = load_gl_texture_or_fallback(pack.ship_path.as_deref(), [0, 0, 0, 0]);

        struct LocalHandleGuard(HANDLE);
        impl Drop for LocalHandleGuard {
            fn drop(&mut self) {
                if !self.0.is_null() {
                    unsafe { CloseHandle(self.0) };
                }
            }
        }

        let mut parent_already_dead = false;
        let parent_handle = LocalHandleGuard(if args.parent_pid != 0 {
            let h = OpenProcess(PROCESS_SYNCHRONIZE, 0, args.parent_pid);
            if h.is_null() && GetLastError() != ERROR_ACCESS_DENIED {
                parent_already_dead = true;
            }
            h
        } else {
            null_mut()
        });
        let stop_handle = args.stop_event.as_ref().and_then(|name| {
            let w = to_wide_z(name);
            let h = CreateEventW(null(), 1, 0, w.as_ptr());
            if h.is_null() { None } else { Some(LocalHandleGuard(h)) }
        });

        let u_time = if prog != 0 { (gl.get_uniform_location)(prog, b"uTime\0".as_ptr() as *const i8) } else { -1 };
        let u_res = if prog != 0 {
            let loc = (gl.get_uniform_location)(prog, b"uResolution\0".as_ptr() as *const i8);
            if loc >= 0 { loc } else { (gl.get_uniform_location)(prog, b"uRes\0".as_ptr() as *const i8) }
        } else {
            -1
        };
        let u_bg = if prog != 0 {
            let loc = (gl.get_uniform_location)(prog, b"uBgTex\0".as_ptr() as *const i8);
            if loc >= 0 { loc } else { (gl.get_uniform_location)(prog, b"uBg\0".as_ptr() as *const i8) }
        } else {
            -1
        };
        let u_ship = if prog != 0 {
            let loc = (gl.get_uniform_location)(prog, b"uShipTex\0".as_ptr() as *const i8);
            if loc >= 0 { loc } else { (gl.get_uniform_location)(prog, b"uShip\0".as_ptr() as *const i8) }
        } else {
            -1
        };

        let frame_dt = Duration::from_secs_f64(1.0 / (args.target_fps.max(15) as f64));
        let start = Instant::now();
        let mut last_occ_check = Instant::now();
        let mut paused = false;
        let mut msg: MSG = core::mem::zeroed();

        'render: loop {
            if parent_already_dead {
                break 'render;
            }
            while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                if msg.message == 0x0012 {
                    break 'render;
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            if !parent_handle.0.is_null() && WaitForSingleObject(parent_handle.0, 0) == WAIT_OBJECT_0 {
                break 'render;
            }
            if let Some(ref sh) = stop_handle {
                if WaitForSingleObject(sh.0, 0) == WAIT_OBJECT_0 {
                    break 'render;
                }
            }
            if args.pause_occluded && last_occ_check.elapsed() >= Duration::from_millis(400) {
                paused = is_primary_covered(screen_w, screen_h);
                last_occ_check = Instant::now();
            }
            if paused {
                std::thread::sleep(Duration::from_millis(120));
                continue;
            }

            let t0 = Instant::now();
            glViewport(0, 0, screen_w, screen_h);
            glClearColor(0.04, 0.06, 0.12, 1.0);
            glClear(GL_COLOR_BUFFER_BIT);
            if prog != 0 {
                (gl.use_program)(prog);
                if u_time >= 0 {
                    (gl.uniform1f)(u_time, start.elapsed().as_secs_f32());
                }
                if u_res >= 0 {
                    (gl.uniform2f)(u_res, screen_w as f32, screen_h as f32);
                }
                if u_bg >= 0 {
                    (gl.active_texture)(GL_TEXTURE0);
                    glBindTexture(GL_TEXTURE_2D, bg_tex);
                    (gl.uniform1i)(u_bg, 0);
                }
                if u_ship >= 0 {
                    (gl.active_texture)(GL_TEXTURE1);
                    glBindTexture(GL_TEXTURE_2D, ship_tex);
                    (gl.uniform1i)(u_ship, 1);
                }
                glDrawArrays(GL_TRIANGLES, 0, 3);
            }
            SwapBuffers(hdc);

            let elapsed = t0.elapsed();
            if elapsed < frame_dt {
                std::thread::sleep(frame_dt - elapsed);
            }
        }

        wglMakeCurrent(null_mut(), null_mut());
        wglDeleteContext(hglrc);
        ReleaseDC(hwnd, hdc);
        DestroyWindow(hwnd);
        let _ = GL_FLOAT;
    }
    0
}

/// Returns `true` for any of the 7 headless probe / offscreen render / synthetic-host modes
/// that must NEVER participate in or be terminated by resident wallpaper single-instance takeover.
pub fn is_probe_or_oneshot_mode(args: &WallpaperCliArgs) -> bool {
    args.check_pack
        || args.check_scene
        || args.check_video
        || args.check_web
        || args.check_app
        || args.render_out.is_some()
        || args.synthetic_host
}

fn has_wallpaper_target(args: &WallpaperCliArgs) -> bool {
    args.scene_path.is_some()
        || args.video_path.is_some()
        || args.web_path.is_some()
        || args.app_path.is_some()
        || args.pack_dir.is_some()
}

/// Returns `true` if a `deskpilot-wallpaper.exe` command line belongs to a headless probe,
/// offscreen render, or synthetic-host short-lived process that must NEVER be stopped/killed.
pub fn is_probe_or_oneshot_cmdline(cmdline: &str) -> bool {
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
    let mut words = vec![0u64; 256]; // 2048 bytes, 8-byte aligned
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
    // SAFETY: `words` is 8-byte aligned and at least `size_of::<UnicodeString>()` bytes long.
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
    // SAFETY: Validated within `words` bounds and 2-byte aligned.
    let slice = unsafe { core::slice::from_raw_parts(us.buffer, utf16_len) };
    Some(String::from_utf16_lossy(slice))
}

fn find_other_resident_wallpaper_pids() -> Vec<u32> {
    let self_pid = std::process::id();
    let mut pids = vec![0u32; 2048];
    let mut bytes_returned = 0u32;
    let ok = unsafe {
        K32EnumProcesses(
            pids.as_mut_ptr(),
            (pids.len() * core::mem::size_of::<u32>()) as u32,
            &mut bytes_returned,
        )
    };
    if ok == 0 || bytes_returned == 0 {
        return Vec::new();
    }
    let count = (bytes_returned as usize / core::mem::size_of::<u32>()).min(pids.len());
    let mut name_buf = [0u16; 1024];
    let mut found = Vec::new();

    for &pid in &pids[..count] {
        if pid == 0 || pid == self_pid {
            continue;
        }
        let query_h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if query_h.is_null() {
            continue;
        }
        let mut len = name_buf.len() as u32;
        let queried = unsafe {
            QueryFullProcessImageNameW(query_h, PROCESS_NAME_WIN32, name_buf.as_mut_ptr(), &mut len)
        };
        let is_wp_exe = queried != 0 && len > 0 && {
            let full = String::from_utf16_lossy(&name_buf[..len as usize]);
            Path::new(&full)
                .file_name()
                .and_then(OsStr::to_str)
                .is_some_and(|n| n.eq_ignore_ascii_case("deskpilot-wallpaper.exe"))
        };
        if is_wp_exe {
            // Only treat verified non-probe/non-oneshot processes as resident wallpaper instances.
            if let Some(cmdline) = query_process_command_line(query_h)
                && !is_probe_or_oneshot_cmdline(&cmdline)
            {
                found.push(pid);
            }
        }
        unsafe {
            CloseHandle(query_h);
        }
    }
    found
}

/// Serializes resident wallpaper startup under `Local\DeskPilot_WallpaperProcess_SingleInstance`:
/// 1. Acquires the takeover mutex (accepting both `WAIT_OBJECT_0` and `WAIT_ABANDONED`).
/// 2. Signals `DeskPilot_RustWpStop_Active` if any older resident `deskpilot-wallpaper.exe`
///    exists (excluding all 7 probe/offscreen/synthetic modes), waits up to ~800ms for graceful
///    exit, and gently terminates stragglers.
/// 3. Resets `DeskPilot_RustWpStop_Active` once old resident instances have exited so this new
///    process never exits immediately on a stale manual-reset event.
fn takeover_resident_wallpaper_instance() {
    struct MutexLockGuard {
        handle: HANDLE,
        owned: bool,
    }
    impl Drop for MutexLockGuard {
        fn drop(&mut self) {
            if !self.handle.is_null() {
                unsafe {
                    if self.owned {
                        let _ = ReleaseMutex(self.handle);
                    }
                    CloseHandle(self.handle);
                }
            }
        }
    }

    let mutex_w = to_wide_z(SINGLE_INSTANCE_MUTEX_NAME);
    let _lock_guard = unsafe {
        let h = CreateMutexW(null(), 0, mutex_w.as_ptr());
        if h.is_null() {
            None
        } else {
            let wait = WaitForSingleObject(h, 3000);
            let owned = wait == WAIT_OBJECT_0 || wait == WAIT_ABANDONED;
            Some(MutexLockGuard { handle: h, owned })
        }
    };

    let old_pids = find_other_resident_wallpaper_pids();
    if !old_pids.is_empty() {
        let mut proc_handles: Vec<(HANDLE, bool)> = Vec::with_capacity(old_pids.len());
        for pid in old_pids {
            let h = unsafe { OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_TERMINATE, 0, pid) };
            if !h.is_null() {
                proc_handles.push((h, true));
            } else {
                let h_sync = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
                if !h_sync.is_null() {
                    proc_handles.push((h_sync, false));
                }
            }
        }

        let stop_w = to_wide_z(SHARED_WP_STOP_EVENT);
        unsafe {
            let ev = CreateEventW(null(), 1, 0, stop_w.as_ptr());
            if !ev.is_null() {
                let _ = SetEvent(ev);
                CloseHandle(ev);
            }
        }

        let deadline = Instant::now() + Duration::from_millis(TAKEOVER_WAIT_MS);
        loop {
            let mut any_alive = false;
            for &(h, _) in &proc_handles {
                if unsafe { WaitForSingleObject(h, 0) } != WAIT_OBJECT_0 {
                    any_alive = true;
                    break;
                }
            }
            if !any_alive || Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }

        for (h, can_terminate) in proc_handles {
            if unsafe { WaitForSingleObject(h, 0) } != WAIT_OBJECT_0 && can_terminate {
                unsafe {
                    let _ = TerminateProcess(h, 0);
                    let _ = WaitForSingleObject(h, 200);
                }
            }
            unsafe {
                CloseHandle(h);
            }
        }
    }

    // Always clear any stale signaled state on the shared manual-reset stop event once
    // previous resident instances have exited, before initializing GPU/SHM/WatchdogHandles.
    let stop_w = to_wide_z(SHARED_WP_STOP_EVENT);
    unsafe {
        let ev = CreateEventW(null(), 1, 0, stop_w.as_ptr());
        if !ev.is_null() {
            let _ = ResetEvent(ev);
            CloseHandle(ev);
        }
    }
}

fn main() {
    let args = parse_args(std::env::args());

    if !is_probe_or_oneshot_mode(&args) && has_wallpaper_target(&args) {
        takeover_resident_wallpaper_instance();
    }

    if let Some(scene_path) = args.scene_path.clone() {
        let cfg = scene_host::SceneRunConfig {
            scene_path,
            assets_dir: args.assets_dir.clone(),
            props_path: args.props_path.clone(),
            render_out: args.render_out.clone(),
            check_only: args.check_scene,
            render_size: args.render_size,
            render_time_sec: args.render_time_sec,
            target_fps: args.target_fps,
            max_seconds: args.max_seconds,
            parent_pid: args.parent_pid,
            stop_event: args.stop_event.clone(),
            ready_event: args.ready_event.clone(),
            pause_occluded: args.pause_occluded,
            free_vram_on_pause: args.free_vram_on_pause,
            free_vram_delay_sec: args.free_vram_delay_sec,
            high_perf_gpu: args.high_perf_gpu,
            low_priority: args.low_priority,
            high_precision_timer: args.high_precision_timer,
            render_scale_percent: args.render_scale_percent,
            bloom_enabled: args.bloom_enabled,
            shadow_tile_dim: args.shadow_tile_dim,
            reflections_enabled: args.reflections_enabled,
            ssao_enabled: args.ssao_enabled,
            mute: args.mute,
            volume_pct: args.volume_pct,
            synthetic_host: args.synthetic_host,
            span_all_monitors: args.span_all_monitors,
            target_monitor: args.target_monitor.clone(),
            backend: args.backend.clone(),
            presentation: args.presentation.clone(),
            glass_max_w: args.glass_max_size.0,
            glass_max_h: args.glass_max_size.1,
        };
        let res = if cfg.check_only {
            scene_host::check_scene(&cfg)
        } else if let Some(ref out_path) = cfg.render_out {
            scene_host::render_scene_offscreen(&cfg, out_path)
        } else {
            scene_host::run_scene_live(&cfg)
        };
        match res {
            Ok(()) => std::process::exit(0),
            Err(err) => {
                eprintln!("[deskpilot-wallpaper] scene error: {err}");
                log_worker_event("ERROR", "scene", &err);
                std::process::exit(10);
            }
        }
    }

    if let Some(video_path) = args.video_path.clone() {
        let cfg = video_host::VideoRunConfig {
            video_path,
            render_out: args.render_out.clone(),
            check_only: args.check_video,
            render_size: args.render_size,
            render_time_sec: args.render_time_sec,
            target_fps: args.target_fps,
            max_seconds: args.max_seconds,
            parent_pid: args.parent_pid,
            stop_event: args.stop_event.clone(),
            ready_event: args.ready_event.clone(),
            pause_occluded: args.pause_occluded,
            free_vram_on_pause: args.free_vram_on_pause,
            free_vram_delay_sec: args.free_vram_delay_sec,
            high_perf_gpu: args.high_perf_gpu,
            high_precision_timer: args.high_precision_timer,
            mute: args.mute,
            volume_pct: args.volume_pct,
            synthetic_host: args.synthetic_host,
            span_all_monitors: args.span_all_monitors,
            target_monitor: args.target_monitor.clone(),
            backend: args.backend.clone(),
            presentation: args.presentation.clone(),
            fit: args.fit.clone(),
            glass_max_size: args.glass_max_size,
        };
        let res = if cfg.check_only {
            video_host::check_video(&cfg)
        } else if let Some(ref out_path) = cfg.render_out {
            video_host::render_video_offscreen(&cfg, out_path)
        } else {
            video_host::run_video_live(&cfg)
        };
        match res {
            Ok(()) => std::process::exit(0),
            Err(err) => {
                eprintln!("[deskpilot-wallpaper] video error: {err}");
                log_worker_event("ERROR", "video", &err);
                std::process::exit(11);
            }
        }
    }

    if let Some(web_path) = args.web_path.clone() {
        let cfg = web_host::WebRunConfig {
            web_path,
            props_path: args.props_path.clone(),
            target_fps: args.target_fps,
            max_seconds: args.max_seconds,
            parent_pid: args.parent_pid,
            stop_event: args.stop_event.clone(),
            ready_event: args.ready_event.clone(),
            pause_occluded: args.pause_occluded,
            high_perf_gpu: args.high_perf_gpu,
            low_priority: args.low_priority,
            render_scale_percent: args.render_scale_percent,
            mute: args.mute,
            volume_pct: args.volume_pct,
            synthetic_host: args.synthetic_host,
            span_all_monitors: args.span_all_monitors,
            target_monitor: args.target_monitor.clone(),
        };
        let res = if args.check_web {
            web_host::check_web(&cfg)
        } else {
            web_host::run_web_live(&cfg)
        };
        match res {
            Ok(()) => std::process::exit(0),
            Err(err) => {
                eprintln!("[deskpilot-wallpaper] web error: {err}");
                log_worker_event("ERROR", "web", &err);
                std::process::exit(12);
            }
        }
    }

    if let Some(app_path) = args.app_path.clone() {
        let cfg = app_host::AppRunConfig {
            app_path,
            check_only: args.check_app,
            max_seconds: args.max_seconds,
            parent_pid: args.parent_pid,
            stop_event: args.stop_event.clone(),
            ready_event: args.ready_event.clone(),
            pause_occluded: args.pause_occluded,
            synthetic_host: args.synthetic_host,
            target_monitor: args.target_monitor.clone(),
        };
        let res = if cfg.check_only {
            app_host::check_app(&cfg)
        } else {
            app_host::run_app_live(&cfg)
        };
        match res {
            Ok(()) => std::process::exit(0),
            Err(err) => {
                eprintln!("[deskpilot-wallpaper] app error: {err}");
                log_worker_event("ERROR", "app", &err);
                std::process::exit(13);
            }
        }
    }

    let Some(pack_dir) = args.pack_dir.as_deref() else {
        log_worker_event("ERROR", "cli", "missing wallpaper mode argument");
        std::process::exit(1);
    };
    let pack = match resolve_pack(pack_dir) {
        Ok(p) => p,
        Err(err) => {
            eprintln!("[deskpilot-wallpaper] pack error: {err}");
            log_worker_event("ERROR", "pack", &err);
            std::process::exit(2);
        }
    };
    if args.check_pack {
        // Headless pack probe: verify shader readable without creating any window.
        if fs::metadata(&pack.shader_path).map(|m| m.len() > 0).unwrap_or(false) {
            std::process::exit(0);
        }
        std::process::exit(3);
    }
    let code = run_wallpaper(&args, &pack);
    if code != 0 {
        log_worker_event("ERROR", "pack", &format!("run_wallpaper exited with code {code}"));
    }
    std::process::exit(code);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cli_flags_accurately() {
        let a = parse_args(vec![
            "deskpilot-wallpaper.exe".into(),
            "--pack".into(),
            r"D:\packs\aurora".into(),
            "--fps".into(),
            "30".into(),
            "--parent-pid".into(),
            "1234".into(),
            "--stop-event".into(),
            "DP_Stop_1".into(),
            "--no-pause-occluded".into(),
        ]);
        assert_eq!(a.pack_dir, Some(PathBuf::from(r"D:\packs\aurora")));
        assert_eq!(a.target_fps, 30);
        assert_eq!(a.parent_pid, 1234);
        assert_eq!(a.stop_event.as_deref(), Some("DP_Stop_1"));
        assert!(!a.pause_occluded);
    }

    #[test]
    fn resolves_valid_pack_and_rejects_missing_shader() {
        let dir = std::env::temp_dir().join(format!("dp_wp_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        assert!(resolve_pack(&dir).is_err());

        fs::write(dir.join("shader.frag"), "void main(){}").unwrap();
        fs::write(dir.join("bg_4k.jpg"), b"jpg").unwrap();
        let pack = resolve_pack(&dir).unwrap();
        assert!(pack.shader_path.ends_with("shader.frag"));
        assert!(pack.bg_path.unwrap().ends_with("bg_4k.jpg"));
        assert!(pack.ship_path.is_none());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_scene_cli_flags_and_defaults_to_60fps() {
        let a = parse_args(vec![
            "deskpilot-wallpaper.exe".into(),
            "--scene".into(),
            r"D:\scenes\demo\scene.pkg".into(),
            "--assets".into(),
            r"D:\assets".into(),
            "--render-out".into(),
            r"D:\out\frame.png".into(),
            "--size".into(),
            "2560x1440".into(),
            "--time".into(),
            "2.5".into(),
            "--high-perf".into(),
            "--low-priority".into(),
            "--no-high-precision-timer".into(),
            "--render-scale".into(),
            "75".into(),
            "--no-bloom".into(),
            "--shadow-dim".into(),
            "512".into(),
            "--no-reflections".into(),
            "--no-ssao".into(),
            "--no-free-vram-pause".into(),
            "--free-vram-delay".into(),
            "15".into(),
        ]);
        assert_eq!(a.scene_path, Some(PathBuf::from(r"D:\scenes\demo\scene.pkg")));
        assert_eq!(a.assets_dir, Some(PathBuf::from(r"D:\assets")));
        assert_eq!(a.render_out, Some(PathBuf::from(r"D:\out\frame.png")));
        assert_eq!(a.render_size, (2560, 1440));
        assert!((a.render_time_sec - 2.5).abs() < 1e-5);
        assert_eq!(a.target_fps, 60);
        assert!(a.high_perf_gpu);
        assert!(a.low_priority);
        assert!(!a.high_precision_timer);
        assert_eq!(a.render_scale_percent, 75);
        assert!(!a.bloom_enabled);
        assert_eq!(a.shadow_tile_dim, 512);
        assert!(!a.reflections_enabled);
        assert!(!a.ssao_enabled);
        assert!(!a.free_vram_on_pause);
        assert_eq!(a.free_vram_delay_sec, 15);
    }

    #[test]
    fn pkg_parser_accepts_pkgv0024_and_pkgv0025() {
        for magic in ["PKGV0024", "PKGV0025"] {
            let bytes = frame_pkg::build_synthetic_pkg(
                magic,
                &[("scene.json", br#"{"objects":[]}"#)],
            );
            let archive = frame_pkg::PkgArchive::from_bytes(bytes).expect(magic);
            assert!(archive.version().0 >= 24);
            assert_eq!(
                archive.get_bytes("scene.json"),
                Some(br#"{"objects":[]}"#.as_slice())
            );
        }
    }

    #[test]
    fn parses_video_web_and_app_cli_flags() {
        let vid = parse_args(vec![
            "deskpilot-wallpaper.exe".into(),
            "--video".into(),
            r"D:\media\clip.mp4".into(),
            "--fit".into(),
            "contain".into(),
            "--mute".into(),
            "--volume".into(),
            "45".into(),
        ]);
        assert_eq!(vid.video_path, Some(PathBuf::from(r"D:\media\clip.mp4")));
        assert_eq!(vid.fit, "contain");
        assert!(vid.mute);
        assert_eq!(vid.volume_pct, 45);
        assert_eq!(vid.target_fps, 60);

        let web = parse_args(vec![
            "deskpilot-wallpaper.exe".into(),
            "--web".into(),
            r"D:\web\index.html".into(),
            "--props".into(),
            r"D:\props\123.json".into(),
        ]);
        assert_eq!(web.web_path, Some(PathBuf::from(r"D:\web\index.html")));
        assert_eq!(web.props_path, Some(PathBuf::from(r"D:\props\123.json")));
        assert_eq!(web.target_fps, 60);
        assert!(web.high_precision_timer);
        assert!(!web.low_priority);
        assert_eq!(web.render_scale_percent, 100);

        let app = parse_args(vec![
            "deskpilot-wallpaper.exe".into(),
            "--check-app".into(),
            r"D:\app\demo.exe".into(),
        ]);
        assert_eq!(app.app_path, Some(PathBuf::from(r"D:\app\demo.exe")));
        assert!(app.check_app);
    }

    #[test]
    fn parses_and_clamps_glass_max_size_cli_flag() {
        let default_args = parse_args(vec!["deskpilot-wallpaper.exe".into()]);
        assert_eq!(default_args.glass_max_size, (1280, 720));

        let mid = parse_args(vec![
            "deskpilot-wallpaper.exe".into(),
            "--glass-max-size".into(),
            "640x360".into(),
        ]);
        assert_eq!(mid.glass_max_size, (640, 360));

        let full = parse_args(vec![
            "deskpilot-wallpaper.exe".into(),
            "--glass-max-size".into(),
            "1920X1080".into(),
        ]);
        assert_eq!(full.glass_max_size, (1920, 1080));

        let clamped_low = parse_args(vec![
            "deskpilot-wallpaper.exe".into(),
            "--glass-max-size".into(),
            "100x50".into(),
        ]);
        assert_eq!(clamped_low.glass_max_size, (320, 180));

        let clamped_high = parse_args(vec![
            "deskpilot-wallpaper.exe".into(),
            "--glass-max-size".into(),
            "3840x2160".into(),
        ]);
        assert_eq!(clamped_high.glass_max_size, (1920, 1080));

        let malformed = parse_args(vec![
            "deskpilot-wallpaper.exe".into(),
            "--glass-max-size".into(),
            "not-a-size".into(),
        ]);
        assert_eq!(malformed.glass_max_size, (1280, 720));
    }

    #[test]
    fn worker_log_sanitizes_user_paths_and_rotates_above_256kb() {
        if let Ok(profile) = std::env::var("USERPROFILE")
            && !profile.is_empty()
        {
            let sample = format!("failed reading {}\\secret\\scene.pkg\nline2", profile);
            let safe = sanitize_log_text(&sample);
            assert!(
                !safe.to_ascii_lowercase().contains(&profile.to_ascii_lowercase()),
                "sanitized log must redact USERPROFILE: {safe}"
            );
            assert!(safe.contains("%USERPROFILE%"));
            assert!(!safe.contains('\n'));
        }

        let dir = std::env::temp_dir().join(format!("dp_wp_log_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let log_path = dir.join("wallpaper-worker.log");
        fs::write(&log_path, vec![b'x'; (WORKER_LOG_MAX_BYTES as usize) + 64]).unwrap();

        append_sanitized_log_line(&log_path, "ERROR", "test", "rotated entry");
        let backup = log_path.with_extension("log.1");
        assert!(backup.is_file(), "oversized log must rotate to .log.1");
        let new_len = fs::metadata(&log_path).unwrap().len();
        assert!(new_len < 1024, "fresh log after rotation should be small");
        let content = fs::read_to_string(&log_path).unwrap();
        assert!(content.contains("[ERROR] [test] rotated entry"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn probe_or_oneshot_mode_identifies_all_seven_modes_and_excludes_resident() {
        let probe_cases: &[(&str, &[&str])] = &[
            ("check_pack", &["--check-pack", r"D:\packs\aurora"]),
            ("check_scene", &["--check-scene", r"D:\scenes\demo\scene.pkg"]),
            ("check_video", &["--check-video", r"D:\media\clip.mp4"]),
            ("check_web", &["--check-web", r"D:\web\index.html"]),
            ("check_app", &["--check-app", r"D:\app\demo.exe"]),
            ("render_out", &["--scene", r"D:\scenes\demo\scene.pkg", "--render-out", r"D:\out.png"]),
            ("out_alias", &["--video", r"D:\media\clip.mp4", "--out", r"D:\out.png"]),
            ("synthetic", &["--scene", r"D:\scenes\demo\scene.pkg", "--synthetic"]),
            ("synthetic_host", &["--scene", r"D:\scenes\demo\scene.pkg", "--synthetic-host"]),
        ];
        for (label, flags) in probe_cases {
            let mut argv = vec!["deskpilot-wallpaper.exe".to_string()];
            argv.extend(flags.iter().map(|s| (*s).to_string()));
            let parsed = parse_args(argv.clone());
            assert!(
                is_probe_or_oneshot_mode(&parsed),
                "expected probe/oneshot mode for {label}"
            );
            let cmdline = argv.join(" ");
            assert!(
                is_probe_or_oneshot_cmdline(&cmdline),
                "expected probe/oneshot cmdline match for {label}: {cmdline}"
            );
        }

        let resident_cases: &[(&str, &[&str])] = &[
            ("pack", &["--pack", r"D:\packs\aurora", "--fps", "60"]),
            ("scene", &["--scene", r"D:\scenes\demo\scene.pkg", "--pause-occluded"]),
            ("video", &["--video", r"D:\media\clip.mp4", "--fit", "cover"]),
            ("web", &["--web", r"D:\web\index.html"]),
            ("app", &["--app", r"D:\app\demo.exe"]),
        ];
        for (label, flags) in resident_cases {
            let mut argv = vec!["deskpilot-wallpaper.exe".to_string()];
            argv.extend(flags.iter().map(|s| (*s).to_string()));
            let parsed = parse_args(argv.clone());
            assert!(
                !is_probe_or_oneshot_mode(&parsed),
                "resident mode {label} must NOT be classified as probe/oneshot"
            );
            assert!(has_wallpaper_target(&parsed));
            let cmdline = argv.join(" ");
            assert!(
                !is_probe_or_oneshot_cmdline(&cmdline),
                "resident cmdline {label} must NOT be classified as probe/oneshot: {cmdline}"
            );
        }
    }

    #[test]
    fn query_process_command_line_reads_current_process() {
        let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, std::process::id()) };
        assert!(!h.is_null(), "OpenProcess on self must succeed");
        let cmd = query_process_command_line(h);
        unsafe { CloseHandle(h) };
        let cmd = cmd.expect("NtQueryInformationProcess(ProcessCommandLineInformation) must succeed on self");
        assert!(!cmd.trim().is_empty(), "current process command line must not be empty");
    }
}
