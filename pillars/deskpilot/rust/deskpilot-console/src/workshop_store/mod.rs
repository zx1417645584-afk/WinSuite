//! Module 5 Steam Workshop backend store: config persistence (`workshop.json`), isolated SteamCMD
//! path & VDF login-token detection, DPAPI password protection with Workshop entropy, URL/ID
//! extraction, Steam SSR HTML browse parsing, transient junk estimation/cleanup, WinHTTP +
//! GIF/static preview media loading ([`http_gif`]), and silent isolated SteamCMD execution
//! ([`steamcmd`]).

pub mod http_gif;
pub mod steamcmd;

use std::collections::HashSet;
use std::ffi::OsString;
use std::fs;
use std::os::windows::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use windows::Win32::Storage::FileSystem::{
    MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
};
use windows::core::PCWSTR;

use crate::dpapi;

/// Wallpaper Engine Steam App ID (`431960`).
pub const WALLPAPER_ENGINE_APP_ID: &str = "431960";

/// DPAPI entropy matching C# `WorkshopService.DpapiEntropy` (`"DeskPilot.Workshop.SteamAuth.v1"`).
pub const WORKSHOP_DPAPI_ENTROPY: &[u8] = b"DeskPilot.Workshop.SteamAuth.v1";

/// Hard LRU cache memory budget for Workshop card cover thumbnails (12 MiB).
pub const WORKSHOP_COVER_CACHE_BUDGET_BYTES: usize = 12 * 1024 * 1024;

/// Maximum raw response payload accepted for a Workshop preview image/GIF (18 MiB).
pub const WORKSHOP_PREVIEW_MAX_BYTES: usize = 18 * 1024 * 1024;

/// Maximum output edge in pixels when decoding animated GIF preview frames.
pub const WORKSHOP_PREVIEW_MAX_EDGE: u32 = 640;

/// Maximum number of retained frames when decoding animated GIF previews.
pub const WORKSHOP_PREVIEW_MAX_FRAMES: usize = 72;

/// Maximum output width in pixels when decoding static preview images.
pub const WORKSHOP_PREVIEW_STATIC_MAX_WIDTH: u32 = 860;

/// Log file size threshold above which `logs/*.txt` are pruned during non-aggressive cleanup (512 KiB).
pub const WORKSHOP_LOG_PRUNE_BYTES: u64 = 512 * 1024;

const THUMBNAIL_SUFFIX: &str =
    "?imw=320&imh=180&ima=fit&impolicy=Letterbox&imcolor=%23000000&letterbox=false";

fn default_true() -> bool {
    true
}

// ============================================================================
// Data Models
// ============================================================================

/// Persisted Workshop configuration stored at `%APPDATA%\DeskPilot\WallpaperProfiles\workshop.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkshopConfig {
    #[serde(default)]
    pub steam_username: String,
    #[serde(default)]
    pub encrypted_password: String,
    #[serde(default = "default_true")]
    pub remember_password: bool,
    #[serde(default)]
    pub login_verified: bool,
    #[serde(default)]
    pub steam_cmd_path: String,
    #[serde(default)]
    pub download_dir: String,
}

impl Default for WorkshopConfig {
    fn default() -> Self {
        Self {
            steam_username: String::new(),
            encrypted_password: String::new(),
            remember_password: true,
            login_verified: false,
            steam_cmd_path: String::new(),
            download_dir: String::new(),
        }
    }
}

/// Single Workshop catalog entry parsed from Steam Workshop SSR HTML.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkshopItem {
    pub id: String,
    pub title: String,
    pub short_description: String,
    pub preview_url: String,
    pub thumbnail_url: String,
    pub wallpaper_type: String,
    pub resolution: String,
    pub tags: Vec<String>,
    pub file_size_bytes: u64,
    pub subscriptions: u64,
    pub favorited: u64,
    pub star_rating: f64,
    pub web_url: String,
}

/// Query parameters for browsing Steam Workshop Wallpaper Engine items.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkshopBrowseQuery {
    pub query: String,
    pub sort: String,
    pub type_tag: String,
    pub resolution_tag: String,
    pub page: u32,
}

impl Default for WorkshopBrowseQuery {
    fn default() -> Self {
        Self {
            query: String::new(),
            sort: "trend".to_string(),
            type_tag: "all".to_string(),
            resolution_tag: "all".to_string(),
            page: 1,
        }
    }
}

/// Parsed page of Steam Workshop browse results.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkshopBrowseResult {
    pub items: Vec<WorkshopItem>,
    pub current_page: u32,
    pub total_pages: u32,
    pub total_count: u32,
}

/// Incremental progress snapshot emitted during SteamCMD bootstrap/login/download.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkshopDownloadProgress {
    pub stage: String,
    /// `0..=100`, or `-1` for indeterminate progress.
    pub percent: i32,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub waiting_mobile_confirm: bool,
}

/// Outcome of a SteamCMD login or Workshop item download invocation.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WorkshopRunResult {
    pub success: bool,
    pub message: String,
    pub output_path: Option<PathBuf>,
    pub needs_login: bool,
    pub needs_guard_code: bool,
    pub cancelled: bool,
}

/// Single premultiplied-BGRA8 frame ready for Direct2D bitmap upload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedPreviewFrame {
    pub rgba_bgra_premul: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub delay_ms: u32,
}

/// Decoded Workshop preview asset (either animated GIF frame sequence or static 1-frame bitmap).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedPreviewMedia {
    pub frames: Vec<DecodedPreviewFrame>,
    pub is_animated: bool,
    pub width: u32,
    pub height: u32,
}

// ============================================================================
// Paths, Isolation & Config Persistence
// ============================================================================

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

/// Returns `%APPDATA%\DeskPilot\WallpaperProfiles\workshop.json`.
pub fn workshop_config_path() -> PathBuf {
    deskpilot_appdata_dir()
        .join("WallpaperProfiles")
        .join("workshop.json")
}

/// Returns `%APPDATA%\DeskPilot\WorkshopDownloads`.
pub fn default_download_dir() -> PathBuf {
    deskpilot_appdata_dir().join("WorkshopDownloads")
}

/// Returns `%APPDATA%\DeskPilot\SteamCMD`.
pub fn default_steamcmd_dir() -> PathBuf {
    deskpilot_appdata_dir().join("SteamCMD")
}

/// Returns DeskPilot's isolated SteamCMD sandbox directories:
/// `%APPDATA%\DeskPilot\SteamCMD`, `<exe_dir>\DeskPilotRuntime\SteamCMD`, `<exe_dir>\SteamCMD`.
pub fn isolated_steamcmd_dirs() -> Vec<PathBuf> {
    let mut dirs = vec![default_steamcmd_dir()];
    if let Ok(exe) = std::env::current_exe() {
        if let Some(base) = exe.parent() {
            dirs.push(base.join("DeskPilotRuntime").join("SteamCMD"));
            dirs.push(base.join("SteamCMD"));
        }
    }
    dirs
}

/// Returns `true` if `exe` resides strictly inside one of DeskPilot's isolated SteamCMD folders.
pub fn is_isolated_steamcmd_path(exe: &Path) -> bool {
    is_isolated_steamcmd_path_in(exe, &isolated_steamcmd_dirs())
}

fn is_isolated_steamcmd_path_in(exe: &Path, isolated_dirs: &[PathBuf]) -> bool {
    if exe.as_os_str().is_empty() {
        return false;
    }
    let full = normalize_path_key(&absolutize_clean_path(exe));
    if full.is_empty() {
        return false;
    }
    isolated_dirs.iter().any(|dir| {
        let dir_norm = normalize_path_key(&absolutize_clean_path(dir));
        if dir_norm.is_empty() {
            return false;
        }
        let prefix = format!("{dir_norm}\\");
        full.starts_with(&prefix)
    })
}

/// Resolves an existing `steamcmd.exe` path from `cfg.steam_cmd_path` or DeskPilot's isolated
/// sandbox directories (never probing global `PATH` or host Steam installations).
pub fn resolve_steamcmd_path(cfg: &WorkshopConfig) -> Option<PathBuf> {
    resolve_steamcmd_path_in(cfg, &isolated_steamcmd_dirs())
}

fn resolve_steamcmd_path_in(cfg: &WorkshopConfig, isolated_dirs: &[PathBuf]) -> Option<PathBuf> {
    let configured = cfg.steam_cmd_path.trim();
    if !configured.is_empty() {
        let p = PathBuf::from(configured);
        if p.is_file() {
            return Some(p);
        }
    }
    for dir in isolated_dirs {
        let candidate = dir.join("steamcmd.exe");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Returns `true` if the resolved isolated SteamCMD's `config\config.vdf` contains a valid cached
/// login token for `cfg.steam_username`.
pub fn has_cached_steam_token(cfg: &WorkshopConfig) -> bool {
    let username = cfg.steam_username.trim();
    if username.is_empty() {
        return false;
    }
    let Some(exe) = resolve_steamcmd_path(cfg) else {
        return false;
    };
    has_cached_steam_token_for_exe(&exe, username)
}

fn has_cached_steam_token_for_exe(steamcmd_exe: &Path, username: &str) -> bool {
    let trimmed_user = username.trim();
    if trimmed_user.is_empty() {
        return false;
    }
    let Some(cmd_dir) = steamcmd_exe.parent() else {
        return false;
    };
    let vdf_path = cmd_dir.join("config").join("config.vdf");
    let Ok(raw) = fs::read_to_string(&vdf_path) else {
        return false;
    };
    has_cached_token_in_vdf(&raw, trimmed_user)
}

/// Inspects a SteamCMD `config.vdf` payload (without regex) and returns `true` iff:
/// 1. `"ConnectCache" { ... }` contains at least one `"<key>=2+ chars" "<token>=16+ chars"` pair.
/// 2. `"Accounts" { ... }` contains `"<username>" {` (case-insensitive).
pub fn has_cached_token_in_vdf(vdf: &str, username: &str) -> bool {
    let user_trimmed = username.trim();
    if vdf.trim().is_empty() || user_trimmed.is_empty() {
        return false;
    }

    let Some(cache_body) = find_vdf_section_body(vdf, "ConnectCache") else {
        return false;
    };
    if !vdf_body_has_token_pair(cache_body) {
        return false;
    }

    let Some(accounts_body) = find_vdf_section_body(vdf, "Accounts") else {
        return false;
    };
    vdf_body_has_account_block(accounts_body, user_trimmed)
}

/// Loads `WorkshopConfig` from `%APPDATA%\DeskPilot\WallpaperProfiles\workshop.json`, filling in
/// the default download directory and auto-marking `login_verified` when a cached SteamCMD token
/// is already present for `steam_username`.
pub fn load_config() -> WorkshopConfig {
    let mut cfg = load_config_from(&workshop_config_path());
    if !cfg.login_verified && !cfg.steam_username.trim().is_empty() && has_cached_steam_token(&cfg) {
        cfg.login_verified = true;
    }
    cfg
}

fn load_config_from(path: &Path) -> WorkshopConfig {
    let mut cfg = match fs::read_to_string(path) {
        Ok(raw) => {
            let clean = raw.trim_start_matches('\u{FEFF}');
            serde_json::from_str::<WorkshopConfig>(clean).unwrap_or_default()
        }
        Err(_) => WorkshopConfig::default(),
    };
    cfg.steam_username = cfg.steam_username.trim().to_string();
    cfg.encrypted_password = cfg.encrypted_password.trim().to_string();
    cfg.steam_cmd_path = cfg.steam_cmd_path.trim().to_string();
    cfg.download_dir = cfg.download_dir.trim().to_string();
    if cfg.download_dir.is_empty() {
        cfg.download_dir = default_download_dir().to_string_lossy().into_owned();
    }
    cfg
}

/// Atomically persists `WorkshopConfig` to `%APPDATA%\DeskPilot\WallpaperProfiles\workshop.json`.
/// Trims string fields, clears `encrypted_password` when `!remember_password`, and applies the
/// default `download_dir` if blank.
pub fn save_config(cfg: &WorkshopConfig) -> Result<(), String> {
    save_config_to(&workshop_config_path(), cfg)
}

fn save_config_to(path: &Path, cfg: &WorkshopConfig) -> Result<(), String> {
    let dl = cfg.download_dir.trim();
    let normalized = WorkshopConfig {
        steam_username: cfg.steam_username.trim().to_string(),
        encrypted_password: if cfg.remember_password {
            cfg.encrypted_password.trim().to_string()
        } else {
            String::new()
        },
        remember_password: cfg.remember_password,
        login_verified: cfg.login_verified,
        steam_cmd_path: cfg.steam_cmd_path.trim().to_string(),
        download_dir: if dl.is_empty() {
            default_download_dir().to_string_lossy().into_owned()
        } else {
            dl.to_string()
        },
    };
    let json = serde_json::to_string_pretty(&normalized)
        .map_err(|e| format!("序列化工坊配置失败: {e}"))?;
    write_text_atomic(path, &json)
}

/// Encrypts a Steam account password using Windows DPAPI (`CurrentUser`) with
/// [`WORKSHOP_DPAPI_ENTROPY`] and raw Base64 output (compatible with C# `WorkshopService`).
pub fn protect_steam_password(plain: &str) -> Result<String, String> {
    dpapi::protect_secret_raw_with_entropy(plain, WORKSHOP_DPAPI_ENTROPY)
}

/// Decrypts a raw Base64 DPAPI Steam password protected with [`WORKSHOP_DPAPI_ENTROPY`].
pub fn unprotect_steam_password(encrypted: &str) -> Result<String, String> {
    dpapi::unprotect_secret_raw_with_entropy(encrypted, WORKSHOP_DPAPI_ENTROPY)
}

/// Signs out the configured Workshop Steam account:
/// - Deletes `config\config.vdf` and `ssfn*` files ONLY if the resolved `steamcmd.exe` resides
///   inside one of DeskPilot's isolated SteamCMD sandbox directories.
/// - Clears `steam_username`, `encrypted_password`, and `login_verified`, then saves config.
pub fn sign_out_isolated_account(cfg: &mut WorkshopConfig) -> Result<(), String> {
    sign_out_isolated_account_in(cfg, &workshop_config_path(), &isolated_steamcmd_dirs())
}

fn sign_out_isolated_account_in(
    cfg: &mut WorkshopConfig,
    config_path: &Path,
    isolated_dirs: &[PathBuf],
) -> Result<(), String> {
    if let Some(exe) = resolve_steamcmd_path_in(cfg, isolated_dirs) {
        if is_isolated_steamcmd_path_in(&exe, isolated_dirs) {
            if let Some(cmd_dir) = exe.parent() {
                let vdf = cmd_dir.join("config").join("config.vdf");
                if vdf.is_file() {
                    let _ = fs::remove_file(&vdf);
                }
                if let Ok(rd) = fs::read_dir(cmd_dir) {
                    for entry in rd.flatten() {
                        let p = entry.path();
                        if p.is_file() {
                            if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                                if name.to_ascii_lowercase().starts_with("ssfn") {
                                    let _ = fs::remove_file(&p);
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    cfg.steam_username.clear();
    cfg.encrypted_password.clear();
    cfg.login_verified = false;
    save_config_to(config_path, cfg)
}

// ============================================================================
// Workshop ID Extraction & Browse URL Builder
// ============================================================================

/// Extracts a 6..=14 digit Steam Workshop published file ID from:
/// 1. Plain digits (`2987654321`)
/// 2. Query parameter `[?&]id=(\d{6,14})` (case-insensitive)
/// 3. Path segment `filedetails/(\d{6,14})` (case-insensitive)
pub fn extract_workshop_id(input: &str) -> Option<String> {
    let s = input.trim();
    if s.is_empty() {
        return None;
    }

    // Rule 1: pure 6..=14 ASCII digits
    if (6..=14).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit()) {
        return Some(s.to_string());
    }

    let lower = s.to_ascii_lowercase();
    let bytes = lower.as_bytes();

    // Rule 2: [?&]id=(\d{6,14})
    for (idx, &b) in bytes.iter().enumerate() {
        if (b == b'?' || b == b'&') && lower[idx + 1..].starts_with("id=") {
            if let Some(digits) = extract_digit_run(&s[idx + 4..], 6, 14) {
                return Some(digits);
            }
        }
    }

    // Rule 3: filedetails/(\d{6,14})
    let marker = "filedetails/";
    let mut offset = 0;
    while let Some(pos) = lower[offset..].find(marker) {
        let start = offset + pos + marker.len();
        if let Some(digits) = extract_digit_run(&s[start..], 6, 14) {
            return Some(digits);
        }
        offset = start;
    }

    None
}

/// Returns `Some(id)` when the user input should trigger a direct Workshop ID download rather than
/// a keyword search (i.e. raw pure ID or a `steamcommunity` URL containing a valid ID).
pub fn is_direct_workshop_input(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let id = extract_workshop_id(trimmed)?;
    if trimmed == id || trimmed.to_ascii_lowercase().contains("steamcommunity") {
        Some(id)
    } else {
        None
    }
}

/// Builds the exact Steam Workshop browse URL for Wallpaper Engine (`appid=431960`).
pub fn build_browse_url(query: &WorkshopBrowseQuery) -> String {
    let page = query.page.max(1);
    let sort = {
        let s = query.sort.trim();
        if s.is_empty() { "trend" } else { s }
    };
    let mut url = String::with_capacity(192);
    url.push_str("https://steamcommunity.com/workshop/browse/?appid=");
    url.push_str(WALLPAPER_ENGINE_APP_ID);
    url.push_str("&browsesort=");
    url.push_str(&percent_encode_uri_component(sort));
    url.push_str("&section=readytouseitems&actualsort=");
    url.push_str(&percent_encode_uri_component(sort));
    url.push_str("&p=");
    url.push_str(&page.to_string());
    if sort == "trend" {
        url.push_str("&days=7");
    }

    let q = query.query.trim();
    if !q.is_empty() {
        url.push_str("&searchtext=");
        url.push_str(&percent_encode_uri_component(q));
    }

    let type_tag = query.type_tag.trim();
    if !type_tag.is_empty() && !type_tag.eq_ignore_ascii_case("all") {
        url.push_str("&requiredtags%5B%5D=");
        url.push_str(&percent_encode_uri_component(type_tag));
    }

    let res_tag = query.resolution_tag.trim();
    if !res_tag.is_empty() && !res_tag.eq_ignore_ascii_case("all") {
        url.push_str("&requiredtags%5B%5D=");
        url.push_str(&percent_encode_uri_component(res_tag));
    }

    url
}

// ============================================================================
// Steam Workshop SSR HTML Parser
// ============================================================================

/// Parses Steam Workshop's `<script id="valve-ssr-data">...</script>` JSON payload into
/// [`WorkshopBrowseResult`], supporting both stringified and object `renderContext.queryData`.
pub fn parse_browse_html(html: &str, requested_page: u32) -> Result<WorkshopBrowseResult, String> {
    if html.is_empty() {
        return Err("创意工坊返回内容为空。".to_string());
    }

    let json_payload = extract_valve_ssr_script(html)
        .ok_or_else(|| "未能从 Steam 页面解析到工坊数据（可能网络被拦截或页面结构变更）。".to_string())?;

    let root: Value = serde_json::from_str(json_payload)
        .map_err(|e| format!("解析工坊数据失败：{e}"))?;
    let Some(root_obj) = root.as_object() else {
        return Err("工坊数据格式异常。".to_string());
    };

    let qd_raw = root_obj
        .get("renderContext")
        .and_then(Value::as_object)
        .and_then(|rc| rc.get("queryData"));

    let qd_owned: Option<Value> = match qd_raw {
        Some(Value::String(s)) => serde_json::from_str::<Value>(s).ok(),
        _ => None,
    };
    let qd_obj = match (qd_raw, qd_owned.as_ref()) {
        (Some(Value::Object(map)), _) => Some(map),
        (_, Some(Value::Object(map))) => Some(map),
        _ => None,
    };

    let Some(queries) = qd_obj.and_then(|m| m.get("queries")).and_then(Value::as_array) else {
        return Err("未找到工坊列表数据。".to_string());
    };

    let mut result = WorkshopBrowseResult {
        items: Vec::new(),
        current_page: requested_page.max(1),
        total_pages: 1,
        total_count: 0,
    };

    for q in queries {
        let Some(data) = q
            .get("state")
            .and_then(|s| s.get("data"))
            .and_then(Value::as_object)
        else {
            continue;
        };
        let Some(results_arr) = data.get("results").and_then(Value::as_array) else {
            continue;
        };

        result.current_page = json_u32(data.get("current_page"), requested_page.max(1)).max(1);
        result.total_pages = json_u32(data.get("total_pages"), 1).max(1);
        result.total_count = json_u32(data.get("total_count"), 0);

        for item_val in results_arr {
            let Some(map) = item_val.as_object() else {
                continue;
            };
            let id = json_str(map.get("publishedfileid"));
            if id.is_empty() {
                continue;
            }

            let preview_url = json_str(map.get("preview_url"));
            let thumbnail_url = if !preview_url.is_empty() && !preview_url.contains('?') {
                format!("{preview_url}{THUMBNAIL_SUFFIX}")
            } else {
                preview_url.clone()
            };

            let mut tags = Vec::new();
            let mut wallpaper_type = "scene".to_string();
            let mut resolution = String::new();
            if let Some(tag_arr) = map.get("tags").and_then(Value::as_array) {
                for t_val in tag_arr {
                    let Some(tm) = t_val.as_object() else {
                        continue;
                    };
                    let mut tag = json_str(tm.get("tag"));
                    if tag.is_empty() {
                        tag = json_str(tm.get("display_name"));
                    }
                    if tag.is_empty() {
                        continue;
                    }
                    let tl = tag.to_ascii_lowercase();
                    match tl.as_str() {
                        "scene" => wallpaper_type = "scene".to_string(),
                        "video" => wallpaper_type = "video".to_string(),
                        "web" => wallpaper_type = "web".to_string(),
                        "application" => wallpaper_type = "application".to_string(),
                        _ => {
                            if resolution.is_empty()
                                && (tl.contains(" x ")
                                    || tl.contains("4k")
                                    || tl.contains("1080")
                                    || tl.contains("1440")
                                    || tl.contains("ultrawide"))
                            {
                                resolution = tag.clone();
                            }
                        }
                    }
                    tags.push(tag);
                }
            }

            let raw_title = json_str(map.get("title"));
            let title = if raw_title.is_empty() {
                format!("Workshop #{id}")
            } else {
                raw_title
            };

            result.items.push(WorkshopItem {
                web_url: format!("https://steamcommunity.com/sharedfiles/filedetails/?id={id}"),
                id,
                title,
                short_description: json_str(map.get("short_description")),
                preview_url,
                thumbnail_url,
                wallpaper_type,
                resolution,
                tags,
                file_size_bytes: json_u64(map.get("file_size"), 0),
                subscriptions: json_u64(map.get("subscriptions"), 0),
                favorited: json_u64(map.get("favorited"), 0),
                star_rating: json_f64(map.get("star_rating"), 0.0),
            });
        }
        break;
    }

    Ok(result)
}

// ============================================================================
// Transient Junk Estimation & Safe Cleanup
// ============================================================================

/// Estimates total transient SteamCMD junk bytes (download scraps, temp folders, dumps, logs,
/// and `appcache\httpcache`) without modifying any files.
pub fn estimate_transient_junk_bytes(cfg: &WorkshopConfig) -> u64 {
    let dl_root = effective_download_dir(cfg);
    let cmd_dir = effective_steamcmd_dir(cfg);
    estimate_transient_junk_bytes_in(&dl_root, &cmd_dir)
}

fn estimate_transient_junk_bytes_in(dl_root: &Path, cmd_dir: &Path) -> u64 {
    let mut dirs = Vec::new();
    if !dl_root.as_os_str().is_empty() {
        dirs.push(dl_root.join("steamapps").join("workshop").join("downloads"));
        dirs.push(dl_root.join("steamapps").join("workshop").join("temp"));
        dirs.push(dl_root.join("steamapps").join("downloading"));
    }
    if !cmd_dir.as_os_str().is_empty() {
        dirs.push(cmd_dir.join("steamapps").join("workshop").join("downloads"));
        dirs.push(cmd_dir.join("steamapps").join("workshop").join("temp"));
        dirs.push(cmd_dir.join("steamapps").join("downloading"));
        dirs.push(cmd_dir.join("dumps"));
        dirs.push(cmd_dir.join("logs"));
        dirs.push(cmd_dir.join("appcache").join("httpcache"));
    }

    let mut total = 0u64;
    for dir in dedup_paths_ci(dirs) {
        total = total.saturating_add(dir_size_safe(&dir));
    }

    // Include transient package/*.tmp and package/*.zip files
    let pkg_dir = cmd_dir.join("package");
    if let Ok(rd) = fs::read_dir(&pkg_dir) {
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_file() && is_tmp_or_zip(&p) {
                if let Ok(meta) = entry.metadata() {
                    total = total.saturating_add(meta.len());
                }
            }
        }
    }

    total
}

/// Cleans temporary SteamCMD download scraps, temp folders, crash dumps, `appcache\httpcache`,
/// `package\*.tmp`/`*.zip`, and oversized `logs\*.txt` (`> 512 KiB`, or all `.txt` logs when
/// `aggressive == true`), then prunes any empty `<dl_root>\steamapps` skeleton.
///
/// NEVER deletes `config\`, `ssfn*`, SteamCMD binaries, or user wallpapers under `<dl_root>\<id>\`.
pub fn cleanup_transient_junk(cfg: &WorkshopConfig, aggressive: bool) -> u64 {
    let dl_root = effective_download_dir(cfg);
    let cmd_dir = effective_steamcmd_dir(cfg);
    cleanup_transient_junk_in(&dl_root, &cmd_dir, aggressive, SystemTime::now())
}

fn cleanup_transient_junk_in(
    dl_root: &Path,
    cmd_dir: &Path,
    aggressive: bool,
    now: SystemTime,
) -> u64 {
    let mut freed = 0u64;
    let mut scrap_dirs = Vec::new();
    if !dl_root.as_os_str().is_empty() {
        scrap_dirs.push(dl_root.join("steamapps").join("workshop").join("downloads"));
        scrap_dirs.push(dl_root.join("steamapps").join("workshop").join("temp"));
        scrap_dirs.push(dl_root.join("steamapps").join("downloading"));
    }
    if !cmd_dir.as_os_str().is_empty() {
        scrap_dirs.push(cmd_dir.join("steamapps").join("workshop").join("downloads"));
        scrap_dirs.push(cmd_dir.join("steamapps").join("workshop").join("temp"));
        scrap_dirs.push(cmd_dir.join("steamapps").join("downloading"));
        scrap_dirs.push(cmd_dir.join("dumps"));
        scrap_dirs.push(cmd_dir.join("appcache").join("httpcache"));
    }

    let cutoff = if aggressive {
        now.checked_add(Duration::from_secs(5)).unwrap_or(now)
    } else {
        now.checked_sub(Duration::from_secs(10 * 60))
            .unwrap_or(SystemTime::UNIX_EPOCH)
    };

    for dir in dedup_paths_ci(scrap_dirs) {
        freed = freed.saturating_add(clean_directory_older_than(&dir, cutoff));
    }

    if !cmd_dir.as_os_str().is_empty() {
        let pkg_dir = cmd_dir.join("package");
        if let Ok(rd) = fs::read_dir(&pkg_dir) {
            for entry in rd.flatten() {
                let p = entry.path();
                if p.is_file() && is_tmp_or_zip(&p) {
                    freed = freed.saturating_add(try_delete_file(&p));
                }
            }
        }

        let log_dir = cmd_dir.join("logs");
        if let Ok(rd) = fs::read_dir(&log_dir) {
            for entry in rd.flatten() {
                let p = entry.path();
                if p.is_file() && has_ext_ci(&p, "txt") {
                    let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
                    if aggressive || size > WORKSHOP_LOG_PRUNE_BYTES {
                        freed = freed.saturating_add(try_delete_file(&p));
                    }
                }
            }
        }
    }

    if !dl_root.as_os_str().is_empty() {
        prune_empty_subtree(&dl_root.join("steamapps"));
    }

    freed
}

fn effective_download_dir(cfg: &WorkshopConfig) -> PathBuf {
    let dl = cfg.download_dir.trim();
    if dl.is_empty() {
        default_download_dir()
    } else {
        PathBuf::from(dl)
    }
}

fn effective_steamcmd_dir(cfg: &WorkshopConfig) -> PathBuf {
    if let Some(exe) = resolve_steamcmd_path(cfg) {
        if let Some(parent) = exe.parent() {
            return parent.to_path_buf();
        }
    }
    default_steamcmd_dir()
}

// ============================================================================
// Formatting Helpers
// ============================================================================

/// Formats byte sizes compactly (`""`, `"512 B"`, `"12.3 KB"`, `"45.6 MB"`, `"1.25 GB"`).
pub fn format_bytes_compact(bytes: u64) -> String {
    if bytes == 0 {
        return String::new();
    }
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let kb = bytes as f64 / 1024.0;
    if kb < 1024.0 {
        return format!("{} KB", format_trimmed_float(kb, 1));
    }
    let mb = kb / 1024.0;
    if mb < 1024.0 {
        return format!("{} MB", format_trimmed_float(mb, 1));
    }
    let gb = mb / 1024.0;
    format!("{} GB", format_trimmed_float(gb, 2))
}

/// Formats subscription/favorite counts compactly (`"0"`, `"9527"`, `"1.5万"`).
pub fn format_count_compact(n: u64) -> String {
    if n == 0 {
        return "0".to_string();
    }
    if n >= 10_000 {
        return format!("{}万", format_trimmed_float(n as f64 / 10_000.0, 1));
    }
    n.to_string()
}

// ============================================================================
// Internal Helpers (VDF, HTML, Percent-Encoding, Atomic Write, FS Cleanup)
// ============================================================================

fn format_trimmed_float(val: f64, decimals: usize) -> String {
    let formatted = format!("{val:.decimals$}");
    if formatted.contains('.') {
        formatted
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_string()
    } else {
        formatted
    }
}

fn find_vdf_section_body<'a>(vdf: &'a str, section_name: &str) -> Option<&'a str> {
    let bytes = vdf.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            let start = i + 1;
            let mut end = start;
            while end < bytes.len() && bytes[end] != b'"' {
                if bytes[end] == b'\\' && end + 1 < bytes.len() {
                    end += 2;
                } else {
                    end += 1;
                }
            }
            if end >= bytes.len() {
                break;
            }
            let token = &vdf[start..end];
            i = end + 1;
            if token.eq_ignore_ascii_case(section_name) {
                let mut ws = i;
                while ws < bytes.len() && bytes[ws].is_ascii_whitespace() {
                    ws += 1;
                }
                if ws < bytes.len() && bytes[ws] == b'{' {
                    let body_start = ws + 1;
                    let mut depth = 1usize;
                    let mut cur = body_start;
                    let mut in_quotes = false;
                    while cur < bytes.len() && depth > 0 {
                        let b = bytes[cur];
                        if in_quotes {
                            if b == b'\\' && cur + 1 < bytes.len() {
                                cur += 2;
                                continue;
                            }
                            if b == b'"' {
                                in_quotes = false;
                            }
                        } else {
                            match b {
                                b'"' => in_quotes = true,
                                b'{' => depth += 1,
                                b'}' => {
                                    depth -= 1;
                                    if depth == 0 {
                                        return Some(&vdf[body_start..cur]);
                                    }
                                }
                                _ => {}
                            }
                        }
                        cur += 1;
                    }
                    // Fallback: return remaining slice if unclosed brace
                    return Some(&vdf[body_start..]);
                }
            }
        } else {
            i += 1;
        }
    }
    None
}

fn next_vdf_quoted(s: &str, mut pos: usize) -> Option<(&str, usize)> {
    let bytes = s.as_bytes();
    while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
        pos += 1;
    }
    if pos >= bytes.len() || bytes[pos] != b'"' {
        return None;
    }
    let start = pos + 1;
    let mut end = start;
    while end < bytes.len() && bytes[end] != b'"' {
        if bytes[end] == b'\\' && end + 1 < bytes.len() {
            end += 2;
        } else {
            end += 1;
        }
    }
    if end >= bytes.len() {
        return None;
    }
    Some((&s[start..end], end + 1))
}

fn vdf_body_has_token_pair(body: &str) -> bool {
    let bytes = body.as_bytes();
    let mut pos = 0;
    while pos < bytes.len() {
        while pos < bytes.len() && bytes[pos] != b'"' {
            pos += 1;
        }
        let Some((key, after_key)) = next_vdf_quoted(body, pos) else {
            break;
        };
        let mut ws = after_key;
        let had_ws = ws < bytes.len() && bytes[ws].is_ascii_whitespace();
        while ws < bytes.len() && bytes[ws].is_ascii_whitespace() {
            ws += 1;
        }
        if had_ws && ws < bytes.len() && bytes[ws] == b'"' {
            if let Some((val, after_val)) = next_vdf_quoted(body, ws) {
                if key.len() >= 2 && val.len() >= 16 {
                    return true;
                }
                pos = after_val;
                continue;
            }
        }
        pos = after_key;
    }
    false
}

fn vdf_body_has_account_block(body: &str, username: &str) -> bool {
    let bytes = body.as_bytes();
    let mut pos = 0;
    while pos < bytes.len() {
        if bytes[pos] != b'"' {
            pos += 1;
            continue;
        }
        let Some((token, after_token)) = next_vdf_quoted(body, pos) else {
            break;
        };
        let mut ws = after_token;
        while ws < bytes.len() && bytes[ws].is_ascii_whitespace() {
            ws += 1;
        }
        if ws < bytes.len() && bytes[ws] == b'{' && token.eq_ignore_ascii_case(username) {
            return true;
        }
        pos = after_token;
    }
    false
}

fn extract_digit_run(s: &str, min_len: usize, max_len: usize) -> Option<String> {
    let len = s.bytes().take_while(|b| b.is_ascii_digit()).count();
    if (min_len..=max_len).contains(&len) {
        Some(s[..len].to_string())
    } else {
        None
    }
}

fn percent_encode_uri_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 8);
    for &b in input.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(&mut out, "%{b:02X}");
        }
    }
    out
}

fn extract_valve_ssr_script(html: &str) -> Option<&str> {
    let lower = html.to_ascii_lowercase();
    let mut search_from = 0;
    while let Some(rel_start) = lower[search_from..].find("<script") {
        let tag_start = search_from + rel_start;
        let Some(rel_gt) = lower[tag_start..].find('>') else {
            return None;
        };
        let tag_end = tag_start + rel_gt;
        let open_tag = &lower[tag_start..=tag_end];
        let is_target = open_tag.contains("id=\"valve-ssr-data\"")
            || open_tag.contains("id='valve-ssr-data'");
        if is_target {
            let content_start = tag_end + 1;
            let rel_close = lower[content_start..].find("</script>")?;
            return Some(&html[content_start..content_start + rel_close]);
        }
        search_from = tag_end + 1;
    }
    None
}

fn json_str(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

fn json_u32(v: Option<&Value>, fallback: u32) -> u32 {
    match v {
        Some(Value::Number(n)) => n
            .as_u64()
            .and_then(|x| u32::try_from(x).ok())
            .unwrap_or(fallback),
        Some(Value::String(s)) => s.trim().parse::<u32>().unwrap_or(fallback),
        _ => fallback,
    }
}

fn json_u64(v: Option<&Value>, fallback: u64) -> u64 {
    match v {
        Some(Value::Number(n)) => n.as_u64().unwrap_or(fallback),
        Some(Value::String(s)) => s.trim().parse::<u64>().unwrap_or(fallback),
        _ => fallback,
    }
}

fn json_f64(v: Option<&Value>, fallback: f64) -> f64 {
    match v {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(fallback),
        Some(Value::String(s)) => s.trim().parse::<f64>().unwrap_or(fallback),
        _ => fallback,
    }
}

fn write_text_atomic(path: &Path, content: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("创建目录 {} 失败: {e}", parent.display()))?;
    }
    let tmp_path = append_path_suffix(path, ".tmp");
    fs::write(&tmp_path, content.as_bytes())
        .map_err(|e| format!("写入临时文件 {} 失败: {e}", tmp_path.display()))?;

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
    let raw = path.to_string_lossy();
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

fn dedup_paths_ci(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(paths.len());
    for p in paths {
        let key = normalize_path_key(&p);
        if !key.is_empty() && seen.insert(key) {
            out.push(p);
        }
    }
    out
}

fn has_ext_ci(path: &Path, expected_no_dot: &str) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case(expected_no_dot))
}

fn is_tmp_or_zip(path: &Path) -> bool {
    has_ext_ci(path, "tmp") || has_ext_ci(path, "zip")
}

fn dir_size_safe(dir: &Path) -> u64 {
    if !dir.is_dir() {
        return 0;
    }
    let mut total = 0u64;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(cur) = stack.pop() {
        let Ok(rd) = fs::read_dir(&cur) else {
            continue;
        };
        for entry in rd.flatten() {
            let p = entry.path();
            let Ok(meta) = fs::symlink_metadata(&p) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                stack.push(p);
            } else if meta.is_file() {
                total = total.saturating_add(meta.len());
            }
        }
    }
    total
}

fn clean_directory_older_than(dir: &Path, cutoff: SystemTime) -> u64 {
    if !dir.is_dir() {
        return 0;
    }
    let mut freed = 0u64;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(cur) = stack.pop() {
        let Ok(rd) = fs::read_dir(&cur) else {
            continue;
        };
        for entry in rd.flatten() {
            let p = entry.path();
            let Ok(meta) = fs::symlink_metadata(&p) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                stack.push(p);
            } else if meta.is_file() {
                if let Ok(mtime) = meta.modified() {
                    if mtime <= cutoff {
                        freed = freed.saturating_add(try_delete_file(&p));
                    }
                }
            }
        }
    }
    prune_empty_subtree(dir);
    freed
}

fn try_delete_file(path: &Path) -> u64 {
    let size = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    if fs::remove_file(path).is_ok() {
        size
    } else {
        0
    }
}

fn prune_empty_subtree(dir: &Path) {
    if !dir.is_dir() {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let p = entry.path();
        if let Ok(meta) = fs::symlink_metadata(&p) {
            if !meta.file_type().is_symlink() && meta.is_dir() {
                prune_empty_subtree(&p);
            }
        }
    }
    if let Ok(mut rd) = fs::read_dir(dir) {
        if rd.next().is_none() {
            let _ = fs::remove_dir(dir);
        }
    }
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

    fn temp_dir_for(label: &str) -> PathBuf {
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "deskpilot_workshop_test_{}_{}_{}",
            label,
            std::process::id(),
            seq
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn extract_workshop_id_and_direct_input_rules() {
        // Pure 6..=14 digits
        assert_eq!(extract_workshop_id("2987654321").as_deref(), Some("2987654321"));
        assert_eq!(extract_workshop_id("  123456  ").as_deref(), Some("123456"));
        assert_eq!(extract_workshop_id("12345"), None);
        assert_eq!(extract_workshop_id("123456789012345"), None);

        // Query param [?&]id=...
        assert_eq!(
            extract_workshop_id(
                "https://steamcommunity.com/sharedfiles/filedetails/?id=3123456789&searchtext=sky"
            )
            .as_deref(),
            Some("3123456789")
        );
        assert_eq!(
            extract_workshop_id("https://steamcommunity.com/workshop/item?foo=1&ID=987654321")
                .as_deref(),
            Some("987654321")
        );

        // Path segment filedetails/<id>
        assert_eq!(
            extract_workshop_id("https://steamcommunity.com/sharedfiles/FILEDETAILS/222333444")
                .as_deref(),
            Some("222333444")
        );

        // Direct workshop input distinction
        assert_eq!(
            is_direct_workshop_input("2987654321").as_deref(),
            Some("2987654321")
        );
        assert_eq!(
            is_direct_workshop_input(
                "https://steamcommunity.com/sharedfiles/filedetails/?id=2987654321"
            )
            .as_deref(),
            Some("2987654321")
        );
        assert_eq!(is_direct_workshop_input("anime 4k"), None);
        assert_eq!(is_direct_workshop_input("https://example.com/?id=2987654321"), None);
    }

    #[test]
    fn build_browse_url_matches_steam_workshop_format() {
        let q = WorkshopBrowseQuery {
            query: "赛博 朋克".to_string(),
            sort: "trend".to_string(),
            type_tag: "Scene".to_string(),
            resolution_tag: "3840 x 2160".to_string(),
            page: 2,
        };
        let url = build_browse_url(&q);
        assert!(url.starts_with("https://steamcommunity.com/workshop/browse/?appid=431960"));
        assert!(url.contains("&browsesort=trend&section=readytouseitems&actualsort=trend&p=2&days=7"));
        assert!(url.contains("&searchtext=%E8%B5%9B%E5%8D%9A%20%E6%9C%8B%E5%85%8B"));
        assert!(url.contains("&requiredtags%5B%5D=Scene"));
        assert!(url.contains("&requiredtags%5B%5D=3840%20x%202160"));

        let q_sub = WorkshopBrowseQuery {
            query: String::new(),
            sort: "totaluniquesubscribers".to_string(),
            type_tag: "all".to_string(),
            resolution_tag: "ALL".to_string(),
            page: 0,
        };
        let url_sub = build_browse_url(&q_sub);
        assert!(url_sub.contains("&p=1"));
        assert!(!url_sub.contains("&days=7"));
        assert!(!url_sub.contains("requiredtags"));
        assert!(!url_sub.contains("searchtext"));
    }

    #[test]
    fn parse_browse_html_handles_stringified_and_object_query_data() {
        let query_data_json = r#"{
            "queries": [
                { "state": { "data": { "other": true } } },
                {
                    "state": {
                        "data": {
                            "current_page": 2,
                            "total_pages": 15,
                            "total_count": 450,
                            "results": [
                                {
                                    "publishedfileid": "3123456789",
                                    "title": "Neon Rain",
                                    "short_description": "Cyberpunk rain loop",
                                    "preview_url": "https://images.steamusercontent.com/ugc/123/abc/",
                                    "file_size": "52428800",
                                    "subscriptions": 125000,
                                    "favorited": "9800",
                                    "star_rating": 4.85,
                                    "tags": [
                                        { "tag": "Video" },
                                        { "tag": "3840 x 2160" },
                                        { "display_name": "Cyberpunk" }
                                    ]
                                },
                                {
                                    "publishedfileid": "3999999999",
                                    "title": "",
                                    "preview_url": "https://images.steamusercontent.com/ugc/456/?imw=100",
                                    "tags": [
                                        { "tag": "Scene" },
                                        { "tag": "4K" }
                                    ]
                                }
                            ]
                        }
                    }
                }
            ]
        }"#;

        // Variant A: stringified queryData
        let escaped = serde_json::to_string(query_data_json).unwrap();
        let html_str = format!(
            r#"<html><body><script type="application/json" id="valve-ssr-data">{{"renderContext":{{"queryData":{escaped}}}}}</script></body></html>"#
        );
        let parsed_a = parse_browse_html(&html_str, 1).expect("parse stringified SSR");
        assert_eq!(parsed_a.current_page, 2);
        assert_eq!(parsed_a.total_pages, 15);
        assert_eq!(parsed_a.total_count, 450);
        assert_eq!(parsed_a.items.len(), 2);

        let first = &parsed_a.items[0];
        assert_eq!(first.id, "3123456789");
        assert_eq!(first.title, "Neon Rain");
        assert_eq!(first.wallpaper_type, "video");
        assert_eq!(first.resolution, "3840 x 2160");
        assert_eq!(first.file_size_bytes, 52_428_800);
        assert_eq!(first.subscriptions, 125_000);
        assert_eq!(first.favorited, 9_800);
        assert!(first.thumbnail_url.ends_with(THUMBNAIL_SUFFIX));
        assert_eq!(
            first.web_url,
            "https://steamcommunity.com/sharedfiles/filedetails/?id=3123456789"
        );

        let second = &parsed_a.items[1];
        assert_eq!(second.title, "Workshop #3999999999");
        assert_eq!(second.wallpaper_type, "scene");
        assert_eq!(second.resolution, "4K");
        assert_eq!(second.thumbnail_url, second.preview_url);

        // Variant B: object queryData
        let html_obj = format!(
            r#"<html><body><script id="valve-ssr-data">{{"renderContext":{{"queryData":{query_data_json}}}}}</script></body></html>"#
        );
        let parsed_b = parse_browse_html(&html_obj, 1).expect("parse object SSR");
        assert_eq!(parsed_b, parsed_a);

        // Missing script -> error
        assert!(parse_browse_html("<html><body>no data</body></html>", 1).is_err());
    }

    #[test]
    fn vdf_cached_token_detection_requires_connect_cache_and_account() {
        let valid_vdf = r#"
"InstallConfigStore"
{
    "Software"
    {
        "Valve"
        {
            "Steam"
            {
                "Accounts"
                {
                    "MySteamUser"
                    {
                        "SteamID" "76561198000000001"
                    }
                }
                "ConnectCache"
                {
                    "a1b2c3d4" "eyJhbGciOiJFZERTQSIsInR5cCI6IkpXVCJ9.validtokenpayload"
                }
            }
        }
    }
}
"#;
        assert!(has_cached_token_in_vdf(valid_vdf, "mysteamuser"));
        assert!(has_cached_token_in_vdf(valid_vdf, "MySteamUser"));
        assert!(!has_cached_token_in_vdf(valid_vdf, "otheruser"));

        let short_token_vdf = r#"
"InstallConfigStore" {
    "Accounts" { "MySteamUser" { "SteamID" "1" } }
    "ConnectCache" { "ab" "short" }
}
"#;
        assert!(!has_cached_token_in_vdf(short_token_vdf, "MySteamUser"));
        assert!(!has_cached_token_in_vdf("", "MySteamUser"));
    }

    #[test]
    fn config_roundtrip_dpapi_and_isolated_sign_out() {
        let dir = temp_dir_for("config_signout");
        let cfg_path = dir.join("WallpaperProfiles").join("workshop.json");
        let iso_dir = dir.join("SteamCMD");
        let external_dir = dir.join("GlobalSteamCMD");
        fs::create_dir_all(iso_dir.join("config")).unwrap();
        fs::create_dir_all(external_dir.join("config")).unwrap();
        fs::write(iso_dir.join("steamcmd.exe"), b"exe").unwrap();
        fs::write(iso_dir.join("config").join("config.vdf"), b"vdf").unwrap();
        fs::write(iso_dir.join("ssfn123456"), b"ssfn").unwrap();
        fs::write(external_dir.join("steamcmd.exe"), b"exe").unwrap();
        fs::write(external_dir.join("config").join("config.vdf"), b"keep").unwrap();

        let enc = protect_steam_password("Secret#SteamPass").expect("protect");
        assert_eq!(
            unprotect_steam_password(&enc).expect("unprotect"),
            "Secret#SteamPass"
        );

        // Save with remember_password = true
        let mut cfg = WorkshopConfig {
            steam_username: "  alice  ".to_string(),
            encrypted_password: enc.clone(),
            remember_password: true,
            login_verified: true,
            steam_cmd_path: iso_dir.join("steamcmd.exe").to_string_lossy().into_owned(),
            download_dir: dir.join("Downloads").to_string_lossy().into_owned(),
        };
        save_config_to(&cfg_path, &cfg).expect("save config");
        let loaded = load_config_from(&cfg_path);
        assert_eq!(loaded.steam_username, "alice");
        assert_eq!(loaded.encrypted_password, enc);
        assert!(loaded.remember_password);
        assert!(loaded.login_verified);

        // Verify isolation check
        assert!(is_isolated_steamcmd_path_in(
            &iso_dir.join("steamcmd.exe"),
            std::slice::from_ref(&iso_dir)
        ));
        assert!(!is_isolated_steamcmd_path_in(
            &external_dir.join("steamcmd.exe"),
            std::slice::from_ref(&iso_dir)
        ));

        // Sign out isolated deletes vdf & ssfn*
        sign_out_isolated_account_in(&mut cfg, &cfg_path, std::slice::from_ref(&iso_dir))
            .expect("sign out");
        assert!(!iso_dir.join("config").join("config.vdf").exists());
        assert!(!iso_dir.join("ssfn123456").exists());
        assert!(cfg.steam_username.is_empty());
        assert!(cfg.encrypted_password.is_empty());
        assert!(!cfg.login_verified);

        // Non-isolated path must NEVER have its config.vdf deleted
        let mut ext_cfg = WorkshopConfig {
            steam_username: "bob".to_string(),
            steam_cmd_path: external_dir
                .join("steamcmd.exe")
                .to_string_lossy()
                .into_owned(),
            ..WorkshopConfig::default()
        };
        sign_out_isolated_account_in(&mut ext_cfg, &cfg_path, std::slice::from_ref(&iso_dir))
            .expect("sign out external");
        assert!(external_dir.join("config").join("config.vdf").exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cleanup_transient_junk_preserves_wallpapers_config_and_binaries() {
        let dir = temp_dir_for("junk_cleanup");
        let dl_root = dir.join("WorkshopDownloads");
        let cmd_dir = dir.join("SteamCMD");

        // Protected files (must NEVER be deleted)
        let wp_dir = dl_root.join("2987654321");
        fs::create_dir_all(&wp_dir).unwrap();
        fs::write(wp_dir.join("scene.pkg"), b"precious_wallpaper").unwrap();
        fs::create_dir_all(cmd_dir.join("config")).unwrap();
        fs::write(cmd_dir.join("config").join("config.vdf"), b"session").unwrap();
        fs::write(cmd_dir.join("ssfn999"), b"guard").unwrap();
        fs::write(cmd_dir.join("steamcmd.exe"), b"binary").unwrap();

        // Junk files
        let dl_temp = dl_root.join("steamapps").join("workshop").join("temp");
        fs::create_dir_all(&dl_temp).unwrap();
        fs::write(dl_temp.join("scrap.bin"), vec![1u8; 4096]).unwrap();
        let pkg_dir = cmd_dir.join("package");
        fs::create_dir_all(&pkg_dir).unwrap();
        fs::write(pkg_dir.join("steamcmd.zip"), vec![2u8; 2048]).unwrap();
        fs::write(pkg_dir.join("part.tmp"), vec![3u8; 1024]).unwrap();
        fs::write(pkg_dir.join("keep.manifest"), b"keep").unwrap();
        let logs_dir = cmd_dir.join("logs");
        fs::create_dir_all(&logs_dir).unwrap();
        fs::write(logs_dir.join("small.txt"), vec![b'a'; 100]).unwrap();
        fs::write(
            logs_dir.join("big.txt"),
            vec![b'b'; (WORKSHOP_LOG_PRUNE_BYTES + 128) as usize],
        )
        .unwrap();

        let est = estimate_transient_junk_bytes_in(&dl_root, &cmd_dir);
        assert!(est >= 4096 + 2048 + 1024 + 100 + WORKSHOP_LOG_PRUNE_BYTES + 128);

        // Non-aggressive cleanup deletes package tmp/zip + big log, leaves recent temp & small log
        let freed_soft = cleanup_transient_junk_in(&dl_root, &cmd_dir, false, SystemTime::now());
        assert!(freed_soft >= 2048 + 1024 + WORKSHOP_LOG_PRUNE_BYTES + 128);
        assert!(!pkg_dir.join("steamcmd.zip").exists());
        assert!(!pkg_dir.join("part.tmp").exists());
        assert!(pkg_dir.join("keep.manifest").exists());
        assert!(!logs_dir.join("big.txt").exists());
        assert!(logs_dir.join("small.txt").exists());
        assert!(dl_temp.join("scrap.bin").exists());

        // Aggressive cleanup removes recent temp, small log, and empty dl_root/steamapps
        let freed_hard = cleanup_transient_junk_in(&dl_root, &cmd_dir, true, SystemTime::now());
        assert!(freed_hard >= 4096 + 100);
        assert!(!dl_root.join("steamapps").exists());
        assert!(!logs_dir.join("small.txt").exists());

        // Protected assets remain untouched
        assert!(wp_dir.join("scene.pkg").exists());
        assert!(cmd_dir.join("config").join("config.vdf").exists());
        assert!(cmd_dir.join("ssfn999").exists());
        assert!(cmd_dir.join("steamcmd.exe").exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn format_bytes_and_counts_compact() {
        assert_eq!(format_bytes_compact(0), "");
        assert_eq!(format_bytes_compact(512), "512 B");
        assert_eq!(format_bytes_compact(1024), "1 KB");
        assert_eq!(format_bytes_compact(1536), "1.5 KB");
        assert_eq!(format_bytes_compact(10 * 1024 * 1024), "10 MB");
        assert_eq!(format_bytes_compact(1_610_612_736), "1.5 GB");

        assert_eq!(format_count_compact(0), "0");
        assert_eq!(format_count_compact(9999), "9999");
        assert_eq!(format_count_compact(10_000), "1万");
        assert_eq!(format_count_compact(15_400), "1.5万");
    }
}
