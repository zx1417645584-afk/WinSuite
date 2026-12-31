//! Unified desktop truth snapshot, `SysListView32` live icon-to-zone mapping,
//! pure-Rust `.lnk` ShellLink parser, Win32 PE `FileVersionInfo` reader,
//! and C# `DesktopEngine.Classify.cs` 1:1 parity classifier shared across
//! Desktop Organizer (`organizer.rs`), Launchpad (`launchpad.rs`), and Zone Arrange (`zones.rs`).

mod classify;
mod lnk_pe;
mod thumbnail;

#[cfg(test)]
mod tests;

#[allow(unused_imports)]
pub use classify::{
    classify_by_url_and_pe_metadata, classify_desktop_entry, classify_desktop_entry_with_meta,
    parse_url_file_target,
};
#[allow(unused_imports)]
pub use lnk_pe::{parse_lnk_metadata_bytes, read_lnk_metadata, read_pe_version_info};
#[allow(unused_imports)]
pub use thumbnail::{
    extract_desktop_item_sprite_sized, extract_image_thumbnail_sprite_sized,
    invalidate_thumbnail_cache, is_thumbnail_image_ext, is_thumbnail_image_path,
    preferred_desktop_icon_extract_px, scale_and_round_thumbnail_pbgra,
    system_desktop_icon_extract_px,
};

use std::collections::{HashMap, HashSet};
use std::fs;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};

use windows_sys::Win32::UI::Shell::{SHFILEINFOW, SHGFI_DISPLAYNAME, SHGetFileInfoW};

use crate::config::{
    DesktopGridMetrics, ZoneConfig, find_desktop_listview, probe_desktop_metrics_with_icons,
};
use crate::desktop::to_wide_z;
use crate::smtc::DesktopIconPos;

const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveIconPlacement {
    pub zone_id: String,
    pub row: i32,
    pub col: i32,
    pub x: i32,
    pub y: i32,
}

#[derive(Debug, Clone)]
pub struct DiskDesktopItem {
    pub full_path: String,
    pub file_name: String,
    pub display_label: String,
    pub ext: String,
    pub is_dir: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LnkMetadata {
    pub target_path: String,
    pub comment: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PeVersionInfo {
    pub company: String,
    pub product: String,
    pub description: String,
}

/// Resolves deduplicated real User Desktop + Public Desktop directories via Known Folder API
/// (`SHGetKnownFolderPath(FOLDERID_Desktop / FOLDERID_PublicDesktop)` with env fallbacks).
pub fn resolve_desktop_dirs() -> Vec<PathBuf> {
    let (user, public) = crate::watcher::resolve_desktop_dirs();
    let mut out = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for dir in [user, public].into_iter().flatten() {
        let key = dir
            .to_string_lossy()
            .trim()
            .replace('/', "\\")
            .to_lowercase();
        if !key.is_empty() && seen.insert(key) {
            out.push(dir);
        }
    }
    out
}

/// Matches C# `DesktopEngine.Scanner.cs:129-137`:
/// skips `desktop.ini`, `thumbs.db`, Office temp files (`~$*`), and `FILE_ATTRIBUTE_HIDDEN` entries.
pub fn is_hidden_or_ignored_desktop_entry(path: &Path, file_name: &str) -> bool {
    let lower = file_name.trim().to_ascii_lowercase();
    if lower.is_empty()
        || lower == "desktop.ini"
        || lower == "thumbs.db"
        || lower.starts_with("~$")
    {
        return true;
    }
    if let Ok(meta) = fs::symlink_metadata(path).or_else(|_| fs::metadata(path)) {
        if (meta.file_attributes() & FILE_ATTRIBUTE_HIDDEN) != 0 {
            return true;
        }
    }
    false
}

/// Normalizes an extension string (strips optional leading `.` and lowercases ASCII).
pub fn normalize_ext(ext: &str) -> String {
    ext.trim().trim_start_matches('.').to_ascii_lowercase()
}

/// Matches C# `DesktopShortcutExts` + `DesktopExecutableExts`.
pub fn is_desktop_app_ext(ext: &str) -> bool {
    let e = normalize_ext(ext);
    matches!(
        e.as_str(),
        "lnk"
            | "url"
            | "website"
            | "appref-ms"
            | "rdp"
            | "rdg"
            | "vnc"
            | "ica"
            | "anydesk"
            | "todesk"
            | "msc"
            | "exe"
            | "msi"
            | "bat"
            | "cmd"
            | "vbs"
            | "com"
            | "jar"
    )
}

/// Returns `true` for desktop folders and non-app data/document/media/archive files shown in the 「文件」 tab.
pub fn is_files_tab_item(is_dir: bool, ext: &str) -> bool {
    is_dir || !is_desktop_app_ext(ext)
}

/// Computes the user-facing display label matching Windows Explorer (`SysListView32`).
/// For `.lnk`/`.url`/`.website`/`.appref-ms`/`.pif`/`.exe`, strips the outer extension (`v2rayN.exe.lnk` -> `v2rayN.exe`).
/// For directories and other files, preserves `file_name`.
pub fn desktop_display_label(path: &Path, file_name: &str, is_dir: bool) -> String {
    if is_dir {
        return file_name.to_string();
    }
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .map(normalize_ext)
        .unwrap_or_default();
    if matches!(
        ext.as_str(),
        "lnk" | "url" | "website" | "appref-ms" | "pif" | "exe"
    ) {
        if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
            if !stem.trim().is_empty() {
                return stem.to_string();
            }
        }
    }
    file_name.to_string()
}

/// Queries the localized Windows Shell display name (`SHGFI_DISPLAYNAME`) without extracting icons.
pub fn try_shell_display_name(path: &Path) -> Option<String> {
    if !path.exists() {
        return None;
    }
    let wide = to_wide_z(&path.to_string_lossy());
    unsafe {
        let mut sfi: SHFILEINFOW = core::mem::zeroed();
        let res = SHGetFileInfoW(
            wide.as_ptr(),
            0,
            &mut sfi,
            core::mem::size_of::<SHFILEINFOW>() as u32,
            SHGFI_DISPLAYNAME,
        );
        if res == 0 {
            return None;
        }
        let end = sfi
            .szDisplayName
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(sfi.szDisplayName.len());
        let s = String::from_utf16_lossy(&sfi.szDisplayName[..end])
            .trim()
            .to_string();
        if s.is_empty() { None } else { Some(s) }
    }
}

/// Computes deduplicated lowercased lookup keys for matching a disk entry against `SysListView32` labels.
pub fn candidate_lookup_keys(
    path: &Path,
    file_name: &str,
    display_label: &str,
    include_shell_name: bool,
) -> Vec<String> {
    let mut keys = Vec::with_capacity(6);
    let mut push_key = |raw: &str| {
        let k = raw.trim().to_lowercase();
        if !k.is_empty() && !keys.iter().any(|existing| existing == &k) {
            keys.push(k);
        }
    };

    push_key(display_label);
    push_key(file_name);
    if let Some(stem) = Path::new(file_name).file_stem().and_then(|s| s.to_str()) {
        push_key(stem);
    }
    if let Some(base_stem) = Path::new(display_label).file_stem().and_then(|s| s.to_str()) {
        push_key(base_stem);
    }
    if include_shell_name {
        if let Some(sh) = try_shell_display_name(path) {
            push_key(&sh);
            if let Some(sh_stem) = Path::new(&sh).file_stem().and_then(|s| s.to_str()) {
                push_key(sh_stem);
            }
        }
    }
    keys
}

/// Scans visible desktop entries across User Desktop and Public Desktop (deduplicated, hidden/temp filtered).
pub fn scan_visible_desktop_items() -> Vec<DiskDesktopItem> {
    let mut out = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    for dir in resolve_desktop_dirs() {
        let Ok(rd) = fs::read_dir(&dir) else {
            continue;
        };
        for ent in rd.flatten() {
            let path = ent.path();
            let file_name = path
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            if is_hidden_or_ignored_desktop_entry(&path, &file_name) {
                continue;
            }
            let full_path = path.to_string_lossy().into_owned();
            let dedup_key = full_path.trim().replace('/', "\\").to_lowercase();
            if !seen.insert(dedup_key) {
                continue;
            }
            let is_dir = path.is_dir();
            let ext = if is_dir {
                String::new()
            } else {
                path.extension()
                    .and_then(|s| s.to_str())
                    .map(normalize_ext)
                    .unwrap_or_default()
            };
            let display_label = desktop_display_label(&path, &file_name, is_dir);
            out.push(DiskDesktopItem {
                full_path,
                file_name,
                display_label,
                ext,
                is_dir,
            });
        }
    }
    out
}

/// Builds a lookup table mapping candidate desktop icon labels -> index in `items`.
/// Exact display labels & file names take precedence over stem / shell-name fallbacks.
pub fn build_disk_item_lookup(
    items: &[DiskDesktopItem],
    include_shell_name: bool,
) -> HashMap<String, usize> {
    let mut map: HashMap<String, usize> = HashMap::new();
    let mut secondary: Vec<(String, usize)> = Vec::new();
    for (idx, item) in items.iter().enumerate() {
        let lbl_k = item.display_label.trim().to_lowercase();
        if !lbl_k.is_empty() {
            map.entry(lbl_k).or_insert(idx);
        }
        let fn_k = item.file_name.trim().to_lowercase();
        if !fn_k.is_empty() {
            map.entry(fn_k).or_insert(idx);
        }
        let p = Path::new(&item.full_path);
        for k in candidate_lookup_keys(p, &item.file_name, &item.display_label, include_shell_name)
        {
            secondary.push((k, idx));
        }
    }
    for (k, idx) in secondary {
        map.entry(k).or_insert(idx);
    }
    map
}

/// Builds the live `SysListView32` icon-to-zone map using the exact same grid-snap formula
/// as `config::count_icons_in_zone`.
pub fn build_live_icon_zone_map(
    zones: &[ZoneConfig],
    metrics: &DesktopGridMetrics,
    live_icons: &[DesktopIconPos],
) -> HashMap<String, LiveIconPlacement> {
    let mut map: HashMap<String, LiveIconPlacement> = HashMap::new();
    if live_icons.is_empty() || zones.is_empty() || metrics.cell_w <= 0 || metrics.cell_h <= 0 {
        return map;
    }

    let mut stem_fallbacks: Vec<(String, LiveIconPlacement)> = Vec::new();
    for ic in live_icons {
        let col = (((ic.x - metrics.grid_origin_x) as f32) / (metrics.cell_w as f32)).round() as i32;
        let row = (((ic.y - metrics.grid_origin_y) as f32) / (metrics.cell_h as f32)).round() as i32;
        let Some(z) = zones.iter().find(|z| {
            col >= z.start_col
                && col < z.start_col + z.cols.max(1)
                && row >= z.start_row
                && row < z.start_row + z.rows.max(1)
        }) else {
            continue;
        };
        let trimmed = ic.label.trim();
        let exact_key = trimmed.to_lowercase();
        if exact_key.is_empty() {
            continue;
        }
        let placement = LiveIconPlacement {
            zone_id: z.id.clone(),
            row,
            col,
            x: ic.x,
            y: ic.y,
        };
        map.insert(exact_key.clone(), placement.clone());

        if let Some(stem) = Path::new(trimmed).file_stem().and_then(|s| s.to_str()) {
            let stem_key = stem.trim().to_lowercase();
            if !stem_key.is_empty() && stem_key != exact_key {
                stem_fallbacks.push((stem_key, placement));
            }
        }
    }

    for (stem_key, placement) in stem_fallbacks {
        map.entry(stem_key).or_insert(placement);
    }
    map
}

/// Probes live `SysListView32` icons, calibrates grid metrics, and builds the live icon-to-zone map.
pub fn probe_live_icon_zone_map(
    zones: &[ZoneConfig],
) -> (
    Vec<DesktopIconPos>,
    DesktopGridMetrics,
    HashMap<String, LiveIconPlacement>,
) {
    let lv = find_desktop_listview();
    let live_icons = if lv.is_null() {
        Vec::new()
    } else {
        deskpilot_core::read_desktop_icons(lv as *mut _)
    };
    let metrics = probe_desktop_metrics_with_icons(&live_icons);
    let live_map = build_live_icon_zone_map(zones, &metrics, &live_icons);
    (live_icons, metrics, live_map)
}

/// Looks up a desktop entry's live `SysListView32` placement (checking display label, file name,
/// stems, and localized shell name). For `shell:user` / `shell:UsersFilesFolder`, also checks `%USERNAME%`.
pub fn lookup_live_placement<'a>(
    full_path: &str,
    file_name: &str,
    display_label: &str,
    live_map: &'a HashMap<String, LiveIconPlacement>,
) -> Option<&'a LiveIconPlacement> {
    if live_map.is_empty() {
        return None;
    }
    let path = Path::new(full_path);
    let is_shell = full_path.trim().to_ascii_lowercase().starts_with("shell:");
    let include_shell_name = !is_shell && !full_path.trim().is_empty() && path.exists();
    for key in candidate_lookup_keys(path, file_name, display_label, include_shell_name) {
        if let Some(p) = live_map.get(&key) {
            return Some(p);
        }
    }
    if is_shell {
        let lower_p = full_path.trim().to_ascii_lowercase();
        if lower_p == "shell:user" || lower_p == "shell:usersfilesfolder" {
            if let Ok(uname) = std::env::var("USERNAME") {
                let uk = uname.trim().to_lowercase();
                if !uk.is_empty() {
                    if let Some(p) = live_map.get(&uk) {
                        return Some(p);
                    }
                }
            }
        }
    }
    None
}

/// Returns `true` if `label` matches one of the 5 built-in Windows native desktop icons.
pub fn is_builtin_system_label(label: &str) -> bool {
    let lower = label.trim().to_lowercase();
    if matches!(
        lower.as_str(),
        "此电脑"
            | "this pc"
            | "我的电脑"
            | "计算机"
            | "回收站"
            | "recycle bin"
            | "控制面板"
            | "control panel"
            | "网络"
            | "network"
            | "用户"
            | "user"
    ) {
        return true;
    }
    if let Ok(uname) = std::env::var("USERNAME") {
        let uk = uname.trim().to_lowercase();
        if !uk.is_empty() && lower == uk {
            return true;
        }
    }
    false
}
