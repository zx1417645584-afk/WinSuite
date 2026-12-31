//! Module 4 Wallpaper Library backend: zero-dep SHA-256 profile hashing, native 4K pack &
//! multi-root wallpaper library scanning, `Renderer\config.json` engine settings, localized
//! `project.json` property parsing, recycle-bin-only delete safety, 24 MiB LRU cover thumbnail
//! cache, and silent pure-Rust `deskpilot-wallpaper.exe` runner.

use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::Read;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant, UNIX_EPOCH};

use image::ImageReader;
use image::imageops::FilterType;
use serde_json::{Map, Value, json};
use windows::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0};
use windows::Win32::Storage::FileSystem::{
    MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
};
use windows::Win32::System::ProcessStatus::EnumProcesses;
use windows::Win32::System::Threading::{
    CreateEventW, EVENT_MODIFY_STATE, OpenEventW, OpenProcess, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
    QueryFullProcessImageNameW, ResetEvent, SetEvent, TerminateProcess, WaitForSingleObject,
};
use windows::core::{PCWSTR, PWSTR};

use crate::config_store::ConfigStore;
pub use crate::desktop_scan::DecodedImage;
use crate::desktop_scan::{public_desktop_dir, recycle_path, user_desktop_dir};
use crate::ipc_client;

/// Shared Win32 named event used to gracefully stop an active `deskpilot-wallpaper.exe`.
pub const STOP_EVENT_NAME: &str = "DeskPilot_RustWpStop_Active";

/// Hard memory budget for decoded/uploaded wallpaper cover thumbnails (24 MiB).
pub const COVER_CACHE_BUDGET_BYTES: usize = 24 * 1024 * 1024;

const DEFAULT_COVER_THUMB_WIDTH: u32 = 320;
const PROFILE_MAX_CHARS: usize = 30_000;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const MAX_SCAN_DEPTH: usize = 3;
const MAX_DIR_STAT_FILES: usize = 256;

const NATIVE_BG_CANDIDATES: &[&str] = &[
    "bg_4k.jpg",
    "bg.jpg",
    "bg.png",
    "sky_shinkai.jpg",
    "preview.jpg",
    "preview.png",
];

const PREVIEW_CANDIDATES: &[&str] = &[
    "preview.jpg",
    "preview.jpeg",
    "preview.png",
    "preview.webp",
    "preview.bmp",
    "preview.gif",
    "bg_4k.jpg",
    "bg.jpg",
    "bg.png",
];

const VIDEO_EXTS: &[&str] = &[".mp4", ".webm", ".mkv", ".mov", ".avi", ".wmv", ".m4v"];
const WEB_EXTS: &[&str] = &[".html", ".htm"];
const DIRECT_MEDIA_EXTS: &[&str] = &[
    ".pkg", ".mp4", ".webm", ".mkv", ".mov", ".avi", ".wmv", ".m4v", ".html", ".htm",
];

const IGNORED_ASSET_DIRS: &[&str] = &[
    "shaders",
    "materials",
    "models",
    "particles",
    "scripts",
    "fonts",
    "effects",
    "presets",
    "locale",
    "locales",
    "bin",
    "ui",
    "plugins",
    "assets",
    "node_modules",
    ".git",
    "cache",
    "uicache",
    "blobssm40",
    "__macosx",
];

const PREFERRED_LOCALES: &[&str] = &[
    "en", "en-gb", "en-us", "zh", "zh-hant", "zh-hk", "zh-tw", "zh-cht", "zh-hans", "zh-sg",
    "zh-cn", "zh-chs",
];

// ============================================================================
// Zero-dependency FIPS 180-4 SHA-256 & Profile Path Compatibility
// ============================================================================

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

/// Computes the uppercase hexadecimal SHA-256 digest of `input` with zero external crates.
pub fn sha256_upper_hex(input: &[u8]) -> String {
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (input.len() as u64).wrapping_mul(8);
    let mut msg = Vec::with_capacity(((input.len() + 9 + 63) / 64) * 64);
    msg.extend_from_slice(input);
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    let mut w = [0u32; 64];
    for block in msg.chunks_exact(64) {
        for (i, chunk) in block.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = String::with_capacity(64);
    for word in h {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{word:08X}");
    }
    out
}

/// Returns `%APPDATA%\DeskPilot\WallpaperProfiles` (falling back to `<exe_dir>\data\WallpaperProfiles`).
pub fn wallpaper_profiles_dir() -> PathBuf {
    deskpilot_appdata_dir().join("WallpaperProfiles")
}

/// Returns the deterministic sidecar profile JSON path for a wallpaper's `project.json`:
/// `%APPDATA%\DeskPilot\WallpaperProfiles\<SHA256_UPPER(ABS_UPPER_PATH)>.json`,
/// 100% compatible with C# `WallpaperSettings.Profile(project)`.
pub fn profile_path_for(project_json_path: &Path) -> PathBuf {
    let abs = absolutize_clean_path(project_json_path);
    let upper = abs.to_string_lossy().replace('/', "\\").to_uppercase();
    let hash = sha256_upper_hex(upper.as_bytes());
    wallpaper_profiles_dir().join(format!("{hash}.json"))
}

// ============================================================================
// Data Models
// ============================================================================

/// Native 4K OpenGL shader wallpaper pack discovered under `wallpapers/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativePackInfo {
    pub id: String,
    pub title: String,
    pub description: String,
    pub dir: PathBuf,
    pub bg_path: Option<PathBuf>,
    pub preview_path: Option<PathBuf>,
}

/// Canonical wallpaper content type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WallpaperKind {
    Scene,
    Video,
    Web,
    Application,
    Other,
}

impl WallpaperKind {
    pub fn from_type_str(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "scene" | "scenes" => Self::Scene,
            "video" => Self::Video,
            "web" => Self::Web,
            "application" | "app" => Self::Application,
            _ => Self::Other,
        }
    }

    pub fn type_str(self) -> &'static str {
        match self {
            Self::Scene => "scene",
            Self::Video => "video",
            Self::Web => "web",
            Self::Application => "application",
            Self::Other => "other",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Scene => "场景",
            Self::Video => "视频",
            Self::Web => "网页",
            Self::Application => "应用",
            Self::Other => "其他",
        }
    }

    pub fn matches_filter(self, filter: WallpaperFilter) -> bool {
        match filter {
            WallpaperFilter::All | WallpaperFilter::Downloaded | WallpaperFilter::Pkg => true,
            WallpaperFilter::Scene => self == Self::Scene,
            WallpaperFilter::Video => self == Self::Video,
            WallpaperFilter::Web => self == Self::Web,
            WallpaperFilter::Other => !matches!(self, Self::Scene | Self::Video | Self::Web),
        }
    }
}

/// Origin category of a scanned wallpaper library item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WallpaperSource {
    Workshop,
    Builtin,
    Imported,
    Local,
}

impl WallpaperSource {
    pub fn label(self) -> &'static str {
        match self {
            Self::Workshop => "工坊下载",
            Self::Builtin => "引擎内置",
            Self::Imported => "本地导入",
            Self::Local => "本地库",
        }
    }
}

/// Metadata for a single wallpaper item in the unified library.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WallpaperEntry {
    pub id: String,
    pub title: String,
    pub kind: WallpaperKind,
    pub source: WallpaperSource,
    pub dir: PathBuf,
    pub project_json_path: Option<PathBuf>,
    pub content_path: Option<PathBuf>,
    pub preview_path: Option<PathBuf>,
    pub size_bytes: u64,
    pub modified_epoch_secs: u64,
    pub is_pkg: bool,
    pub pkg_version: Option<u32>,
    pub effect_count: usize,
}

impl WallpaperEntry {
    pub fn matches_filter(&self, filter: WallpaperFilter) -> bool {
        match filter {
            WallpaperFilter::All => true,
            WallpaperFilter::Downloaded => self.source == WallpaperSource::Workshop,
            WallpaperFilter::Pkg => self.is_pkg,
            other => self.kind.matches_filter(other),
        }
    }
}

/// Category filter tabs in the wallpaper library.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WallpaperFilter {
    All,
    Downloaded,
    Scene,
    Video,
    Web,
    Pkg,
    Other,
}

/// Sort mode for library entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WallpaperSort {
    Default,
    Newest,
    Size,
    Name,
}

/// Engine rendering & audio settings persisted 1:1 in `Renderer\config.json` `<User>.general.user.*`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineSettings {
    pub fps: u32,
    pub resolution: String,
    pub render_scale: u8,
    pub msaa: String,
    pub post_processing: String,
    pub shadows: String,
    pub volumetrics: String,
    pub reflection: bool,
    pub gpu_preference: String,
    pub process_priority: String,
    pub high_precision_timer: bool,
    pub pause_on_occluded: bool,
    pub pause_vram: bool,
    pub wallpaper_volume: u32,
    pub audio_input_volume: u32,
    pub video_hardware_acceleration: bool,
    pub video_audio_output: bool,
    pub glass_max_size: String,
}

impl Default for EngineSettings {
    fn default() -> Self {
        Self {
            fps: 60,
            resolution: "full".to_string(),
            render_scale: 100,
            msaa: "x2".to_string(),
            post_processing: "disabled".to_string(),
            shadows: "medium".to_string(),
            volumetrics: "medium".to_string(),
            reflection: true,
            gpu_preference: "highperf".to_string(),
            process_priority: "normal".to_string(),
            high_precision_timer: true,
            pause_on_occluded: true,
            pause_vram: false,
            wallpaper_volume: 100,
            audio_input_volume: 50,
            video_hardware_acceleration: true,
            video_audio_output: true,
            glass_max_size: "1280x720".to_string(),
        }
    }
}

/// Typed control descriptor for a customizable `project.json` effect property.
#[derive(Debug, Clone, PartialEq)]
pub enum WallpaperPropKind {
    Group,
    Bool,
    Slider { min: f64, max: f64, step: f64 },
    Color,
    Combo { options: Vec<(String, String)> },
    TextInput,
    File,
}

/// Parsed property definition from `project.json -> general.properties`.
#[derive(Debug, Clone, PartialEq)]
pub struct WallpaperPropDef {
    pub key: String,
    pub label: String,
    pub kind: WallpaperPropKind,
    pub default_value: Value,
    pub order: i32,
}

// ============================================================================
// Renderer\config.json Engine Settings & Active Monitor0 Selection
// ============================================================================

/// Locates DeskPilot's self-contained `Renderer` directory (`DeskPilotRuntime\Renderer`).
pub fn renderer_dir() -> PathBuf {
    let mut candidates = Vec::with_capacity(4);
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let trimmed = local.trim();
        if !trimmed.is_empty() {
            candidates.push(
                PathBuf::from(trimmed)
                    .join("DeskPilotRuntime")
                    .join("Renderer"),
            );
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("DeskPilotRuntime").join("Renderer"));
            candidates.push(dir.join("Renderer"));
        }
    }
    candidates.push(deskpilot_appdata_dir().join("Renderer"));

    for cand in &candidates {
        if cand.join("config.json").is_file() || cand.is_dir() {
            return cand.clone();
        }
    }
    candidates
        .into_iter()
        .next()
        .unwrap_or_else(|| deskpilot_appdata_dir().join("Renderer"))
}

/// Returns the canonical `Renderer\config.json` path.
pub fn renderer_config_path() -> PathBuf {
    renderer_dir().join("config.json")
}

/// Loads `EngineSettings` from `Renderer\config.json` (`<User>.general.user.*`).
pub fn load_engine_settings() -> EngineSettings {
    load_engine_settings_from(&renderer_config_path())
}

/// Testable helper loading `EngineSettings` from an explicit `config.json` path.
pub fn load_engine_settings_from(path: &Path) -> EngineSettings {
    let mut out = EngineSettings::default();
    let Some(root) = read_json_object(path) else {
        return out;
    };
    let Some(user) = find_engine_user_obj(&root) else {
        return out;
    };
    if let Some(v) = json_as_u32(user.get("fps")) {
        out.fps = v.clamp(10, 240);
    }
    if let Some(s) = json_as_non_empty_str(user.get("resolution")) {
        out.resolution = s;
    }
    if let Some(v) = json_as_u32(user.get("renderscale")) {
        out.render_scale = (v as u8).clamp(50, 100);
    }
    if let Some(s) = json_as_non_empty_str(user.get("msaa")) {
        out.msaa = s;
    }
    if let Some(s) = json_as_non_empty_str(user.get("postprocessing")) {
        out.post_processing = s;
    }
    if let Some(s) = json_as_non_empty_str(user.get("shadows")) {
        out.shadows = s;
    }
    if let Some(s) = json_as_non_empty_str(user.get("volumetrics")) {
        out.volumetrics = s;
    }
    if let Some(b) = json_as_bool(user.get("reflection")) {
        out.reflection = b;
    }
    if let Some(s) = json_as_non_empty_str(user.get("gpupreference")) {
        out.gpu_preference = s;
    }
    if let Some(s) = json_as_non_empty_str(user.get("processpriority")) {
        out.process_priority = s;
    }
    if let Some(b) = json_as_bool(user.get("highprecisiontimer")) {
        out.high_precision_timer = b;
    }
    if let Some(b) = json_as_bool(user.get("pauseonoccluded")) {
        out.pause_on_occluded = b;
    }
    if let Some(b) = json_as_bool(user.get("pausevram")) {
        out.pause_vram = b;
    }
    if let Some(v) = json_as_u32(user.get("wallpapervolume")) {
        out.wallpaper_volume = v.min(100);
    }
    if let Some(v) = json_as_u32(user.get("audioinputvolume")) {
        out.audio_input_volume = v.min(100);
    }
    if let Some(b) = json_as_bool(user.get("videohardwareacceleration")) {
        out.video_hardware_acceleration = b;
    }
    if let Some(b) = json_as_bool(user.get("videoaudiooutput")) {
        out.video_audio_output = b;
    }
    if let Some(s) = json_as_non_empty_str(user.get("glassmaxsize")) {
        out.glass_max_size = s;
    }
    out
}

/// Atomically persists `EngineSettings` into `Renderer\config.json` without dropping sibling keys.
pub fn save_engine_settings_atomic(settings: &EngineSettings) -> Result<(), String> {
    save_engine_settings_atomic_to(&renderer_config_path(), settings)
}

/// Testable helper saving `EngineSettings` into an explicit `config.json` path.
pub fn save_engine_settings_atomic_to(
    path: &Path,
    settings: &EngineSettings,
) -> Result<(), String> {
    let mut root = read_json_object(path).unwrap_or_default();
    let user_key = current_windows_username();
    let user_obj = ensure_obj(&mut root, &user_key);
    let general = ensure_obj(user_obj, "general");
    let user = ensure_obj(general, "user");

    user.insert("fps".to_string(), json!(settings.fps.clamp(10, 240)));
    user.insert("resolution".to_string(), json!(settings.resolution));
    user.insert(
        "renderscale".to_string(),
        json!(settings.render_scale.clamp(50, 100)),
    );
    user.insert("msaa".to_string(), json!(settings.msaa));
    user.insert(
        "postprocessing".to_string(),
        json!(settings.post_processing),
    );
    user.insert("shadows".to_string(), json!(settings.shadows));
    user.insert("volumetrics".to_string(), json!(settings.volumetrics));
    user.insert("reflection".to_string(), json!(settings.reflection));
    user.insert("gpupreference".to_string(), json!(settings.gpu_preference));
    user.insert(
        "processpriority".to_string(),
        json!(settings.process_priority),
    );
    user.insert(
        "highprecisiontimer".to_string(),
        json!(settings.high_precision_timer),
    );
    user.insert(
        "pauseonoccluded".to_string(),
        json!(settings.pause_on_occluded),
    );
    user.insert("pausevram".to_string(), json!(settings.pause_vram));
    user.insert(
        "wallpapervolume".to_string(),
        json!(settings.wallpaper_volume.min(100)),
    );
    user.insert(
        "audioinputvolume".to_string(),
        json!(settings.audio_input_volume.min(100)),
    );
    user.insert(
        "videohardwareacceleration".to_string(),
        json!(settings.video_hardware_acceleration),
    );
    user.insert(
        "videoaudiooutput".to_string(),
        json!(settings.video_audio_output),
    );
    if !settings.glass_max_size.trim().is_empty() {
        user.insert(
            "glassmaxsize".to_string(),
            json!(settings.glass_max_size.trim()),
        );
    }

    write_json_object_atomic(path, &root)
}

/// Reads the currently selected wallpaper file path from `Renderer\config.json` (`Monitor0.file`).
pub fn load_selected_wallpaper_file() -> Option<String> {
    load_selected_wallpaper_file_from(&renderer_config_path())
}

/// Testable helper reading `Monitor0.file` from an explicit `Renderer\config.json`.
pub fn load_selected_wallpaper_file_from(path: &Path) -> Option<String> {
    let root = read_json_object(path)?;
    let preferred_user = current_windows_username();

    let mut user_keys: Vec<&String> = root
        .keys()
        .filter(|k| k.as_str() != "?installdirectory")
        .collect();
    user_keys.sort_by_key(|k| if **k == preferred_user { 0u8 } else { 1u8 });

    for uk in user_keys {
        let Some(sw) = root
            .get(uk)
            .and_then(Value::as_object)
            .and_then(|u| u.get("general"))
            .and_then(Value::as_object)
            .and_then(|g| g.get("wallpaperconfig"))
            .and_then(Value::as_object)
            .and_then(|wc| wc.get("selectedwallpapers"))
            .and_then(Value::as_object)
        else {
            continue;
        };

        let mut mon_keys: Vec<&String> = sw.keys().collect();
        mon_keys.sort_by_key(|k| if k.as_str() == "Monitor0" { 0u8 } else { 1u8 });
        for mk in mon_keys {
            if let Some(file) = sw
                .get(mk)
                .and_then(Value::as_object)
                .and_then(|m| m.get("file"))
                .and_then(Value::as_str)
            {
                let trimmed = file.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_string());
                }
            }
        }
    }
    None
}

/// Atomically updates `Monitor0.file` inside `Renderer\config.json` and optionally clears playlists.
pub fn save_selected_wallpaper_file(file_path: &str, clear_playlist: bool) -> Result<(), String> {
    save_selected_wallpaper_file_to(&renderer_config_path(), file_path, clear_playlist)
}

/// Testable helper saving `Monitor0.file` into an explicit `Renderer\config.json`.
pub fn save_selected_wallpaper_file_to(
    path: &Path,
    file_path: &str,
    clear_playlist: bool,
) -> Result<(), String> {
    let mut root = read_json_object(path).unwrap_or_default();
    let user_key = current_windows_username();

    if clear_playlist {
        for (k, v) in root.iter_mut() {
            if k == "?installdirectory" {
                continue;
            }
            if let Some(sw) = v
                .as_object_mut()
                .and_then(|u| u.get_mut("general"))
                .and_then(Value::as_object_mut)
                .and_then(|g| g.get_mut("wallpaperconfig"))
                .and_then(Value::as_object_mut)
                .and_then(|wc| wc.get_mut("selectedwallpapers"))
                .and_then(Value::as_object_mut)
            {
                for mon in sw.values_mut() {
                    if let Some(m) = mon.as_object_mut() {
                        m.remove("playlist");
                    }
                }
            }
        }
    }

    let user_obj = ensure_obj(&mut root, &user_key);
    let general = ensure_obj(user_obj, "general");
    let wc = ensure_obj(general, "wallpaperconfig");
    let sw = ensure_obj(wc, "selectedwallpapers");
    let mon0 = ensure_obj(sw, "Monitor0");
    mon0.insert("file".to_string(), Value::String(file_path.to_string()));
    if clear_playlist {
        mon0.remove("playlist");
    }

    write_json_object_atomic(path, &root)
}

// ============================================================================
// Scanners & Parsers (Native Packs, Library Entries, PKG Version, Properties)
// ============================================================================

/// Scans DeskPilot's default native 4K shader pack roots (`<exe_dir>\wallpapers`,
/// `%APPDATA%\DeskPilot\wallpapers`).
pub fn scan_native_packs() -> Vec<NativePackInfo> {
    let mut roots = Vec::with_capacity(2);
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            roots.push(dir.join("wallpapers"));
        }
    }
    roots.push(deskpilot_appdata_dir().join("wallpapers"));
    scan_native_packs_in(&roots)
}

/// Scans native 4K shader packs inside explicit root directories.
/// A valid pack contains `shader.frag` plus at least one bg/preview image.
pub fn scan_native_packs_in(roots: &[PathBuf]) -> Vec<NativePackInfo> {
    let mut seen_ids = HashSet::new();
    let mut packs = Vec::new();

    for root in roots {
        let Ok(rd) = fs::read_dir(root) else {
            continue;
        };
        let mut subdirs: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        subdirs.sort();

        for dir in subdirs {
            if !dir.join("shader.frag").is_file() {
                continue;
            }
            let bg_path = find_first_existing_file(&dir, NATIVE_BG_CANDIDATES);
            if bg_path.is_none() {
                continue;
            }
            let preview_path = find_first_existing_file(&dir, PREVIEW_CANDIDATES)
                .or_else(|| bg_path.clone());
            let id = dir
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            if id.is_empty() || !seen_ids.insert(id.to_ascii_lowercase()) {
                continue;
            }

            let mut title = id.clone();
            let mut description = String::new();
            let proj = dir.join("project.json");
            if let Some(obj) = read_json_object(&proj) {
                if let Some(t) = json_as_non_empty_str(obj.get("title")) {
                    title = t;
                }
                if let Some(d) = json_as_non_empty_str(obj.get("description")) {
                    description = d;
                }
            }

            packs.push(NativePackInfo {
                id,
                title,
                description,
                dir,
                bg_path,
                preview_path,
            });
        }
    }
    packs
}

/// Inspects a `.pkg` binary header for `PKGV(\d{4})` (e.g. `PKGV0025` -> `Some(25)`).
pub fn read_pkg_version(pkg_path: &Path) -> Option<u32> {
    let mut file = File::open(pkg_path).ok()?;
    let mut buf = [0u8; 64];
    let n = file.read(&mut buf).ok()?;
    parse_pkg_version_bytes(&buf[..n])
}

fn parse_pkg_version_bytes(bytes: &[u8]) -> Option<u32> {
    if bytes.len() < 8 {
        return None;
    }
    for i in 0..=bytes.len().saturating_sub(8) {
        if &bytes[i..i + 4] == b"PKGV" {
            let digits = &bytes[i + 4..i + 8];
            if digits.iter().all(u8::is_ascii_digit) {
                let s = std::str::from_utf8(digits).ok()?;
                return s.parse::<u32>().ok();
            }
        }
    }
    None
}

/// Returns the Workshop download directory, checking
/// `%APPDATA%\DeskPilot\WallpaperProfiles\workshop.json` first (matching C# `WorkshopService`),
/// then falling back to legacy `%APPDATA%\DeskPilot\workshop.json`, and finally defaulting to
/// `%APPDATA%\DeskPilot\WorkshopDownloads`.
pub fn workshop_download_root() -> PathBuf {
    let appdata = deskpilot_appdata_dir();
    let candidates = [
        wallpaper_profiles_dir().join("workshop.json"),
        appdata.join("workshop.json"),
    ];
    workshop_download_root_from(&candidates, &appdata.join("WorkshopDownloads"))
}

fn workshop_download_root_from(config_candidates: &[PathBuf], default_dir: &Path) -> PathBuf {
    for cfg in config_candidates {
        if let Some(obj) = read_json_object(cfg) {
            for key in ["downloadDir", "DownloadDir"] {
                if let Some(dir) = json_as_non_empty_str(obj.get(key)) {
                    return PathBuf::from(dir);
                }
            }
        }
    }
    default_dir.to_path_buf()
}

/// Scans all DeskPilot self-contained wallpaper roots, workshop downloads, linked libraries,
/// and imported single folders.
pub fn scan_library_entries() -> Vec<WallpaperEntry> {
    let rend = renderer_dir();
    let my_projects = rend.join("projects").join("myprojects");
    let default_projects = rend.join("projects").join("defaultprojects");
    let workshop_root = workshop_download_root();
    let imported_dirs = load_path_map(&imports_index_path());
    let linked_libs = load_path_map(&libraries_index_path());

    let mut scan_roots = vec![my_projects, default_projects.clone(), workshop_root.clone()];
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            scan_roots.push(dir.join("wallpapers"));
        }
    }
    scan_roots.push(deskpilot_appdata_dir().join("wallpapers"));
    scan_roots.extend(linked_libs);

    scan_library_entries_in(
        &scan_roots,
        Some(&workshop_root),
        Some(&default_projects),
        &imported_dirs,
    )
}

/// Testable multi-root library scanner (max depth 3, ignores asset subdirectories,
/// detects `.pkg` & `PKGVxxxx`, parses `project.json` metadata and editable property count).
pub fn scan_library_entries_in(
    scan_roots: &[PathBuf],
    workshop_root: Option<&Path>,
    builtin_root: Option<&Path>,
    imported_dirs: &[PathBuf],
) -> Vec<WallpaperEntry> {
    let workshop_norm = workshop_root.map(normalize_path_key).filter(|s| !s.is_empty());
    let builtin_norm = builtin_root.map(normalize_path_key).filter(|s| !s.is_empty());
    let imported_set: HashSet<String> = imported_dirs
        .iter()
        .map(|p| normalize_path_key(p))
        .filter(|s| !s.is_empty())
        .collect();

    let mut seen_dirs = HashSet::new();
    let mut results = Vec::new();

    // First scan explicit imported single wallpaper folders directly.
    for dir in imported_dirs {
        if dir.is_dir() {
            try_collect_wallpaper_dir(
                dir,
                workshop_norm.as_deref(),
                builtin_norm.as_deref(),
                &imported_set,
                &mut seen_dirs,
                &mut results,
            );
        }
    }

    // Then walk all configured library roots up to MAX_SCAN_DEPTH.
    for root in scan_roots {
        if !root.is_dir() {
            continue;
        }
        walk_library_root(
            root,
            0,
            workshop_norm.as_deref(),
            builtin_norm.as_deref(),
            &imported_set,
            &mut seen_dirs,
            &mut results,
        );
    }

    results
}

fn walk_library_root(
    dir: &Path,
    depth: usize,
    workshop_norm: Option<&str>,
    builtin_norm: Option<&str>,
    imported_set: &HashSet<String>,
    seen_dirs: &mut HashSet<String>,
    out: &mut Vec<WallpaperEntry>,
) {
    if depth > 0
        && try_collect_wallpaper_dir(
            dir,
            workshop_norm,
            builtin_norm,
            imported_set,
            seen_dirs,
            out,
        )
    {
        return;
    }

    if depth >= MAX_SCAN_DEPTH {
        return;
    }

    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    let mut children: Vec<PathBuf> = rd
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            if !p.is_dir() {
                return None;
            }
            let name = p.file_name()?.to_string_lossy().to_ascii_lowercase();
            if IGNORED_ASSET_DIRS.contains(&name.as_str()) {
                return None;
            }
            Some(p)
        })
        .collect();
    children.sort();

    for sub in children {
        walk_library_root(
            &sub,
            depth + 1,
            workshop_norm,
            builtin_norm,
            imported_set,
            seen_dirs,
            out,
        );
    }
}

fn try_collect_wallpaper_dir(
    dir: &Path,
    workshop_norm: Option<&str>,
    builtin_norm: Option<&str>,
    imported_set: &HashSet<String>,
    seen_dirs: &mut HashSet<String>,
    out: &mut Vec<WallpaperEntry>,
) -> bool {
    // Skip native OpenGL shader packs (those are listed in the Native 4K section).
    if dir.join("shader.frag").is_file() && !has_direct_pkg_or_media(dir) {
        return true;
    }

    let proj_path = dir.join("project.json");
    let has_proj = proj_path.is_file();
    if !has_proj && !has_direct_pkg_or_media(dir) {
        return false;
    }

    let norm = normalize_path_key(dir);
    if norm.is_empty() || !seen_dirs.insert(norm.clone()) {
        return true;
    }

    let folder_name = dir
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "wallpaper".to_string());

    let mut title = folder_name.clone();
    let mut kind = WallpaperKind::Scene;
    let mut raw_file = String::new();
    let mut raw_preview = String::new();
    let mut effect_count = 0usize;

    if has_proj {
        if let Some(obj) = read_json_object(&proj_path) {
            if let Some(t) = json_as_non_empty_str(obj.get("title")) {
                title = t;
            }
            if let Some(ty) = json_as_non_empty_str(obj.get("type")) {
                kind = WallpaperKind::from_type_str(&ty);
            }
            if let Some(f) = json_as_non_empty_str(obj.get("file")) {
                raw_file = f;
            }
            if let Some(p) = json_as_non_empty_str(obj.get("preview")) {
                raw_preview = p;
            }
            effect_count = count_editable_properties(&obj);
        }
    }

    let (content_path, is_pkg, detected_kind) = resolve_content_file(dir, kind, &raw_file);
    if !has_proj {
        kind = detected_kind;
    } else if kind == WallpaperKind::Other && detected_kind != WallpaperKind::Other {
        kind = detected_kind;
    }

    // Must have either a resolved local content file or a project.json with valid URL/content.
    let has_valid_content = content_path.is_some()
        || raw_file.starts_with("http://")
        || raw_file.starts_with("https://");
    if !has_valid_content {
        return true;
    }

    let pkg_version = if is_pkg {
        content_path
            .as_deref()
            .and_then(read_pkg_version)
            .or_else(|| find_first_pkg(dir).as_deref().and_then(read_pkg_version))
    } else {
        None
    };

    let preview_path = resolve_preview_path(dir, &raw_preview);
    let (size_bytes, modified_epoch_secs) = measure_dir_stats(dir);
    let source = classify_source(&norm, workshop_norm, builtin_norm, imported_set);

    out.push(WallpaperEntry {
        id: folder_name,
        title,
        kind,
        source,
        dir: dir.to_path_buf(),
        project_json_path: has_proj.then_some(proj_path),
        content_path,
        preview_path,
        size_bytes,
        modified_epoch_secs,
        is_pkg,
        pkg_version,
        effect_count,
    });
    true
}

fn resolve_content_file(
    dir: &Path,
    hint: WallpaperKind,
    raw_file: &str,
) -> (Option<PathBuf>, bool, WallpaperKind) {
    let trimmed = raw_file.trim();
    if !trimmed.is_empty() {
        let candidate = dir.join(trimmed);
        if candidate.is_file() {
            let ext = lower_ext(&candidate);
            let is_pkg = ext == ".pkg";
            let kind = infer_kind_from_ext(&ext, hint);
            return (Some(candidate), is_pkg, kind);
        }
        // `scene.json` inside project.json often ships packed as `scene.pkg`.
        if trimmed.eq_ignore_ascii_case("scene.json") {
            let pkg = dir.join("scene.pkg");
            if pkg.is_file() {
                return (Some(pkg), true, WallpaperKind::Scene);
            }
        }
    }

    if let Some(pkg) = find_first_pkg(dir) {
        return (Some(pkg), true, WallpaperKind::Scene);
    }
    if let Some(vid) = find_first_with_exts(dir, VIDEO_EXTS) {
        return (Some(vid), false, WallpaperKind::Video);
    }
    if let Some(web) = find_first_with_exts(dir, WEB_EXTS) {
        return (Some(web), false, WallpaperKind::Web);
    }
    if !trimmed.is_empty() && (trimmed.starts_with("http://") || trimmed.starts_with("https://")) {
        return (None, false, WallpaperKind::Web);
    }
    (None, false, hint)
}

fn infer_kind_from_ext(ext: &str, fallback: WallpaperKind) -> WallpaperKind {
    if ext == ".pkg" || ext == ".json" {
        WallpaperKind::Scene
    } else if VIDEO_EXTS.contains(&ext) {
        WallpaperKind::Video
    } else if WEB_EXTS.contains(&ext) {
        WallpaperKind::Web
    } else if ext == ".exe" {
        WallpaperKind::Application
    } else {
        fallback
    }
}

fn resolve_preview_path(dir: &Path, raw_preview: &str) -> Option<PathBuf> {
    let trimmed = raw_preview.trim();
    if !trimmed.is_empty() {
        let p = dir.join(trimmed);
        if p.is_file() {
            return Some(p);
        }
    }
    find_first_existing_file(dir, PREVIEW_CANDIDATES)
}

fn classify_source(
    norm_dir: &str,
    workshop_norm: Option<&str>,
    builtin_norm: Option<&str>,
    imported_set: &HashSet<String>,
) -> WallpaperSource {
    if let Some(w) = workshop_norm {
        if norm_dir == w || norm_dir.starts_with(&format!("{w}\\")) {
            return WallpaperSource::Workshop;
        }
    }
    if norm_dir.contains("\\steamapps\\workshop\\content\\431960\\") {
        return WallpaperSource::Workshop;
    }
    if let Some(b) = builtin_norm {
        if norm_dir == b || norm_dir.starts_with(&format!("{b}\\")) {
            return WallpaperSource::Builtin;
        }
    }
    if imported_set.contains(norm_dir) {
        return WallpaperSource::Imported;
    }
    WallpaperSource::Local
}

fn measure_dir_stats(dir: &Path) -> (u64, u64) {
    let mut total_bytes = 0u64;
    let mut latest_secs = file_mtime_secs(dir);
    let mut stack = vec![(dir.to_path_buf(), 0usize)];
    let mut scanned = 0usize;

    while let Some((cur, depth)) = stack.pop() {
        if scanned >= MAX_DIR_STAT_FILES {
            break;
        }
        let Ok(rd) = fs::read_dir(&cur) else {
            continue;
        };
        for item in rd.flatten() {
            if scanned >= MAX_DIR_STAT_FILES {
                break;
            }
            let path = item.path();
            let Ok(meta) = item.metadata() else {
                continue;
            };
            if meta.is_file() {
                scanned += 1;
                total_bytes = total_bytes.saturating_add(meta.len());
                let mt = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                if mt > latest_secs {
                    latest_secs = mt;
                }
            } else if meta.is_dir() && depth < 2 {
                stack.push((path, depth + 1));
            }
        }
    }

    (total_bytes, latest_secs)
}

fn file_mtime_secs(path: &Path) -> u64 {
    fs::metadata(path)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Filters and sorts wallpaper entries, returning indices into `entries`.
/// Supports multi-token case-insensitive matching against title, id, type/kind label,
/// folder path, source label, and `"pkg"` (when `entry.is_pkg`).
pub fn filter_and_sort_entries(
    entries: &[WallpaperEntry],
    filter: WallpaperFilter,
    sort: WallpaperSort,
    query: &str,
    active_path: Option<&str>,
) -> Vec<usize> {
    let tokens: Vec<String> = query
        .split_whitespace()
        .map(|t| t.to_ascii_lowercase())
        .collect();
    let active_norm = active_path
        .map(|s| normalize_path_str(s))
        .filter(|s| !s.is_empty());

    let mut indices: Vec<usize> = entries
        .iter()
        .enumerate()
        .filter(|(_, e)| {
            if !e.matches_filter(filter) {
                return false;
            }
            if tokens.is_empty() {
                return true;
            }
            matches_search_tokens(e, &tokens)
        })
        .map(|(i, _)| i)
        .collect();

    indices.sort_by(|&ia, &ib| {
        let a = &entries[ia];
        let b = &entries[ib];
        match sort {
            WallpaperSort::Newest => b
                .modified_epoch_secs
                .cmp(&a.modified_epoch_secs)
                .then_with(|| cmp_titles_ci(&a.title, &b.title)),
            WallpaperSort::Size => b
                .size_bytes
                .cmp(&a.size_bytes)
                .then_with(|| cmp_titles_ci(&a.title, &b.title)),
            WallpaperSort::Name => cmp_titles_ci(&a.title, &b.title),
            WallpaperSort::Default => {
                let a_act = is_entry_active(a, active_norm.as_deref());
                let b_act = is_entry_active(b, active_norm.as_deref());
                b_act
                    .cmp(&a_act)
                    .then_with(|| cmp_titles_ci(&a.title, &b.title))
            }
        }
    });

    indices
}

fn matches_search_tokens(entry: &WallpaperEntry, tokens: &[String]) -> bool {
    let title = entry.title.to_lowercase();
    let id = entry.id.to_lowercase();
    let type_str = entry.kind.type_str();
    let kind_label = entry.kind.label().to_lowercase();
    let folder = entry.dir.to_string_lossy().to_lowercase();
    let source_label = entry.source.label().to_lowercase();

    tokens.iter().all(|tk| {
        title.contains(tk)
            || id.contains(tk)
            || type_str.contains(tk)
            || kind_label.contains(tk)
            || folder.contains(tk)
            || source_label.contains(tk)
            || (entry.is_pkg && "pkg".contains(tk.as_str()))
    })
}

fn is_entry_active(entry: &WallpaperEntry, active_norm: Option<&str>) -> bool {
    let Some(act) = active_norm else {
        return false;
    };
    let dir_norm = normalize_path_key(&entry.dir);
    if !dir_norm.is_empty() && (act == dir_norm || act.starts_with(&format!("{dir_norm}\\"))) {
        return true;
    }
    if let Some(ref p) = entry.project_json_path {
        if normalize_path_key(p) == act {
            return true;
        }
    }
    if let Some(ref c) = entry.content_path {
        if normalize_path_key(c) == act {
            return true;
        }
    }
    false
}

fn cmp_titles_ci(a: &str, b: &str) -> std::cmp::Ordering {
    a.to_lowercase().cmp(&b.to_lowercase()).then_with(|| a.cmp(b))
}

/// Parses localized, sorted effect property definitions from `project.json`.
/// Applies `PreferredLocales` (`en`..`zh-chs`), strips `<[^>]*>` HTML tags,
/// maps `ui_browse_properties_scheme_color` / `schemecolor` -> `"主题色"`, and sorts by `order`/`index`.
pub fn parse_project_properties(project_json_path: &Path) -> Vec<WallpaperPropDef> {
    let Some(root) = read_json_object(project_json_path) else {
        return Vec::new();
    };
    parse_project_properties_obj(&root)
}

fn parse_project_properties_obj(root: &Map<String, Value>) -> Vec<WallpaperPropDef> {
    let Some(general) = root.get("general").and_then(Value::as_object) else {
        return Vec::new();
    };
    let Some(props) = general.get("properties").and_then(Value::as_object) else {
        return Vec::new();
    };

    // Merge localization tables in exact PreferredLocales order (later locales override earlier).
    let mut loc_map: HashMap<String, String> = HashMap::new();
    if let Some(loc_root) = general.get("localization").and_then(Value::as_object) {
        let by_locale: HashMap<String, &Map<String, Value>> = loc_root
            .iter()
            .filter_map(|(k, v)| v.as_object().map(|m| (k.to_ascii_lowercase(), m)))
            .collect();
        for &code in PREFERRED_LOCALES {
            if let Some(table) = by_locale.get(code) {
                for (tk, tv) in *table {
                    if let Some(s) = json_as_non_empty_str(Some(tv)) {
                        loc_map.insert(tk.to_ascii_lowercase(), s);
                    }
                }
            }
        }
    }

    let mut out = Vec::new();
    for (key, raw_val) in props {
        let Some(field) = raw_val.as_object() else {
            continue;
        };
        let prop_type = json_as_non_empty_str(field.get("type"))
            .unwrap_or_default()
            .to_ascii_lowercase();
        if prop_type != "group" && !is_valid_prop_key(key) {
            continue;
        }

        let kind = match prop_type.as_str() {
            "group" => WallpaperPropKind::Group,
            "bool" => WallpaperPropKind::Bool,
            "slider" => {
                let min = json_as_f64(field.get("min")).unwrap_or(0.0);
                let max = json_as_f64(field.get("max")).unwrap_or(100.0);
                let step = json_as_f64(field.get("step"))
                    .filter(|s| *s > 0.0)
                    .unwrap_or_else(|| {
                        if json_as_bool(field.get("editable")).unwrap_or(false)
                            || (max - min).abs() <= 2.0
                        {
                            0.01
                        } else {
                            1.0
                        }
                    });
                WallpaperPropKind::Slider { min, max, step }
            }
            "color" => WallpaperPropKind::Color,
            "combo" => {
                let mut options = Vec::new();
                if let Some(arr) = field.get("options").and_then(Value::as_array) {
                    for opt in arr {
                        if let Some(o) = opt.as_object() {
                            let val_str = json_to_scalar_string(o.get("value"));
                            let raw_lbl = json_as_non_empty_str(o.get("label"))
                                .unwrap_or_else(|| val_str.clone());
                            let lbl = clean_localized_label(&raw_lbl, &loc_map, "");
                            options.push((val_str, lbl));
                        }
                    }
                }
                WallpaperPropKind::Combo { options }
            }
            "textinput" => WallpaperPropKind::TextInput,
            "file" | "scenetexture" => WallpaperPropKind::File,
            _ => continue,
        };

        let order = json_as_f64(field.get("order"))
            .or_else(|| json_as_f64(field.get("index")))
            .map(|n| n.round() as i32)
            .unwrap_or(9999);

        let raw_text = json_as_non_empty_str(field.get("text"))
            .or_else(|| json_as_non_empty_str(field.get("label")))
            .unwrap_or_else(|| key.clone());
        let label = clean_localized_label(&raw_text, &loc_map, key);

        let default_value = field.get("value").cloned().unwrap_or_else(|| match kind {
            WallpaperPropKind::Bool => Value::Bool(false),
            WallpaperPropKind::Slider { min, .. } => json!(min),
            _ => Value::String(String::new()),
        });

        out.push(WallpaperPropDef {
            key: if prop_type == "group" {
                String::new()
            } else {
                key.clone()
            },
            label,
            kind,
            default_value,
            order,
        });
    }

    out.sort_by(|a, b| a.order.cmp(&b.order).then_with(|| a.key.cmp(&b.key)));
    out
}

fn count_editable_properties(root: &Map<String, Value>) -> usize {
    parse_project_properties_obj(root)
        .into_iter()
        .filter(|p| !matches!(p.kind, WallpaperPropKind::Group))
        .count()
}

fn is_valid_prop_key(key: &str) -> bool {
    !key.is_empty()
        && key
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

fn clean_localized_label(raw: &str, loc_map: &HashMap<String, String>, key: &str) -> String {
    let key_lower = key.trim().to_ascii_lowercase();
    let raw_lower = raw.trim().to_ascii_lowercase();
    if raw_lower == "ui_browse_properties_scheme_color" || key_lower == "schemecolor" {
        return "主题色".to_string();
    }
    let localized = loc_map
        .get(&raw_lower)
        .map(String::as_str)
        .unwrap_or(raw);
    let stripped = strip_html_tags(localized);
    let trimmed = stripped.trim();
    if trimmed.is_empty() {
        key.to_string()
    } else {
        trimmed.to_string()
    }
}

fn strip_html_tags(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_tag = false;
    for ch in input.chars() {
        match ch {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out
}

// ============================================================================
// Sidecar Profile Persistence & imports.json / libraries.json Helpers
// ============================================================================

/// Loads saved per-wallpaper property overrides from its SHA-256 sidecar JSON file.
pub fn load_wallpaper_profile(project_json_path: &Path) -> Map<String, Value> {
    let path = profile_path_for(project_json_path);
    read_json_object(&path).unwrap_or_default()
}

/// Atomically saves per-wallpaper property overrides with a 30,000-char payload guard
/// and `.tmp` + `.bak` + `MoveFileExW` replacement.
pub fn save_wallpaper_profile_atomic(
    project_json_path: &Path,
    map: &Map<String, Value>,
) -> Result<PathBuf, String> {
    let path = profile_path_for(project_json_path);
    save_wallpaper_profile_atomic_to(&path, map)?;
    Ok(path)
}

fn save_wallpaper_profile_atomic_to(path: &Path, map: &Map<String, Value>) -> Result<(), String> {
    let compact = serde_json::to_string(&Value::Object(map.clone()))
        .map_err(|e| format!("序列化壁纸动效参数失败: {e}"))?;
    if compact.chars().count() > PROFILE_MAX_CHARS {
        return Err("动效参数过长（超过 30000 字符），请缩短自定义文字。".to_string());
    }
    write_json_object_atomic(path, map)
}

/// Returns `%APPDATA%\DeskPilot\WallpaperProfiles\imports.json`.
pub fn imports_index_path() -> PathBuf {
    wallpaper_profiles_dir().join("imports.json")
}

/// Returns `%APPDATA%\DeskPilot\WallpaperProfiles\libraries.json`.
pub fn libraries_index_path() -> PathBuf {
    wallpaper_profiles_dir().join("libraries.json")
}

/// Reads a `{ "<path>": true }` JSON index map (`imports.json` / `libraries.json`).
pub fn load_path_map(path: &Path) -> Vec<PathBuf> {
    let Some(obj) = read_json_object(path) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(obj.len());
    for key in obj.keys() {
        let trimmed = key.trim();
        if !trimmed.is_empty() {
            out.push(PathBuf::from(trimmed));
        }
    }
    out
}

/// Atomically writes a `{ "<path>": true }` JSON index map (`imports.json` / `libraries.json`).
pub fn save_path_map_atomic(path: &Path, paths: &[PathBuf]) -> Result<(), String> {
    let mut map = Map::new();
    let mut seen = HashSet::new();
    for p in paths {
        let clean = absolutize_clean_path(p);
        let s = clean.to_string_lossy().trim_end_matches('\\').to_string();
        let norm = normalize_path_str(&s);
        if !norm.is_empty() && seen.insert(norm) {
            map.insert(s, Value::Bool(true));
        }
    }
    write_json_object_atomic(path, &map)
}

/// Atomically registers `dir` into `%APPDATA%\DeskPilot\WallpaperProfiles\libraries.json` if not
/// already present (case-insensitive deduplication, matching C# `WallpaperImports.AddDirectory`).
/// Returns `Ok(true)` when newly inserted, `Ok(false)` when already present or empty.
pub fn register_library_directory(dir: &Path) -> Result<bool, String> {
    register_library_directory_in(&libraries_index_path(), dir)
}

/// Testable helper registering `dir` into an explicit `libraries.json` path.
pub fn register_library_directory_in(index_path: &Path, dir: &Path) -> Result<bool, String> {
    let raw_str = dir.to_string_lossy();
    if raw_str.trim().is_empty() {
        return Ok(false);
    }
    let clean = absolutize_clean_path(dir);
    let clean_str = clean.to_string_lossy().trim_end_matches('\\').to_string();
    let target_norm = normalize_path_str(&clean_str);
    if target_norm.is_empty() {
        return Ok(false);
    }

    let mut obj = read_json_object(index_path).unwrap_or_default();
    let already_exists = obj.keys().any(|k| normalize_path_str(k) == target_norm);
    if already_exists {
        return Ok(false);
    }
    obj.insert(clean_str, Value::Bool(true));
    write_json_object_atomic(index_path, &obj)?;
    Ok(true)
}

/// Removes `folder` from `%APPDATA%\DeskPilot\WallpaperProfiles\imports.json` (case-insensitive).
pub fn unlink_import(folder: &Path) -> Result<bool, String> {
    unlink_import_in(&imports_index_path(), folder)
}

/// Testable helper removing `folder` from an explicit `imports.json` path.
pub fn unlink_import_in(index_path: &Path, folder: &Path) -> Result<bool, String> {
    let Some(mut obj) = read_json_object(index_path) else {
        return Ok(false);
    };
    let target_norm = normalize_path_key(folder);
    if target_norm.is_empty() {
        return Ok(false);
    }
    let before = obj.len();
    obj.retain(|k, _| normalize_path_str(k) != target_norm);
    if obj.len() == before {
        return Ok(false);
    }
    write_json_object_atomic(index_path, &obj)?;
    Ok(true)
}

// ============================================================================
// Delete Safety (Recycle Bin Only, Never Permanent Deletion)
// ============================================================================

/// Returns `true` if `target` is a drive root, UNC root, invalid path, or equal to / an ancestor
/// of any directory in `protected_roots`.
pub fn is_protected_delete_target(target: &Path, protected_roots: &[PathBuf]) -> bool {
    let raw = target.to_string_lossy();
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return true;
    }
    let raw_norm = normalize_path_str(trimmed);
    if is_drive_or_unc_root(&raw_norm) {
        return true;
    }
    let abs = absolutize_clean_path(target);
    let norm = normalize_path_key(&abs);
    if norm.is_empty() || is_drive_or_unc_root(&norm) {
        return true;
    }

    let prefix_with_sep = format!("{norm}\\");
    for root in protected_roots {
        let r_norm = normalize_path_key(&absolutize_clean_path(root));
        if r_norm.is_empty() {
            continue;
        }
        if norm == r_norm || r_norm.starts_with(&prefix_with_sep) {
            return true;
        }
    }
    false
}

fn is_drive_or_unc_root(norm: &str) -> bool {
    if norm.is_empty() {
        return true;
    }
    // Reject drive roots such as "c:" or "d:" (trailing slashes already stripped)
    let bytes = norm.as_bytes();
    if bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return true;
    }
    // Reject UNC roots such as "\\server" or "\\server\share"
    if let Some(rest) = norm.strip_prefix(r"\\") {
        let parts: Vec<&str> = rest.split('\\').filter(|s| !s.is_empty()).collect();
        if parts.len() <= 2 {
            return true;
        }
    }
    false
}

/// Builds DeskPilot's default set of protected directories that must never be deleted.
pub fn default_protected_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            roots.push(dir.to_path_buf());
            roots.push(dir.join("wallpapers"));
        }
    }
    for env_key in ["WINDIR", "SystemRoot", "USERPROFILE", "APPDATA", "LOCALAPPDATA"] {
        if let Ok(val) = std::env::var(env_key) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                roots.push(PathBuf::from(trimmed));
            }
        }
    }
    if let Some(d) = user_desktop_dir() {
        roots.push(d);
    }
    if let Some(d) = public_desktop_dir() {
        roots.push(d);
    }
    let appdata_dp = deskpilot_appdata_dir();
    roots.push(appdata_dp.clone());
    roots.push(appdata_dp.join("wallpapers"));
    roots.push(workshop_download_root());

    let rend = renderer_dir();
    roots.push(rend.clone());
    roots.push(rend.join("projects"));
    roots.push(rend.join("projects").join("myprojects"));
    roots.push(rend.join("projects").join("defaultprojects"));
    roots.extend(load_path_map(&libraries_index_path()));
    roots
}

/// Safely moves a wallpaper entry's folder to the Windows Recycle Bin (NEVER `remove_dir_all`),
/// stopping playback first if `is_active`, and cleans up `imports.json` & sidecar profile JSON.
pub fn delete_wallpaper_entry(entry: &WallpaperEntry, is_active: bool) -> Result<(), String> {
    if is_protected_delete_target(&entry.dir, &default_protected_roots()) {
        return Err("目标目录为受保护的磁盘根目录或系统/壁纸库根目录，已拦截删除。".to_string());
    }
    if !entry.dir.is_dir() {
        return Err(format!("壁纸目录不存在：{}", entry.dir.display()));
    }

    let dir_norm = normalize_path_key(&entry.dir);
    let has_marker = entry.dir.join("project.json").is_file()
        || has_direct_pkg_or_media(&entry.dir)
        || entry
            .content_path
            .as_ref()
            .map(|c| {
                let cn = normalize_path_key(c);
                cn.starts_with(&format!("{dir_norm}\\")) && c.is_file()
            })
            .unwrap_or(false);
    if !has_marker {
        return Err("目录内未检测到有效的壁纸项目文件，为防误删已拦截。".to_string());
    }

    if is_active {
        let _ = ipc_client::native_wallpaper_action("stop_for_we");
        signal_stop_event();
        std::thread::sleep(Duration::from_millis(120));
    }

    let path_str = entry.dir.to_string_lossy().into_owned();
    recycle_path(&path_str)?;

    let _ = unlink_import(&entry.dir);
    if let Some(ref proj) = entry.project_json_path {
        let profile = profile_path_for(proj);
        if profile.is_file() {
            let _ = fs::remove_file(&profile);
        }
    }
    Ok(())
}

// ============================================================================
// Thumbnail Decoder & Generic 24 MiB LRU Cover Cache
// ============================================================================

/// Decodes a wallpaper preview/cover image directly from disk into premultiplied BGRA8 bytes
/// scaled proportionally to `max_width` (defaults to 320px when `max_width == 0`), with zero
/// temporary disk files.
pub fn decode_cover_thumb(path: &Path, max_width: u32) -> Option<DecodedImage> {
    let target_w = if max_width == 0 {
        DEFAULT_COVER_THUMB_WIDTH
    } else {
        max_width
    };
    let reader = ImageReader::open(path).ok()?.with_guessed_format().ok()?;
    let img = reader.decode().ok()?;
    let (orig_w, orig_h) = (img.width(), img.height());
    if orig_w == 0 || orig_h == 0 {
        return None;
    }

    let resized = if orig_w > target_w {
        let new_h = ((orig_h as u64 * target_w as u64) / (orig_w as u64)).max(1) as u32;
        img.resize_exact(target_w, new_h, FilterType::Triangle)
    } else {
        img
    };

    let rgba = resized.to_rgba8();
    let (width, height) = rgba.dimensions();
    let raw = rgba.as_raw();
    let mut premul_bgra = Vec::with_capacity(raw.len());

    for px in raw.chunks_exact(4) {
        let r = px[0] as u16;
        let g = px[1] as u16;
        let b = px[2] as u16;
        let a = px[3] as u16;
        match a {
            0 => premul_bgra.extend_from_slice(&[0, 0, 0, 0]),
            255 => premul_bgra.extend_from_slice(&[b as u8, g as u8, r as u8, 255]),
            _ => {
                let pb = ((b * a + 127) / 255) as u8;
                let pg = ((g * a + 127) / 255) as u8;
                let pr = ((r * a + 127) / 255) as u8;
                premul_bgra.extend_from_slice(&[pb, pg, pr, a as u8]);
            }
        }
    }

    Some(DecodedImage {
        width,
        height,
        premul_bgra,
    })
}

/// A single entry stored in [`CoverThumbCache`].
#[derive(Debug)]
pub struct CoverCacheEntry<T> {
    pub payload: T,
    pub width: u32,
    pub height: u32,
    pub bytes: usize,
    pub last_use_seq: u64,
}

/// Deterministic LRU cache bounded by a strict byte budget (default 24 MiB).
/// Generic over `T` so headless tests can use `T = ()` while Direct2D UI uses `T = ID2D1Bitmap1`.
#[derive(Debug)]
pub struct CoverThumbCache<T> {
    entries: HashMap<String, CoverCacheEntry<T>>,
    budget_bytes: usize,
    total_bytes: usize,
    seq: u64,
}

impl<T> Default for CoverThumbCache<T> {
    fn default() -> Self {
        Self::with_default_budget()
    }
}

impl<T> CoverThumbCache<T> {
    pub fn new(budget_bytes: usize) -> Self {
        Self {
            entries: HashMap::new(),
            budget_bytes,
            total_bytes: 0,
            seq: 0,
        }
    }

    pub fn with_default_budget() -> Self {
        Self::new(COVER_CACHE_BUDGET_BYTES)
    }

    #[inline]
    pub fn budget_bytes(&self) -> usize {
        self.budget_bytes
    }

    #[inline]
    pub fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn contains_key(&self, key: &str) -> bool {
        self.entries.contains_key(key)
    }

    pub fn get(&self, key: &str) -> Option<&CoverCacheEntry<T>> {
        self.entries.get(key)
    }

    /// Returns a mutable reference to the entry and refreshes its LRU sequence counter.
    pub fn get_mut(&mut self, key: &str) -> Option<&mut CoverCacheEntry<T>> {
        self.seq = self.seq.wrapping_add(1);
        let next_seq = self.seq;
        let entry = self.entries.get_mut(key)?;
        entry.last_use_seq = next_seq;
        Some(entry)
    }

    /// Inserts or replaces `key` and evicts least-recently-used entries until `total_bytes <= budget_bytes`.
    pub fn insert(
        &mut self,
        key: impl Into<String>,
        payload: T,
        width: u32,
        height: u32,
        bytes: usize,
    ) {
        let key_str = key.into();
        if let Some(prev) = self.entries.remove(&key_str) {
            self.total_bytes = self.total_bytes.saturating_sub(prev.bytes);
        }
        self.seq = self.seq.wrapping_add(1);
        self.total_bytes = self.total_bytes.saturating_add(bytes);
        self.entries.insert(
            key_str,
            CoverCacheEntry {
                payload,
                width,
                height,
                bytes,
                last_use_seq: self.seq,
            },
        );
        self.evict_to_budget(self.budget_bytes);
    }

    pub fn remove(&mut self, key: &str) -> Option<CoverCacheEntry<T>> {
        let removed = self.entries.remove(key)?;
        self.total_bytes = self.total_bytes.saturating_sub(removed.bytes);
        Some(removed)
    }

    /// Evicts oldest entries (smallest `last_use_seq`, tie-broken by key for determinism)
    /// until `self.total_bytes <= budget`.
    pub fn evict_to_budget(&mut self, budget: usize) {
        if budget == 0 {
            self.clear();
            return;
        }
        while self.total_bytes > budget && !self.entries.is_empty() {
            let victim = self
                .entries
                .iter()
                .min_by(|(ka, va), (kb, vb)| {
                    va.last_use_seq.cmp(&vb.last_use_seq).then_with(|| ka.cmp(kb))
                })
                .map(|(k, _)| k.clone());
            let Some(k) = victim else {
                break;
            };
            if let Some(removed) = self.entries.remove(&k) {
                self.total_bytes = self.total_bytes.saturating_sub(removed.bytes);
            }
        }
    }

    /// Trims cached entries down to `bytes` (e.g. `trim_to(0)` on tray hide / sleep).
    pub fn trim_to(&mut self, bytes: usize) {
        self.evict_to_budget(bytes);
    }

    /// Releases all cached payloads immediately and resets `total_bytes` to 0.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.total_bytes = 0;
    }
}

// ============================================================================
// Silent Pure-Rust Wallpaper Runner (`deskpilot-wallpaper.exe`)
// ============================================================================

/// Zero-console launcher & lifecycle controller for `deskpilot-wallpaper.exe`.
pub struct WallpaperRunner;

impl WallpaperRunner {
    pub fn find_wallpaper_exe() -> Option<PathBuf> {
        find_wallpaper_exe()
    }

    pub fn find_we_assets_dir() -> Option<PathBuf> {
        find_we_assets_dir()
    }

    pub fn signal_stop_event() {
        signal_stop_event();
    }

    pub fn find_resident_host_pid() -> u32 {
        find_resident_host_pid()
    }

    pub fn apply_library_wallpaper(
        entry: &WallpaperEntry,
        store: &mut ConfigStore,
        engine: &EngineSettings,
        muted: bool,
    ) -> Result<String, String> {
        apply_library_wallpaper(entry, store, engine, muted)
    }

    pub fn apply_native_pack(
        pack: &NativePackInfo,
        store: &mut ConfigStore,
    ) -> Result<String, String> {
        apply_native_pack(pack, store)
    }

    pub fn stop_active_wallpaper(store: &mut ConfigStore) {
        stop_active_wallpaper(store);
    }
}

/// Locates `deskpilot-wallpaper.exe` next to the current executable or in workspace build dirs.
pub fn find_wallpaper_exe() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("deskpilot-wallpaper.exe"));
            candidates.push(dir.join("runtime").join("deskpilot-wallpaper.exe"));
            if let Some(parent) = dir.parent() {
                candidates.push(parent.join("deskpilot-wallpaper.exe"));
                candidates.push(parent.join("release").join("deskpilot-wallpaper.exe"));
            }
        }
    }
    candidates.push(renderer_dir().join("deskpilot-wallpaper.exe"));
    candidates.into_iter().find(|p| p.is_file())
}

/// Locates Wallpaper Engine shared `assets` directory (if bundled alongside `Renderer` or exe).
pub fn find_we_assets_dir() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    let rend = renderer_dir();
    candidates.push(rend.join("assets"));
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("assets"));
            candidates.push(dir.join("DeskPilotRuntime").join("Renderer").join("assets"));
        }
    }
    candidates.into_iter().find(|p| p.is_dir())
}

/// Signals the Win32 named stop event (`DeskPilot_RustWpStop_Active`) via `OpenEventW` + `SetEvent`
/// with deterministic RAII `CloseHandle` and zero console window.
pub fn signal_stop_event() {
    let wide = to_wide_z(STOP_EVENT_NAME);
    let raw_handle = unsafe {
        OpenEventW(EVENT_MODIFY_STATE, false, PCWSTR(wide.as_ptr()))
            .or_else(|_| CreateEventW(None, true, false, PCWSTR(wide.as_ptr())))
    };
    let Ok(raw_handle) = raw_handle else {
        return;
    };
    let Some(guard) = HandleGuard::new(raw_handle) else {
        return;
    };
    unsafe {
        let _ = SetEvent(guard.raw());
    }
}

/// Resets the shared manual-reset stop event (`DeskPilot_RustWpStop_Active`) to unsignaled
/// before launching a fresh `deskpilot-wallpaper.exe` in host-offline fallback mode.
pub fn reset_stop_event() {
    let wide = to_wide_z(STOP_EVENT_NAME);
    let Ok(raw_handle) = (unsafe { CreateEventW(None, true, false, PCWSTR(wide.as_ptr())) }) else {
        return;
    };
    let Some(guard) = HandleGuard::new(raw_handle) else {
        return;
    };
    unsafe {
        let _ = ResetEvent(guard.raw());
    }
}

/// Maps `config.json`'s `GlassBackdropQuality` (`performance` / `balanced` / `ultra`)
/// to the exact `--glass-max-size` string used by `deskpilot-host/src/wallpaper_guard.rs`.
pub fn glass_max_size_for_quality(quality: &str) -> &'static str {
    match quality.trim().to_ascii_lowercase().as_str() {
        "performance" => "640x360",
        "ultra" => "1920x1080",
        _ => "1280x720",
    }
}

/// Returns `true` if a `deskpilot-host.exe` command line belongs to the crash watchdog helper
/// (`--watchdog`), which must NEVER be bound as `--parent-pid`.
pub fn is_watchdog_host_cmdline(cmdline: &str) -> bool {
    cmdline
        .split_whitespace()
        .any(|tok| tok.trim_matches('"').eq_ignore_ascii_case("--watchdog"))
}

fn is_probe_or_oneshot_wallpaper_cmdline(cmdline: &str) -> bool {
    cmdline.split_whitespace().any(|tok| {
        let lower = tok.trim_matches('"').to_ascii_lowercase();
        lower.starts_with("--check-")
            || lower == "--render-out"
            || lower == "--out"
            || lower == "--synthetic"
            || lower == "--synthetic-host"
    })
}

fn query_process_command_line_by_handle(process_handle: HANDLE) -> Option<String> {
    #[repr(C)]
    struct UnicodeString {
        length: u16,
        maximum_length: u16,
        buffer: *const u16,
    }
    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtQueryInformationProcess(
            process_handle: *mut core::ffi::c_void,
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

    if process_handle.is_invalid() || process_handle == INVALID_HANDLE_VALUE {
        return None;
    }
    let mut words = vec![0u64; 256];
    let mut ret_len: u32 = 0;
    let mut status = unsafe {
        NtQueryInformationProcess(
            process_handle.0,
            PROCESS_COMMAND_LINE_INFORMATION,
            words.as_mut_ptr().cast(),
            (words.len() * std::mem::size_of::<u64>()) as u32,
            &mut ret_len,
        )
    };
    if matches!(
        status,
        STATUS_INFO_LENGTH_MISMATCH | STATUS_BUFFER_TOO_SMALL | STATUS_BUFFER_OVERFLOW
    ) && ret_len > 0
        && (ret_len as usize) <= 128 * 1024
    {
        words.resize((ret_len as usize).div_ceil(std::mem::size_of::<u64>()), 0);
        status = unsafe {
            NtQueryInformationProcess(
                process_handle.0,
                PROCESS_COMMAND_LINE_INFORMATION,
                words.as_mut_ptr().cast(),
                (words.len() * std::mem::size_of::<u64>()) as u32,
                &mut ret_len,
            )
        };
    }
    if status < 0 {
        return None;
    }
    let byte_len = words.len() * std::mem::size_of::<u64>();
    if byte_len < std::mem::size_of::<UnicodeString>() {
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
    let slice = unsafe { std::slice::from_raw_parts(us.buffer, utf16_len) };
    Some(String::from_utf16_lossy(slice))
}

fn find_running_resident_wallpaper_pids() -> Vec<u32> {
    let mut pids = vec![0u32; 2048];
    let mut bytes_returned = 0u32;
    let ok = unsafe {
        EnumProcesses(
            pids.as_mut_ptr(),
            (pids.len() * std::mem::size_of::<u32>()) as u32,
            &mut bytes_returned,
        )
    };
    if ok.is_err() || bytes_returned == 0 {
        return Vec::new();
    }
    let count = (bytes_returned as usize / std::mem::size_of::<u32>()).min(pids.len());
    let mut name_buf = [0u16; 1024];
    let mut found = Vec::new();

    for &pid in &pids[..count] {
        if pid == 0 {
            continue;
        }
        let Ok(raw_proc) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) })
        else {
            continue;
        };
        let Some(guard) = HandleGuard::new(raw_proc) else {
            continue;
        };
        let mut len = name_buf.len() as u32;
        let queried = unsafe {
            QueryFullProcessImageNameW(
                guard.raw(),
                PROCESS_NAME_WIN32,
                PWSTR(name_buf.as_mut_ptr()),
                &mut len,
            )
        };
        if queried.is_ok() && len > 0 {
            let full = String::from_utf16_lossy(&name_buf[..len as usize]);
            if let Some(file_name) = Path::new(&full).file_name().and_then(OsStr::to_str)
                && file_name.eq_ignore_ascii_case("deskpilot-wallpaper.exe")
                && let Some(cmdline) = query_process_command_line_by_handle(guard.raw())
                && !is_probe_or_oneshot_wallpaper_cmdline(&cmdline)
            {
                found.push(pid);
            }
        }
    }
    found
}

fn stop_existing_wallpapers_wait(max_wait_ms: u64, reset_after: bool) {
    let old_pids = find_running_resident_wallpaper_pids();
    signal_stop_event();

    if !old_pids.is_empty() {
        let mut handles: Vec<(HandleGuard, bool)> = Vec::with_capacity(old_pids.len());
        for pid in old_pids {
            if let Ok(raw) =
                unsafe { OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_TERMINATE, false, pid) }
                && let Some(g) = HandleGuard::new(raw)
            {
                handles.push((g, true));
            } else if let Ok(raw) = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) }
                && let Some(g) = HandleGuard::new(raw)
            {
                handles.push((g, false));
            }
        }

        let deadline = Instant::now() + Duration::from_millis(max_wait_ms);
        loop {
            let any_alive = handles
                .iter()
                .any(|(g, _)| unsafe { WaitForSingleObject(g.raw(), 0) } != WAIT_OBJECT_0);
            if !any_alive || Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }

        for (g, can_terminate) in handles {
            if unsafe { WaitForSingleObject(g.raw(), 0) } != WAIT_OBJECT_0 && can_terminate {
                unsafe {
                    let _ = TerminateProcess(g.raw(), 0);
                    let _ = WaitForSingleObject(g.raw(), 200);
                }
            }
        }
    }

    if reset_after {
        reset_stop_event();
    }
}

/// Performs a read-only process lookup for resident `deskpilot-host.exe` (explicitly excluding
/// `--watchdog` helper processes) so `--parent-pid` binds to the long-lived resident host
/// instead of the transient console or watchdog process. Returns `0` if absent.
pub fn find_resident_host_pid() -> u32 {
    let mut pids = vec![0u32; 2048];
    let mut bytes_returned = 0u32;
    let ok = unsafe {
        EnumProcesses(
            pids.as_mut_ptr(),
            (pids.len() * std::mem::size_of::<u32>()) as u32,
            &mut bytes_returned,
        )
    };
    if ok.is_err() || bytes_returned == 0 {
        return 0;
    }

    let count = (bytes_returned as usize / std::mem::size_of::<u32>()).min(pids.len());
    let mut name_buf = [0u16; 1024];

    for &pid in &pids[..count] {
        if pid == 0 {
            continue;
        }
        let Ok(raw_proc) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) })
        else {
            continue;
        };
        let Some(guard) = HandleGuard::new(raw_proc) else {
            continue;
        };
        let mut len = name_buf.len() as u32;
        let queried = unsafe {
            QueryFullProcessImageNameW(
                guard.raw(),
                PROCESS_NAME_WIN32,
                PWSTR(name_buf.as_mut_ptr()),
                &mut len,
            )
        };
        if queried.is_ok() && len > 0 {
            let full = String::from_utf16_lossy(&name_buf[..len as usize]);
            if let Some(file_name) = Path::new(&full).file_name().and_then(OsStr::to_str)
                && file_name.eq_ignore_ascii_case("deskpilot-host.exe")
            {
                if let Some(cmdline) = query_process_command_line_by_handle(guard.raw())
                    && is_watchdog_host_cmdline(&cmdline)
                {
                    continue;
                }
                return pid;
            }
        }
    }
    0
}

/// Builds the exact `deskpilot-wallpaper.exe` CLI argument list for a library wallpaper entry
/// in host-offline fallback mode, 100% aligned with `deskpilot-host/src/wallpaper_guard.rs`.
pub fn build_library_wallpaper_args(
    entry: &WallpaperEntry,
    content: &Path,
    engine: &EngineSettings,
    glass_backdrop_quality: &str,
    muted: bool,
    host_pid: u32,
    we_assets_dir: Option<&Path>,
    props_path: Option<&Path>,
) -> Vec<String> {
    let mut args: Vec<String> = Vec::with_capacity(28);
    let is_scene = matches!(entry.kind, WallpaperKind::Scene | WallpaperKind::Other);
    let is_video = matches!(entry.kind, WallpaperKind::Video);

    match entry.kind {
        WallpaperKind::Scene | WallpaperKind::Other => {
            args.push("--scene".to_string());
            args.push(content.to_string_lossy().into_owned());
            if let Some(assets) = we_assets_dir {
                args.push("--assets".to_string());
                args.push(assets.to_string_lossy().into_owned());
            }
            if let Some(profile) = props_path {
                args.push("--props".to_string());
                args.push(profile.to_string_lossy().into_owned());
            }
        }
        WallpaperKind::Video => {
            args.push("--video".to_string());
            args.push(content.to_string_lossy().into_owned());
            args.push("--fit".to_string());
            args.push("cover".to_string());
        }
        WallpaperKind::Web => {
            args.push("--web".to_string());
            args.push(content.to_string_lossy().into_owned());
            if let Some(profile) = props_path {
                args.push("--props".to_string());
                args.push(profile.to_string_lossy().into_owned());
            }
        }
        WallpaperKind::Application => {
            args.push("--app".to_string());
            args.push(content.to_string_lossy().into_owned());
        }
    }

    let fps = engine.fps.clamp(10, 240);
    let mut scale = i32::from(engine.render_scale);
    if engine.resolution.trim().eq_ignore_ascii_case("half") && scale > 65 {
        scale = 60;
    }
    let render_scale = scale.clamp(50, 100) as u8;
    let effective_muted =
        muted || engine.wallpaper_volume == 0 || (is_video && !engine.video_audio_output);
    let volume = if effective_muted {
        0
    } else {
        engine.wallpaper_volume.min(100)
    };
    let prio = engine.process_priority.trim().to_ascii_lowercase();
    let low_priority = prio == "low" || prio == "belownormal";
    let pp = engine.post_processing.trim().to_ascii_lowercase();
    let bloom_enabled = pp != "disabled" && pp != "off" && pp != "0";
    let sh = engine.shadows.trim().to_ascii_lowercase();
    let shadow_tile_dim: u32 = if sh == "disabled" || sh == "off" {
        0
    } else if sh == "low" || sh == "medium" {
        512
    } else {
        1024
    };
    let volu = engine.volumetrics.trim().to_ascii_lowercase();
    let ssao_enabled = volu != "disabled" && volu != "off" && volu != "0";
    let glass_max = glass_max_size_for_quality(glass_backdrop_quality);

    args.push("--fps".to_string());
    args.push(fps.to_string());
    if host_pid != 0 {
        args.push("--parent-pid".to_string());
        args.push(host_pid.to_string());
    }
    args.push("--stop-event".to_string());
    args.push(STOP_EVENT_NAME.to_string());
    args.push("--volume".to_string());
    args.push(volume.to_string());
    args.push(
        if engine.pause_on_occluded {
            "--pause-occluded"
        } else {
            "--no-pause-occluded"
        }
        .to_string(),
    );
    args.push(
        if engine.pause_vram {
            "--free-vram-pause"
        } else {
            "--no-free-vram-pause"
        }
        .to_string(),
    );
    args.push(
        if engine.gpu_preference.trim().eq_ignore_ascii_case("lowpower") {
            "--low-power"
        } else {
            "--high-perf"
        }
        .to_string(),
    );
    args.push(
        if low_priority {
            "--low-priority"
        } else {
            "--normal-priority"
        }
        .to_string(),
    );
    args.push(
        if engine.high_precision_timer {
            "--high-precision-timer"
        } else {
            "--no-high-precision-timer"
        }
        .to_string(),
    );
    args.push("--render-scale".to_string());
    args.push(render_scale.to_string());
    args.push("--glass-max-size".to_string());
    args.push(glass_max.to_string());

    if is_scene {
        args.push(if bloom_enabled { "--bloom" } else { "--no-bloom" }.to_string());
        args.push("--shadow-dim".to_string());
        args.push(shadow_tile_dim.to_string());
        args.push(
            if engine.reflection {
                "--reflections"
            } else {
                "--no-reflections"
            }
            .to_string(),
        );
        args.push(if ssao_enabled { "--ssao" } else { "--no-ssao" }.to_string());
    }
    if effective_muted {
        args.push("--mute".to_string());
    }

    args
}

/// Builds the exact `deskpilot-wallpaper.exe` CLI argument list for a native 4K OpenGL shader
/// pack in host-offline fallback mode, 100% aligned with `deskpilot-host/src/wallpaper_guard.rs`.
pub fn build_native_pack_args(
    pack_dir: &Path,
    target_fps: i32,
    pause_occluded: bool,
    glass_backdrop_quality: &str,
    host_pid: u32,
) -> Vec<String> {
    let mut args = vec![
        "--pack".to_string(),
        pack_dir.to_string_lossy().into_owned(),
        "--fps".to_string(),
        target_fps.clamp(15, 144).to_string(),
    ];
    if host_pid != 0 {
        args.push("--parent-pid".to_string());
        args.push(host_pid.to_string());
    }
    args.push("--stop-event".to_string());
    args.push(STOP_EVENT_NAME.to_string());
    args.push("--glass-max-size".to_string());
    args.push(glass_max_size_for_quality(glass_backdrop_quality).to_string());
    args.push(
        if pause_occluded {
            "--pause-occluded"
        } else {
            "--no-pause-occluded"
        }
        .to_string(),
    );
    args
}

/// Applies a library wallpaper entry (Scene / Video / Web / Application):
/// 1. Persists `Renderer\config.json` `Monitor0.file` (clearing playlist rotation).
/// 2. Updates `config.json`: `NativeWallpaper.Enabled = false`, `SuppressWeAutoRestore = false`.
/// 3. Prefers delegating to resident host `ipc_client::native_wallpaper_action("apply")` so
///    `wallpaper_guard` serially stops old instances, resets the stop event, launches, and binds
///    the wallpaper process to its kill-on-close Job Object.
/// 4. If host IPC is offline, waits for old resident wallpapers to exit, resets the stop event,
///    and spawns `deskpilot-wallpaper.exe` with `CREATE_NO_WINDOW` and host-aligned CLI flags.
pub fn apply_library_wallpaper(
    entry: &WallpaperEntry,
    store: &mut ConfigStore,
    engine: &EngineSettings,
    muted: bool,
) -> Result<String, String> {
    let content = entry
        .content_path
        .as_ref()
        .filter(|p| p.is_file())
        .ok_or_else(|| format!("壁纸「{}」缺少有效的入口内容文件。", entry.title))?;

    let selected_file = entry
        .project_json_path
        .as_ref()
        .filter(|p| p.is_file())
        .unwrap_or(content);
    let selected_str = selected_file.to_string_lossy().into_owned();
    save_selected_wallpaper_file(&selected_str, true)?;

    store.set_bool(("NativeWallpaper", "Enabled"), false);
    store.set_bool(("NativeWallpaper", "SuppressWeAutoRestore"), false);
    store.set_bool("SuppressWeAutoRestore", false);
    store.save_atomic()?;

    if let Some(resp) = ipc_client::native_wallpaper_action("apply") {
        let _ = ipc_client::refresh_glass();
        if resp.ok {
            return Ok(format!("已应用壁纸：{}", entry.title));
        }
        return Err(if resp.message.trim().is_empty() {
            "宿主应用壁纸失败。".to_string()
        } else {
            resp.message
        });
    }

    // Host IPC offline fallback: stop old resident instances cleanly, reset stop event, and spawn.
    let exe = find_wallpaper_exe().ok_or_else(|| {
        "未找到 deskpilot-wallpaper.exe，请确认运行目录完整。".to_string()
    })?;
    stop_existing_wallpapers_wait(800, true);

    let props_path = entry
        .project_json_path
        .as_ref()
        .map(|proj| profile_path_for(proj))
        .filter(|p| p.is_file());
    let assets_dir = find_we_assets_dir();
    let glass_quality = store.get_str("GlassBackdropQuality", "balanced");
    let host_pid = find_resident_host_pid();
    let args = build_library_wallpaper_args(
        entry,
        content,
        engine,
        &glass_quality,
        muted,
        host_pid,
        assets_dir.as_deref(),
        props_path.as_deref(),
    );

    let mut cmd = Command::new(&exe);
    cmd.creation_flags(CREATE_NO_WINDOW).args(&args);
    cmd.spawn()
        .map_err(|e| format!("启动壁纸渲染进程失败: {e}"))?;

    let _ = ipc_client::refresh_glass();
    Ok(format!("已应用壁纸：{}", entry.title))
}

/// Applies a built-in native 4K OpenGL shader pack:
/// updates `NativeWallpaper.{Enabled=true, ActiveWallpaperId=pack.id}` + `save_atomic()`,
/// asks host IPC to apply + `refresh_glass()`, or falls back to waiting out old resident
/// wallpaper processes, resetting the stop event, and spawning `deskpilot-wallpaper.exe --pack`
/// directly with `CREATE_NO_WINDOW` and host-aligned flags if host IPC is offline.
pub fn apply_native_pack(pack: &NativePackInfo, store: &mut ConfigStore) -> Result<String, String> {
    if !pack.dir.is_dir() {
        return Err(format!("原生 4K 壁纸目录不存在：{}", pack.dir.display()));
    }

    store.set_bool(("NativeWallpaper", "Enabled"), true);
    store.set_str(("NativeWallpaper", "ActiveWallpaperId"), &pack.id);
    store.set_bool(("NativeWallpaper", "SuppressWeAutoRestore"), true);
    store.set_bool("SuppressWeAutoRestore", true);
    store.save_atomic()?;

    if let Some(resp) = ipc_client::native_wallpaper_action("apply") {
        let _ = ipc_client::refresh_glass();
        if resp.ok {
            return Ok(format!("已启用原生 4K 壁纸：{}", pack.title));
        }
        return Err(if resp.message.trim().is_empty() {
            "宿主应用原生 4K 壁纸失败。".to_string()
        } else {
            resp.message
        });
    }

    // Host IPC offline fallback: stop old resident instances cleanly, reset stop event, and spawn.
    let exe = find_wallpaper_exe().ok_or_else(|| {
        "宿主未运行且未找到 deskpilot-wallpaper.exe，无法启动原生 4K 壁纸。".to_string()
    })?;
    stop_existing_wallpapers_wait(800, true);

    let target_fps = store
        .get_i32(("NativeWallpaper", "TargetFps"), 60)
        .clamp(15, 144);
    let pause_occluded = store
        .get_value(("NativeWallpaper", "PauseOnOccluded"))
        .and_then(Value::as_bool)
        .unwrap_or_else(|| store.get_bool(("NativeWallpaper", "PauseWhenOccluded"), true));
    let glass_quality = store.get_str("GlassBackdropQuality", "balanced");
    let host_pid = find_resident_host_pid();
    let args = build_native_pack_args(&pack.dir, target_fps, pause_occluded, &glass_quality, host_pid);

    let mut cmd = Command::new(&exe);
    cmd.creation_flags(CREATE_NO_WINDOW).args(&args);
    cmd.spawn()
        .map_err(|e| format!("启动原生 4K 壁纸进程失败: {e}"))?;

    let _ = ipc_client::refresh_glass();
    Ok(format!("已直接启动原生 4K 壁纸：{}", pack.title))
}

/// Stops any active native or library dynamic wallpaper, persists the disabled state,
/// signals host IPC & Win32 stop event, and waits for lingering resident processes to exit.
/// Intentionally does NOT call `refresh_glass()` immediately afterward so a stopping live
/// wallpaper frame cannot overwrite the static desktop backdrop in glass surfaces.
pub fn stop_active_wallpaper(store: &mut ConfigStore) {
    store.set_bool(("NativeWallpaper", "Enabled"), false);
    store.set_bool(("NativeWallpaper", "SuppressWeAutoRestore"), true);
    store.set_bool("SuppressWeAutoRestore", true);
    let _ = store.save_atomic();
    let _ = ipc_client::native_wallpaper_action("stop");
    stop_existing_wallpapers_wait(800, false);
}

// ============================================================================
// Internal Helpers (RAII Handles, Atomic JSON I/O, Path Normalization)
// ============================================================================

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

fn deskpilot_appdata_dir() -> PathBuf {
    if let Ok(appdata) = std::env::var("APPDATA") {
        let trimmed = appdata.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join("DeskPilot");
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            return dir.join("data");
        }
    }
    PathBuf::from("data")
}

fn current_windows_username() -> String {
    std::env::var("USERNAME")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "User".to_string())
}

fn find_engine_user_obj(root: &Map<String, Value>) -> Option<&Map<String, Value>> {
    let preferred = current_windows_username();
    if let Some(u) = root
        .get(&preferred)
        .and_then(Value::as_object)
        .and_then(|o| o.get("general"))
        .and_then(Value::as_object)
        .and_then(|g| g.get("user"))
        .and_then(Value::as_object)
    {
        return Some(u);
    }
    for (k, v) in root {
        if k == "?installdirectory" {
            continue;
        }
        if let Some(u) = v
            .as_object()
            .and_then(|o| o.get("general"))
            .and_then(Value::as_object)
            .and_then(|g| g.get("user"))
            .and_then(Value::as_object)
        {
            return Some(u);
        }
    }
    None
}

fn ensure_obj<'a>(parent: &'a mut Map<String, Value>, key: &str) -> &'a mut Map<String, Value> {
    let entry = parent
        .entry(key.to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    if !entry.is_object() {
        *entry = Value::Object(Map::new());
    }
    entry.as_object_mut().expect("object just ensured")
}

fn read_json_object(path: &Path) -> Option<Map<String, Value>> {
    let raw = fs::read_to_string(path).ok()?;
    let trimmed = raw.trim_start_matches('\u{FEFF}');
    match serde_json::from_str::<Value>(trimmed).ok()? {
        Value::Object(map) => Some(map),
        _ => None,
    }
}

fn write_json_object_atomic(path: &Path, map: &Map<String, Value>) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("创建目录 {} 失败: {e}", parent.display()))?;
        }
    }
    let json_text = serde_json::to_string_pretty(&Value::Object(map.clone()))
        .map_err(|e| format!("序列化 JSON 失败: {e}"))?;

    let tmp_path = append_path_suffix(path, ".tmp");
    let bak_path = append_path_suffix(path, ".bak");

    fs::write(&tmp_path, json_text.as_bytes())
        .map_err(|e| format!("写入临时文件 {} 失败: {e}", tmp_path.display()))?;

    if path.exists() {
        let _ = fs::copy(path, &bak_path);
    }

    if let Err(win_err) = atomic_replace_windows(&tmp_path, path) {
        if let Err(copy_err) = fs::copy(&tmp_path, path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(format!(
                "替换 {} 失败: {win_err}; 备选复制失败: {copy_err}",
                path.display()
            ));
        }
        let _ = fs::remove_file(&tmp_path);
    }
    Ok(())
}

fn append_path_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut os: OsString = path.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

fn atomic_replace_windows(src: &Path, dst: &Path) -> Result<(), String> {
    let src_w: Vec<u16> = src.as_os_str().encode_wide().chain(Some(0)).collect();
    let dst_w: Vec<u16> = dst.as_os_str().encode_wide().chain(Some(0)).collect();
    unsafe {
        MoveFileExW(
            PCWSTR(src_w.as_ptr()),
            PCWSTR(dst_w.as_ptr()),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    }
    .map_err(|e| format!("MoveFileExW failed: {e}"))
}

fn absolutize_clean_path(path: &Path) -> PathBuf {
    if let Ok(canon) = fs::canonicalize(path) {
        return strip_extended_prefix(&canon);
    }
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else if let Ok(cwd) = std::env::current_dir() {
        cwd.join(path)
    } else {
        path.to_path_buf()
    };
    let mut clean = PathBuf::new();
    for comp in joined.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                clean.pop();
            }
            other => clean.push(other.as_os_str()),
        }
    }
    strip_extended_prefix(&clean)
}

fn strip_extended_prefix(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

fn normalize_path_key(path: &Path) -> String {
    normalize_path_str(&path.to_string_lossy())
}

fn normalize_path_str(raw: &str) -> String {
    let trimmed = raw.trim();
    let stripped = trimmed
        .strip_prefix(r"\\?\")
        .or_else(|| trimmed.strip_prefix(r"\\.\"))
        .unwrap_or(trimmed);
    stripped
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase()
}

fn lower_ext(path: &Path) -> String {
    path.extension()
        .map(|e| format!(".{}", e.to_string_lossy().to_ascii_lowercase()))
        .unwrap_or_default()
}

fn has_direct_pkg_or_media(dir: &Path) -> bool {
    let Ok(rd) = fs::read_dir(dir) else {
        return false;
    };
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_file() {
            let ext = lower_ext(&p);
            if DIRECT_MEDIA_EXTS.contains(&ext.as_str()) {
                return true;
            }
        }
    }
    false
}

fn find_first_pkg(dir: &Path) -> Option<PathBuf> {
    let scene_pkg = dir.join("scene.pkg");
    if scene_pkg.is_file() {
        return Some(scene_pkg);
    }
    find_first_with_exts(dir, &[".pkg"])
}

fn find_first_with_exts(dir: &Path, exts: &[&str]) -> Option<PathBuf> {
    let Ok(rd) = fs::read_dir(dir) else {
        return None;
    };
    let mut matches: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && exts.contains(&lower_ext(p).as_str()))
        .collect();
    matches.sort();
    matches.into_iter().next()
}

fn find_first_existing_file(dir: &Path, names: &[&str]) -> Option<PathBuf> {
    for &name in names {
        let p = dir.join(name);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

fn json_as_non_empty_str(val: Option<&Value>) -> Option<String> {
    match val? {
        Value::String(s) => {
            let t = s.trim();
            if t.is_empty() {
                None
            } else {
                Some(t.to_string())
            }
        }
        _ => None,
    }
}

fn json_to_scalar_string(val: Option<&Value>) -> String {
    match val {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

fn json_as_bool(val: Option<&Value>) -> Option<bool> {
    match val? {
        Value::Bool(b) => Some(*b),
        Value::Number(n) => n.as_i64().map(|v| v != 0),
        Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" => Some(true),
            "false" | "0" | "no" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

fn json_as_u32(val: Option<&Value>) -> Option<u32> {
    match val? {
        Value::Number(n) => n
            .as_u64()
            .and_then(|v| u32::try_from(v).ok())
            .or_else(|| n.as_f64().filter(|f| f.is_finite() && *f >= 0.0).map(|f| f.round() as u32)),
        Value::String(s) => s
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|f| f.is_finite() && *f >= 0.0)
            .map(|f| f.round() as u32),
        _ => None,
    }
}

fn json_as_f64(val: Option<&Value>) -> Option<f64> {
    match val? {
        Value::Number(n) => n.as_f64().filter(|f| f.is_finite()),
        Value::String(s) => s.trim().parse::<f64>().ok().filter(|f| f.is_finite()),
        _ => None,
    }
}

fn to_wide_z(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_dir_for(tag: &str) -> PathBuf {
        let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "deskpilot_wp_store_{}_{}_{}",
            std::process::id(),
            tag,
            id
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn sha256_known_vectors_and_profile_path_format() {
        assert_eq!(
            sha256_upper_hex(b""),
            "E3B0C44298FC1C149AFBF4C8996FB92427AE41E4649B934CA495991B7852B855"
        );
        assert_eq!(
            sha256_upper_hex(b"abc"),
            "BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD"
        );

        let sample = Path::new(r"C:\Wallpapers\Demo\project.json");
        let prof = profile_path_for(sample);
        assert!(
            prof.ends_with(format!(
                "WallpaperProfiles\\{}.json",
                sha256_upper_hex(br"C:\WALLPAPERS\DEMO\PROJECT.JSON")
            )),
            "unexpected profile path: {}",
            prof.display()
        );
        let stem = prof
            .file_stem()
            .and_then(OsStr::to_str)
            .expect("hex file stem");
        assert_eq!(stem.len(), 64);
        assert!(stem.chars().all(|c| matches!(c, '0'..='9' | 'A'..='F')));
    }

    #[test]
    fn read_pkg_version_parses_valid_and_rejects_invalid_headers() {
        let dir = temp_dir_for("pkg_ver");

        let valid_pkg = dir.join("scene.pkg");
        fs::write(&valid_pkg, b"\x08\x00\x00\x00PKGV0025\x00\x00\x00\x00payload")
            .expect("write valid pkg");
        assert_eq!(read_pkg_version(&valid_pkg), Some(25));

        let invalid_pkg = dir.join("bad.pkg");
        fs::write(&invalid_pkg, b"NOT_A_VALID_PKG_HEADER").expect("write bad pkg");
        assert_eq!(read_pkg_version(&invalid_pkg), None);

        let short_pkg = dir.join("short.pkg");
        fs::write(&short_pkg, b"PKGV00").expect("write short pkg");
        assert_eq!(read_pkg_version(&short_pkg), None);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_project_properties_localizes_strips_html_maps_schemecolor_and_sorts() {
        let dir = temp_dir_for("props");
        let proj = dir.join("project.json");
        let sample = json!({
            "title": "Shinkai Sky",
            "type": "scene",
            "general": {
                "localization": {
                    "en-us": {
                        "lbl_bloom": "<b>Bloom Strength</b>",
                        "lbl_mode": "Render Mode",
                        "opt_fast": "<i>Fast</i>"
                    },
                    "zh-chs": {
                        "lbl_bloom": "<font color=\"#fff\">辉光强度</font>",
                        "opt_fast": "<span>流畅模式</span>"
                    }
                },
                "properties": {
                    "schemecolor": {
                        "order": 30,
                        "text": "ui_browse_properties_scheme_color",
                        "type": "color",
                        "value": "0.2 0.4 0.8"
                    },
                    "bloom_strength": {
                        "order": 10,
                        "text": "lbl_bloom",
                        "type": "slider",
                        "min": 0.0,
                        "max": 2.0,
                        "step": 0.1,
                        "value": 0.8
                    },
                    "render_mode": {
                        "index": 20,
                        "text": "lbl_mode",
                        "type": "combo",
                        "value": "fast",
                        "options": [
                            { "label": "opt_fast", "value": "fast" },
                            { "label": "<u>Ultra</u>", "value": "ultra" }
                        ]
                    },
                    "grp_head": {
                        "order": 1,
                        "text": "<h3>Visuals</h3>",
                        "type": "group"
                    }
                }
            }
        });
        fs::write(&proj, serde_json::to_string_pretty(&sample).unwrap()).expect("write project");

        let props = parse_project_properties(&proj);
        assert_eq!(props.len(), 4);

        assert_eq!(props[0].order, 1);
        assert_eq!(props[0].key, "");
        assert_eq!(props[0].label, "Visuals");
        assert!(matches!(props[0].kind, WallpaperPropKind::Group));

        assert_eq!(props[1].key, "bloom_strength");
        assert_eq!(props[1].label, "辉光强度");
        assert_eq!(
            props[1].kind,
            WallpaperPropKind::Slider {
                min: 0.0,
                max: 2.0,
                step: 0.1
            }
        );

        assert_eq!(props[2].key, "render_mode");
        assert_eq!(props[2].label, "Render Mode");
        assert_eq!(
            props[2].kind,
            WallpaperPropKind::Combo {
                options: vec![
                    ("fast".to_string(), "流畅模式".to_string()),
                    ("ultra".to_string(), "Ultra".to_string()),
                ]
            }
        );

        assert_eq!(props[3].key, "schemecolor");
        assert_eq!(props[3].label, "主题色");
        assert!(matches!(props[3].kind, WallpaperPropKind::Color));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn filter_and_sort_entries_handles_multitoken_filters_and_active_first() {
        let entries = vec![
            WallpaperEntry {
                id: "1001".to_string(),
                title: "Neon City".to_string(),
                kind: WallpaperKind::Scene,
                source: WallpaperSource::Workshop,
                dir: PathBuf::from(r"D:\WP\1001"),
                project_json_path: Some(PathBuf::from(r"D:\WP\1001\project.json")),
                content_path: Some(PathBuf::from(r"D:\WP\1001\scene.pkg")),
                preview_path: None,
                size_bytes: 500,
                modified_epoch_secs: 100,
                is_pkg: true,
                pkg_version: Some(25),
                effect_count: 3,
            },
            WallpaperEntry {
                id: "1002".to_string(),
                title: "Alpha Rain".to_string(),
                kind: WallpaperKind::Video,
                source: WallpaperSource::Local,
                dir: PathBuf::from(r"D:\WP\1002"),
                project_json_path: Some(PathBuf::from(r"D:\WP\1002\project.json")),
                content_path: Some(PathBuf::from(r"D:\WP\1002\rain.mp4")),
                preview_path: None,
                size_bytes: 2000,
                modified_epoch_secs: 300,
                is_pkg: false,
                pkg_version: None,
                effect_count: 0,
            },
            WallpaperEntry {
                id: "1003".to_string(),
                title: "Zen Clock".to_string(),
                kind: WallpaperKind::Web,
                source: WallpaperSource::Workshop,
                dir: PathBuf::from(r"D:\WP\1003"),
                project_json_path: Some(PathBuf::from(r"D:\WP\1003\project.json")),
                content_path: Some(PathBuf::from(r"D:\WP\1003\index.html")),
                preview_path: None,
                size_bytes: 1200,
                modified_epoch_secs: 200,
                is_pkg: false,
                pkg_version: None,
                effect_count: 1,
            },
        ];

        // Default sort places active entry first, then alphabetical title.
        let def = filter_and_sort_entries(
            &entries,
            WallpaperFilter::All,
            WallpaperSort::Default,
            "",
            Some(r"D:\WP\1003\project.json"),
        );
        assert_eq!(def, vec![2, 1, 0]);

        // Size descending.
        let by_size = filter_and_sort_entries(
            &entries,
            WallpaperFilter::All,
            WallpaperSort::Size,
            "",
            None,
        );
        assert_eq!(by_size, vec![1, 2, 0]);

        // Newest descending.
        let by_newest = filter_and_sort_entries(
            &entries,
            WallpaperFilter::All,
            WallpaperSort::Newest,
            "",
            None,
        );
        assert_eq!(by_newest, vec![1, 2, 0]);

        // PKG filter + multi-token case-insensitive query ("NEON pkg 工坊").
        let pkg_only = filter_and_sort_entries(
            &entries,
            WallpaperFilter::Pkg,
            WallpaperSort::Name,
            "NEON pkg 工坊",
            None,
        );
        assert_eq!(pkg_only, vec![0]);

        // Downloaded filter keeps only Workshop items.
        let downloaded = filter_and_sort_entries(
            &entries,
            WallpaperFilter::Downloaded,
            WallpaperSort::Name,
            "",
            None,
        );
        assert_eq!(downloaded, vec![0, 2]);
    }

    #[test]
    fn is_protected_delete_target_blocks_roots_and_allows_leaf_wallpaper_folder() {
        let protected = vec![
            PathBuf::from(r"C:\Users\Tester\Desktop"),
            PathBuf::from(r"C:\Users\Tester"),
            PathBuf::from(r"D:\Apps\DeskPilot\Renderer"),
            PathBuf::from(r"D:\Apps\DeskPilot\Renderer\projects\myprojects"),
        ];

        // Drive roots blocked
        assert!(is_protected_delete_target(Path::new(r"C:\"), &protected));
        assert!(is_protected_delete_target(Path::new("D:"), &protected));
        // Direct protected roots blocked
        assert!(is_protected_delete_target(
            Path::new(r"C:\Users\Tester\Desktop"),
            &protected
        ));
        assert!(is_protected_delete_target(
            Path::new(r"C:\Users\Tester"),
            &protected
        ));
        assert!(is_protected_delete_target(
            Path::new(r"D:\Apps\DeskPilot\Renderer"),
            &protected
        ));
        // Ancestor of a protected root blocked
        assert!(is_protected_delete_target(
            Path::new(r"D:\Apps\DeskPilot"),
            &protected
        ));
        assert!(is_protected_delete_target(
            Path::new(r"D:\Apps"),
            &protected
        ));
        // Valid leaf wallpaper folder allowed
        assert!(!is_protected_delete_target(
            Path::new(r"D:\Apps\DeskPilot\Renderer\projects\myprojects\3298761234"),
            &protected
        ));
        assert!(!is_protected_delete_target(
            Path::new(r"E:\CustomWallpapers\RainScene"),
            &protected
        ));
    }

    #[test]
    fn cover_thumb_cache_enforces_24mib_lru_budget_and_trim_to_zero() {
        let mut cache: CoverThumbCache<()> = CoverThumbCache::with_default_budget();
        assert_eq!(cache.budget_bytes(), 24 * 1024 * 1024);

        const CHUNK: usize = 8 * 1024 * 1024; // 8 MiB
        cache.insert("wp_a", (), 320, 180, CHUNK);
        cache.insert("wp_b", (), 320, 180, CHUNK);
        cache.insert("wp_c", (), 320, 180, CHUNK);
        assert_eq!(cache.len(), 3);
        assert_eq!(cache.total_bytes(), 24 * 1024 * 1024);

        // Touch wp_a so wp_b becomes the least-recently-used item.
        assert!(cache.get_mut("wp_a").is_some());

        // Inserting wp_d (8 MiB) must deterministically evict wp_b.
        cache.insert("wp_d", (), 320, 180, CHUNK);
        assert_eq!(cache.len(), 3);
        assert_eq!(cache.total_bytes(), 24 * 1024 * 1024);
        assert!(!cache.contains_key("wp_b"));
        assert!(cache.contains_key("wp_a"));
        assert!(cache.contains_key("wp_c"));
        assert!(cache.contains_key("wp_d"));

        // trim_to(16 MiB) evicts oldest remaining (wp_c).
        cache.trim_to(16 * 1024 * 1024);
        assert_eq!(cache.len(), 2);
        assert!(!cache.contains_key("wp_c"));
        assert!(cache.contains_key("wp_a"));
        assert!(cache.contains_key("wp_d"));

        // trim_to(0) clears deterministically.
        cache.trim_to(0);
        assert!(cache.is_empty());
        assert_eq!(cache.total_bytes(), 0);
    }

    #[test]
    fn engine_settings_and_selected_file_roundtrip_atomically() {
        let dir = temp_dir_for("engine_cfg");
        let cfg = dir.join("config.json");

        let mut settings = EngineSettings::default();
        settings.fps = 75;
        settings.render_scale = 85;
        settings.msaa = "x4".to_string();
        settings.wallpaper_volume = 42;
        settings.pause_on_occluded = false;
        save_engine_settings_atomic_to(&cfg, &settings).expect("save engine settings");

        let loaded = load_engine_settings_from(&cfg);
        assert_eq!(loaded.fps, 75);
        assert_eq!(loaded.render_scale, 85);
        assert_eq!(loaded.msaa, "x4");
        assert_eq!(loaded.wallpaper_volume, 42);
        assert!(!loaded.pause_on_occluded);

        save_selected_wallpaper_file_to(&cfg, r"D:\WP\Demo\project.json", true)
            .expect("save selected wallpaper");
        assert_eq!(
            load_selected_wallpaper_file_from(&cfg).as_deref(),
            Some(r"D:\WP\Demo\project.json")
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn scan_native_packs_and_library_entries_in_temp_tree() {
        let dir = temp_dir_for("scan_tree");
        let native_root = dir.join("wallpapers");
        let pack_dir = native_root.join("aurora_4k");
        fs::create_dir_all(&pack_dir).unwrap();
        fs::write(pack_dir.join("shader.frag"), "// frag").unwrap();
        fs::write(pack_dir.join("bg_4k.jpg"), b"fakejpg").unwrap();
        fs::write(
            pack_dir.join("project.json"),
            r#"{"title":"极光 4K","description":"Native OpenGL"}"#,
        )
        .unwrap();

        let packs = scan_native_packs_in(&[native_root.clone()]);
        assert_eq!(packs.len(), 1);
        assert_eq!(packs[0].id, "aurora_4k");
        assert_eq!(packs[0].title, "极光 4K");
        assert_eq!(packs[0].description, "Native OpenGL");

        let lib_root = dir.join("workshop");
        let wp_dir = lib_root.join("2987654321");
        fs::create_dir_all(wp_dir.join("shaders")).unwrap();
        fs::write(wp_dir.join("scene.pkg"), b"\x08\x00\x00\x00PKGV0022data").unwrap();
        fs::write(
            wp_dir.join("project.json"),
            r#"{"title":"Starfall","type":"scene","file":"scene.json","general":{"properties":{"speed":{"type":"slider","value":1}}}}"#,
        )
        .unwrap();
        // Ignored asset subdir should not be scanned as a separate wallpaper
        fs::write(wp_dir.join("shaders").join("dummy.mp4"), b"ignored").unwrap();

        let entries = scan_library_entries_in(&[lib_root.clone()], Some(&lib_root), None, &[]);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].title, "Starfall");
        assert_eq!(entries[0].source, WallpaperSource::Workshop);
        assert!(entries[0].is_pkg);
        assert_eq!(entries[0].pkg_version, Some(22));
        assert_eq!(entries[0].effect_count, 1);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn workshop_download_root_prefers_profiles_config_then_legacy_then_default() {
        let dir = temp_dir_for("workshop_root");
        let profiles_cfg = dir.join("WallpaperProfiles").join("workshop.json");
        let legacy_cfg = dir.join("workshop.json");
        let default_dir = dir.join("WorkshopDownloads");

        // Neither exists -> default
        assert_eq!(
            workshop_download_root_from(&[profiles_cfg.clone(), legacy_cfg.clone()], &default_dir),
            default_dir
        );

        // Legacy only -> legacy path
        fs::write(&legacy_cfg, r#"{"downloadDir":"D:\\LegacyWorkshop"}"#).unwrap();
        assert_eq!(
            workshop_download_root_from(&[profiles_cfg.clone(), legacy_cfg.clone()], &default_dir),
            PathBuf::from(r"D:\LegacyWorkshop")
        );

        // Profiles config takes precedence over legacy
        fs::create_dir_all(profiles_cfg.parent().unwrap()).unwrap();
        fs::write(&profiles_cfg, r#"{"downloadDir":"E:\\PrimaryWorkshop"}"#).unwrap();
        assert_eq!(
            workshop_download_root_from(&[profiles_cfg.clone(), legacy_cfg.clone()], &default_dir),
            PathBuf::from(r"E:\PrimaryWorkshop")
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn register_library_directory_dedups_case_insensitively() {
        let dir = temp_dir_for("register_lib");
        let index_path = dir.join("libraries.json");
        let target = dir.join("MyWorkshopDir");
        fs::create_dir_all(&target).unwrap();

        assert!(register_library_directory_in(&index_path, &target).expect("first add"));
        assert!(!register_library_directory_in(&index_path, &target).expect("same path dedup"));

        // Different case + trailing slash should also deduplicate
        let alt_case = PathBuf::from(format!("{}\\", target.to_string_lossy().to_ascii_uppercase()));
        assert!(!register_library_directory_in(&index_path, &alt_case).expect("case dedup"));

        let loaded = load_path_map(&index_path);
        assert_eq!(loaded.len(), 1);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn build_library_wallpaper_args_aligns_with_host_guard_flags() {
        let scene_entry = WallpaperEntry {
            id: "demo_scene".to_string(),
            title: "Demo Scene".to_string(),
            kind: WallpaperKind::Scene,
            source: WallpaperSource::Workshop,
            dir: PathBuf::from(r"D:\WP\demo_scene"),
            project_json_path: Some(PathBuf::from(r"D:\WP\demo_scene\project.json")),
            content_path: Some(PathBuf::from(r"D:\WP\demo_scene\scene.pkg")),
            preview_path: None,
            size_bytes: 1024,
            modified_epoch_secs: 0,
            is_pkg: true,
            pkg_version: Some(25),
            effect_count: 1,
        };

        let mut engine = EngineSettings::default();
        engine.fps = 30;
        engine.pause_on_occluded = true;
        engine.process_priority = "belownormal".to_string();
        engine.shadows = "medium".to_string();
        engine.volumetrics = "disabled".to_string();
        engine.post_processing = "enabled".to_string();
        engine.reflection = true;

        let args = build_library_wallpaper_args(
            &scene_entry,
            Path::new(r"D:\WP\demo_scene\scene.pkg"),
            &engine,
            "performance",
            false,
            4321,
            Some(Path::new(r"D:\Renderer\assets")),
            Some(Path::new(r"D:\Profiles\abc.json")),
        );

        assert!(args.contains(&"--pause-occluded".to_string()));
        assert!(!args.contains(&"--no-pause-occluded".to_string()));
        assert!(args.contains(&"--low-priority".to_string()));
        assert!(args.contains(&"--bloom".to_string()));
        assert!(args.contains(&"--reflections".to_string()));
        assert!(args.contains(&"--no-ssao".to_string()));
        let gm_idx = args
            .iter()
            .position(|a| a == "--glass-max-size")
            .expect("--glass-max-size");
        assert_eq!(args.get(gm_idx + 1).map(String::as_str), Some("640x360"));
        let sd_idx = args
            .iter()
            .position(|a| a == "--shadow-dim")
            .expect("--shadow-dim");
        assert_eq!(args.get(sd_idx + 1).map(String::as_str), Some("512"));

        // `low` priority + `ultra` glass quality + `high` shadows + enabled volumetrics -> `--ssao`
        engine.process_priority = "low".to_string();
        engine.shadows = "high".to_string();
        engine.volumetrics = "medium".to_string();
        let args_ultra = build_library_wallpaper_args(
            &scene_entry,
            Path::new(r"D:\WP\demo_scene\scene.pkg"),
            &engine,
            "ultra",
            false,
            0,
            None,
            None,
        );
        assert!(args_ultra.contains(&"--low-priority".to_string()));
        assert!(args_ultra.contains(&"--ssao".to_string()));
        let gm_idx2 = args_ultra
            .iter()
            .position(|a| a == "--glass-max-size")
            .expect("--glass-max-size");
        assert_eq!(args_ultra.get(gm_idx2 + 1).map(String::as_str), Some("1920x1080"));
        let sd_idx2 = args_ultra
            .iter()
            .position(|a| a == "--shadow-dim")
            .expect("--shadow-dim");
        assert_eq!(args_ultra.get(sd_idx2 + 1).map(String::as_str), Some("1024"));

        // Video wallpaper must pass `--fit cover` and balanced default `1280x720`
        let video_entry = WallpaperEntry {
            kind: WallpaperKind::Video,
            content_path: Some(PathBuf::from(r"D:\WP\demo_video\clip.mp4")),
            ..scene_entry
        };
        let vid_args = build_library_wallpaper_args(
            &video_entry,
            Path::new(r"D:\WP\demo_video\clip.mp4"),
            &engine,
            "balanced",
            true,
            999,
            None,
            None,
        );
        let fit_idx = vid_args.iter().position(|a| a == "--fit").expect("--fit");
        assert_eq!(vid_args.get(fit_idx + 1).map(String::as_str), Some("cover"));
        assert!(vid_args.contains(&"--mute".to_string()));
        let vgm_idx = vid_args
            .iter()
            .position(|a| a == "--glass-max-size")
            .expect("--glass-max-size");
        assert_eq!(vid_args.get(vgm_idx + 1).map(String::as_str), Some("1280x720"));

        // Native pack args must explicitly pass `--pause-occluded` and quality-derived `--glass-max-size`
        let pack_args = build_native_pack_args(
            Path::new(r"D:\wallpapers\aurora"),
            60,
            true,
            "performance",
            1234,
        );
        assert!(pack_args.contains(&"--pause-occluded".to_string()));
        let pgm_idx = pack_args
            .iter()
            .position(|a| a == "--glass-max-size")
            .expect("--glass-max-size");
        assert_eq!(pack_args.get(pgm_idx + 1).map(String::as_str), Some("640x360"));
    }

    #[test]
    fn watchdog_host_cmdline_filter_excludes_watchdog_and_keeps_resident() {
        assert!(is_watchdog_host_cmdline(
            r#""C:\Program Files\DeskPilot\deskpilot-host.exe" --watchdog --parent-pid 1234"#
        ));
        assert!(is_watchdog_host_cmdline(r#"deskpilot-host.exe "--WATCHDOG""#));
        assert!(!is_watchdog_host_cmdline(
            r#""C:\Program Files\DeskPilot\deskpilot-host.exe" --tray"#
        ));
        assert!(!is_watchdog_host_cmdline(r#"deskpilot-host.exe"#));

        let raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, std::process::id()) }
            .expect("OpenProcess on self must succeed");
        let guard = HandleGuard::new(raw).expect("valid handle");
        let self_cmd = query_process_command_line_by_handle(guard.raw())
            .expect("ProcessCommandLineInformation must succeed on self");
        assert!(!self_cmd.trim().is_empty());
        assert!(!is_watchdog_host_cmdline(&self_cmd));
    }
}
