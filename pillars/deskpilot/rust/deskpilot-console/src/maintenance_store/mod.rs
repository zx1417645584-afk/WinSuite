//! Maintenance store: shared DTOs, Windows path safety guardrails, Win32 RAII handles,
//! and backend engines for uninstaller, startup/junk cleanup, and software migration.

pub mod software_move;
pub mod startup_junk;
pub mod uninstaller;

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Security::{
    GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation,
};
use windows::Win32::System::Registry::{HKEY, RegCloseKey};
use windows::Win32::System::Services::{CloseServiceHandle, SC_HANDLE};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

// ---------------------------------------------------------------------------
// Shared DTOs
// ---------------------------------------------------------------------------

/// Metadata for an installed Win32 or UWP application discovered on Windows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledAppInfo {
    pub id: String,
    pub display_name: String,
    pub display_version: String,
    pub publisher: String,
    pub install_location: String,
    pub inferred_install_dir: String,
    pub uninstall_string: String,
    pub quiet_uninstall_string: String,
    pub display_icon: String,
    pub install_date: String,
    pub estimated_size_bytes: u64,
    pub registry_hive: String,
    pub registry_subkey: String,
    pub is_uwp: bool,
    pub package_full_name: String,
    pub is_ghost: bool,
    pub ghost_reason: String,
    pub has_install_dir: bool,
}

/// Kind of residual artifact found during deep post-uninstall leftover scan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LeftoverKind {
    Dir,
    Service,
    Shortcut,
    RegHkcu,
    RegHklm,
    RegHklm32,
    RegRun,
}

/// Single selectable leftover item from an installed or recently removed app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeftoverItem {
    pub id: String,
    pub kind: LeftoverKind,
    pub label: String,
    pub path: String,
    pub detail: String,
    pub size_bytes: u64,
    pub selected: bool,
    pub is_main_install_dir: bool,
    pub is_uninstall_registry_key: bool,
}

/// Source location for a Windows startup entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum StartupSource {
    HkcuRun,
    HklmRun,
    Hklm32Run,
    UserStartup,
    CommonStartup,
}

/// Discovered Windows startup entry (Run registry value or Startup folder shortcut).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartupEntryInfo {
    pub id: String,
    pub name: String,
    pub command: String,
    pub resolved_target: String,
    pub source: StartupSource,
    pub source_label: String,
    pub location_path: String,
    pub target_missing: bool,
}

/// Logical grouping for junk cleanup categories.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum JunkGroup {
    System,
    Gpu,
    Browser,
    App,
    Recycle,
    OrphanApps,
}

/// Scanned junk cleanup category ready for user selection and execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JunkCategoryInfo {
    pub id: String,
    pub group: JunkGroup,
    pub name: String,
    pub description: String,
    pub risk_badge: String,
    pub requires_admin: bool,
    pub default_selected: bool,
    pub selected: bool,
    pub paths: Vec<String>,
    pub file_patterns: Vec<String>,
    pub size_bytes: u64,
    pub file_count: u64,
    pub truncated: bool,
    pub is_recycle_bin: bool,
    pub is_orphan_app: bool,
    pub open_dir: String,
}

/// Aggregate result of leftover cleanup, ghost entry removal, or junk cleanup.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CleanupExecutionSummary {
    pub succeeded: usize,
    pub failed: usize,
    pub freed_bytes: u64,
    pub reboot_scheduled: usize,
    pub registry_preserved_due_to_file_failure: bool,
    pub needs_elevation: bool,
    pub messages: Vec<String>,
}

/// Disk volume info for software migration destination picker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MoveDriveInfo {
    pub letter: char,
    pub root_path: String,
    pub label: String,
    pub is_system: bool,
    pub is_ntfs: bool,
    pub total_bytes: u64,
    pub free_bytes: u64,
}

/// Installed application eligible for NTFS junction software migration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MovableAppInfo {
    pub app_id: String,
    pub display_name: String,
    pub publisher: String,
    pub display_icon: String,
    pub source_dir: String,
    pub size_bytes: u64,
    pub file_count: u64,
    pub requires_admin: bool,
}

/// Persisted record in `%AppData%\DeskPilot\software-moves.json` (1:1 PascalCase schema).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct SoftwareMoveRecord {
    pub id: String,
    pub app_id: String,
    pub app_name: String,
    pub publisher: String,
    pub display_icon: String,
    pub source_dir: String,
    pub target_dir: String,
    pub size_bytes: u64,
    pub file_count: u64,
    pub moved_at_utc: String,
    pub junction_healthy: bool,
}

/// Live progress snapshot emitted during software migration copy/verify/swap stages.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SoftwareMoveProgress {
    pub stage: String,
    pub percent: i32,
    pub copied_files: u64,
    pub total_files: u64,
    pub copied_bytes: u64,
    pub total_bytes: u64,
}

/// Result of a software move or restore operation.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SoftwareMoveResult {
    pub success: bool,
    pub needs_elevation: bool,
    pub record: Option<SoftwareMoveRecord>,
    pub message: String,
    pub warnings: Vec<String>,
}

// ---------------------------------------------------------------------------
// Win32 RAII Guards & String Utilities
// ---------------------------------------------------------------------------

/// RAII wrapper around a Win32 registry key handle (`HKEY`).
pub(crate) struct HKeyGuard(pub HKEY);

impl HKeyGuard {
    #[inline]
    pub fn raw(&self) -> HKEY {
        self.0
    }
}

impl Drop for HKeyGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() && !self.0.0.is_null() {
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }
}

/// RAII wrapper around a Win32 Service Control Manager handle (`SC_HANDLE`).
pub(crate) struct ScHandleGuard(pub SC_HANDLE);

impl ScHandleGuard {
    #[inline]
    pub fn raw(&self) -> SC_HANDLE {
        self.0
    }
}

impl Drop for ScHandleGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() && !self.0.0.is_null() {
            unsafe {
                let _ = CloseServiceHandle(self.0);
            }
        }
    }
}

/// RAII wrapper around a generic Win32 kernel `HANDLE`.
pub(crate) struct HandleGuard(pub HANDLE);

impl HandleGuard {
    #[inline]
    pub fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for HandleGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() && !self.0.0.is_null() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

/// Encodes a Rust string slice as a NUL-terminated UTF-16 vector for Win32 W-APIs.
pub(crate) fn to_wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

/// Expands `%VAR%` Windows environment variables in a path or command string.
pub(crate) fn expand_env_vars(input: &str) -> String {
    if !input.contains('%') {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '%'
            && let Some(end_rel) = chars[i + 1..].iter().position(|&c| c == '%')
        {
            let var_name: String = chars[i + 1..i + 1 + end_rel].iter().collect();
            if !var_name.is_empty()
                && let Ok(val) = std::env::var(&var_name)
            {
                out.push_str(&val);
                i = i + 1 + end_rel + 1;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

// ---------------------------------------------------------------------------
// Path Normalization & Safety Guardrails
// ---------------------------------------------------------------------------

const SHARED_CONTAINER_NAMES: &[&str] = &[
    "windows",
    "program files",
    "program files (x86)",
    "programdata",
    "appdata",
    "roaming",
    "local",
    "locallow",
    "users",
    "public",
    "common files",
    "windowsapps",
    "desktop",
    "documents",
    "downloads",
    "temp",
    "microsoft",
    "adobe",
    "google",
    "tencent",
    "valve",
    "steam",
    "steamapps",
    "common",
    "nvidia corporation",
    "intel",
    "amd",
];

const CRITICAL_ROOT_SUBDIRS: &[&str] = &[
    "recovery",
    "boot",
    "$recycle.bin",
    "system volume information",
];

/// Normalizes a Windows path string: trims quotes/whitespace, strips `\\?\` prefix,
/// converts `/` to `\`, resolves `.` and `..` segments lexically, and strips trailing `\`
/// except on drive roots (e.g. `C:\`).
pub fn normalize_win_path(p: &str) -> String {
    let mut s = p.trim().trim_matches('"').trim_matches('\'').trim().to_string();
    if s.is_empty() {
        return String::new();
    }

    s = s.replace('/', "\\");

    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        s = format!(r"\\{rest}");
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        s = rest.to_string();
    } else if let Some(rest) = s.strip_prefix(r"\??\") {
        s = rest.to_string();
    }

    let is_unc = s.starts_with(r"\\");
    let body = if is_unc {
        s.trim_start_matches('\\')
    } else {
        s.as_str()
    };

    let mut drive_prefix: Option<String> = None;
    let mut segments: Vec<&str> = Vec::new();
    let raw_parts: Vec<&str> = body.split('\\').filter(|part| !part.is_empty()).collect();

    let mut start_idx = 0usize;
    if !is_unc
        && let Some(first) = raw_parts.first()
        && first.len() == 2
        && first.as_bytes()[0].is_ascii_alphabetic()
        && first.as_bytes()[1] == b':'
    {
        let drive_upper = first.as_bytes()[0].to_ascii_uppercase() as char;
        drive_prefix = Some(format!("{drive_upper}:"));
        start_idx = 1;
    }

    let min_pop_len = if is_unc { 2 } else { 0 };
    for &part in &raw_parts[start_idx..] {
        match part {
            "." => {}
            ".." => {
                if segments.len() > min_pop_len {
                    segments.pop();
                }
            }
            _ => segments.push(part),
        }
    }

    if let Some(drive) = drive_prefix {
        if segments.is_empty() {
            format!("{drive}\\")
        } else {
            format!("{drive}\\{}", segments.join("\\"))
        }
    } else if is_unc {
        if segments.is_empty() {
            String::new()
        } else {
            format!("\\\\{}", segments.join("\\"))
        }
    } else {
        segments.join("\\")
    }
}

/// Lowercased normalized Windows path key for case-insensitive comparisons.
pub(crate) fn normalize_win_path_key(p: &str) -> String {
    normalize_win_path(p).to_ascii_lowercase()
}

/// Returns `true` if `candidate` equals `base` or is a strict descendant of `base`
/// (case-insensitive, segment-boundary safe).
pub(crate) fn is_same_or_under(candidate: &str, base: &str) -> bool {
    let c = normalize_win_path_key(candidate);
    let b = normalize_win_path_key(base);
    if c.is_empty() || b.is_empty() {
        return false;
    }
    if c == b {
        return true;
    }
    let b_trimmed = b.trim_end_matches('\\');
    if b_trimmed.is_empty() {
        return false;
    }
    c.len() > b_trimmed.len()
        && c.starts_with(b_trimmed)
        && c.as_bytes()[b_trimmed.len()] == b'\\'
}

/// Counts normalized path segments (`C:\` = 1, `C:\Foo` = 2, `C:\Program Files\MyApp` = 3).
pub(crate) fn normalized_path_depth(norm: &str) -> usize {
    if norm.is_empty() {
        return 0;
    }
    let stripped = norm.trim_start_matches('\\').trim_end_matches('\\');
    if stripped.is_empty() {
        return 0;
    }
    stripped.split('\\').filter(|s| !s.is_empty()).count()
}

/// Returns the directory containing the currently running DeskPilot executable.
pub fn deskpilot_self_dir() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
}

pub(crate) fn windows_dir_normalized() -> String {
    let raw = std::env::var("WINDIR")
        .or_else(|_| std::env::var("SystemRoot"))
        .unwrap_or_else(|_| r"C:\Windows".to_string());
    normalize_win_path(&raw)
}

fn system_drive_prefix() -> String {
    let raw = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".to_string());
    let trimmed = raw.trim().trim_end_matches('\\');
    if trimmed.len() == 2 && trimmed.as_bytes()[1] == b':' {
        trimmed.to_ascii_uppercase()
    } else {
        "C:".to_string()
    }
}

/// Returns `true` if `path` is a critical Windows system location or overlaps DeskPilot's
/// own installation directory (exact, child, or ancestor). Fails closed on empty paths.
pub fn is_critical_system_path(path: &Path) -> bool {
    let norm = normalize_win_path(&path.to_string_lossy());
    if norm.is_empty() {
        return true;
    }
    let key = norm.to_ascii_lowercase();

    // Block drive roots (`C:\`, `D:\`) and UNC share roots (`\\server\share`).
    if norm.len() == 3 && norm.as_bytes()[1] == b':' && norm.as_bytes()[2] == b'\\' {
        return true;
    }
    if norm.starts_with(r"\\") && normalized_path_depth(&norm) <= 2 {
        return true;
    }

    // Block %WINDIR% and all descendants.
    let windir = windows_dir_normalized();
    if is_same_or_under(&key, &windir) || is_same_or_under(&key, r"c:\windows") {
        return true;
    }

    // Block Recovery / Boot / $Recycle.Bin / System Volume Information on any drive.
    if norm.len() >= 4 && norm.as_bytes()[1] == b':' && norm.as_bytes()[2] == b'\\' {
        let after_drive = &key[3..];
        let first_seg = after_drive.split('\\').next().unwrap_or("");
        if CRITICAL_ROOT_SUBDIRS.contains(&first_seg) {
            return true;
        }
    }

    // Block DeskPilot's own executable directory (exact, child, or ancestor).
    if let Some(self_dir) = deskpilot_self_dir() {
        let self_norm = normalize_win_path(&self_dir.to_string_lossy());
        if !self_norm.is_empty()
            && (is_same_or_under(&key, &self_norm) || is_same_or_under(&self_norm, &key))
        {
            return true;
        }
    }

    // Exact matches on top-level system containers.
    let sys_drive = system_drive_prefix().to_ascii_lowercase();
    let mut exact_protected: Vec<String> = vec![
        format!("{sys_drive}\\program files"),
        format!("{sys_drive}\\program files (x86)"),
        format!("{sys_drive}\\programdata"),
        format!("{sys_drive}\\users"),
        r"c:\program files".to_string(),
        r"c:\program files (x86)".to_string(),
        r"c:\programdata".to_string(),
        r"c:\users".to_string(),
    ];

    for env_key in [
        "ProgramFiles",
        "ProgramFiles(x86)",
        "ProgramW6432",
        "ProgramData",
        "USERPROFILE",
    ] {
        if let Ok(val) = std::env::var(env_key) {
            let n = normalize_win_path_key(&val);
            if !n.is_empty() {
                exact_protected.push(n);
            }
        }
    }

    // Also block exact `<any_drive>:\Program Files`, `<any_drive>:\Program Files (x86)`,
    // `<any_drive>:\ProgramData`, `<any_drive>:\Users`.
    if norm.len() >= 4 && norm.as_bytes()[1] == b':' && norm.as_bytes()[2] == b'\\' {
        let tail = &key[3..];
        if matches!(
            tail,
            "program files" | "program files (x86)" | "programdata" | "users"
        ) {
            return true;
        }
    }

    exact_protected.iter().any(|p| p == &key)
}

/// Returns `true` if `path` is a shared system/vendor container directory that must never be
/// deleted or treated as a single application's exclusive install directory.
pub fn is_shared_container_dir(path: &Path) -> bool {
    let norm = normalize_win_path(&path.to_string_lossy());
    if norm.is_empty() || normalized_path_depth(&norm) <= 1 {
        return true;
    }

    let key = norm.to_ascii_lowercase();

    // Anything under %WINDIR% is never a safe container.
    let windir = windows_dir_normalized();
    if is_same_or_under(&key, &windir) || is_same_or_under(&key, r"c:\windows") {
        return true;
    }

    // Check known environment-defined shared roots exactly.
    for env_key in [
        "ProgramFiles",
        "ProgramFiles(x86)",
        "ProgramW6432",
        "ProgramData",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "TEMP",
        "TMP",
        "PUBLIC",
    ] {
        if let Ok(val) = std::env::var(env_key) {
            let n = normalize_win_path_key(&val);
            if !n.is_empty() && n == key {
                return true;
            }
        }
    }

    // Check final leaf segment against the shared container denylist.
    let leaf = key
        .trim_end_matches('\\')
        .rsplit('\\')
        .next()
        .unwrap_or("");
    if SHARED_CONTAINER_NAMES.contains(&leaf) {
        return true;
    }

    false
}

/// Returns `true` only when `path` is neither a critical system path nor a shared container
/// directory and has at least 3 path segments (e.g. `C:\Program Files\MyApp`).
pub fn is_safe_removable_dir(path: &Path) -> bool {
    let norm = normalize_win_path(&path.to_string_lossy());
    if norm.is_empty() || normalized_path_depth(&norm) < 3 {
        return false;
    }
    !is_critical_system_path(path) && !is_shared_container_dir(path)
}

/// Computes directory size, file count, and truncation flag using `deskpilot_scan::scan_dir_stats_impl`.
pub fn compute_dir_size_fast(dir: &Path, max_files: u64, timeout_ms: u32) -> (u64, u64, bool) {
    let dir_str = dir.to_string_lossy();
    match deskpilot_scan::scan_dir_stats_impl(&dir_str, -1, max_files, timeout_ms) {
        Some(stats) => (stats.total_bytes, stats.file_count, stats.truncated != 0),
        None => (0, 0, false),
    }
}

/// Returns `true` if the current process token is elevated (running as Administrator).
pub fn is_running_as_administrator() -> bool {
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let guard = HandleGuard(token);
        let mut elevation = TOKEN_ELEVATION::default();
        let mut ret_len = 0u32;
        let ok = GetTokenInformation(
            guard.raw(),
            TokenElevation,
            Some((&mut elevation as *mut TOKEN_ELEVATION).cast()),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut ret_len,
        );
        ok.is_ok() && elevation.TokenIsElevated != 0
    }
}

// ---------------------------------------------------------------------------
// Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_win_path_handles_prefixes_slashes_and_dotdot() {
        assert_eq!(normalize_win_path(r"  C:/Program Files/MyApp/  "), r"C:\Program Files\MyApp");
        assert_eq!(normalize_win_path(r#"\\?\C:\Windows\System32\"#), r"C:\Windows\System32");
        assert_eq!(normalize_win_path(r"c:\"), r"C:\");
        assert_eq!(
            normalize_win_path(r"C:\Temp\..\Windows\System32"),
            r"C:\Windows\System32"
        );
        assert_eq!(
            normalize_win_path(r"\\?\UNC\server\share\dir\"),
            r"\\server\share\dir"
        );
    }

    #[test]
    fn critical_system_paths_are_blocked() {
        assert!(is_critical_system_path(Path::new("")));
        assert!(is_critical_system_path(Path::new(r"C:\")));
        assert!(is_critical_system_path(Path::new(r"D:\")));
        assert!(is_critical_system_path(Path::new(r"C:\Windows")));
        assert!(is_critical_system_path(Path::new(r"C:\Windows\System32\cmd.exe")));
        assert!(is_critical_system_path(Path::new(r"C:\Recovery")));
        assert!(is_critical_system_path(Path::new(r"D:\$Recycle.Bin\S-1-5-21")));
        assert!(is_critical_system_path(Path::new(r"C:\System Volume Information")));
        assert!(is_critical_system_path(Path::new(r"C:\Boot\BCD")));
        assert!(is_critical_system_path(Path::new(r"C:\Program Files")));
        assert!(is_critical_system_path(Path::new(r"C:\Program Files (x86)")));
        assert!(is_critical_system_path(Path::new(r"C:\ProgramData")));
        assert!(is_critical_system_path(Path::new(r"C:\Users")));

        // DeskPilot self dir and its parent/child must be blocked.
        if let Some(self_dir) = deskpilot_self_dir() {
            assert!(is_critical_system_path(&self_dir));
            assert!(is_critical_system_path(&self_dir.join("child")));
            if let Some(parent) = self_dir.parent() {
                assert!(is_critical_system_path(parent));
            }
        }

        // Normal application dir is not critical.
        assert!(!is_critical_system_path(Path::new(
            r"C:\Program Files\AcmeWidget"
        )));
    }

    #[test]
    fn shared_container_and_safe_removable_dir_rules() {
        for blocked in [
            r"C:\",
            r"C:\Windows",
            r"C:\Program Files",
            r"C:\Program Files (x86)",
            r"C:\ProgramData",
            r"C:\Users\Admin\AppData",
            r"C:\Users\Admin\AppData\Roaming",
            r"C:\Users\Admin\AppData\Local",
            r"C:\Users\Admin\AppData\LocalLow",
            r"C:\Users\Public",
            r"C:\Program Files\Common Files",
            r"C:\Program Files\WindowsApps",
            r"C:\Users\Admin\Desktop",
            r"C:\Users\Admin\Documents",
            r"C:\Users\Admin\Downloads",
            r"C:\Users\Admin\AppData\Local\Temp",
            r"C:\Program Files\Microsoft",
            r"C:\Program Files\Adobe",
            r"C:\Program Files\Google",
            r"C:\Program Files\Tencent",
            r"C:\Program Files (x86)\Steam\steamapps\common",
            r"C:\Program Files\NVIDIA Corporation",
            r"C:\Program Files\Intel",
            r"C:\Program Files\AMD",
        ] {
            let p = Path::new(blocked);
            assert!(
                is_shared_container_dir(p),
                "expected shared container dir to be blocked: {blocked}"
            );
            assert!(
                !is_safe_removable_dir(p),
                "expected shared container dir not to be safe removable: {blocked}"
            );
        }

        // Depth < 3 is blocked even if not a named shared container.
        assert!(!is_safe_removable_dir(Path::new(r"D:\AcmeApp")));

        // Depth >= 3 and non-container app dirs are safe removable.
        assert!(is_safe_removable_dir(Path::new(
            r"C:\Program Files\AcmeWidget"
        )));
        assert!(is_safe_removable_dir(Path::new(
            r"D:\Apps\AcmeWidget"
        )));
        assert!(is_safe_removable_dir(Path::new(
            r"C:\Program Files (x86)\Steam\steamapps\common\MyIndieGame"
        )));
    }

    #[test]
    fn software_move_record_serializes_pascal_case() {
        let rec = SoftwareMoveRecord {
            id: "move-1".to_string(),
            app_id: "HKLM:Acme".to_string(),
            app_name: "Acme Studio".to_string(),
            publisher: "Acme".to_string(),
            display_icon: r"C:\Apps\Acme\acme.exe".to_string(),
            source_dir: r"C:\Program Files\Acme".to_string(),
            target_dir: r"D:\DeskPilotMoves\Acme".to_string(),
            size_bytes: 1024,
            file_count: 12,
            moved_at_utc: "2026-12-30T13:00:00Z".to_string(),
            junction_healthy: true,
        };
        let json = serde_json::to_string(&rec).expect("serialize SoftwareMoveRecord");
        assert!(json.contains("\"Id\":\"move-1\""));
        assert!(json.contains("\"AppId\":\"HKLM:Acme\""));
        assert!(json.contains("\"AppName\":\"Acme Studio\""));
        assert!(json.contains("\"JunctionHealthy\":true"));
        let roundtrip: SoftwareMoveRecord =
            serde_json::from_str(&json).expect("deserialize SoftwareMoveRecord");
        assert_eq!(roundtrip, rec);
    }
}
