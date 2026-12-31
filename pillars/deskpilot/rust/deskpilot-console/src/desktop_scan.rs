//! Desktop entry scanner, 960px premultiplied-BGRA wallpaper decoder, and safe Win32 Shell actions.

use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, c_void};
use std::fs;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::MetadataExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use image::ImageReader;
use image::imageops::FilterType;
use windows::Win32::Foundation::{
    CloseHandle, HANDLE, HWND, RECT, RPC_E_CHANGED_MODE, S_FALSE, S_OK,
};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS,
    DeleteDC, DeleteObject, GetDC, HBITMAP, HDC, HGDIOBJ, ReleaseDC, SelectObject,
};
use windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoTaskMemFree, CoUninitialize, IPersistFile, STGM_READ,
};
use windows::Win32::System::ProcessStatus::K32EnumProcesses;
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::Shell::{
    FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FOLDERID_Desktop,
    FOLDERID_PublicDesktop, IShellLinkW, KNOWN_FOLDER_FLAG, SHCNE_UPDATEDIR, SHCNF_PATHW,
    SHChangeNotify, SHFILEINFOW, SHFILEOPSTRUCTW, SHFileOperationW, SHGFI_DISPLAYNAME,
    SHGetFileInfoW, SHGetKnownFolderPath, ShellExecuteW, ShellLink,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, GetClassNameW, GetSystemMetrics, GetWindowRect, GetWindowThreadProcessId,
    IsWindowVisible, SM_CXSCREEN, SM_CYSCREEN, SPI_GETDESKWALLPAPER,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SW_SHOWNORMAL, SystemParametersInfoW,
};
use windows::core::{BOOL, Interface, PCWSTR, PWSTR, w};

#[link(name = "user32")]
unsafe extern "system" {
    fn PrintWindow(hwnd: HWND, hdcblt: HDC, nflags: u32) -> BOOL;
}

use crate::config_store::{ConfigStore, ZoneModel};

const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
const FILE_ATTRIBUTE_SYSTEM: u32 = 0x4;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

const MAX_DIR_DEPTH: usize = 16;
const MAX_DIR_VISITED_ENTRIES: usize = 4096;
const MAX_WALLPAPER_WIDTH: u32 = 960;

const CLEANUP_MAX_DIRS: usize = 350;
const CLEANUP_MAX_FILES: u32 = 3000;
const CLEANUP_MAX_DEPTH: usize = 5;

const CLEANUP_SKIP_DIRS: &[&str] = &[
    "node_modules",
    ".git",
    ".next",
    "dist",
    "build",
    "release",
    "__pycache__",
    ".venv",
    "venv",
    ".cache",
];

const DESKTOP_SHORTCUT_EXTS: &[&str] = &[
    ".lnk",
    ".url",
    ".website",
    ".appref-ms",
    ".rdp",
    ".rdg",
    ".vnc",
    ".ica",
    ".anydesk",
    ".todesk",
    ".msc",
];

const DESKTOP_EXECUTABLE_EXTS: &[&str] = &[".exe", ".msi", ".bat", ".cmd", ".vbs", ".com", ".jar"];

const NEVER_LOOSE_SPECIALIZED_EXTS: &[&str] = &[
    ".ps1",
    ".py",
    ".js",
    ".ts",
    ".jsx",
    ".tsx",
    ".cs",
    ".cpp",
    ".c",
    ".h",
    ".go",
    ".rs",
    ".java",
    ".sh",
    ".ahk",
    ".reg",
    ".ovpn",
    ".pem",
    ".cer",
    ".crt",
    ".pfx",
    ".ppk",
    ".key",
    ".pub",
    ".kdbx",
    ".xsh",
    ".mxtsessions",
    ".vmx",
    ".vbox",
    ".ovf",
    ".sql",
    ".db",
    ".sqlite",
    ".scf",
    ".library-ms",
    ".search-ms",
];

const LOOSE_MEDIA_EXTS: &[&str] = &[
    ".png", ".jpg", ".jpeg", ".webp", ".gif", ".bmp", ".svg", ".ico", ".tif", ".tiff", ".heic",
    ".avif", ".psd", ".mp4", ".mov", ".mkv", ".avi", ".wmv", ".flv", ".webm", ".mp3", ".wav",
    ".flac", ".m4a", ".aac", ".ogg", ".nwg",
];

const LOOSE_DOC_EXTS: &[&str] = &[
    ".xls", ".xlsx", ".csv", ".doc", ".docx", ".pdf", ".ppt", ".pptx", ".rtf", ".wps", ".et",
    ".dps", ".odt", ".ods", ".odp", ".txt", ".md", ".epub",
];

const ARCHIVE_EXTS: &[&str] = &[
    ".zip", ".rar", ".7z", ".tar", ".gz", ".tgz", ".bz2", ".xz", ".zst", ".cab", ".iso", ".dmg",
    ".lz4", ".001",
];

/// Deep directory inspection metrics tailored for Cleanup Radar emptiness & size checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirCleanupInspection {
    pub size_bytes: u64,
    pub file_count: u32,
    pub is_empty: bool,
    pub approx: bool,
    pub top_children: Vec<String>,
}

/// Enriched desktop entry scanned for Cleanup Radar & Loose-File Organizer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanupDesktopItem {
    pub id: String,
    pub name: String,
    pub display_name: String,
    pub full_path: String,
    pub source: String,
    pub kind: String,
    pub is_dir: bool,
    pub extension: String,
    pub size_bytes: u64,
    pub size_approx: bool,
    pub file_count: u32,
    pub modified_secs: i64,
    pub days_since_modified: i32,
    pub is_protected: bool,
    pub is_self_project: bool,
    pub is_pinned_tile: bool,
    pub shortcut_target: Option<String>,
    pub is_broken_shortcut: bool,
    pub is_empty: bool,
    pub is_loose_file: bool,
    pub zone_id: String,
    pub file_type_group: String,
    pub top_children: Vec<String>,
}

/// Metadata for a single top-level entry discovered on the user or public desktop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopEntry {
    pub name: String,
    pub full_path: String,
    pub is_dir: bool,
    pub extension: String,
    pub size_bytes: u64,
    pub size_approx: bool,
    pub file_count: u32,
    pub days_since_modified: i32,
    pub zone_id: String,
    pub is_loose_file: bool,
    pub is_protected: bool,
}

/// Decoded wallpaper bitmap in premultiplied BGRA8 format ready for Direct2D upload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedImage {
    pub width: u32,
    pub height: u32,
    pub premul_bgra: Vec<u8>,
}

/// Queries the current user's Desktop folder via `SHGetKnownFolderPath(FOLDERID_Desktop)`.
pub fn user_desktop_dir() -> Option<PathBuf> {
    known_folder_path(&FOLDERID_Desktop)
}

/// Queries the system Public Desktop folder via `SHGetKnownFolderPath(FOLDERID_PublicDesktop)`.
pub fn public_desktop_dir() -> Option<PathBuf> {
    known_folder_path(&FOLDERID_PublicDesktop)
}

fn known_folder_path(folder_id: &windows::core::GUID) -> Option<PathBuf> {
    let raw = unsafe { SHGetKnownFolderPath(folder_id, KNOWN_FOLDER_FLAG(0), None).ok()? };
    struct CoTaskGuard(*mut c_void);
    impl Drop for CoTaskGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    CoTaskMemFree(Some(self.0));
                }
            }
        }
    }
    let _guard = CoTaskGuard(raw.0.cast::<c_void>());
    let s = unsafe { raw.to_string().ok()? };
    let trimmed = s.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(PathBuf::from(trimmed))
    }
}

/// Scans both the current user's desktop and the public desktop, computing directory sizes,
/// modification age, loose-file flags, protected status, and zone classification.
pub fn scan_desktop_entries(store: &ConfigStore) -> Vec<DesktopEntry> {
    let mut dirs = Vec::with_capacity(2);
    if let Some(u) = user_desktop_dir() {
        dirs.push(u);
    }
    if let Some(p) = public_desktop_dir() {
        let p_norm = normalize_path_key(&p.to_string_lossy());
        let dup = dirs
            .iter()
            .any(|d| normalize_path_key(&d.to_string_lossy()) == p_norm);
        if !dup {
            dirs.push(p);
        }
    }
    scan_desktop_dirs(&dirs, store)
}

/// Scans an explicit list of desktop directories and classifies all discovered entries.
pub fn scan_desktop_dirs(dirs: &[PathBuf], store: &ConfigStore) -> Vec<DesktopEntry> {
    let protected_set: HashSet<String> = store
        .protected_paths()
        .into_iter()
        .map(|p| normalize_path_key(&p))
        .filter(|p| !p.is_empty())
        .collect();

    let mut seen_paths = HashSet::new();
    let mut entries = Vec::new();
    let now = SystemTime::now();

    for dir in dirs {
        let Ok(read_dir) = fs::read_dir(dir) else {
            continue;
        };
        for item in read_dir.flatten() {
            let path = item.path();
            let Some(name_os) = path.file_name() else {
                continue;
            };
            let name = name_os.to_string_lossy().into_owned();
            if name.eq_ignore_ascii_case("desktop.ini") {
                continue;
            }

            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            let attrs = meta.file_attributes();
            // Skip hidden system shell artifacts (e.g., Thumbs.db, hidden desktop.ini clones).
            if (attrs & FILE_ATTRIBUTE_HIDDEN) != 0 && (attrs & FILE_ATTRIBUTE_SYSTEM) != 0 {
                continue;
            }

            let full_path = path.to_string_lossy().into_owned();
            let path_key = normalize_path_key(&full_path);
            if !seen_paths.insert(path_key.clone()) {
                continue;
            }

            let is_dir = meta.is_dir();
            let extension = if is_dir {
                String::new()
            } else {
                path.extension()
                    .map(|e| format!(".{}", e.to_string_lossy().to_ascii_lowercase()))
                    .unwrap_or_default()
            };

            let (size_bytes, file_count, size_approx) = if is_dir {
                if (attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
                    (0, 0, true)
                } else {
                    measure_dir_bounded(&path)
                }
            } else {
                (meta.len(), 1, false)
            };

            let days_since_modified = meta
                .modified()
                .ok()
                .and_then(|mtime| now.duration_since(mtime).ok())
                .map(|d| (d.as_secs() / 86_400).min(i32::MAX as u64) as i32)
                .unwrap_or(0);

            let is_protected = protected_set.contains(&path_key)
                || protected_set.contains(&name.to_ascii_lowercase());
            let is_loose_file =
                !is_dir && !is_protected && is_strict_loose_data_file(&extension, &name);

            entries.push(DesktopEntry {
                name,
                full_path,
                is_dir,
                extension,
                size_bytes,
                size_approx,
                file_count,
                days_since_modified,
                zone_id: String::new(),
                is_loose_file,
                is_protected,
            });
        }
    }

    let zones = store.zones();
    let overrides = store.manual_zone_overrides();
    classify_desktop_entries(&mut entries, &zones, &overrides);
    entries
}

/// Assigns `entry.zone_id` for each item by priority:
/// 1. `manual_overrides` (normalized path match)
/// 2. `zones[i].keywords` (case-insensitive substring match against entry name)
/// 3. `zones[i].extensions` (normalized extension match)
/// 4. Fallback zone (`"tools"` if present, else first non-system zone, else `""`).
pub fn classify_desktop_entries(
    entries: &mut [DesktopEntry],
    zones: &[ZoneModel],
    manual_overrides: &HashMap<String, String>,
) {
    let norm_overrides: HashMap<String, String> = manual_overrides
        .iter()
        .map(|(k, v)| (normalize_path_key(k), v.trim().to_string()))
        .filter(|(k, v)| !k.is_empty() && !v.is_empty())
        .collect();

    let fallback_zone = zones
        .iter()
        .find(|z| z.id.eq_ignore_ascii_case("tools"))
        .or_else(|| zones.iter().find(|z| !z.id.eq_ignore_ascii_case("system")))
        .or_else(|| zones.first())
        .map(|z| z.id.clone())
        .unwrap_or_default();

    for entry in entries.iter_mut() {
        let path_key = normalize_path_key(&entry.full_path);
        if let Some(override_zone) = norm_overrides.get(&path_key) {
            entry.zone_id = override_zone.clone();
            continue;
        }

        let name_lower = entry.name.to_ascii_lowercase();
        let ext_lower = normalize_extension(&entry.extension);

        let mut matched: Option<&str> = None;

        // Pass 1: Keyword match
        'kw: for z in zones {
            for kw in &z.keywords {
                let needle = kw.trim().to_ascii_lowercase();
                if !needle.is_empty() && name_lower.contains(&needle) {
                    matched = Some(z.id.as_str());
                    break 'kw;
                }
            }
        }

        // Pass 2: Extension match
        if matched.is_none() && !ext_lower.is_empty() {
            'ext: for z in zones {
                for ext in &z.extensions {
                    if normalize_extension(ext) == ext_lower {
                        matched = Some(z.id.as_str());
                        break 'ext;
                    }
                }
            }
        }

        entry.zone_id = matched
            .map(ToString::to_string)
            .unwrap_or_else(|| fallback_zone.clone());
    }
}

fn measure_dir_bounded(root: &Path) -> (u64, u32, bool) {
    let mut stack: Vec<(PathBuf, usize)> = vec![(root.to_path_buf(), 0)];
    let mut total_bytes: u64 = 0;
    let mut file_count: u32 = 0;
    let mut visited: usize = 0;
    let mut approx = false;

    while let Some((dir, depth)) = stack.pop() {
        let Ok(rd) = fs::read_dir(&dir) else {
            approx = true;
            continue;
        };
        for item in rd.flatten() {
            visited += 1;
            if visited > MAX_DIR_VISITED_ENTRIES {
                approx = true;
                return (total_bytes, file_count, approx);
            }
            let p = item.path();
            let Ok(meta) = fs::symlink_metadata(&p) else {
                continue;
            };
            let attrs = meta.file_attributes();
            if meta.is_dir() {
                if (attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
                    approx = true;
                    continue;
                }
                if depth + 1 >= MAX_DIR_DEPTH {
                    approx = true;
                } else {
                    stack.push((p, depth + 1));
                }
            } else {
                total_bytes = total_bytes.saturating_add(meta.len());
                file_count = file_count.saturating_add(1);
            }
        }
    }

    (total_bytes, file_count, approx)
}

/// Resolves the best static image path representing the user's current desktop wallpaper:
/// 1. Active DeskPilot native wallpaper preview/background when `NativeWallpaper.Enabled` is true
/// 2. Windows `%APPDATA%\Microsoft\Windows\Themes\TranscodedWallpaper`
/// 3. `SystemParametersInfoW(SPI_GETDESKWALLPAPER)`
pub fn resolve_current_wallpaper_path(store: &ConfigStore) -> Option<PathBuf> {
    if store.get_bool(("NativeWallpaper", "Enabled"), false) {
        let active_id = store.get_str(("NativeWallpaper", "ActiveWallpaperId"), "");
        if let Some(p) = resolve_native_wallpaper_preview(active_id.trim()) {
            return Some(p);
        }
    }

    if let Ok(appdata) = std::env::var("APPDATA") {
        let trimmed = appdata.trim();
        if !trimmed.is_empty() {
            let transcoded = PathBuf::from(trimmed)
                .join("Microsoft")
                .join("Windows")
                .join("Themes")
                .join("TranscodedWallpaper");
            if is_non_empty_file(&transcoded) {
                return Some(transcoded);
            }
        }
    }

    if let Some(spi_path) = query_spi_wallpaper_path() {
        if is_non_empty_file(&spi_path) {
            return Some(spi_path);
        }
    }

    None
}

fn resolve_native_wallpaper_preview(active_id: &str) -> Option<PathBuf> {
    if active_id.is_empty() {
        return None;
    }

    const CANDIDATE_NAMES: &[&str] = &[
        "preview.jpg",
        "preview.jpeg",
        "preview.png",
        "preview.webp",
        "preview.gif",
        "bg_4k.jpg",
        "bg_4k.png",
        "bg.jpg",
        "bg.png",
        "bg.webp",
        "sky_shinkai.jpg",
    ];

    let direct = PathBuf::from(active_id);
    if is_non_empty_file(&direct) {
        if let Some(p) = resolve_wallpaper_preview_from_target(&direct) {
            return Some(p);
        }
    }
    if direct.is_dir() {
        if let Some(p) = resolve_wallpaper_preview_from_dir(&direct, CANDIDATE_NAMES) {
            return Some(p);
        }
    }

    let mut roots = Vec::with_capacity(4);
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            roots.push(dir.join("wallpapers"));
            roots.push(dir.join("native-wallpapers"));
        }
    }
    if let Ok(appdata) = std::env::var("APPDATA") {
        let trimmed = appdata.trim();
        if !trimmed.is_empty() {
            let dp = PathBuf::from(trimmed).join("DeskPilot");
            roots.push(dp.join("wallpapers"));
            roots.push(dp.join("native-wallpapers"));
        }
    }

    for root in roots {
        let wp_dir = root.join(active_id);
        if wp_dir.is_dir() {
            if let Some(p) = resolve_wallpaper_preview_from_dir(&wp_dir, CANDIDATE_NAMES) {
                return Some(p);
            }
        }
    }

    None
}

const WALLPAPER_PREVIEW_NAMES: &[&str] = &[
    "preview.jpg",
    "preview.png",
    "preview.jpeg",
    "preview.webp",
    "preview.gif",
    "preview.bmp",
    "bg_4k.jpg",
    "bg_4k.png",
    "bg.jpg",
    "bg.png",
];

const DYNAMIC_WALLPAPER_ENGINES: &[&str] = &[
    "deskpilot-wallpaper.exe",
    "wallpaper64.exe",
    "wallpaper32.exe",
    "lively.exe",
    "upupoo.exe",
    "weebp.exe",
];

struct DynamicEngineProbe {
    has_dynamic_engine: bool,
    engine_pids: HashSet<u32>,
    we_exe_dir: Option<PathBuf>,
}

fn probe_dynamic_wallpaper_engines() -> DynamicEngineProbe {
    let mut probe = DynamicEngineProbe {
        has_dynamic_engine: false,
        engine_pids: HashSet::new(),
        we_exe_dir: None,
    };

    let mut pids = vec![0u32; 1024];
    let mut bytes_returned = 0u32;
    let ok = unsafe {
        K32EnumProcesses(
            pids.as_mut_ptr(),
            (pids.len() * std::mem::size_of::<u32>()) as u32,
            &mut bytes_returned,
        )
    };
    if !ok.as_bool() {
        return probe;
    }

    struct ProcGuard(HANDLE);
    impl Drop for ProcGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    let count = (bytes_returned as usize / std::mem::size_of::<u32>()).min(pids.len());
    let mut name_buf = [0u16; 520];
    for &pid in &pids[..count] {
        if pid <= 4 {
            continue;
        }
        let Ok(raw_h) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) })
        else {
            continue;
        };
        let guard = ProcGuard(raw_h);
        let mut len = name_buf.len() as u32;
        if unsafe {
            QueryFullProcessImageNameW(
                guard.0,
                PROCESS_NAME_WIN32,
                PWSTR(name_buf.as_mut_ptr()),
                &mut len,
            )
        }
        .is_ok()
            && len > 0
        {
            let full = String::from_utf16_lossy(&name_buf[..(len as usize).min(name_buf.len())]);
            let exe_name = full
                .rsplit(['\\', '/'])
                .next()
                .unwrap_or("")
                .to_ascii_lowercase();
            if DYNAMIC_WALLPAPER_ENGINES.contains(&exe_name.as_str()) {
                probe.has_dynamic_engine = true;
                probe.engine_pids.insert(pid);
                if probe.we_exe_dir.is_none()
                    && matches!(exe_name.as_str(), "wallpaper64.exe" | "wallpaper32.exe")
                {
                    if let Some(parent) = Path::new(&full).parent() {
                        probe.we_exe_dir = Some(parent.to_path_buf());
                    }
                }
            }
        }
    }

    probe
}

fn get_window_class_name_safe(hwnd: HWND) -> String {
    let mut buf = [0u16; 128];
    let len = unsafe { GetClassNameW(hwnd, &mut buf) };
    if len <= 0 {
        return String::new();
    }
    let n = (len as usize).min(buf.len());
    String::from_utf16_lossy(&buf[..n])
}

fn primary_screen_size() -> (i32, i32) {
    let sw = unsafe { GetSystemMetrics(SM_CXSCREEN) };
    let sh = unsafe { GetSystemMetrics(SM_CYSCREEN) };
    (
        if sw > 0 { sw } else { 1920 },
        if sh > 0 { sh } else { 1080 },
    )
}

fn is_wallpaper_render_class_hint(cls_lower: &str) -> bool {
    cls_lower.contains("deskpilot")
        || cls_lower.contains("wallpaper")
        || cls_lower.contains("wpwindow")
        || cls_lower.contains("glfw")
        || cls_lower.contains("winit")
        || cls_lower.contains("sdl")
        || cls_lower.contains("opengl")
        || cls_lower.contains("d3d")
        || cls_lower.contains("chrome_widgetwin")
        || cls_lower.contains("cef")
        || cls_lower.contains("webview")
        || cls_lower.contains("mpv")
}

fn find_render_child_in_container(
    container: HWND,
    engine_pids: &HashSet<u32>,
    screen_area: i64,
    require_half_screen: bool,
) -> Option<HWND> {
    if container.0.is_null() {
        return None;
    }
    let mut best_priority: Option<(u8, i64, HWND)> = None;
    let mut child = HWND::default();
    for _ in 0..64 {
        let Ok(next) = (unsafe { FindWindowExW(Some(container), Some(child), PCWSTR::null(), PCWSTR::null()) }) else {
            break;
        };
        if next.0.is_null() {
            break;
        }
        child = next;

        if !unsafe { IsWindowVisible(child).as_bool() } {
            continue;
        }

        let cls = get_window_class_name_safe(child);
        if cls.eq_ignore_ascii_case("SHELLDLL_DefView")
            || cls.eq_ignore_ascii_case("SysListView32")
            || cls.eq_ignore_ascii_case("WorkerW")
        {
            continue;
        }

        let mut rc = RECT::default();
        if unsafe { GetWindowRect(child, &mut rc) }.is_err() {
            continue;
        }
        let w = (rc.right - rc.left) as i64;
        let h = (rc.bottom - rc.top) as i64;
        if w < 300 || h < 200 {
            continue;
        }
        let area = w.saturating_mul(h);
        let covers_half = area.saturating_mul(2) >= screen_area;
        if require_half_screen && !covers_half {
            continue;
        }

        let mut pid = 0u32;
        unsafe {
            let _ = GetWindowThreadProcessId(child, Some(&mut pid));
        }
        let cls_lower = cls.to_ascii_lowercase();
        let rank = if engine_pids.contains(&pid) && covers_half {
            3u8
        } else if is_wallpaper_render_class_hint(&cls_lower) && covers_half {
            2u8
        } else if covers_half {
            1u8
        } else {
            0u8
        };

        let better = match best_priority {
            None => true,
            Some((best_rank, best_area, _)) => rank > best_rank || (rank == best_rank && area > best_area),
        };
        if better {
            best_priority = Some((rank, area, child));
        }
    }

    best_priority.map(|(_, _, hwnd)| hwnd)
}

fn find_wallpaper_render_window(probe: &DynamicEngineProbe) -> Option<HWND> {
    let (sw, sh) = primary_screen_size();
    let screen_area = (sw as i64).saturating_mul(sh as i64).max(1);

    // Pass 1: Top-level WorkerW without SHELLDLL_DefView (classic Win10/11 wallpaper host)
    let mut worker = HWND::default();
    let mut fallback_worker: Option<HWND> = None;
    for _ in 0..64 {
        let Ok(next) = (unsafe { FindWindowExW(None, Some(worker), w!("WorkerW"), PCWSTR::null()) }) else {
            break;
        };
        if next.0.is_null() {
            break;
        }
        worker = next;

        let has_defview = unsafe {
            FindWindowExW(Some(worker), None, w!("SHELLDLL_DefView"), PCWSTR::null())
                .is_ok_and(|h| !h.0.is_null())
        };
        if has_defview {
            continue;
        }

        if let Some(found) =
            find_render_child_in_container(worker, &probe.engine_pids, screen_area, false)
        {
            return Some(found);
        }

        if probe.has_dynamic_engine && fallback_worker.is_none() && unsafe { IsWindowVisible(worker).as_bool() } {
            let mut rc = RECT::default();
            if unsafe { GetWindowRect(worker, &mut rc) }.is_ok() {
                let area = ((rc.right - rc.left) as i64).saturating_mul((rc.bottom - rc.top) as i64);
                if area.saturating_mul(2) >= screen_area {
                    fallback_worker = Some(worker);
                }
            }
        }
    }

    // Pass 2: Win11 24H2 fallback — Progman direct children or Progman -> WorkerW children
    // Strictly excludes SHELLDLL_DefView and SysListView32 so desktop icons are NEVER captured.
    if let Ok(progman) = unsafe { FindWindowExW(None, None, w!("Progman"), PCWSTR::null()) } {
        if !progman.0.is_null() {
            if let Some(direct) =
                find_render_child_in_container(progman, &probe.engine_pids, screen_area, true)
            {
                return Some(direct);
            }

            let mut child_worker = HWND::default();
            for _ in 0..16 {
                let Ok(next) = (unsafe {
                    FindWindowExW(Some(progman), Some(child_worker), w!("WorkerW"), PCWSTR::null())
                }) else {
                    break;
                };
                if next.0.is_null() {
                    break;
                }
                child_worker = next;
                let has_defview = unsafe {
                    FindWindowExW(
                        Some(child_worker),
                        None,
                        w!("SHELLDLL_DefView"),
                        PCWSTR::null(),
                    )
                    .is_ok_and(|h| !h.0.is_null())
                };
                if has_defview {
                    continue;
                }
                if let Some(found) = find_render_child_in_container(
                    child_worker,
                    &probe.engine_pids,
                    screen_area,
                    true,
                ) {
                    return Some(found);
                }
            }
        }
    }

    fallback_worker
}

/// Validates a captured BGRA frame via interior grid sampling to reject all-black,
/// near-black, or pure-transparent frames while accepting dark-toned live wallpapers.
pub(crate) fn is_captured_bgra_frame_valid(bgra: &[u8], width: u32, height: u32) -> bool {
    let w = width as usize;
    let h = height as usize;
    let expected = w.saturating_mul(h).saturating_mul(4);
    if w < 16 || h < 16 || bgra.len() < expected {
        return false;
    }

    const GRID: usize = 8;
    let mut sum_rgb: u64 = 0;
    let mut lit_samples: usize = 0;
    let total_samples = GRID * GRID;

    for gy in 1..=GRID {
        let py = (h * gy) / (GRID + 1);
        let row_off = py * w * 4;
        for gx in 1..=GRID {
            let px = (w * gx) / (GRID + 1);
            let off = row_off + px * 4;
            let b = bgra[off] as u64;
            let g = bgra[off + 1] as u64;
            let r = bgra[off + 2] as u64;
            sum_rgb += b + g + r;
            if b.max(g).max(r) >= 8 {
                lit_samples += 1;
            }
        }
    }

    let avg_rgb_sum = sum_rgb as f64 / total_samples as f64;
    let lit_ratio = lit_samples as f64 / total_samples as f64;
    avg_rgb_sum >= 6.0 && lit_ratio >= 0.06
}

/// High-quality box/area downscaler from BGRA8 to opaque premultiplied BGRA8 (`max_width = 960`).
pub(crate) fn downscale_bgra_to_premul_960(
    src_bgra: &[u8],
    src_w: u32,
    src_h: u32,
    max_width: u32,
) -> Option<DecodedImage> {
    if src_w == 0 || src_h == 0 || max_width == 0 {
        return None;
    }
    let sw = src_w as usize;
    let sh = src_h as usize;
    if src_bgra.len() < sw.saturating_mul(sh).saturating_mul(4) {
        return None;
    }

    if src_w <= max_width {
        let mut out = Vec::with_capacity(sw * sh * 4);
        for px in src_bgra[..sw * sh * 4].chunks_exact(4) {
            out.extend_from_slice(&[px[0], px[1], px[2], 255]);
        }
        return Some(DecodedImage {
            width: src_w,
            height: src_h,
            premul_bgra: out,
        });
    }

    let dst_w = max_width as usize;
    let dst_h = ((src_h as u64 * max_width as u64) / src_w as u64).max(1) as usize;
    let mut out = Vec::with_capacity(dst_w * dst_h * 4);

    for dy in 0..dst_h {
        let y0 = (dy * sh) / dst_h;
        let y1 = (((dy + 1) * sh) / dst_h).max(y0 + 1).min(sh);
        for dx in 0..dst_w {
            let x0 = (dx * sw) / dst_w;
            let x1 = (((dx + 1) * sw) / dst_w).max(x0 + 1).min(sw);
            let mut sb: u64 = 0;
            let mut sg: u64 = 0;
            let mut sr: u64 = 0;
            let mut cnt: u64 = 0;
            for sy in y0..y1 {
                let row_off = sy * sw * 4;
                for sx in x0..x1 {
                    let off = row_off + sx * 4;
                    sb += src_bgra[off] as u64;
                    sg += src_bgra[off + 1] as u64;
                    sr += src_bgra[off + 2] as u64;
                    cnt += 1;
                }
            }
            let denom = cnt.max(1);
            out.push(((sb + denom / 2) / denom) as u8);
            out.push(((sg + denom / 2) / denom) as u8);
            out.push(((sr + denom / 2) / denom) as u8);
            out.push(255);
        }
    }

    Some(DecodedImage {
        width: dst_w as u32,
        height: dst_h as u32,
        premul_bgra: out,
    })
}

fn capture_hwnd_wallpaper_960(hwnd: HWND) -> Option<DecodedImage> {
    if hwnd.0.is_null() {
        return None;
    }
    let (screen_w, screen_h) = primary_screen_size();
    let mut rc = RECT::default();
    let (cap_w, cap_h) = if unsafe { GetWindowRect(hwnd, &mut rc) }.is_ok() {
        let rw = rc.right - rc.left;
        let rh = rc.bottom - rc.top;
        if rw >= 300 && rh >= 180 {
            (rw.min(screen_w.max(1920)), rh.min(screen_h.max(1080)))
        } else {
            (screen_w.max(320), screen_h.max(180))
        }
    } else {
        (screen_w.max(320), screen_h.max(180))
    };

    struct ScreenDcGuard(HDC);
    impl Drop for ScreenDcGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                unsafe {
                    let _ = ReleaseDC(None, self.0);
                }
            }
        }
    }
    struct MemDcGuard(HDC);
    impl Drop for MemDcGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                unsafe {
                    let _ = DeleteDC(self.0);
                }
            }
        }
    }
    struct BitmapGuard(HBITMAP);
    impl Drop for BitmapGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                unsafe {
                    let _ = DeleteObject(HGDIOBJ(self.0.0));
                }
            }
        }
    }
    struct SelectGuard(HDC, HGDIOBJ);
    impl Drop for SelectGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() && !self.1.is_invalid() {
                unsafe {
                    let _ = SelectObject(self.0, self.1);
                }
            }
        }
    }

    let screen_dc = unsafe { GetDC(None) };
    if screen_dc.is_invalid() {
        return None;
    }
    let _screen_guard = ScreenDcGuard(screen_dc);

    let mem_dc = unsafe { CreateCompatibleDC(Some(screen_dc)) };
    if mem_dc.is_invalid() {
        return None;
    }
    let _mem_guard = MemDcGuard(mem_dc);

    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: cap_w,
            biHeight: -cap_h, // top-down DIB
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    let mut bits_ptr: *mut c_void = std::ptr::null_mut();
    let hbmp = unsafe {
        CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0).ok()?
    };
    if hbmp.is_invalid() || bits_ptr.is_null() {
        return None;
    }
    let _bmp_guard = BitmapGuard(hbmp);

    let old_obj = unsafe { SelectObject(mem_dc, HGDIOBJ(hbmp.0)) };
    let _sel_guard = SelectGuard(mem_dc, old_obj);

    // PW_RENDERFULLCONTENT = 2
    let ok = unsafe { PrintWindow(hwnd, mem_dc, 2) }.as_bool();
    if !ok {
        return None;
    }

    let byte_len = (cap_w as usize)
        .checked_mul(cap_h as usize)?
        .checked_mul(4)?;
    let raw_bgra = unsafe { std::slice::from_raw_parts(bits_ptr.cast::<u8>(), byte_len) };

    if !is_captured_bgra_frame_valid(raw_bgra, cap_w as u32, cap_h as u32) {
        return None;
    }

    downscale_bgra_to_premul_960(raw_bgra, cap_w as u32, cap_h as u32, MAX_WALLPAPER_WIDTH)
}

fn is_supported_image_ext(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| {
            matches!(
                e.to_ascii_lowercase().as_str(),
                "jpg" | "jpeg" | "png" | "webp" | "bmp" | "gif"
            )
        })
}

fn read_project_json_preview(dir: &Path) -> Option<PathBuf> {
    let proj_path = dir.join("project.json");
    let raw = fs::read_to_string(&proj_path).ok()?;
    let trimmed = raw.trim_start_matches('\u{FEFF}');
    let val: serde_json::Value = serde_json::from_str(trimmed).ok()?;
    let preview = val.get("preview").and_then(|v| v.as_str())?.trim();
    if preview.is_empty() {
        return None;
    }
    let cand = dir.join(preview);
    is_non_empty_file(&cand).then_some(cand)
}

fn resolve_wallpaper_preview_from_dir(dir: &Path, candidates: &[&str]) -> Option<PathBuf> {
    if let Some(p) = read_project_json_preview(dir) {
        return Some(p);
    }
    for name in candidates {
        let cand = dir.join(name);
        if is_non_empty_file(&cand) {
            return Some(cand);
        }
    }
    None
}

/// Resolves a preview image path from an active wallpaper file (`project.json`, `scene.pkg`,
/// video/html file, image file) or wallpaper directory.
pub(crate) fn resolve_wallpaper_preview_from_target(target: &Path) -> Option<PathBuf> {
    if target.is_file() && is_supported_image_ext(target) && is_non_empty_file(target) {
        return Some(target.to_path_buf());
    }
    let dir = if target.is_dir() {
        target
    } else {
        target.parent()?
    };
    if !dir.is_dir() {
        return None;
    }
    resolve_wallpaper_preview_from_dir(dir, WALLPAPER_PREVIEW_NAMES)
}

fn resolve_active_library_wallpaper_preview(store: &ConfigStore) -> Option<PathBuf> {
    // 1. Canonical DeskPilot Renderer\config.json Monitor0.file
    if let Some(selected) = crate::wallpaper_store::load_selected_wallpaper_file() {
        if let Some(p) = resolve_wallpaper_preview_from_target(Path::new(selected.trim())) {
            return Some(p);
        }
    }

    // 2. Fallback keys in DeskPilot config.json
    let cfg_candidates = [
        store.get_str(("Wallpaper", "ActivePath"), ""),
        store.get_str(("Wallpaper", "ActiveFile"), ""),
        store.get_str(("WallpaperLibrary", "ActivePath"), ""),
        store.get_str(("", "LastAppliedWallpaper"), ""),
    ];
    for raw in cfg_candidates {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(p) = resolve_wallpaper_preview_from_target(Path::new(trimmed)) {
            return Some(p);
        }
    }
    None
}

fn resolve_wallpaper_engine_preview(we_exe_dir: &Path) -> Option<PathBuf> {
    let cfg_path = we_exe_dir.join("config.json");
    if !cfg_path.is_file() {
        return None;
    }
    let selected = crate::wallpaper_store::load_selected_wallpaper_file_from(&cfg_path)?;
    resolve_wallpaper_preview_from_target(Path::new(selected.trim()))
}

/// 4-priority real-time wallpaper resolver & frame capturer (outputs premultiplied BGRA8 `<= 960px`):
/// 1. Live `PrintWindow(PW_RENDERFULLCONTENT)` capture from active dynamic wallpaper render window
///    (WorkerW child or Win11 24H2 Progman fallback, strictly excluding `SHELLDLL_DefView`/`SysListView32`)
/// 2. DeskPilot active NativeWallpaper pack cover or active library wallpaper `project.json` preview
/// 3. Running Wallpaper Engine `config.json` (`Monitor0.file`) preview image
/// 4. Windows static wallpaper (`TranscodedWallpaper` -> `SPI_GETDESKWALLPAPER`)
pub fn capture_or_resolve_wallpaper_960(store: &ConfigStore) -> Option<DecodedImage> {
    let probe = probe_dynamic_wallpaper_engines();

    // Priority 1: Live frame capture from dynamic wallpaper render window
    if let Some(wp_hwnd) = find_wallpaper_render_window(&probe) {
        if let Some(live_frame) = capture_hwnd_wallpaper_960(wp_hwnd) {
            return Some(live_frame);
        }
    }

    // Priority 2: DeskPilot active wallpaper cover fallback
    if store.get_bool(("NativeWallpaper", "Enabled"), false) {
        let active_id = store.get_str(("NativeWallpaper", "ActiveWallpaperId"), "");
        if let Some(p) = resolve_native_wallpaper_preview(active_id.trim()) {
            if let Some(img) = decode_wallpaper_960(&p) {
                return Some(img);
            }
        }
    } else if let Some(p) = resolve_active_library_wallpaper_preview(store) {
        if let Some(img) = decode_wallpaper_960(&p) {
            return Some(img);
        }
    }

    // Priority 3: Wallpaper Engine config.json preview fallback
    if let Some(ref we_dir) = probe.we_exe_dir {
        if let Some(p) = resolve_wallpaper_engine_preview(we_dir) {
            if let Some(img) = decode_wallpaper_960(&p) {
                return Some(img);
            }
        }
    }

    // Priority 4: Windows static wallpaper (TranscodedWallpaper -> SPI_GETDESKWALLPAPER)
    if let Ok(appdata) = std::env::var("APPDATA") {
        let trimmed = appdata.trim();
        if !trimmed.is_empty() {
            let transcoded = PathBuf::from(trimmed)
                .join("Microsoft")
                .join("Windows")
                .join("Themes")
                .join("TranscodedWallpaper");
            if is_non_empty_file(&transcoded) {
                if let Some(img) = decode_wallpaper_960(&transcoded) {
                    return Some(img);
                }
            }
        }
    }

    if let Some(spi_path) = query_spi_wallpaper_path() {
        if is_non_empty_file(&spi_path) {
            if let Some(img) = decode_wallpaper_960(&spi_path) {
                return Some(img);
            }
        }
    }

    None
}

fn query_spi_wallpaper_path() -> Option<PathBuf> {
    let mut buf = [0u16; 1024];
    let res = unsafe {
        SystemParametersInfoW(
            SPI_GETDESKWALLPAPER,
            buf.len() as u32,
            Some(buf.as_mut_ptr().cast::<c_void>()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    if res.is_err() {
        return None;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    if len == 0 {
        return None;
    }
    let s = String::from_utf16_lossy(&buf[..len]);
    let trimmed = s.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(PathBuf::from(trimmed))
    }
}

/// Decodes a wallpaper image (including extensionless `TranscodedWallpaper` via magic-byte
/// sniffing), proportionally scales it down to `max_width = 960`, and converts pixels into
/// premultiplied BGRA8 bytes ready for `ID2D1DeviceContext::CreateBitmap`.
pub fn decode_wallpaper_960(path: &Path) -> Option<DecodedImage> {
    let reader = ImageReader::open(path).ok()?.with_guessed_format().ok()?;
    let img = reader.decode().ok()?;
    let (orig_w, orig_h) = (img.width(), img.height());
    if orig_w == 0 || orig_h == 0 {
        return None;
    }

    let resized = if orig_w > MAX_WALLPAPER_WIDTH {
        let new_h = ((orig_h as u64 * MAX_WALLPAPER_WIDTH as u64) / (orig_w as u64)).max(1) as u32;
        img.resize_exact(MAX_WALLPAPER_WIDTH, new_h, FilterType::Triangle)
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

/// Opens a file, folder, or URL with the default Windows Shell handler (`ShellExecuteW("open")`).
pub fn open_path(path: &str) -> bool {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return false;
    }
    let wide = to_wide_z(trimmed);
    let inst = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(wide.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    (inst.0 as isize) > 32
}

/// Opens Windows Explorer and highlights `path` via `explorer.exe /select,"..."`,
/// or opens `shell:RecycleBinFolder` directly for Recycle Bin targets.
pub fn reveal_in_explorer(path: &str) -> bool {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.eq_ignore_ascii_case("shell:RecycleBinFolder")
        || trimmed.eq_ignore_ascii_case("deskpilot-junk://recycle_bin")
    {
        return Command::new("explorer.exe")
            .arg("shell:RecycleBinFolder")
            .spawn()
            .is_ok();
    }
    let sanitized = trimmed.replace('"', "");
    let arg = format!("/select,\"{sanitized}\"");
    Command::new("explorer.exe").raw_arg(arg).spawn().is_ok()
}

/// Moves `path` to the Windows Recycle Bin safely (`FO_DELETE | FOF_ALLOWUNDO`).
/// Strictly refuses empty paths, relative dots, UNC roots, and drive root paths!
pub fn recycle_path(path: &str) -> Result<(), String> {
    let trimmed = path.trim();
    if is_unsafe_recycle_target(trimmed) {
        return Err(format!("Refused to recycle unsafe target path: '{trimmed}'"));
    }
    if !Path::new(trimmed).exists() {
        return Err(format!("Target path does not exist: '{trimmed}'"));
    }

    let mut double_null: Vec<u16> = OsStr::new(trimmed).encode_wide().collect();
    double_null.push(0);
    double_null.push(0);

    let mut op = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE,
        pFrom: PCWSTR(double_null.as_ptr()),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI).0 as u16,
        ..Default::default()
    };

    let rc = unsafe { SHFileOperationW(&mut op) };
    if rc != 0 {
        return Err(format!("SHFileOperationW failed with error code {rc}"));
    }
    if op.fAnyOperationsAborted.as_bool() {
        return Err("Recycle operation was aborted".to_string());
    }
    Ok(())
}

/// Formats byte counts identically to DeskPilot's `FormatUtil.FormatBytes`.
pub fn format_bytes(bytes: u64) -> String {
    if bytes == 0 {
        return "0 B".to_string();
    }
    const KB: u64 = 1024;
    const MB: u64 = 1024 * 1024;
    const GB: u64 = 1024 * 1024 * 1024;
    if bytes < KB {
        format!("{bytes} B")
    } else if bytes < MB {
        format!("{:.1} KB", bytes as f64 / KB as f64)
    } else if bytes < GB {
        format!("{:.1} MB", bytes as f64 / MB as f64)
    } else {
        format!("{:.2} GB", bytes as f64 / GB as f64)
    }
}

pub(crate) fn is_unsafe_recycle_target(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return true;
    }
    let stripped = trimmed
        .strip_prefix(r"\\?\")
        .or_else(|| trimmed.strip_prefix(r"\\.\"))
        .unwrap_or(trimmed);
    let normalized = stripped.replace('/', "\\");
    let without_trailing = normalized.trim_end_matches('\\');
    if without_trailing.is_empty() {
        return true;
    }
    // Reject drive roots such as "C:", "C:\", "D:/"
    let bytes = without_trailing.as_bytes();
    if bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return true;
    }
    // Reject UNC roots such as "\\server" or "\\server\share"
    if let Some(rest) = without_trailing.strip_prefix(r"\\") {
        let parts: Vec<&str> = rest.split('\\').filter(|s| !s.is_empty()).collect();
        if parts.len() <= 2 {
            return true;
        }
    }
    false
}

pub(crate) fn normalize_path_key(path: &str) -> String {
    path.trim()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase()
}

/// Returns `true` if `ext_lower` is a Windows desktop shortcut or remote connection extension.
pub fn is_desktop_shortcut_ext(ext_lower: &str) -> bool {
    let ext = normalize_extension(ext_lower);
    DESKTOP_SHORTCUT_EXTS.contains(&ext.as_str())
}

/// Returns `true` if `ext_lower` is a direct desktop executable or launcher script extension.
pub fn is_desktop_executable_ext(ext_lower: &str) -> bool {
    let ext = normalize_extension(ext_lower);
    DESKTOP_EXECUTABLE_EXTS.contains(&ext.as_str())
}

/// Returns `true` if `ext_lower` is a loose media (image/audio/video) extension.
pub fn is_loose_media_ext(ext_lower: &str) -> bool {
    let ext = normalize_extension(ext_lower);
    LOOSE_MEDIA_EXTS.contains(&ext.as_str())
}

/// Returns `true` if `ext_lower` is a loose document or spreadsheet extension.
pub fn is_loose_doc_ext(ext_lower: &str) -> bool {
    let ext = normalize_extension(ext_lower);
    LOOSE_DOC_EXTS.contains(&ext.as_str())
}

/// Returns `true` if `ext_lower` is an archive extension.
pub fn is_archive_ext(ext_lower: &str) -> bool {
    let ext = normalize_extension(ext_lower);
    ARCHIVE_EXTS.contains(&ext.as_str())
}

/// Exact 1:1 port of C# `DesktopEngine.IsStrictLooseDataFile`:
/// ONLY genuine scattered data files (Images/Media, Office Docs/Spreadsheets, Archives, Temp/Debug)
/// return `true`. Launchers, shortcuts, remote connections, scripts, keys, databases, and unknown
/// specialized extensions safely default to `false`.
pub fn is_strict_loose_data_file(ext_lower: &str, file_name: &str) -> bool {
    let ext = normalize_extension(ext_lower);
    if ext.is_empty() {
        return false;
    }

    if DESKTOP_SHORTCUT_EXTS.contains(&ext.as_str())
        || DESKTOP_EXECUTABLE_EXTS.contains(&ext.as_str())
        || NEVER_LOOSE_SPECIALIZED_EXTS.contains(&ext.as_str())
    {
        return false;
    }

    if LOOSE_MEDIA_EXTS.contains(&ext.as_str())
        || LOOSE_DOC_EXTS.contains(&ext.as_str())
        || ARCHIVE_EXTS.contains(&ext.as_str())
    {
        return true;
    }

    let name_lower = file_name.trim().to_ascii_lowercase();
    matches!(ext.as_str(), ".har" | ".tmp" | ".log")
        || name_lower.starts_with(".temp")
        || name_lower.contains("_upscayl_")
}

/// Classifies a desktop item into DeskPilot's canonical `FileTypeGroup` string.
pub fn classify_file_type_group(kind: &str, ext_lower: &str, file_name: &str) -> &'static str {
    if kind == "shortcut" {
        return "shortcuts";
    }
    if kind == "directory" {
        return "folders";
    }
    let ext = normalize_extension(ext_lower);
    let ln = file_name.to_ascii_lowercase();
    if matches!(ext.as_str(), ".har" | ".tmp" | ".log")
        || ln.starts_with(".temp")
        || ln.contains("_upscayl_")
        || is_new_text_document_name(file_name)
    {
        return "temp_debug";
    }
    if LOOSE_MEDIA_EXTS.contains(&ext.as_str()) {
        return "images_media";
    }
    if LOOSE_DOC_EXTS.contains(&ext.as_str()) {
        return "documents";
    }
    if ARCHIVE_EXTS.contains(&ext.as_str()) {
        return "archives";
    }
    if DESKTOP_EXECUTABLE_EXTS.contains(&ext.as_str()) {
        return "installers";
    }
    "other_files"
}

/// Matches `^新建文本文档(\s*\(\d+\))?\.txt$` (case-insensitive) without external regex crates.
pub(crate) fn is_new_text_document_name(name: &str) -> bool {
    let trimmed = name.trim();
    let Some(stem) = strip_suffix_ignore_ascii_case(trimmed, ".txt") else {
        return false;
    };
    let Some(rest) = stem.strip_prefix("新建文本文档") else {
        return false;
    };
    let rest = rest.trim_start();
    if rest.is_empty() {
        return true;
    }
    is_parenthesized_digits(rest)
}

pub(crate) fn is_parenthesized_digits(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.len() >= 3
        && bytes[0] == b'('
        && bytes[bytes.len() - 1] == b')'
        && bytes[1..bytes.len() - 1].iter().all(u8::is_ascii_digit)
}

pub(crate) fn strip_suffix_ignore_ascii_case<'a>(s: &'a str, suffix: &str) -> Option<&'a str> {
    if s.len() < suffix.len() {
        return None;
    }
    let split = s.len() - suffix.len();
    if !s.is_char_boundary(split) {
        return None;
    }
    if s[split..].eq_ignore_ascii_case(suffix) {
        Some(&s[..split])
    } else {
        None
    }
}

/// Detailed `.lnk` inspection outcome distinguishing true broken links from MSI/UWP/Shell virtual targets.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ShortcutInspection {
    target: Option<String>,
    is_broken: bool,
}

/// Returns `true` if a shortcut target string represents a Windows Shell GUID, virtual URI,
/// or unresolved environment placeholder that should NOT be falsely flagged as a broken link.
pub(crate) fn is_virtual_or_shell_guid_target(raw: &str) -> bool {
    let t = raw.trim();
    if t.is_empty() {
        return false;
    }
    let lower = t.to_ascii_lowercase();
    if lower.starts_with("::{")
        || lower.starts_with("shell:")
        || lower.starts_with("ms-")
        || lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.contains("\\::{")
    {
        return true;
    }
    // Contains an unresolved %ENV% placeholder after expansion
    if let Some(first) = t.find('%') {
        if t[first + 1..].contains('%') {
            return true;
        }
    }
    false
}

/// Queries the localized Shell display name via `SHGetFileInfoW(..., SHGFI_DISPLAYNAME)`.
fn query_shell_display_name(path: &Path) -> Option<String> {
    let wide = to_wide_z(&path.to_string_lossy());
    let mut sfi = SHFILEINFOW::default();
    let res = unsafe {
        SHGetFileInfoW(
            PCWSTR(wide.as_ptr()),
            FILE_FLAGS_AND_ATTRIBUTES(0),
            Some(&mut sfi),
            std::mem::size_of::<SHFILEINFOW>() as u32,
            SHGFI_DISPLAYNAME,
        )
    };
    if res == 0 {
        return None;
    }
    let len = sfi
        .szDisplayName
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(sfi.szDisplayName.len());
    if len == 0 {
        return None;
    }
    let name = String::from_utf16_lossy(&sfi.szDisplayName[..len]);
    let trimmed = name.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn inspect_shortcut_target(lnk_path: &Path) -> ShortcutInspection {
    if !lnk_path.exists() {
        return ShortcutInspection {
            target: None,
            is_broken: true,
        };
    }

    struct ComInitGuard {
        should_uninit: bool,
    }
    impl Drop for ComInitGuard {
        fn drop(&mut self) {
            if self.should_uninit {
                unsafe { CoUninitialize() };
            }
        }
    }

    let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let _com_guard = if hr == S_OK || hr == S_FALSE {
        ComInitGuard {
            should_uninit: true,
        }
    } else if hr == RPC_E_CHANGED_MODE {
        ComInitGuard {
            should_uninit: false,
        }
    } else {
        return ShortcutInspection {
            target: None,
            is_broken: false,
        };
    };

    let Ok(link) = (unsafe { CoCreateInstance::<_, IShellLinkW>(&ShellLink, None, CLSCTX_INPROC_SERVER) }) else {
        return ShortcutInspection {
            target: None,
            is_broken: false,
        };
    };
    let Ok(persist) = link.cast::<IPersistFile>() else {
        return ShortcutInspection {
            target: None,
            is_broken: false,
        };
    };
    let wide_path = to_wide_z(&lnk_path.to_string_lossy());
    if unsafe { persist.Load(PCWSTR(wide_path.as_ptr()), STGM_READ) }.is_err() {
        return ShortcutInspection {
            target: None,
            is_broken: false,
        };
    }

    let mut buf = [0u16; 1024];
    let get_path_ok = unsafe { link.GetPath(&mut buf, std::ptr::null_mut(), 0) }.is_ok();
    let len = if get_path_ok {
        buf.iter().position(|&c| c == 0).unwrap_or(buf.len())
    } else {
        0
    };

    if len > 0 {
        let raw = String::from_utf16_lossy(&buf[..len]);
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            let expanded = if trimmed.contains('%') {
                expand_env_vars(trimmed)
            } else {
                trimmed.to_string()
            };
            if is_virtual_or_shell_guid_target(trimmed) || is_virtual_or_shell_guid_target(&expanded)
            {
                return ShortcutInspection {
                    target: Some(expanded),
                    is_broken: false,
                };
            }
            let exists = Path::new(&expanded).exists();
            return ShortcutInspection {
                target: Some(expanded),
                is_broken: !exists,
            };
        }
    }

    // GetPath returned empty: check GetIDList (MSI Advertised / UWP / Shell virtual target)
    let has_valid_idlist = match unsafe { link.GetIDList() } {
        Ok(pidl) if !pidl.is_null() => {
            unsafe {
                CoTaskMemFree(Some(pidl.cast::<c_void>()));
            }
            true
        }
        _ => false,
    };

    ShortcutInspection {
        target: None,
        is_broken: !has_valid_idlist,
    }
}

/// Resolves a Windows `.lnk` shortcut target via `IShellLinkW` + `IPersistFile`
/// (`GetPath` with flag `0`, expanding `%VAR%` environment placeholders if present).
/// Uses RAII COM initialization with `RPC_E_CHANGED_MODE` tolerance.
pub fn resolve_shortcut_target(lnk_path: &Path) -> Option<String> {
    inspect_shortcut_target(lnk_path).target
}

fn expand_env_vars(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after_start = &rest[start + 1..];
        if let Some(end) = after_start.find('%') {
            let var_name = &after_start[..end];
            if !var_name.is_empty() {
                if let Ok(val) = std::env::var(var_name) {
                    out.push_str(&val);
                } else {
                    out.push('%');
                    out.push_str(var_name);
                    out.push('%');
                }
                rest = &after_start[end + 1..];
                continue;
            }
        }
        out.push('%');
        rest = after_start;
    }
    out.push_str(rest);
    out
}

/// Deep directory inspector tailored for Cleanup Radar (`max_dirs = 350`, `max_files = 3000`,
/// `max_depth = 5`). Skips reparse points and known build/dependency directories (`node_modules`,
/// `.git`, etc.), marking `approx = true` and `file_count += 1` so skipped directories are NEVER
/// misclassified as empty.
pub fn inspect_directory_for_cleanup(dir: &Path) -> DirCleanupInspection {
    let mut top_children = Vec::new();
    let Ok(root_meta) = fs::symlink_metadata(dir) else {
        return DirCleanupInspection {
            size_bytes: 0,
            file_count: 0,
            is_empty: false,
            approx: true,
            top_children,
        };
    };
    if (root_meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
        return DirCleanupInspection {
            size_bytes: 0,
            file_count: 1,
            is_empty: false,
            approx: true,
            top_children,
        };
    }

    match fs::read_dir(dir) {
        Ok(rd) => {
            for entry in rd.flatten() {
                let p = entry.path();
                let Some(name_os) = p.file_name() else {
                    continue;
                };
                let name = name_os.to_string_lossy();
                if name.eq_ignore_ascii_case("desktop.ini") {
                    continue;
                }
                if top_children.len() < 12 {
                    let is_sub_dir = fs::symlink_metadata(&p)
                        .map(|m| m.is_dir())
                        .unwrap_or(false);
                    if is_sub_dir {
                        top_children.push(format!("{name}/"));
                    } else {
                        top_children.push(name.into_owned());
                    }
                }
            }
        }
        Err(_) => {
            return DirCleanupInspection {
                size_bytes: 0,
                file_count: 0,
                is_empty: false,
                approx: true,
                top_children,
            };
        }
    }

    let mut total_size: u64 = 0;
    let mut file_count: u32 = 0;
    let mut visited_dirs: usize = 0;
    let mut approx = false;
    let mut stack: Vec<(PathBuf, usize)> = vec![(dir.to_path_buf(), 0)];

    while let Some((cur_dir, depth)) = stack.pop() {
        visited_dirs += 1;
        if visited_dirs > CLEANUP_MAX_DIRS || file_count > CLEANUP_MAX_FILES {
            approx = true;
            break;
        }

        let Ok(rd) = fs::read_dir(&cur_dir) else {
            approx = true;
            continue;
        };

        for entry in rd.flatten() {
            let p = entry.path();
            let Some(name_os) = p.file_name() else {
                continue;
            };
            let name = name_os.to_string_lossy();
            let lower = name.to_ascii_lowercase();
            if lower == "desktop.ini" || lower == "thumbs.db" {
                continue;
            }

            let Ok(meta) = fs::symlink_metadata(&p) else {
                approx = true;
                continue;
            };
            let attrs = meta.file_attributes();

            if meta.is_dir() {
                if (attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0
                    || CLEANUP_SKIP_DIRS.contains(&lower.as_str())
                {
                    approx = true;
                    file_count = file_count.saturating_add(1);
                    continue;
                }
                if depth < CLEANUP_MAX_DEPTH {
                    stack.push((p, depth + 1));
                } else {
                    approx = true;
                }
            } else {
                file_count = file_count.saturating_add(1);
                total_size = total_size.saturating_add(meta.len());
                if file_count > CLEANUP_MAX_FILES {
                    approx = true;
                    break;
                }
            }
        }
    }

    DirCleanupInspection {
        size_bytes: total_size,
        file_count,
        is_empty: file_count == 0 && !approx,
        approx,
        top_children,
    }
}

/// Scans both the current user's desktop and the public desktop with full metadata required by
/// Cleanup Radar (shortcut target resolution, deep emptiness check, timestamps, protected/pinned flags)
/// and Loose-File Organizer.
pub fn scan_desktop_for_cleanup(store: &ConfigStore) -> Vec<CleanupDesktopItem> {
    let user = user_desktop_dir();
    let public = public_desktop_dir();
    let self_root = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf));
    scan_desktop_dirs_for_cleanup(
        user.as_deref(),
        public.as_deref(),
        store,
        self_root.as_deref(),
    )
}

/// Scans explicit user and public desktop directories into enriched `CleanupDesktopItem` records.
pub fn scan_desktop_dirs_for_cleanup(
    user_dir: Option<&Path>,
    public_dir: Option<&Path>,
    store: &ConfigStore,
    self_root: Option<&Path>,
) -> Vec<CleanupDesktopItem> {
    let protected_set: HashSet<String> = store
        .protected_paths()
        .into_iter()
        .map(|p| normalize_path_key(&p))
        .filter(|p| !p.is_empty())
        .collect();
    let pinned_set: HashSet<String> = store
        .pinned_single_tiles()
        .into_iter()
        .map(|p| normalize_path_key(&p))
        .filter(|p| !p.is_empty())
        .collect();
    let self_root_norm = self_root
        .map(|p| normalize_path_key(&p.to_string_lossy()))
        .filter(|s| !s.is_empty());

    let mut sources: Vec<(&Path, &str)> = Vec::with_capacity(2);
    if let Some(u) = user_dir {
        sources.push((u, "user"));
    }
    if let Some(p) = public_dir {
        let p_norm = normalize_path_key(&p.to_string_lossy());
        let dup = sources
            .iter()
            .any(|(d, _)| normalize_path_key(&d.to_string_lossy()) == p_norm);
        if !dup {
            sources.push((p, "public"));
        }
    }

    let zones = store.zones();
    let overrides = store.manual_zone_overrides();
    let norm_overrides: HashMap<String, String> = overrides
        .iter()
        .map(|(k, v)| (normalize_path_key(k), v.trim().to_string()))
        .filter(|(k, v)| !k.is_empty() && !v.is_empty())
        .collect();
    let fallback_zone = zones
        .iter()
        .find(|z| z.id.eq_ignore_ascii_case("tools"))
        .or_else(|| zones.iter().find(|z| !z.id.eq_ignore_ascii_case("system")))
        .or_else(|| zones.first())
        .map(|z| z.id.clone())
        .unwrap_or_default();

    let mut seen_paths = HashSet::new();
    let mut items = Vec::new();
    let now = SystemTime::now();

    for (dir, source) in sources {
        let Ok(read_dir) = fs::read_dir(dir) else {
            continue;
        };
        for entry in read_dir.flatten() {
            let path = entry.path();
            let Some(name_os) = path.file_name() else {
                continue;
            };
            let name = name_os.to_string_lossy().into_owned();
            if name.eq_ignore_ascii_case("desktop.ini") || name.eq_ignore_ascii_case("thumbs.db") {
                continue;
            }

            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            let attrs = meta.file_attributes();
            if (attrs & FILE_ATTRIBUTE_HIDDEN) != 0 {
                continue;
            }

            let full_path = path.to_string_lossy().into_owned();
            let path_key = normalize_path_key(&full_path);
            if !seen_paths.insert(path_key.clone()) {
                continue;
            }

            let is_dir = meta.is_dir();
            let extension = if is_dir {
                String::new()
            } else {
                path.extension()
                    .map(|e| format!(".{}", e.to_string_lossy().to_ascii_lowercase()))
                    .unwrap_or_default()
            };
            let kind = if is_dir {
                "directory"
            } else if is_desktop_shortcut_ext(&extension) {
                "shortcut"
            } else {
                "file"
            };
            let display_name = if kind == "shortcut" {
                query_shell_display_name(&path)
                    .map(|s| strip_shortcut_display_name(&s))
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| strip_shortcut_display_name(&name))
            } else {
                query_shell_display_name(&path).unwrap_or_else(|| name.clone())
            };

            let (size_bytes, file_count, size_approx, is_empty, top_children) = if is_dir {
                let insp = inspect_directory_for_cleanup(&path);
                (
                    insp.size_bytes,
                    insp.file_count,
                    insp.approx,
                    insp.is_empty,
                    insp.top_children,
                )
            } else {
                let sz = meta.len();
                (sz, 1, false, sz == 0, Vec::new())
            };

            let (shortcut_target, is_broken_shortcut) = if !is_dir && extension == ".lnk" {
                let insp = inspect_shortcut_target(&path);
                (insp.target, insp.is_broken)
            } else {
                (None, false)
            };

            let modified_secs = meta
                .modified()
                .ok()
                .and_then(|mtime| mtime.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            let days_since_modified = meta
                .modified()
                .ok()
                .and_then(|mtime| now.duration_since(mtime).ok())
                .map(|d| (d.as_secs() / 86_400).min(i32::MAX as u64) as i32)
                .unwrap_or(0);

            let is_self_project = is_path_self_project(&path_key, self_root_norm.as_deref());
            let is_protected = is_self_project
                || protected_set.contains(&path_key)
                || protected_set.contains(&name.to_ascii_lowercase());
            let is_pinned_tile = pinned_set.contains(&path_key);
            let file_type_group = classify_file_type_group(kind, &extension, &name).to_string();

            let zone_id = if is_pinned_tile {
                String::new()
            } else {
                classify_single_zone(&name, &path_key, &extension, &zones, &norm_overrides, &fallback_zone)
            };

            let is_loose_file = !is_dir
                && source == "user"
                && !is_protected
                && !is_pinned_tile
                && is_strict_loose_data_file(&extension, &name);

            items.push(CleanupDesktopItem {
                id: stable_item_id(&path_key),
                name,
                display_name,
                full_path,
                source: source.to_string(),
                kind: kind.to_string(),
                is_dir,
                extension,
                size_bytes,
                size_approx,
                file_count,
                modified_secs,
                days_since_modified,
                is_protected,
                is_self_project,
                is_pinned_tile,
                shortcut_target,
                is_broken_shortcut,
                is_empty,
                is_loose_file,
                zone_id,
                file_type_group,
                top_children,
            });
        }
    }

    items.sort_by(|a, b| {
        let ka = match a.kind.as_str() {
            "shortcut" => 0,
            "directory" => 1,
            _ => 2,
        };
        let kb = match b.kind.as_str() {
            "shortcut" => 0,
            "directory" => 1,
            _ => 2,
        };
        ka.cmp(&kb)
            .then_with(|| a.display_name.to_ascii_lowercase().cmp(&b.display_name.to_ascii_lowercase()))
    });

    items
}

/// Notifies Windows Explorer that the given directory's contents changed (`SHCNE_UPDATEDIR`).
pub fn notify_desktop_dir_changed(dir: &Path) {
    let wide = to_wide_z(&dir.to_string_lossy());
    unsafe {
        SHChangeNotify(
            SHCNE_UPDATEDIR,
            SHCNF_PATHW,
            Some(wide.as_ptr().cast::<c_void>()),
            None,
        );
    }
}

pub(crate) fn is_path_self_project(norm_path: &str, self_root_norm: Option<&str>) -> bool {
    let Some(root) = self_root_norm else {
        return false;
    };
    if norm_path.is_empty() || root.is_empty() {
        return false;
    }
    if norm_path == root {
        return true;
    }
    let root_prefix = format!("{root}\\");
    if norm_path.starts_with(&root_prefix) {
        return true;
    }
    let target_prefix = format!("{norm_path}\\");
    root.starts_with(&target_prefix)
}

fn strip_shortcut_display_name(name: &str) -> String {
    let mut cur = name;
    for suffix in &[
        ".lnk",
        ".url",
        ".rdp",
        ".rdg",
        ".vnc",
        ".ica",
        ".website",
        ".appref-ms",
    ] {
        if let Some(stripped) = strip_suffix_ignore_ascii_case(cur, suffix) {
            cur = stripped;
            break;
        }
    }
    if let Some(stripped) = strip_suffix_ignore_ascii_case(cur, ".exe") {
        cur = stripped;
    }
    cur.to_string()
}

fn classify_single_zone(
    name: &str,
    path_key: &str,
    extension: &str,
    zones: &[ZoneModel],
    norm_overrides: &HashMap<String, String>,
    fallback_zone: &str,
) -> String {
    if let Some(override_zone) = norm_overrides.get(path_key) {
        return override_zone.clone();
    }
    let name_lower = name.to_ascii_lowercase();
    let ext_lower = normalize_extension(extension);

    for z in zones {
        for kw in &z.keywords {
            let needle = kw.trim().to_ascii_lowercase();
            if !needle.is_empty() && name_lower.contains(&needle) {
                return z.id.clone();
            }
        }
    }
    if !ext_lower.is_empty() {
        for z in zones {
            for ext in &z.extensions {
                if normalize_extension(ext) == ext_lower {
                    return z.id.clone();
                }
            }
        }
    }
    fallback_zone.to_string()
}

fn stable_item_id(norm_path: &str) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in norm_path.as_bytes() {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{:012x}", hash & 0x0000_ffff_ffff_ffff)
}

fn normalize_extension(ext: &str) -> String {
    let trimmed = ext.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        String::new()
    } else if trimmed.starts_with('.') {
        trimmed
    } else {
        format!(".{trimmed}")
    }
}

fn is_non_empty_file(path: &Path) -> bool {
    fs::metadata(path)
        .map(|m| m.is_file() && m.len() > 0)
        .unwrap_or(false)
}

fn to_wide_z(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config_store::default_wing_zones;
    use image::{ImageFormat, Rgba, RgbaImage};
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_dir_for(tag: &str) -> PathBuf {
        let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "deskpilot_console_scan_{}_{}_{}",
            std::process::id(),
            tag,
            id
        ));
        let _ = fs::create_dir_all(&dir);
        dir
    }

    #[test]
    fn format_bytes_matches_expected_units() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1024), "1.0 KB");
        assert_eq!(format_bytes(1536), "1.5 KB");
        assert_eq!(format_bytes(2 * 1024 * 1024), "2.0 MB");
        assert_eq!(format_bytes(3 * 1024 * 1024 * 1024), "3.00 GB");
    }

    #[test]
    fn classify_respects_manual_override_keyword_extension_and_fallback() {
        let zones = default_wing_zones();
        let mut overrides = HashMap::new();
        overrides.insert(
            r"C:\Users\Demo\Desktop\custom.png".to_string(),
            "dev".to_string(),
        );

        let mut entries = vec![
            DesktopEntry {
                name: "custom.png".to_string(),
                full_path: r"c:/users/demo/desktop/custom.png".to_string(),
                is_dir: false,
                extension: ".png".to_string(),
                size_bytes: 100,
                size_approx: false,
                file_count: 1,
                days_since_modified: 0,
                zone_id: String::new(),
                is_loose_file: true,
                is_protected: false,
            },
            DesktopEntry {
                name: "Cursor.lnk".to_string(),
                full_path: r"C:\Users\Demo\Desktop\Cursor.lnk".to_string(),
                is_dir: false,
                extension: ".lnk".to_string(),
                size_bytes: 100,
                size_approx: false,
                file_count: 1,
                days_since_modified: 0,
                zone_id: String::new(),
                is_loose_file: false,
                is_protected: false,
            },
            DesktopEntry {
                name: "banner.png".to_string(),
                full_path: r"C:\Users\Demo\Desktop\banner.png".to_string(),
                is_dir: false,
                extension: ".png".to_string(),
                size_bytes: 100,
                size_approx: false,
                file_count: 1,
                days_since_modified: 0,
                zone_id: String::new(),
                is_loose_file: true,
                is_protected: false,
            },
            DesktopEntry {
                name: "mystery.bin".to_string(),
                full_path: r"C:\Users\Demo\Desktop\mystery.bin".to_string(),
                is_dir: false,
                extension: ".bin".to_string(),
                size_bytes: 100,
                size_approx: false,
                file_count: 1,
                days_since_modified: 0,
                zone_id: String::new(),
                is_loose_file: true,
                is_protected: false,
            },
        ];

        classify_desktop_entries(&mut entries, &zones, &overrides);
        assert_eq!(entries[0].zone_id, "dev"); // manual override beats .png -> design
        assert_eq!(entries[1].zone_id, "dev"); // keyword "cursor"
        assert_eq!(entries[2].zone_id, "design"); // extension ".png"
        assert_eq!(entries[3].zone_id, "tools"); // fallback
    }

    #[test]
    fn scan_desktop_dirs_filters_desktop_ini_and_sums_nested_folder() {
        let dir = temp_dir_for("dirs");
        let cfg_path = dir.join("config.json");
        let desktop_dir = dir.join("Desktop");
        let sub_dir = desktop_dir.join("MyProject");
        let nested_dir = sub_dir.join("src");
        fs::create_dir_all(&nested_dir).unwrap();

        fs::write(desktop_dir.join("desktop.ini"), b"[.ShellClassInfo]").unwrap();
        fs::write(desktop_dir.join("photo.png"), vec![1u8; 250]).unwrap();
        fs::write(sub_dir.join("readme.md"), vec![2u8; 120]).unwrap();
        fs::write(nested_dir.join("main.rs"), vec![3u8; 380]).unwrap();

        let store = ConfigStore::load_from(cfg_path);
        let entries = scan_desktop_dirs(&[desktop_dir], &store);

        assert_eq!(entries.len(), 2);
        assert!(entries.iter().all(|e| !e.name.eq_ignore_ascii_case("desktop.ini")));

        let photo = entries.iter().find(|e| e.name == "photo.png").unwrap();
        assert!(!photo.is_dir);
        assert!(photo.is_loose_file);
        assert_eq!(photo.size_bytes, 250);
        assert_eq!(photo.zone_id, "design");

        let proj = entries.iter().find(|e| e.name == "MyProject").unwrap();
        assert!(proj.is_dir);
        assert!(!proj.is_loose_file);
        assert_eq!(proj.size_bytes, 500);
        assert_eq!(proj.file_count, 2);
        assert!(!proj.size_approx);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn decode_wallpaper_960_scales_down_and_premultiplies_extensionless_image() {
        let dir = temp_dir_for("wp");
        let img_path = dir.join("TranscodedWallpaper"); // intentionally extensionless!
        let mut rgba = RgbaImage::new(1920, 1080);
        for px in rgba.pixels_mut() {
            // Semi-transparent RGBA: R=200, G=100, B=50, A=128
            *px = Rgba([200, 100, 50, 128]);
        }
        rgba.save_with_format(&img_path, ImageFormat::Png)
            .expect("write png");

        let decoded = decode_wallpaper_960(&img_path).expect("decode wallpaper");
        assert_eq!(decoded.width, 960);
        assert_eq!(decoded.height, 540);
        assert_eq!(decoded.premul_bgra.len(), (960 * 540 * 4) as usize);

        // Verify premultiplied BGRA order on first pixel:
        // b = (50*128+127)/255 = 25, g = (100*128+127)/255 = 50, r = (200*128+127)/255 = 100, a = 128
        assert_eq!(&decoded.premul_bgra[0..4], &[25, 50, 100, 128]);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn recycle_path_rejects_empty_and_drive_or_unc_roots() {
        assert!(recycle_path("").is_err());
        assert!(recycle_path("   ").is_err());
        assert!(recycle_path("C:").is_err());
        assert!(recycle_path(r"C:\").is_err());
        assert!(recycle_path("D:/").is_err());
        assert!(recycle_path(r"\\?\C:\").is_err());
        assert!(recycle_path(r"\\server\share").is_err());
        assert!(recycle_path("..").is_err());
    }

    #[test]
    fn captured_bgra_frame_validator_rejects_blank_and_accepts_dark_and_bright() {
        let w = 64u32;
        let h = 64u32;
        let all_black = vec![0u8; (w * h * 4) as usize];
        assert!(!is_captured_bgra_frame_valid(&all_black, w, h));

        // Opaque black is still blank
        let mut opaque_black = vec![0u8; (w * h * 4) as usize];
        for px in opaque_black.chunks_exact_mut(4) {
            px[3] = 255;
        }
        assert!(!is_captured_bgra_frame_valid(&opaque_black, w, h));

        // Valid moody dark night-sky wallpaper (even with alpha == 0 from OpenGL PrintWindow)
        let mut dark_sky = vec![0u8; (w * h * 4) as usize];
        for px in dark_sky.chunks_exact_mut(4) {
            px[0] = 28; // B
            px[1] = 16; // G
            px[2] = 10; // R
            px[3] = 0; // PrintWindow OpenGL alpha=0
        }
        assert!(is_captured_bgra_frame_valid(&dark_sky, w, h));
    }

    #[test]
    fn downscale_bgra_to_premul_960_preserves_aspect_and_forces_opaque_alpha() {
        let sw = 1920u32;
        let sh = 1080u32;
        let mut src = vec![0u8; (sw * sh * 4) as usize];
        for px in src.chunks_exact_mut(4) {
            px[0] = 40; // B
            px[1] = 120; // G
            px[2] = 200; // R
            px[3] = 0; // zero alpha from D3D/GL PrintWindow must become 255
        }
        let img = downscale_bgra_to_premul_960(&src, sw, sh, 960).expect("downscale");
        assert_eq!(img.width, 960);
        assert_eq!(img.height, 540);
        assert_eq!(img.premul_bgra.len(), 960 * 540 * 4);
        assert_eq!(&img.premul_bgra[0..4], &[40, 120, 200, 255]);
        assert_eq!(&img.premul_bgra[img.premul_bgra.len() - 4..], &[40, 120, 200, 255]);
    }

    #[test]
    fn resolve_wallpaper_preview_handles_project_json_and_fallback() {
        let root = temp_dir_for("wp_preview");
        let pack_dir = root.join("scene_pack");
        fs::create_dir_all(&pack_dir).unwrap();
        let custom_cover = pack_dir.join("cover_custom.jpg");
        fs::write(&custom_cover, b"fake-jpeg-bytes").unwrap();
        let proj = pack_dir.join("project.json");
        fs::write(&proj, r#"{"title":"Demo","preview":"cover_custom.jpg"}"#).unwrap();

        let resolved = resolve_wallpaper_preview_from_target(&proj).expect("resolve from project.json");
        assert_eq!(resolved, custom_cover);

        let fallback_dir = root.join("fallback_pack");
        fs::create_dir_all(&fallback_dir).unwrap();
        let preview_png = fallback_dir.join("preview.png");
        fs::write(&preview_png, b"fake-png-bytes").unwrap();
        let resolved2 = resolve_wallpaper_preview_from_target(&fallback_dir).expect("resolve from dir");
        assert_eq!(resolved2, preview_png);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn virtual_or_shell_guid_target_tolerance() {
        assert!(is_virtual_or_shell_guid_target("::{20D04FE0-3AEA-1069-A2D8-08002B30309D}"));
        assert!(is_virtual_or_shell_guid_target("shell:AppsFolder\\Microsoft.WindowsStore_8wekyb3d8bbwe!App"));
        assert!(is_virtual_or_shell_guid_target("ms-settings:display"));
        assert!(is_virtual_or_shell_guid_target(r"%UNSET_CUSTOM_VAR%\app.exe"));
        assert!(!is_virtual_or_shell_guid_target(r"C:\Missing\OldApp.exe"));
    }
}
