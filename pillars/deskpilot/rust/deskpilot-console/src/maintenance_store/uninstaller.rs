//! Deep application uninstaller, ghost entry detector, official/silent runner with
//! Toolhelp32 descendant wait, 6-category leftover scanner, and reparse-point-safe
//! force-delete engine enforcing the anti-fake-delete redline.

use std::collections::{HashSet, VecDeque};
use std::ffi::OsString;
use std::fs;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use serde::Deserialize;
use windows::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS,
    ERROR_PATH_NOT_FOUND, ERROR_SUCCESS, GetLastError, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
    WIN32_ERROR,
};
use windows::Win32::Storage::FileSystem::{
    DeleteFileW, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_READONLY,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAGS_AND_ATTRIBUTES, GetFileAttributesW,
    INVALID_FILE_ATTRIBUTES, MOVEFILE_DELAY_UNTIL_REBOOT, MoveFileExW, RemoveDirectoryW,
    SetFileAttributesW,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_ENUMERATE_SUB_KEYS, KEY_QUERY_VALUE, KEY_READ,
    KEY_SET_VALUE, KEY_WOW64_32KEY, KEY_WOW64_64KEY, REG_DWORD, REG_EXPAND_SZ, REG_SAM_FLAGS,
    REG_SZ, REG_VALUE_TYPE, RegDeleteTreeW, RegDeleteValueW, RegEnumKeyExW, RegEnumValueW,
    RegOpenKeyExW, RegQueryValueExW,
};
use windows::Win32::System::Services::{
    ChangeServiceConfigW, ControlService, DeleteService, ENUM_SERVICE_TYPE, OpenSCManagerW,
    OpenServiceW, SC_MANAGER_CONNECT, SERVICE_CHANGE_CONFIG, SERVICE_CONTROL_STOP,
    SERVICE_DISABLED, SERVICE_ERROR, SERVICE_NO_CHANGE, SERVICE_QUERY_STATUS, SERVICE_STATUS,
    SERVICE_STOP,
};
use windows::Win32::System::Threading::{
    CREATE_NO_WINDOW, CreateProcessW, OpenProcess, PROCESS_CREATION_FLAGS, PROCESS_INFORMATION,
    PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
    QueryFullProcessImageNameW, STARTUPINFOW, TerminateProcess, WaitForSingleObject,
};
use windows::Win32::UI::Shell::{SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};
use windows::Win32::UI::WindowsAndMessaging::{SW_HIDE, SW_SHOWNORMAL};
use windows::core::{PCWSTR, PWSTR};

use super::{
    CleanupExecutionSummary, HKeyGuard, HandleGuard, InstalledAppInfo, LeftoverItem, LeftoverKind,
    ScHandleGuard, compute_dir_size_fast, deskpilot_self_dir, expand_env_vars,
    is_critical_system_path, is_safe_removable_dir, is_same_or_under, is_shared_container_dir,
    normalize_win_path, to_wide_null, windows_dir_normalized,
};

const CREATE_NO_WINDOW_FLAG: u32 = 0x0800_0000;
const DELETE_ACCESS_MASK: u32 = 0x0001_0000;
const TWO_GIB: u64 = 2 * 1024 * 1024 * 1024;
const UNINSTALL_WAIT_TIMEOUT: Duration = Duration::from_secs(180);

const UNINSTALL_SUBKEY_64: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall";
const UNINSTALL_SUBKEY_32: &str =
    r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall";
const SERVICES_SUBKEY: &str = r"SYSTEM\CurrentControlSet\Services";
const RUN_SUBKEY_64: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Run";
const RUN_SUBKEY_32: &str = r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Run";

const SYSTEM_HOST_EXES: &[&str] = &[
    "msiexec",
    "msiexec.exe",
    "rundll32",
    "rundll32.exe",
    "cmd",
    "cmd.exe",
    "powershell",
    "powershell.exe",
    "wscript",
    "wscript.exe",
    "cscript",
    "cscript.exe",
    "control",
    "control.exe",
];

const GENERIC_WALKUP_SUBDIRS: &[&str] = &[
    "bin",
    "bin64",
    "bin32",
    "x64",
    "x86",
    "win64",
    "win32",
    "app",
    "apps",
    "uninstall",
    "uninst",
    "uninstaller",
    "setup",
    "installer",
    "current",
    "latest",
    "resources",
    "lib",
    "data",
    "runtime",
    "application",
    "program",
    "client",
    "launcher",
];

const UNSAFE_CANDIDATE_TOKENS: &[&str] = &[
    "temp",
    "data",
    "bin",
    "common",
    "microsoft",
    "windows",
    "system",
    "client",
    "server",
    "setup",
    "update",
    "install",
    "program",
    "software",
    "files",
    "tools",
    "app",
    "apps",
    "game",
    "games",
    "user",
    "users",
    "default",
    "public",
    "shared",
    "cache",
    "logs",
    "config",
    "local",
    "roaming",
    "programdata",
    "desktop",
    "documents",
    "downloads",
    "uninstall",
    "installer",
    "launcher",
    "runtime",
    "driver",
    "drivers",
    "service",
    "services",
    "core",
    "base",
    "main",
    "help",
    "docs",
    "media",
    "audio",
    "video",
    "image",
    "images",
    "icons",
    "theme",
    "themes",
    "plugin",
    "plugins",
    "module",
    "modules",
    "package",
    "packages",
    "version",
    "release",
    "stable",
    "beta",
    "alpha",
    "preview",
    "home",
    "studio",
    "edition",
    "corp",
    "corporation",
    "technologies",
    "technology",
    "solutions",
    "interactive",
    "entertainment",
    "international",
    "foundation",
    "project",
    "group",
    "labs",
    "team",
    "official",
    "portable",
    "x64",
    "x86",
    "win64",
    "win32",
    "64bit",
    "32bit",
];

// ---------------------------------------------------------------------------
// Win32 Registry Helpers (RAII)
// ---------------------------------------------------------------------------

fn reg_open_key(root: HKEY, subkey: &str, sam: REG_SAM_FLAGS) -> Result<HKeyGuard, WIN32_ERROR> {
    let wide = to_wide_null(subkey);
    let mut handle = HKEY::default();
    let status = unsafe { RegOpenKeyExW(root, PCWSTR(wide.as_ptr()), Some(0), sam, &mut handle) };
    if status == ERROR_SUCCESS {
        Ok(HKeyGuard(handle))
    } else {
        Err(status)
    }
}

fn reg_enum_subkeys(key: HKEY) -> Vec<String> {
    let mut out = Vec::new();
    let mut idx = 0u32;
    let mut buf = [0u16; 512];
    loop {
        let mut len = buf.len() as u32;
        let status = unsafe {
            RegEnumKeyExW(
                key,
                idx,
                Some(PWSTR(buf.as_mut_ptr())),
                &mut len,
                None,
                None,
                None,
                None,
            )
        };
        if status == ERROR_NO_MORE_ITEMS {
            break;
        }
        if status == ERROR_SUCCESS {
            let name = OsString::from_wide(&buf[..len as usize])
                .to_string_lossy()
                .into_owned();
            if !name.is_empty() {
                out.push(name);
            }
        }
        idx += 1;
        if idx > 50_000 {
            break;
        }
    }
    out
}

fn reg_read_string(key: HKEY, value_name: &str) -> Option<String> {
    let wide_name = to_wide_null(value_name);
    let mut reg_type = REG_VALUE_TYPE::default();
    let mut byte_len = 0u32;
    let st1 = unsafe {
        RegQueryValueExW(
            key,
            PCWSTR(wide_name.as_ptr()),
            None,
            Some(&mut reg_type),
            None,
            Some(&mut byte_len),
        )
    };
    if st1 != ERROR_SUCCESS && st1 != ERROR_MORE_DATA {
        return None;
    }
    if reg_type != REG_SZ && reg_type != REG_EXPAND_SZ {
        return None;
    }
    if byte_len == 0 {
        return Some(String::new());
    }
    let u16_len = (byte_len as usize).div_ceil(2) + 1;
    let mut buf = vec![0u16; u16_len];
    let mut actual_bytes = (buf.len() * 2) as u32;
    let st2 = unsafe {
        RegQueryValueExW(
            key,
            PCWSTR(wide_name.as_ptr()),
            None,
            Some(&mut reg_type),
            Some(buf.as_mut_ptr().cast::<u8>()),
            Some(&mut actual_bytes),
        )
    };
    if st2 != ERROR_SUCCESS {
        return None;
    }
    let valid_u16 = (actual_bytes as usize / 2).min(buf.len());
    let slice = &buf[..valid_u16];
    let trimmed_len = slice
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(slice.len());
    let raw = OsString::from_wide(&slice[..trimmed_len])
        .to_string_lossy()
        .into_owned();
    if reg_type == REG_EXPAND_SZ {
        Some(expand_env_vars(&raw))
    } else {
        Some(raw)
    }
}

fn reg_read_dword(key: HKEY, value_name: &str) -> Option<u32> {
    let wide_name = to_wide_null(value_name);
    let mut reg_type = REG_VALUE_TYPE::default();
    let mut val = 0u32;
    let mut byte_len = std::mem::size_of::<u32>() as u32;
    let st = unsafe {
        RegQueryValueExW(
            key,
            PCWSTR(wide_name.as_ptr()),
            None,
            Some(&mut reg_type),
            Some((&mut val as *mut u32).cast::<u8>()),
            Some(&mut byte_len),
        )
    };
    if st == ERROR_SUCCESS && reg_type == REG_DWORD {
        Some(val)
    } else {
        None
    }
}

fn reg_enum_string_values(key: HKEY) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut idx = 0u32;
    let mut name_buf = [0u16; 512];
    let mut data_buf = vec![0u8; 4096];
    loop {
        let mut name_len = name_buf.len() as u32;
        let mut data_len = data_buf.len() as u32;
        let mut reg_type = REG_VALUE_TYPE::default();
        let st = unsafe {
            RegEnumValueW(
                key,
                idx,
                Some(PWSTR(name_buf.as_mut_ptr())),
                &mut name_len,
                None,
                Some(&mut reg_type.0),
                Some(data_buf.as_mut_ptr()),
                Some(&mut data_len),
            )
        };
        if st == ERROR_NO_MORE_ITEMS {
            break;
        }
        if st == ERROR_MORE_DATA {
            data_buf.resize(data_len as usize + 4, 0);
            continue;
        }
        if st == ERROR_SUCCESS && (reg_type == REG_SZ || reg_type == REG_EXPAND_SZ) {
            let name = OsString::from_wide(&name_buf[..name_len as usize])
                .to_string_lossy()
                .into_owned();
            let u16_count = (data_len as usize) / 2;
            let mut wide_data = Vec::with_capacity(u16_count);
            for chunk in data_buf[..u16_count * 2].chunks_exact(2) {
                wide_data.push(u16::from_le_bytes([chunk[0], chunk[1]]));
            }
            let nul_pos = wide_data.iter().position(|&c| c == 0).unwrap_or(wide_data.len());
            let mut val = OsString::from_wide(&wide_data[..nul_pos])
                .to_string_lossy()
                .into_owned();
            if reg_type == REG_EXPAND_SZ {
                val = expand_env_vars(&val);
            }
            if !name.is_empty() {
                out.push((name, val));
            }
        }
        idx += 1;
        if idx > 10_000 {
            break;
        }
    }
    out
}

fn reg_delete_subkey_tree(
    root: HKEY,
    full_subkey: &str,
    wow64_flag: REG_SAM_FLAGS,
) -> Result<(), WIN32_ERROR> {
    let trimmed = full_subkey.trim().trim_matches('\\');
    if trimmed.is_empty() {
        return Err(ERROR_ACCESS_DENIED);
    }
    let (parent_path, leaf) = match trimmed.rsplit_once('\\') {
        Some((p, l)) if !p.is_empty() && !l.is_empty() => (p, l),
        _ => return Err(ERROR_ACCESS_DENIED),
    };
    let sam = KEY_ENUMERATE_SUB_KEYS
        | KEY_QUERY_VALUE
        | KEY_SET_VALUE
        | REG_SAM_FLAGS(DELETE_ACCESS_MASK)
        | wow64_flag;
    let parent = reg_open_key(root, parent_path, sam)?;
    let leaf_wide = to_wide_null(leaf);
    let st = unsafe { RegDeleteTreeW(parent.raw(), PCWSTR(leaf_wide.as_ptr())) };
    if st == ERROR_SUCCESS || st == ERROR_FILE_NOT_FOUND || st == ERROR_PATH_NOT_FOUND {
        Ok(())
    } else {
        Err(st)
    }
}

fn reg_delete_named_value(
    root: HKEY,
    subkey: &str,
    value_name: &str,
    wow64_flag: REG_SAM_FLAGS,
) -> Result<(), WIN32_ERROR> {
    let key = reg_open_key(root, subkey, KEY_SET_VALUE | wow64_flag)?;
    let val_wide = to_wide_null(value_name);
    let st = unsafe { RegDeleteValueW(key.raw(), PCWSTR(val_wide.as_ptr())) };
    if st == ERROR_SUCCESS || st == ERROR_FILE_NOT_FOUND {
        Ok(())
    } else {
        Err(st)
    }
}

fn hive_spec_for_uninstall(hive: &str) -> Option<(HKEY, &'static str, REG_SAM_FLAGS)> {
    match hive {
        "HKLM" => Some((HKEY_LOCAL_MACHINE, UNINSTALL_SUBKEY_64, KEY_WOW64_64KEY)),
        "HKLM32" => Some((HKEY_LOCAL_MACHINE, UNINSTALL_SUBKEY_32, KEY_WOW64_32KEY)),
        "HKCU" => Some((HKEY_CURRENT_USER, UNINSTALL_SUBKEY_64, REG_SAM_FLAGS(0))),
        _ => None,
    }
}

fn open_uninstall_root(hive: &str, base_sam: REG_SAM_FLAGS) -> Result<HKeyGuard, WIN32_ERROR> {
    let (root, subkey, wow) = hive_spec_for_uninstall(hive).ok_or(ERROR_FILE_NOT_FOUND)?;
    match reg_open_key(root, subkey, base_sam | wow) {
        Ok(guard) => Ok(guard),
        Err(e) if hive == "HKLM32" => {
            // Fallback for systems where WOW6432Node is opened via 32-bit view of standard path.
            reg_open_key(HKEY_LOCAL_MACHINE, UNINSTALL_SUBKEY_64, base_sam | KEY_WOW64_32KEY)
                .map_err(|_| e)
        }
        Err(e) => Err(e),
    }
}

// ---------------------------------------------------------------------------
// Command Parsing, Path Inference & Ghost Detection
// ---------------------------------------------------------------------------

fn format_install_date(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() == 8 && trimmed.bytes().all(|b| b.is_ascii_digit()) {
        format!("{}-{}-{}", &trimmed[0..4], &trimmed[4..6], &trimmed[6..8])
    } else {
        trimmed.to_string()
    }
}

/// Splits a Windows command string into `(executable, arguments)`.
pub(crate) fn split_command_and_args(cmd: &str) -> Option<(String, String)> {
    let expanded = expand_env_vars(cmd.trim());
    let s = expanded.trim();
    if s.is_empty() {
        return None;
    }

    if let Some(rest) = s.strip_prefix('"') {
        if let Some(end_q) = rest.find('"') {
            let exe = rest[..end_q].trim().to_string();
            let args = rest[end_q + 1..].trim().to_string();
            if !exe.is_empty() {
                return Some((exe, args));
            }
        }
    }

    // Unquoted path containing spaces: scan known executable extensions at token boundaries.
    let lower = s.to_ascii_lowercase();
    for ext in [".exe", ".msi", ".bat", ".cmd", ".com", ".vbs", ".msc"] {
        let mut search_from = 0usize;
        while let Some(pos) = lower[search_from..].find(ext) {
            let end = search_from + pos + ext.len();
            let at_boundary = end == s.len()
                || s.as_bytes()[end].is_ascii_whitespace()
                || s.as_bytes()[end] == b'"';
            if at_boundary {
                let exe = s[..end].trim().trim_matches('"').to_string();
                let args = s[end..].trim().to_string();
                if !exe.is_empty() {
                    return Some((exe, args));
                }
            }
            search_from = end;
        }
    }

    // Plain whitespace split fallback.
    let mut parts = s.splitn(2, char::is_whitespace);
    let exe = parts.next()?.trim().trim_matches('"').to_string();
    let args = parts.next().unwrap_or("").trim().to_string();
    if exe.is_empty() {
        None
    } else {
        Some((exe, args))
    }
}

fn strip_icon_index(display_icon: &str) -> String {
    let trimmed = expand_env_vars(display_icon.trim());
    let s = trimmed.trim();
    if s.is_empty() {
        return String::new();
    }
    if let Some(rest) = s.strip_prefix('"')
        && let Some(end_q) = rest.find('"')
    {
        return rest[..end_q].trim().to_string();
    }
    if let Some((path_part, idx_part)) = s.rsplit_once(',') {
        let idx = idx_part.trim();
        if !idx.is_empty()
            && idx
                .strip_prefix('-')
                .unwrap_or(idx)
                .bytes()
                .all(|b| b.is_ascii_digit())
        {
            return path_part.trim().trim_matches('"').to_string();
        }
    }
    s.trim_matches('"').to_string()
}

fn is_rooted_win_path(p: &str) -> bool {
    let bytes = p.as_bytes();
    (bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'\\')
        || p.starts_with(r"\\")
}

fn is_generic_or_version_subdir(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    if GENERIC_WALKUP_SUBDIRS.contains(&lower.as_str()) {
        return true;
    }
    if let Some(rest) = lower.strip_prefix("app-")
        && rest.bytes().next().is_some_and(|b| b.is_ascii_digit())
    {
        return true;
    }
    if let Some(rest) = lower.strip_prefix('v')
        && rest.bytes().next().is_some_and(|b| b.is_ascii_digit())
        && rest
            .bytes()
            .all(|b| b.is_ascii_digit() || b == b'.' || b == b'-' || b == b'_')
    {
        return true;
    }
    lower.bytes().any(|b| b.is_ascii_digit())
        && lower
            .bytes()
            .all(|b| b.is_ascii_digit() || b == b'.' || b == b'-' || b == b'_')
}

fn walk_up_generic_subdirs(start_dir: &Path) -> Option<String> {
    let norm = normalize_win_path(&start_dir.to_string_lossy());
    if norm.is_empty() {
        return None;
    }
    let windir = windows_dir_normalized();
    let mut cur = PathBuf::from(&norm);
    for _ in 0..3 {
        let leaf = cur
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if !is_generic_or_version_subdir(&leaf) {
            break;
        }
        let Some(parent) = cur.parent() else {
            break;
        };
        if is_critical_system_path(parent) || is_shared_container_dir(parent) {
            break;
        }
        cur = parent.to_path_buf();
    }

    let final_norm = normalize_win_path(&cur.to_string_lossy());
    if final_norm.is_empty()
        || is_same_or_under(&final_norm, &windir)
        || is_critical_system_path(Path::new(&final_norm))
        || is_shared_container_dir(Path::new(&final_norm))
    {
        return None;
    }
    if Path::new(&final_norm).is_dir() {
        Some(final_norm)
    } else {
        None
    }
}

/// Infers a safe, exclusive application installation directory from registry metadata,
/// walking up at most 3 generic/version subdirectories while rejecting `%WINDIR%` and
/// shared container directories.
pub fn infer_safe_app_directory(
    install_loc: &str,
    uninstall_str: &str,
    display_icon: &str,
) -> String {
    let mut candidates: Vec<PathBuf> = Vec::with_capacity(3);

    let loc_exp = normalize_win_path(&expand_env_vars(install_loc));
    if !loc_exp.is_empty() && is_rooted_win_path(&loc_exp) {
        let p = PathBuf::from(&loc_exp);
        if p.is_dir() {
            candidates.push(p);
        } else if let Some(parent) = p.parent()
            && parent.is_dir()
        {
            candidates.push(parent.to_path_buf());
        }
    }

    if let Some((exe, _)) = split_command_and_args(uninstall_str) {
        let exe_norm = normalize_win_path(&exe);
        let file_name = Path::new(&exe_norm)
            .file_name()
            .map(|n| n.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        if is_rooted_win_path(&exe_norm)
            && !SYSTEM_HOST_EXES.contains(&file_name.as_str())
            && let Some(parent) = Path::new(&exe_norm).parent()
        {
            candidates.push(parent.to_path_buf());
        }
    }

    let icon_path = normalize_win_path(&strip_icon_index(display_icon));
    if is_rooted_win_path(&icon_path)
        && let Some(parent) = Path::new(&icon_path).parent()
    {
        candidates.push(parent.to_path_buf());
    }

    for cand in candidates {
        if let Some(safe) = walk_up_generic_subdirs(&cand) {
            return safe;
        }
    }
    String::new()
}

/// Detects stale ("ghost") uninstall registry entries where the uninstaller executable is
/// missing and the installation directory is either absent or contains zero top-level `*.exe` files.
/// Never flags system host runners (`msiexec`, `rundll32`, `cmd`, `powershell`, etc.).
pub fn detect_ghost_uninstall_entry(uninstall_str: &str, install_loc: &str) -> (bool, String) {
    let Some((exe_raw, _)) = split_command_and_args(uninstall_str) else {
        return (false, String::new());
    };
    let exe_norm = normalize_win_path(&exe_raw);
    if !is_rooted_win_path(&exe_norm) {
        return (false, String::new());
    }

    let file_name = Path::new(&exe_norm)
        .file_name()
        .map(|n| n.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if SYSTEM_HOST_EXES.contains(&file_name.as_str()) {
        return (false, String::new());
    }

    let windir = windows_dir_normalized();
    if is_same_or_under(&exe_norm, &windir) {
        return (false, String::new());
    }

    if Path::new(&exe_norm).exists() {
        return (false, String::new());
    }

    let loc_norm = normalize_win_path(&expand_env_vars(install_loc));
    if loc_norm.is_empty() || !Path::new(&loc_norm).is_dir() {
        return (true, "卸载程序与安装目录均不存在".to_string());
    }

    let has_top_exe = fs::read_dir(&loc_norm)
        .ok()
        .map(|entries| {
            entries.flatten().any(|entry| {
                let path = entry.path();
                path.is_file()
                    && path
                        .extension()
                        .is_some_and(|ext| ext.to_string_lossy().eq_ignore_ascii_case("exe"))
            })
        })
        .unwrap_or(false);

    if !has_top_exe {
        return (true, "卸载程序缺失且安装目录无可执行文件".to_string());
    }

    (false, String::new())
}

// ---------------------------------------------------------------------------
// Installed App Scanner (Win32 Registry + Optional UWP)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct UwpAppxRaw {
    #[serde(rename = "Name", default)]
    name: String,
    #[serde(rename = "PackageFullName", default)]
    package_full_name: String,
    #[serde(rename = "Publisher", default)]
    publisher: String,
    #[serde(rename = "Version", default)]
    version: String,
    #[serde(rename = "InstallLocation", default)]
    install_location: String,
}

fn is_cancelled(cancel: Option<&AtomicBool>) -> bool {
    cancel.is_some_and(|flag| flag.load(Ordering::Relaxed))
}

fn scan_registry_uninstall_hive(
    hive_label: &str,
    seen: &mut HashSet<String>,
    out: &mut Vec<InstalledAppInfo>,
    cancel: Option<&AtomicBool>,
) {
    let Ok(root_guard) = open_uninstall_root(hive_label, KEY_READ) else {
        return;
    };
    let subkeys = reg_enum_subkeys(root_guard.raw());
    let (_, _, wow_flag) = match hive_spec_for_uninstall(hive_label) {
        Some(spec) => spec,
        None => return,
    };

    for subkey in subkeys {
        if is_cancelled(cancel) {
            return;
        }
        let Ok(app_key) = reg_open_key(root_guard.raw(), &subkey, KEY_READ | wow_flag) else {
            continue;
        };

        let display_name = reg_read_string(app_key.raw(), "DisplayName")
            .unwrap_or_default()
            .trim()
            .to_string();
        if display_name.is_empty() {
            continue;
        }

        if reg_read_dword(app_key.raw(), "SystemComponent") == Some(1) {
            continue;
        }

        let parent_key = reg_read_string(app_key.raw(), "ParentKeyName")
            .unwrap_or_default()
            .trim()
            .to_string();
        if !parent_key.is_empty() {
            continue;
        }

        let release_type = reg_read_string(app_key.raw(), "ReleaseType")
            .unwrap_or_default()
            .to_ascii_lowercase();
        if release_type.contains("update") || release_type.contains("hotfix") {
            continue;
        }

        let uninstall_string = reg_read_string(app_key.raw(), "UninstallString")
            .unwrap_or_default()
            .trim()
            .to_string();
        let quiet_uninstall_string = reg_read_string(app_key.raw(), "QuietUninstallString")
            .unwrap_or_default()
            .trim()
            .to_string();
        if uninstall_string.is_empty() && quiet_uninstall_string.is_empty() {
            continue;
        }

        let effective_uninstall = if !uninstall_string.is_empty() {
            &uninstall_string
        } else {
            &quiet_uninstall_string
        };
        let dedup_key = format!("{}|{}", display_name, effective_uninstall).to_ascii_lowercase();
        if !seen.insert(dedup_key) {
            continue;
        }

        let display_version = reg_read_string(app_key.raw(), "DisplayVersion")
            .unwrap_or_default()
            .trim()
            .to_string();
        let publisher = reg_read_string(app_key.raw(), "Publisher")
            .unwrap_or_default()
            .trim()
            .to_string();
        let install_location = reg_read_string(app_key.raw(), "InstallLocation")
            .unwrap_or_default()
            .trim()
            .to_string();
        let display_icon = reg_read_string(app_key.raw(), "DisplayIcon")
            .unwrap_or_default()
            .trim()
            .to_string();
        let install_date = format_install_date(
            &reg_read_string(app_key.raw(), "InstallDate").unwrap_or_default(),
        );
        let estimated_size_bytes = reg_read_dword(app_key.raw(), "EstimatedSize")
            .map(|kb| (kb as u64).saturating_mul(1024))
            .unwrap_or(0);

        let inferred_install_dir =
            infer_safe_app_directory(&install_location, effective_uninstall, &display_icon);
        let has_install_dir =
            !inferred_install_dir.is_empty() && Path::new(&inferred_install_dir).is_dir();

        let dir_for_ghost = if !inferred_install_dir.is_empty() {
            &inferred_install_dir
        } else {
            &install_location
        };
        let (is_ghost, ghost_reason) =
            detect_ghost_uninstall_entry(effective_uninstall, dir_for_ghost);

        out.push(InstalledAppInfo {
            id: format!("{hive_label}:{subkey}"),
            display_name,
            display_version,
            publisher,
            install_location,
            inferred_install_dir,
            uninstall_string,
            quiet_uninstall_string,
            display_icon,
            install_date,
            estimated_size_bytes,
            registry_hive: hive_label.to_string(),
            registry_subkey: subkey,
            is_uwp: false,
            package_full_name: String::new(),
            is_ghost,
            ghost_reason,
            has_install_dir,
        });
    }
}

fn scan_uwp_apps(out: &mut Vec<InstalledAppInfo>, cancel: Option<&AtomicBool>) {
    if is_cancelled(cancel) {
        return;
    }
    let ps_cmd = "Get-AppxPackage | Where-Object { -not $_.IsFramework -and -not $_.NonRemovable -and $_.SignatureKind -eq 'Store' } | Select-Object Name,PackageFullName,Publisher,Version,InstallLocation | ConvertTo-Json -Compress";
    let output = match Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", ps_cmd])
        .creation_flags(CREATE_NO_WINDOW_FLAG)
        .output()
    {
        Ok(o) if o.status.success() => o,
        _ => return,
    };

    if is_cancelled(cancel) {
        return;
    }
    let raw = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if raw.is_empty() {
        return;
    }

    let items: Vec<UwpAppxRaw> = if raw.starts_with('[') {
        serde_json::from_str(&raw).unwrap_or_default()
    } else if raw.starts_with('{') {
        serde_json::from_str::<UwpAppxRaw>(&raw)
            .map(|single| vec![single])
            .unwrap_or_default()
    } else {
        Vec::new()
    };

    for pkg in items {
        let full = pkg.package_full_name.trim().to_string();
        if full.is_empty() {
            continue;
        }
        let name = if pkg.name.trim().is_empty() {
            full.clone()
        } else {
            pkg.name.trim().to_string()
        };
        let loc = normalize_win_path(&pkg.install_location);
        let has_dir = !loc.is_empty() && Path::new(&loc).is_dir();

        out.push(InstalledAppInfo {
            id: format!("UWP:{full}"),
            display_name: name,
            display_version: pkg.version.trim().to_string(),
            publisher: pkg.publisher.trim().to_string(),
            install_location: loc.clone(),
            inferred_install_dir: loc,
            uninstall_string: String::new(),
            quiet_uninstall_string: String::new(),
            display_icon: String::new(),
            install_date: String::new(),
            estimated_size_bytes: 0,
            registry_hive: "UWP".to_string(),
            registry_subkey: full.clone(),
            is_uwp: true,
            package_full_name: full,
            is_ghost: false,
            ghost_reason: String::new(),
            has_install_dir: has_dir,
        });
    }
}

/// Scans installed Win32 applications across HKLM (64/32) and HKCU uninstall roots,
/// optionally including Microsoft Store UWP packages.
pub fn scan_installed_apps(
    include_uwp: bool,
    cancel: Option<&AtomicBool>,
) -> Vec<InstalledAppInfo> {
    let mut apps = Vec::new();
    let mut seen = HashSet::new();

    for hive in ["HKLM", "HKLM32", "HKCU"] {
        if is_cancelled(cancel) {
            break;
        }
        scan_registry_uninstall_hive(hive, &mut seen, &mut apps, cancel);
    }

    if include_uwp && !is_cancelled(cancel) {
        scan_uwp_apps(&mut apps, cancel);
    }

    apps.sort_by(|a, b| {
        a.display_name
            .to_ascii_lowercase()
            .cmp(&b.display_name.to_ascii_lowercase())
    });
    apps
}

// ---------------------------------------------------------------------------
// Official / Silent Uninstaller & Descendant Process Tree Wait
// ---------------------------------------------------------------------------

/// Transforms an MSI `msiexec` argument string for uninstall: rewrites `/I` or `-I` to `/X`,
/// and appends `/passive /norestart` in silent mode if no quiet/passive switch is present.
pub fn transform_msiexec_args(args: &str, silent: bool) -> String {
    let mut tokens: Vec<String> = args.split_whitespace().map(ToString::to_string).collect();
    for tok in &mut tokens {
        let lower = tok.to_ascii_lowercase();
        if lower == "/i" || lower == "-i" {
            *tok = "/X".to_string();
        } else if lower.starts_with("/i{") || lower.starts_with("-i{") {
            let suffix = &tok[2..];
            *tok = format!("/X{suffix}");
        }
    }

    if silent {
        let has_quiet = tokens.iter().any(|t| {
            let l = t.to_ascii_lowercase();
            l == "/qn"
                || l == "-qn"
                || l == "/quiet"
                || l == "-quiet"
                || l == "/passive"
                || l == "-passive"
                || l == "/qb"
                || l == "-qb"
                || l.starts_with("/qb")
                || l.starts_with("/qn")
        });
        if !has_quiet {
            tokens.push("/passive".to_string());
            tokens.push("/norestart".to_string());
        }
    }

    tokens.join(" ")
}

/// Builds `(executable, arguments)` for invoking a Win32 application's official uninstaller.
pub fn build_uninstall_command(
    app: &InstalledAppInfo,
    silent: bool,
) -> Result<(String, String), String> {
    let raw = if silent && !app.quiet_uninstall_string.trim().is_empty() {
        app.quiet_uninstall_string.trim()
    } else if !app.uninstall_string.trim().is_empty() {
        app.uninstall_string.trim()
    } else if !app.quiet_uninstall_string.trim().is_empty() {
        app.quiet_uninstall_string.trim()
    } else {
        return Err("未找到该应用的卸载命令".to_string());
    };

    let (exe, mut args) =
        split_command_and_args(raw).ok_or_else(|| format!("无法解析卸载命令: {raw}"))?;
    let exe_name = Path::new(&exe)
        .file_name()
        .map(|n| n.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if exe_name == "msiexec" || exe_name == "msiexec.exe" {
        args = transform_msiexec_args(&args, silent);
    }

    Ok((exe, args))
}

fn snapshot_process_parents() -> Vec<(u32, u32)> {
    let mut list = Vec::new();
    let snap = match unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) } {
        Ok(h) if h != INVALID_HANDLE_VALUE => HandleGuard(h),
        _ => return list,
    };
    let mut entry = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    if unsafe { Process32FirstW(snap.raw(), &mut entry) }.is_ok() {
        loop {
            list.push((entry.th32ProcessID, entry.th32ParentProcessID));
            if unsafe { Process32NextW(snap.raw(), &mut entry) }.is_err() {
                break;
            }
        }
    }
    list
}

fn wait_for_process_tree(root_handle: HandleGuard, root_pid: u32, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    let mut tracked: HashSet<u32> = HashSet::new();
    if root_pid != 0 {
        tracked.insert(root_pid);
    }

    let mut root_alive = true;
    while Instant::now() < deadline {
        if root_alive {
            let wait_res = unsafe { WaitForSingleObject(root_handle.raw(), 200) };
            if wait_res == WAIT_OBJECT_0 {
                root_alive = false;
            }
        } else {
            thread::sleep(Duration::from_millis(250));
        }

        let procs = snapshot_process_parents();
        let mut live_pids: HashSet<u32> = HashSet::with_capacity(procs.len());
        for &(pid, _) in &procs {
            live_pids.insert(pid);
        }

        // Propagate parent->child lineage into `tracked`.
        let mut grew = true;
        while grew {
            grew = false;
            for &(pid, ppid) in &procs {
                if pid != 0 && tracked.contains(&ppid) && tracked.insert(pid) {
                    grew = true;
                }
            }
        }

        // Remove exited PIDs from `tracked`.
        tracked.retain(|pid| live_pids.contains(pid));

        if !root_alive && tracked.is_empty() {
            break;
        }
    }
}

/// Runs the official (or silent) uninstaller for a Win32 or UWP application and waits up to
/// 180 seconds for the root uninstaller and any Toolhelp32 descendant processes to exit.
pub fn run_official_uninstaller(app: &InstalledAppInfo, silent: bool) -> Result<(), String> {
    if app.is_uwp {
        let pkg = app.package_full_name.trim();
        if pkg.is_empty() {
            return Err("UWP 应用缺少 PackageFullName".to_string());
        }
        let escaped = pkg.replace('\'', "''");
        let cmd = format!("Remove-AppxPackage -Package '{escaped}' -ErrorAction Stop");
        let output = Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", &cmd])
            .creation_flags(CREATE_NO_WINDOW_FLAG)
            .output()
            .map_err(|e| format!("启动 PowerShell 卸载 UWP 失败: {e}"))?;
        if output.status.success() {
            return Ok(());
        }
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(if stderr.is_empty() {
            format!("Remove-AppxPackage 退出码: {:?}", output.status.code())
        } else {
            stderr
        });
    }

    let (exe, args) = build_uninstall_command(app, silent)?;
    let exe_w = to_wide_null(&exe);
    let args_w = to_wide_null(&args);

    let mut sei = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpFile: PCWSTR(exe_w.as_ptr()),
        lpParameters: if args.is_empty() {
            PCWSTR::null()
        } else {
            PCWSTR(args_w.as_ptr())
        },
        nShow: if silent { SW_HIDE.0 } else { SW_SHOWNORMAL.0 },
        ..Default::default()
    };

    if unsafe { ShellExecuteExW(&mut sei) }.is_ok() {
        if !sei.hProcess.is_invalid() && !sei.hProcess.0.is_null() {
            let pid = unsafe { windows::Win32::System::Threading::GetProcessId(sei.hProcess) };
            let guard = HandleGuard(sei.hProcess);
            wait_for_process_tree(guard, pid, UNINSTALL_WAIT_TIMEOUT);
        }
        return Ok(());
    }

    // Fallback to CreateProcessW when ShellExecuteExW fails (e.g. non-shell command lines).
    let full_cmd = if args.is_empty() {
        format!("\"{exe}\"")
    } else {
        format!("\"{exe}\" {args}")
    };
    let mut cmd_wide = to_wide_null(&full_cmd);
    let si = STARTUPINFOW {
        cb: std::mem::size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
    let mut pi = PROCESS_INFORMATION::default();
    let flags = if silent {
        CREATE_NO_WINDOW
    } else {
        PROCESS_CREATION_FLAGS(0)
    };
    unsafe {
        CreateProcessW(
            PCWSTR::null(),
            Some(PWSTR(cmd_wide.as_mut_ptr())),
            None,
            None,
            false,
            flags,
            None,
            PCWSTR::null(),
            &si,
            &mut pi,
        )
    }
    .map_err(|e| format!("无法启动卸载程序 ({exe}): {e}"))?;

    let _thread_guard = HandleGuard(pi.hThread);
    let proc_guard = HandleGuard(pi.hProcess);
    wait_for_process_tree(proc_guard, pi.dwProcessId, UNINSTALL_WAIT_TIMEOUT);
    Ok(())
}

/// Checks whether the application is still registered on the system.
pub fn verify_app_still_present(app: &InstalledAppInfo) -> bool {
    if app.is_uwp {
        let pkg = app.package_full_name.trim();
        if pkg.is_empty() {
            return false;
        }
        let escaped = pkg.replace('\'', "''");
        let cmd = format!(
            "if (Get-AppxPackage | Where-Object {{ $_.PackageFullName -eq '{escaped}' }}) {{ 'YES' }}"
        );
        return Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", &cmd])
            .creation_flags(CREATE_NO_WINDOW_FLAG)
            .output()
            .ok()
            .is_some_and(|o| String::from_utf8_lossy(&o.stdout).contains("YES"));
    }

    if app.registry_subkey.trim().is_empty() {
        return false;
    }
    let Ok(root) = open_uninstall_root(&app.registry_hive, KEY_READ) else {
        return false;
    };
    let (_, _, wow) = match hive_spec_for_uninstall(&app.registry_hive) {
        Some(s) => s,
        None => return false,
    };
    reg_open_key(root.raw(), &app.registry_subkey, KEY_READ | wow).is_ok()
}

// ---------------------------------------------------------------------------
// Deep 6-Category Leftover Scanner
// ---------------------------------------------------------------------------

fn strip_version_and_arch_suffix(name: &str) -> String {
    let mut s = name.trim().to_string();
    // Strip trailing parentheticals like "(x64)", "(64-bit)", "(v1.2)".
    while s.ends_with(')') {
        if let Some(open) = s.rfind('(') {
            s = s[..open].trim().to_string();
        } else {
            break;
        }
    }
    // Strip trailing version tokens like "1.2.3", "v2.0", "2024".
    let mut parts: Vec<&str> = s.split_whitespace().collect();
    while let Some(&last) = parts.last() {
        if is_generic_or_version_subdir(last) {
            parts.pop();
        } else {
            break;
        }
    }
    parts.join(" ")
}

fn is_valid_candidate_token(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.chars().count() < 4 {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if UNSAFE_CANDIDATE_TOKENS.contains(&lower.as_str()) {
        return false;
    }
    if trimmed.bytes().all(|b| b.is_ascii_digit() || b == b'.' || b == b'-') {
        return false;
    }
    true
}

/// Extracts filtered candidate name tokens (`len >= 4`, excluding generic system/vendor words)
/// from an application's display name, inferred install directory name, and publisher.
pub fn extract_candidate_names(app: &InstalledAppInfo) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut push_cand = |raw: &str| {
        let cleaned = raw
            .trim()
            .trim_matches(|c: char| matches!(c, '"' | '\'' | '\\' | '/' | ':' | '*'));
        if !is_valid_candidate_token(cleaned) {
            return;
        }
        let key = cleaned.to_ascii_lowercase();
        if seen.insert(key) {
            out.push(cleaned.to_string());
        }
    };

    let base_name = strip_version_and_arch_suffix(&app.display_name);
    push_cand(&base_name);
    push_cand(&app.display_name);

    if !app.inferred_install_dir.is_empty()
        && let Some(leaf) = Path::new(&app.inferred_install_dir).file_name()
    {
        push_cand(&leaf.to_string_lossy());
    }

    for token in base_name.split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-') {
        push_cand(token);
    }

    // Include publisher only if it is distinctive (not in unsafe generic tokens and not Microsoft/etc.).
    let pub_clean = strip_version_and_arch_suffix(&app.publisher);
    if !pub_clean.is_empty()
        && !pub_clean.to_ascii_lowercase().contains("microsoft")
        && !pub_clean.to_ascii_lowercase().contains("google")
        && !pub_clean.to_ascii_lowercase().contains("adobe")
        && !pub_clean.to_ascii_lowercase().contains("intel")
        && !pub_clean.to_ascii_lowercase().contains("nvidia")
        && !pub_clean.to_ascii_lowercase().contains("tencent")
    {
        push_cand(&pub_clean);
    }

    out
}

fn count_top_level_subdirs(dir: &Path) -> usize {
    fs::read_dir(dir)
        .ok()
        .map(|it| it.flatten().filter(|e| e.path().is_dir()).count())
        .unwrap_or(0)
}

fn scan_service_leftovers(
    inferred_dir: &str,
    items: &mut Vec<LeftoverItem>,
    cancel: Option<&AtomicBool>,
) {
    if inferred_dir.is_empty() {
        return;
    }
    let Ok(services_root) = reg_open_key(
        HKEY_LOCAL_MACHINE,
        SERVICES_SUBKEY,
        KEY_READ | KEY_WOW64_64KEY,
    ) else {
        return;
    };
    let windir = windows_dir_normalized();
    for svc_name in reg_enum_subkeys(services_root.raw()) {
        if is_cancelled(cancel) {
            return;
        }
        let Ok(svc_key) = reg_open_key(
            services_root.raw(),
            &svc_name,
            KEY_READ | KEY_WOW64_64KEY,
        ) else {
            continue;
        };
        let Some(image_path) = reg_read_string(svc_key.raw(), "ImagePath") else {
            continue;
        };
        let Some((exe, _)) = split_command_and_args(&image_path) else {
            continue;
        };
        let exe_norm = normalize_win_path(&exe);
        if exe_norm.is_empty() || is_same_or_under(&exe_norm, &windir) {
            continue;
        }
        if is_same_or_under(&exe_norm, inferred_dir) {
            items.push(LeftoverItem {
                id: format!("svc:{svc_name}"),
                kind: LeftoverKind::Service,
                label: format!("系统服务 · {svc_name}"),
                path: svc_name,
                detail: image_path,
                size_bytes: 0,
                selected: true,
                is_main_install_dir: false,
                is_uninstall_registry_key: false,
            });
        }
    }
}

fn scan_appdata_leftovers(
    candidates: &[String],
    seen_dirs: &mut HashSet<String>,
    items: &mut Vec<LeftoverItem>,
    cancel: Option<&AtomicBool>,
) {
    let bases: Vec<(&str, PathBuf)> = [
        ("AppData\\Roaming", std::env::var_os("APPDATA")),
        ("AppData\\Local", std::env::var_os("LOCALAPPDATA")),
        ("ProgramData", std::env::var_os("ProgramData")),
    ]
    .into_iter()
    .filter_map(|(tag, val)| val.map(|v| (tag, PathBuf::from(v))))
    .collect();

    for (tag, base) in bases {
        for cand in candidates {
            if is_cancelled(cancel) {
                return;
            }
            let target = base.join(cand);
            if !target.is_dir() || !is_safe_removable_dir(&target) {
                continue;
            }
            let norm = normalize_win_path(&target.to_string_lossy());
            let key = norm.to_ascii_lowercase();
            if !seen_dirs.insert(key) {
                continue;
            }
            let (size_bytes, file_count, _) = compute_dir_size_fast(&target, 20_000, 600);
            items.push(LeftoverItem {
                id: format!("dir:{norm}"),
                kind: LeftoverKind::Dir,
                label: format!("{tag} · {cand}"),
                path: norm,
                detail: format!("{file_count} 个文件"),
                size_bytes,
                selected: true,
                is_main_install_dir: false,
                is_uninstall_registry_key: false,
            });
        }
    }
}

fn scan_shortcut_leftovers(
    inferred_dir: &str,
    candidates: &[String],
    items: &mut Vec<LeftoverItem>,
    cancel: Option<&AtomicBool>,
) {
    let mut roots: Vec<(PathBuf, usize)> = Vec::new();
    if let Some(d) = crate::desktop_scan::user_desktop_dir() {
        roots.push((d, 1));
    }
    if let Some(d) = crate::desktop_scan::public_desktop_dir() {
        roots.push((d, 1));
    }
    if let Some(appdata) = std::env::var_os("APPDATA") {
        roots.push((
            PathBuf::from(appdata)
                .join("Microsoft")
                .join("Windows")
                .join("Start Menu")
                .join("Programs"),
            2,
        ));
    }
    if let Some(progdata) = std::env::var_os("ProgramData") {
        roots.push((
            PathBuf::from(progdata)
                .join("Microsoft")
                .join("Windows")
                .join("Start Menu")
                .join("Programs"),
            2,
        ));
    }

    let cand_lowers: Vec<String> = candidates.iter().map(|c| c.to_ascii_lowercase()).collect();
    let mut seen_shortcuts: HashSet<String> = HashSet::new();

    for (root, max_depth) in roots {
        if !root.is_dir() {
            continue;
        }
        let mut queue: VecDeque<(PathBuf, usize)> = VecDeque::new();
        queue.push_back((root, 0));

        while let Some((dir, depth)) = queue.pop_front() {
            if is_cancelled(cancel) {
                return;
            }
            let Ok(entries) = fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    if depth < max_depth {
                        queue.push_back((path, depth + 1));
                    }
                    continue;
                }
                if !path
                    .extension()
                    .is_some_and(|e| e.to_string_lossy().eq_ignore_ascii_case("lnk"))
                {
                    continue;
                }

                let norm = normalize_win_path(&path.to_string_lossy());
                let key = norm.to_ascii_lowercase();
                if seen_shortcuts.contains(&key) {
                    continue;
                }

                let resolved = crate::desktop_scan::resolve_shortcut_target(&path);
                let target_matches = !inferred_dir.is_empty()
                    && resolved
                        .as_deref()
                        .is_some_and(|t| is_same_or_under(t, inferred_dir));

                let stem = path
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_ascii_lowercase())
                    .unwrap_or_default();
                let name_matches = !stem.is_empty()
                    && cand_lowers.iter().any(|c| {
                        stem == *c
                            || (c.chars().count() >= 5
                                && stem.split_whitespace().any(|w| w == c.as_str()))
                    });

                if target_matches || name_matches {
                    seen_shortcuts.insert(key);
                    let size_bytes = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                    let label_name = path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| norm.clone());
                    items.push(LeftoverItem {
                        id: format!("lnk:{norm}"),
                        kind: LeftoverKind::Shortcut,
                        label: format!("快捷方式 · {label_name}"),
                        path: norm,
                        detail: resolved.unwrap_or_default(),
                        size_bytes,
                        selected: true,
                        is_main_install_dir: false,
                        is_uninstall_registry_key: false,
                    });
                }
            }
        }
    }
}

fn scan_registry_leftovers(
    app: &InstalledAppInfo,
    candidates: &[String],
    items: &mut Vec<LeftoverItem>,
    cancel: Option<&AtomicBool>,
) {
    // 1. Uninstall registry key itself (if present).
    if !app.is_uwp && !app.registry_subkey.trim().is_empty() {
        if let Some((_, uninstall_root_path, _)) = hive_spec_for_uninstall(&app.registry_hive)
            && verify_app_still_present(app)
        {
            let kind = match app.registry_hive.as_str() {
                "HKLM" => LeftoverKind::RegHklm,
                "HKLM32" => LeftoverKind::RegHklm32,
                _ => LeftoverKind::RegHkcu,
            };
            let reg_path = format!(r"{uninstall_root_path}\{}", app.registry_subkey);
            items.push(LeftoverItem {
                id: format!("reg-uninstall:{}:{}", app.registry_hive, app.registry_subkey),
                kind,
                label: format!("卸载注册表项 · {}", app.display_name),
                path: reg_path,
                detail: app.registry_hive.clone(),
                size_bytes: 0,
                selected: true,
                is_main_install_dir: false,
                is_uninstall_registry_key: true,
            });
        }
    }

    // 2. HKCU\Software\<cand> and HKLM\SOFTWARE\<cand>
    // SAFETY RULE: candidate length >= 5 AND default selected = false!
    for cand in candidates {
        if is_cancelled(cancel) {
            return;
        }
        if cand.chars().count() < 5 {
            continue;
        }

        let hkcu_sub = format!(r"Software\{cand}");
        if reg_open_key(HKEY_CURRENT_USER, &hkcu_sub, KEY_READ).is_ok() {
            items.push(LeftoverItem {
                id: format!("reg-hkcu:{hkcu_sub}"),
                kind: LeftoverKind::RegHkcu,
                label: format!(r"注册表配置 · HKCU\{hkcu_sub}"),
                path: hkcu_sub,
                detail: "用户配置项（默认不勾选，请确认）".to_string(),
                size_bytes: 0,
                selected: false,
                is_main_install_dir: false,
                is_uninstall_registry_key: false,
            });
        }

        let hklm_sub = format!(r"SOFTWARE\{cand}");
        if reg_open_key(HKEY_LOCAL_MACHINE, &hklm_sub, KEY_READ | KEY_WOW64_64KEY).is_ok() {
            items.push(LeftoverItem {
                id: format!("reg-hklm:{hklm_sub}"),
                kind: LeftoverKind::RegHklm,
                label: format!(r"注册表配置 · HKLM\{hklm_sub}"),
                path: hklm_sub,
                detail: "系统配置项（默认不勾选，请确认）".to_string(),
                size_bytes: 0,
                selected: false,
                is_main_install_dir: false,
                is_uninstall_registry_key: false,
            });
        }
    }
}

fn scan_run_value_leftovers(
    inferred_dir: &str,
    candidates: &[String],
    items: &mut Vec<LeftoverItem>,
    cancel: Option<&AtomicBool>,
) {
    let cand_lowers: Vec<String> = candidates.iter().map(|c| c.to_ascii_lowercase()).collect();
    let run_roots: &[(&str, HKEY, &str, REG_SAM_FLAGS)] = &[
        ("HKCU", HKEY_CURRENT_USER, RUN_SUBKEY_64, REG_SAM_FLAGS(0)),
        ("HKLM", HKEY_LOCAL_MACHINE, RUN_SUBKEY_64, KEY_WOW64_64KEY),
        ("HKLM32", HKEY_LOCAL_MACHINE, RUN_SUBKEY_32, KEY_WOW64_32KEY),
    ];

    for &(hive_tag, root, subkey, wow) in run_roots {
        if is_cancelled(cancel) {
            return;
        }
        let Ok(key) = reg_open_key(root, subkey, KEY_READ | wow) else {
            continue;
        };
        for (val_name, val_data) in reg_enum_string_values(key.raw()) {
            let name_lower = val_name.to_ascii_lowercase();
            let exe_matches = !inferred_dir.is_empty()
                && split_command_and_args(&val_data)
                    .is_some_and(|(exe, _)| is_same_or_under(&exe, inferred_dir));
            let name_matches = cand_lowers.iter().any(|c| name_lower == *c);
            if exe_matches || name_matches {
                let path = format!("{hive_tag}\\{subkey}\\{val_name}");
                items.push(LeftoverItem {
                    id: format!("regrun:{path}"),
                    kind: LeftoverKind::RegRun,
                    label: format!("开机自启项 · {val_name}"),
                    path,
                    detail: val_data,
                    size_bytes: 0,
                    selected: true,
                    is_main_install_dir: false,
                    is_uninstall_registry_key: false,
                });
            }
        }
    }
}

/// Scans all 6 leftover categories for a given application.
pub fn scan_leftovers(
    app: &InstalledAppInfo,
    force_mode: bool,
    cancel: Option<&AtomicBool>,
) -> Vec<LeftoverItem> {
    let mut items = Vec::new();
    let mut seen_dirs: HashSet<String> = HashSet::new();
    let candidates = extract_candidate_names(app);

    // Category 1: Main install directory.
    if !app.inferred_install_dir.is_empty() {
        let dir = Path::new(&app.inferred_install_dir);
        if dir.is_dir() && is_safe_removable_dir(dir) {
            let norm = normalize_win_path(&app.inferred_install_dir);
            seen_dirs.insert(norm.to_ascii_lowercase());
            let (size_bytes, file_count, _) = compute_dir_size_fast(dir, 50_000, 1500);
            let subdirs = count_top_level_subdirs(dir);
            let still_present = !force_mode && verify_app_still_present(app);
            let default_selected = if force_mode {
                !is_shared_container_dir(dir)
            } else {
                !(size_bytes > TWO_GIB || subdirs > 12 || still_present)
            };

            let detail = if !default_selected && !force_mode {
                format!("{file_count} 个文件（体量较大或应用仍注册，默认不勾选）")
            } else {
                format!("{file_count} 个文件")
            };

            items.push(LeftoverItem {
                id: format!("main-dir:{norm}"),
                kind: LeftoverKind::Dir,
                label: format!("主安装目录 · {}", app.display_name),
                path: norm,
                detail,
                size_bytes,
                selected: default_selected,
                is_main_install_dir: true,
                is_uninstall_registry_key: false,
            });
        }
    }

    if is_cancelled(cancel) {
        return items;
    }

    // Category 2: Services under HKLM\SYSTEM\CurrentControlSet\Services.
    scan_service_leftovers(&app.inferred_install_dir, &mut items, cancel);

    // Category 3: AppData / LocalAppData / ProgramData candidate directories.
    scan_appdata_leftovers(&candidates, &mut seen_dirs, &mut items, cancel);

    // Category 4: Desktop & Start Menu shortcuts.
    scan_shortcut_leftovers(&app.inferred_install_dir, &candidates, &mut items, cancel);

    // Category 5: Registry uninstall key & HKCU/HKLM Software\<cand> keys.
    scan_registry_leftovers(app, &candidates, &mut items, cancel);

    // Category 6: HKCU / HKLM Run startup values.
    scan_run_value_leftovers(&app.inferred_install_dir, &candidates, &mut items, cancel);

    items
}

// ---------------------------------------------------------------------------
// Force Delete (Reparse-Point-Safe) & Service/Process Cleanup
// ---------------------------------------------------------------------------

/// Detailed outcome of a reparse-point-safe force delete operation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ForceDeleteOutcome {
    pub deleted_files: u64,
    pub deleted_bytes: u64,
    pub reboot_scheduled: usize,
    pub failed: usize,
    pub still_exists: bool,
    pub access_denied: bool,
}

fn schedule_delete_on_reboot(wide_path: &[u16]) -> bool {
    unsafe { MoveFileExW(PCWSTR(wide_path.as_ptr()), PCWSTR::null(), MOVEFILE_DELAY_UNTIL_REBOOT) }
        .is_ok()
}

fn clear_readonly_if_needed(wide_path: &[u16], attrs: u32) {
    if (attrs & FILE_ATTRIBUTE_READONLY.0) != 0 {
        let cleared = attrs & !FILE_ATTRIBUTE_READONLY.0;
        let target = if cleared == 0 {
            FILE_ATTRIBUTE_NORMAL
        } else {
            FILE_FLAGS_AND_ATTRIBUTES(cleared)
        };
        unsafe {
            let _ = SetFileAttributesW(PCWSTR(wide_path.as_ptr()), target);
        }
    }
}

fn force_delete_recursive(path: &Path, out: &mut ForceDeleteOutcome) {
    let wide = to_wide_null(&path.to_string_lossy());
    let attrs = unsafe { GetFileAttributesW(PCWSTR(wide.as_ptr())) };
    if attrs == INVALID_FILE_ATTRIBUTES {
        return;
    }

    let is_reparse = (attrs & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0;
    let is_dir = (attrs & FILE_ATTRIBUTE_DIRECTORY.0) != 0;

    // CRITICAL REPARSE-POINT SAFETY: NEVER recurse into junctions or symlinks!
    if is_reparse {
        clear_readonly_if_needed(&wide, attrs);
        let ok = if is_dir {
            unsafe { RemoveDirectoryW(PCWSTR(wide.as_ptr())) }.is_ok()
        } else {
            unsafe { DeleteFileW(PCWSTR(wide.as_ptr())) }.is_ok()
        };
        if ok {
            out.deleted_files += 1;
        } else {
            let err = unsafe { GetLastError() };
            if err == ERROR_ACCESS_DENIED {
                out.access_denied = true;
            }
            if schedule_delete_on_reboot(&wide) {
                out.reboot_scheduled += 1;
            } else {
                out.failed += 1;
            }
        }
        return;
    }

    if is_dir {
        if let Ok(entries) = fs::read_dir(path) {
            for entry in entries.flatten() {
                force_delete_recursive(&entry.path(), out);
            }
        }
        clear_readonly_if_needed(&wide, attrs);
        if unsafe { RemoveDirectoryW(PCWSTR(wide.as_ptr())) }.is_err() {
            let err = unsafe { GetLastError() };
            if err == ERROR_ACCESS_DENIED {
                out.access_denied = true;
            }
            if schedule_delete_on_reboot(&wide) {
                out.reboot_scheduled += 1;
            } else {
                out.failed += 1;
            }
        }
        return;
    }

    let file_len = fs::symlink_metadata(path).map(|m| m.len()).unwrap_or(0);
    clear_readonly_if_needed(&wide, attrs);
    if unsafe { DeleteFileW(PCWSTR(wide.as_ptr())) }.is_ok() {
        out.deleted_files += 1;
        out.deleted_bytes = out.deleted_bytes.saturating_add(file_len);
    } else {
        let err = unsafe { GetLastError() };
        if err == ERROR_ACCESS_DENIED {
            out.access_denied = true;
        }
        if schedule_delete_on_reboot(&wide) {
            out.reboot_scheduled += 1;
        } else {
            out.failed += 1;
        }
    }
}

/// Deletes a file or directory tree safely without ever traversing NTFS junctions or symlinks.
/// Locked entries are scheduled via `MoveFileExW(MOVEFILE_DELAY_UNTIL_REBOOT)`.
pub fn force_delete_path_tree(path: &Path) -> ForceDeleteOutcome {
    let mut out = ForceDeleteOutcome::default();
    let norm = normalize_win_path(&path.to_string_lossy());
    if norm.is_empty() || is_critical_system_path(Path::new(&norm)) {
        out.failed = 1;
        out.still_exists = path.exists();
        return out;
    }

    let wide = to_wide_null(&norm);
    let attrs = unsafe { GetFileAttributesW(PCWSTR(wide.as_ptr())) };
    if attrs == INVALID_FILE_ATTRIBUTES {
        out.still_exists = false;
        return out;
    }
    let is_dir = (attrs & FILE_ATTRIBUTE_DIRECTORY.0) != 0;
    let is_reparse = (attrs & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0;
    if is_dir && !is_reparse && !is_safe_removable_dir(Path::new(&norm)) {
        out.failed = 1;
        out.still_exists = true;
        return out;
    }

    force_delete_recursive(Path::new(&norm), &mut out);
    let post_attrs = unsafe { GetFileAttributesW(PCWSTR(wide.as_ptr())) };
    out.still_exists = post_attrs != INVALID_FILE_ATTRIBUTES;
    out
}

fn stop_disable_delete_service(service_name: &str) -> Result<(), WIN32_ERROR> {
    let scm_raw = unsafe { OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT) }
        .map_err(|_| unsafe { GetLastError() })?;
    let scm = ScHandleGuard(scm_raw);

    let svc_wide = to_wide_null(service_name);
    let desired = SERVICE_STOP | SERVICE_CHANGE_CONFIG | SERVICE_QUERY_STATUS | DELETE_ACCESS_MASK;
    let svc_raw = unsafe { OpenServiceW(scm.raw(), PCWSTR(svc_wide.as_ptr()), desired) }
        .map_err(|_| unsafe { GetLastError() })?;
    let svc = ScHandleGuard(svc_raw);

    let mut status = SERVICE_STATUS::default();
    let _ = unsafe { ControlService(svc.raw(), SERVICE_CONTROL_STOP, &mut status) };

    let _ = unsafe {
        ChangeServiceConfigW(
            svc.raw(),
            ENUM_SERVICE_TYPE(SERVICE_NO_CHANGE),
            SERVICE_DISABLED,
            SERVICE_ERROR(SERVICE_NO_CHANGE),
            PCWSTR::null(),
            PCWSTR::null(),
            None,
            PCWSTR::null(),
            PCWSTR::null(),
            PCWSTR::null(),
            PCWSTR::null(),
        )
    };

    unsafe { DeleteService(svc.raw()) }.map_err(|_| unsafe { GetLastError() })?;
    Ok(())
}

fn kill_processes_in_dirs(target_dirs: &[String]) -> usize {
    let safe_dirs: Vec<String> = target_dirs
        .iter()
        .filter(|d| is_safe_removable_dir(Path::new(d)))
        .map(|d| normalize_win_path(d))
        .collect();
    if safe_dirs.is_empty() {
        return 0;
    }

    let self_pid = std::process::id();
    let windir = windows_dir_normalized();
    let self_dir = deskpilot_self_dir().map(|p| normalize_win_path(&p.to_string_lossy()));

    let snap = match unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) } {
        Ok(h) if h != INVALID_HANDLE_VALUE => HandleGuard(h),
        _ => return 0,
    };

    let mut entry = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut terminated = 0usize;

    if unsafe { Process32FirstW(snap.raw(), &mut entry) }.is_ok() {
        loop {
            let pid = entry.th32ProcessID;
            if pid > 4 && pid != self_pid {
                if let Ok(proc_raw) = unsafe {
                    OpenProcess(
                        PROCESS_QUERY_LIMITED_INFORMATION
                            | PROCESS_TERMINATE
                            | PROCESS_SYNCHRONIZE,
                        false,
                        pid,
                    )
                } {
                    let proc_guard = HandleGuard(proc_raw);
                    let mut buf = [0u16; 1024];
                    let mut len = buf.len() as u32;
                    if unsafe {
                        QueryFullProcessImageNameW(
                            proc_guard.raw(),
                            PROCESS_NAME_WIN32,
                            PWSTR(buf.as_mut_ptr()),
                            &mut len,
                        )
                    }
                    .is_ok()
                    {
                        let exe_path = OsString::from_wide(&buf[..len as usize])
                            .to_string_lossy()
                            .into_owned();
                        let exe_norm = normalize_win_path(&exe_path);
                        let is_self = self_dir
                            .as_deref()
                            .is_some_and(|sd| is_same_or_under(&exe_norm, sd));
                        if !exe_norm.is_empty()
                            && !is_self
                            && !is_same_or_under(&exe_norm, &windir)
                            && safe_dirs.iter().any(|d| is_same_or_under(&exe_norm, d))
                            && unsafe { TerminateProcess(proc_guard.raw(), 1) }.is_ok()
                        {
                            let _ = unsafe { WaitForSingleObject(proc_guard.raw(), 3000) };
                            terminated += 1;
                        }
                    }
                }
            }
            if unsafe { Process32NextW(snap.raw(), &mut entry) }.is_err() {
                break;
            }
        }
    }

    terminated
}

// ---------------------------------------------------------------------------
// Ghost Removal & Selected Leftover Cleanup (Anti-Fake-Delete Redline)
// ---------------------------------------------------------------------------

/// Removes stale uninstall registry entries for ghost applications.
pub fn remove_ghost_entries(ghosts: &[InstalledAppInfo]) -> CleanupExecutionSummary {
    let mut summary = CleanupExecutionSummary::default();
    for app in ghosts {
        if app.is_uwp || app.registry_subkey.trim().is_empty() {
            continue;
        }
        let Some((root, base_subkey, wow)) = hive_spec_for_uninstall(&app.registry_hive) else {
            summary.failed += 1;
            continue;
        };
        let full_subkey = format!(r"{base_subkey}\{}", app.registry_subkey);
        match reg_delete_subkey_tree(root, &full_subkey, wow) {
            Ok(()) => {
                summary.succeeded += 1;
            }
            Err(err) => {
                summary.failed += 1;
                if err == ERROR_ACCESS_DENIED {
                    summary.needs_elevation = true;
                }
                summary.messages.push(format!(
                    "移除幽灵项失败 [{}]: Win32 错误 {}",
                    app.display_name, err.0
                ));
            }
        }
    }
    summary
}

fn delete_registry_leftover(item: &LeftoverItem) -> Result<(), WIN32_ERROR> {
    match item.kind {
        LeftoverKind::RegHkcu => {
            reg_delete_subkey_tree(HKEY_CURRENT_USER, &item.path, REG_SAM_FLAGS(0))
        }
        LeftoverKind::RegHklm => {
            reg_delete_subkey_tree(HKEY_LOCAL_MACHINE, &item.path, KEY_WOW64_64KEY)
        }
        LeftoverKind::RegHklm32 => {
            reg_delete_subkey_tree(HKEY_LOCAL_MACHINE, &item.path, KEY_WOW64_32KEY)
        }
        LeftoverKind::RegRun => {
            let (hive_tag, rest) = item.path.split_once('\\').ok_or(ERROR_PATH_NOT_FOUND)?;
            let (subkey, value_name) = rest.rsplit_once('\\').ok_or(ERROR_PATH_NOT_FOUND)?;
            let (root, wow) = match hive_tag {
                "HKCU" => (HKEY_CURRENT_USER, REG_SAM_FLAGS(0)),
                "HKLM" => (HKEY_LOCAL_MACHINE, KEY_WOW64_64KEY),
                "HKLM32" => (HKEY_LOCAL_MACHINE, KEY_WOW64_32KEY),
                _ => return Err(ERROR_PATH_NOT_FOUND),
            };
            reg_delete_named_value(root, subkey, value_name, wow)
        }
        _ => Ok(()),
    }
}

/// Internal cleanup runner accepting injectable path/registry deleters so unit tests can
/// verify the anti-fake-delete redline deterministically without mutating real registry keys.
fn clean_selected_leftovers_inner<FFile, FReg, FSvc>(
    items: &[LeftoverItem],
    force_mode: bool,
    mut delete_path_item: FFile,
    mut delete_reg_item: FReg,
    mut delete_svc_item: FSvc,
) -> CleanupExecutionSummary
where
    FFile: FnMut(&LeftoverItem, bool) -> Result<ForceDeleteOutcome, String>,
    FReg: FnMut(&LeftoverItem) -> Result<(), WIN32_ERROR>,
    FSvc: FnMut(&str) -> Result<(), WIN32_ERROR>,
{
    let mut summary = CleanupExecutionSummary::default();
    let selected: Vec<&LeftoverItem> = items.iter().filter(|i| i.selected).collect();
    if selected.is_empty() {
        return summary;
    }

    // Phase 1: Stop/disable/delete selected services.
    for item in selected.iter().filter(|i| i.kind == LeftoverKind::Service) {
        match delete_svc_item(&item.path) {
            Ok(()) => summary.succeeded += 1,
            Err(err) => {
                summary.failed += 1;
                if err == ERROR_ACCESS_DENIED {
                    summary.needs_elevation = true;
                }
                summary.messages.push(format!(
                    "移除服务失败 [{}]: Win32 错误 {}",
                    item.path, err.0
                ));
            }
        }
    }

    // Phase 2 (Force mode): Terminate processes executing inside selected directories.
    if force_mode {
        let dir_paths: Vec<String> = selected
            .iter()
            .filter(|i| i.kind == LeftoverKind::Dir)
            .map(|i| i.path.clone())
            .collect();
        let killed = kill_processes_in_dirs(&dir_paths);
        if killed > 0 {
            summary
                .messages
                .push(format!("强力模式已终止 {killed} 个占用目标目录的进程"));
        }
    }

    // Phase 3: Delete selected directories and shortcuts, tracking anti-fake-delete redline.
    for item in selected
        .iter()
        .filter(|i| matches!(i.kind, LeftoverKind::Dir | LeftoverKind::Shortcut))
    {
        match delete_path_item(item, force_mode) {
            Ok(outcome) => {
                if outcome.access_denied {
                    summary.needs_elevation = true;
                }
                summary.freed_bytes = summary.freed_bytes.saturating_add(outcome.deleted_bytes);
                summary.reboot_scheduled += outcome.reboot_scheduled;

                let complete_failure = outcome.still_exists
                    && outcome.deleted_files == 0
                    && outcome.reboot_scheduled == 0;
                if complete_failure {
                    summary.failed += 1;
                    if item.is_main_install_dir {
                        summary.registry_preserved_due_to_file_failure = true;
                    }
                    summary
                        .messages
                        .push(format!("删除失败（文件仍存在）: {}", item.path));
                } else {
                    summary.succeeded += 1;
                }
            }
            Err(err) => {
                summary.failed += 1;
                if item.is_main_install_dir && Path::new(&item.path).exists() {
                    summary.registry_preserved_due_to_file_failure = true;
                }
                summary
                    .messages
                    .push(format!("删除失败 [{}]: {err}", item.path));
            }
        }
    }

    // Phase 4: Delete selected registry keys & Run values (enforcing Anti-Fake-Delete Redline).
    for item in selected.iter().filter(|i| {
        matches!(
            i.kind,
            LeftoverKind::RegHkcu
                | LeftoverKind::RegHklm
                | LeftoverKind::RegHklm32
                | LeftoverKind::RegRun
        )
    }) {
        if summary.registry_preserved_due_to_file_failure && item.is_uninstall_registry_key {
            summary.messages.push(format!(
                "防假删保护：因主安装目录未能删除，已保留卸载注册表项 [{}]",
                item.path
            ));
            continue;
        }
        match delete_reg_item(item) {
            Ok(()) => summary.succeeded += 1,
            Err(err) => {
                summary.failed += 1;
                if err == ERROR_ACCESS_DENIED {
                    summary.needs_elevation = true;
                }
                summary.messages.push(format!(
                    "删除注册表项失败 [{}]: Win32 错误 {}",
                    item.path, err.0
                ));
            }
        }
    }

    summary
}

/// Cleans user-selected leftover items.
/// - Normal mode recycles directories and shortcuts to the Windows Recycle Bin.
/// - Force mode stops/deletes services, kills locking processes in target dirs, and performs
///   reparse-point-safe force deletion with reboot scheduling fallback.
/// - **Anti-Fake-Delete Redline**: if any selected main install dir completely fails deletion,
///   any selected uninstall registry key is preserved.
pub fn clean_selected_leftovers(
    items: &[LeftoverItem],
    force_mode: bool,
) -> CleanupExecutionSummary {
    clean_selected_leftovers_inner(
        items,
        force_mode,
        |item, is_force| {
            let p = Path::new(&item.path);
            if item.kind == LeftoverKind::Dir && !is_safe_removable_dir(p) {
                return Err("拒绝删除受保护目录".to_string());
            }
            if is_critical_system_path(p) {
                return Err("拒绝删除关键系统路径".to_string());
            }
            if is_force {
                Ok(force_delete_path_tree(p))
            } else {
                crate::desktop_scan::recycle_path(&item.path)?;
                let still_exists = p.exists();
                Ok(ForceDeleteOutcome {
                    deleted_files: if still_exists { 0 } else { 1 },
                    deleted_bytes: if still_exists { 0 } else { item.size_bytes },
                    reboot_scheduled: 0,
                    failed: usize::from(still_exists),
                    still_exists,
                    access_denied: false,
                })
            }
        },
        delete_registry_leftover,
        stop_disable_delete_service,
    )
}

// ---------------------------------------------------------------------------
// Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn unique_temp_dir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir()
            .join("DeskPilotUnitTests")
            .join(format!("{tag}_{}_{}", std::process::id(), nanos));
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn ghost_detection_never_flags_system_hosts_and_flags_missing_exe() {
        // System host runners must NEVER be flagged as ghost entries.
        for cmd in [
            r"C:\Windows\System32\msiexec.exe /X{12345678-1234-1234-1234-1234567890AB}",
            r"MsiExec.exe /I{12345678-1234-1234-1234-1234567890AB}",
            r"C:\Windows\System32\rundll32.exe setupapi.dll,InstallHinfSection",
            r"C:\Windows\System32\cmd.exe /c uninstall.bat",
            r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe -File uninst.ps1",
        ] {
            let (ghost, _) = detect_ghost_uninstall_entry(cmd, r"C:\NonExistent\Dir");
            assert!(!ghost, "system host must not be flagged as ghost: {cmd}");
        }

        // Missing custom uninstaller + empty install dir -> ghost!
        let empty_dir = unique_temp_dir("ghost_empty");
        let missing_uninst = empty_dir.join("uninstall.exe");
        let (ghost, reason) = detect_ghost_uninstall_entry(
            &format!("\"{}\"", missing_uninst.to_string_lossy()),
            &empty_dir.to_string_lossy(),
        );
        assert!(ghost, "missing uninstaller + empty dir should be ghost");
        assert!(!reason.is_empty());

        // Add a top-level .exe into the dir -> NOT ghost.
        fs::write(empty_dir.join("main.exe"), b"MZ").expect("write dummy exe");
        let (ghost2, _) = detect_ghost_uninstall_entry(
            &format!("\"{}\"", missing_uninst.to_string_lossy()),
            &empty_dir.to_string_lossy(),
        );
        assert!(!ghost2, "dir with top-level exe should not be ghost");

        let _ = fs::remove_dir_all(&empty_dir);
    }

    #[test]
    fn msiexec_install_flag_transforms_to_uninstall_and_silent_flags() {
        let app = InstalledAppInfo {
            id: "HKLM:TestMsi".to_string(),
            display_name: "Test MSI".to_string(),
            display_version: "1.0".to_string(),
            publisher: "Acme".to_string(),
            install_location: String::new(),
            inferred_install_dir: String::new(),
            uninstall_string: "MsiExec.exe /I{ABCD-1234}".to_string(),
            quiet_uninstall_string: String::new(),
            display_icon: String::new(),
            install_date: String::new(),
            estimated_size_bytes: 0,
            registry_hive: "HKLM".to_string(),
            registry_subkey: "TestMsi".to_string(),
            is_uwp: false,
            package_full_name: String::new(),
            is_ghost: false,
            ghost_reason: String::new(),
            has_install_dir: false,
        };

        let (exe, args_interactive) = build_uninstall_command(&app, false).expect("build cmd");
        assert_eq!(exe, "MsiExec.exe");
        assert_eq!(args_interactive, "/X{ABCD-1234}");

        let (_, args_silent) = build_uninstall_command(&app, true).expect("build silent cmd");
        assert_eq!(args_silent, "/X{ABCD-1234} /passive /norestart");

        // Already-quiet msiexec args should not duplicate /passive.
        let already_quiet = transform_msiexec_args("/I {GUID} /qn", true);
        assert_eq!(already_quiet, "/X {GUID} /qn");
    }

    #[test]
    fn candidate_filtering_enforces_min_len_and_registry_rules() {
        let app = InstalledAppInfo {
            id: "HKLM:FooBar".to_string(),
            display_name: "App Temp Setup AcmeStudio (x64) 2.1.0".to_string(),
            display_version: "2.1.0".to_string(),
            publisher: "Microsoft Corporation".to_string(),
            install_location: r"C:\Program Files\AcmeStudio".to_string(),
            inferred_install_dir: r"C:\Program Files\AcmeStudio".to_string(),
            uninstall_string: r"C:\Program Files\AcmeStudio\uninst.exe".to_string(),
            quiet_uninstall_string: String::new(),
            display_icon: String::new(),
            install_date: String::new(),
            estimated_size_bytes: 0,
            registry_hive: "HKLM".to_string(),
            registry_subkey: "FooBar".to_string(),
            is_uwp: false,
            package_full_name: String::new(),
            is_ghost: false,
            ghost_reason: String::new(),
            has_install_dir: false,
        };

        let cands = extract_candidate_names(&app);
        assert!(cands.iter().all(|c| c.chars().count() >= 4));
        assert!(!cands.iter().any(|c| c.eq_ignore_ascii_case("temp")));
        assert!(!cands.iter().any(|c| c.eq_ignore_ascii_case("setup")));
        assert!(!cands.iter().any(|c| c.eq_ignore_ascii_case("microsoft")));
        assert!(cands.iter().any(|c| c.eq_ignore_ascii_case("AcmeStudio")));

        // Verify registry leftover candidate scan rule: len >= 5 & default selected = false.
        // We check a known 4-char token is skipped and any >=5-char Software key is unchecked.
        let mut reg_items = Vec::new();
        scan_registry_leftovers(
            &app,
            &["abcd".to_string(), "Windows".to_string()],
            &mut reg_items,
            None,
        );
        for item in &reg_items {
            if !item.is_uninstall_registry_key {
                assert!(
                    !item.selected,
                    "Software registry leftover must default to unchecked: {}",
                    item.path
                );
                let leaf = item.path.rsplit('\\').next().unwrap_or("");
                assert!(
                    leaf.chars().count() >= 5,
                    "Software registry leftover candidate must have len >= 5: {leaf}"
                );
            }
        }
    }

    #[test]
    fn anti_fake_delete_redline_preserves_uninstall_registry_key_on_main_dir_failure() {
        let items = vec![
            LeftoverItem {
                id: "main-dir".to_string(),
                kind: LeftoverKind::Dir,
                label: "Main Dir".to_string(),
                path: r"C:\Program Files\LockedApp".to_string(),
                detail: String::new(),
                size_bytes: 1024,
                selected: true,
                is_main_install_dir: true,
                is_uninstall_registry_key: false,
            },
            LeftoverItem {
                id: "uninstall-reg".to_string(),
                kind: LeftoverKind::RegHklm,
                label: "Uninstall Key".to_string(),
                path: r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\LockedApp".to_string(),
                detail: "HKLM".to_string(),
                size_bytes: 0,
                selected: true,
                is_main_install_dir: false,
                is_uninstall_registry_key: true,
            },
            LeftoverItem {
                id: "user-reg".to_string(),
                kind: LeftoverKind::RegHkcu,
                label: "User Config Key".to_string(),
                path: r"Software\LockedApp".to_string(),
                detail: "HKCU".to_string(),
                size_bytes: 0,
                selected: true,
                is_main_install_dir: false,
                is_uninstall_registry_key: false,
            },
        ];

        let deleted_regs: RefCell<Vec<String>> = RefCell::new(Vec::new());
        let summary = clean_selected_leftovers_inner(
            &items,
            true,
            |_item, _force| {
                // Simulate complete deletion failure (still exists, 0 deleted, 0 reboot scheduled).
                Ok(ForceDeleteOutcome {
                    deleted_files: 0,
                    deleted_bytes: 0,
                    reboot_scheduled: 0,
                    failed: 1,
                    still_exists: true,
                    access_denied: true,
                })
            },
            |reg_item| {
                deleted_regs.borrow_mut().push(reg_item.id.clone());
                Ok(())
            },
            |_svc| Ok(()),
        );

        assert!(
            summary.registry_preserved_due_to_file_failure,
            "redline flag must be set when main install dir fails completely"
        );
        assert!(summary.needs_elevation);
        let reg_ids = deleted_regs.borrow();
        assert!(
            !reg_ids.iter().any(|id| id == "uninstall-reg"),
            "uninstall registry key MUST be preserved when main dir deletion fails"
        );
        assert!(
            reg_ids.iter().any(|id| id == "user-reg"),
            "non-uninstall registry item may still proceed"
        );
    }

    #[test]
    fn force_delete_path_tree_deletes_normal_tree_and_never_follows_junction() {
        let root = unique_temp_dir("force_del_reparse");
        let target_tree = root.join("AppToDelete");
        let nested = target_tree.join("sub");
        let outside_victim = root.join("OutsideProtectedTarget");
        let victim_file = outside_victim.join("precious.txt");
        fs::create_dir_all(&nested).expect("create nested");
        fs::create_dir_all(&outside_victim).expect("create outside dir");
        fs::write(nested.join("a.bin"), b"hello world").expect("write a.bin");
        fs::write(&victim_file, b"DO NOT DELETE").expect("write victim");

        // Create an NTFS directory junction inside AppToDelete pointing to OutsideProtectedTarget.
        let junction_path = target_tree.join("link_to_outside");
        let status = Command::new("cmd.exe")
            .args([
                "/C",
                "mklink",
                "/J",
                &junction_path.to_string_lossy(),
                &outside_victim.to_string_lossy(),
            ])
            .creation_flags(CREATE_NO_WINDOW_FLAG)
            .status()
            .expect("spawn mklink /J");
        assert!(status.success(), "mklink /J must succeed in temp dir");
        assert!(junction_path.exists());

        let outcome = force_delete_path_tree(&target_tree);
        assert!(!outcome.still_exists, "target_tree should be completely deleted");
        assert!(!target_tree.exists());
        assert!(
            victim_file.exists(),
            "junction target contents MUST NEVER be deleted by force_delete_path_tree!"
        );
        assert_eq!(
            fs::read(&victim_file).expect("read victim"),
            b"DO NOT DELETE"
        );

        let _ = fs::remove_dir_all(&root);
    }
}
