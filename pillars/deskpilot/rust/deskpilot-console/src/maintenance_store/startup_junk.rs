//! Windows startup entry manager, curated 13-category system junk scanner & cleaner,
//! and unregistered orphan application radar.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS,
    ERROR_PATH_NOT_FOUND, ERROR_SUCCESS, GetLastError, INVALID_HANDLE_VALUE, WIN32_ERROR,
};
use windows::Win32::Storage::FileSystem::{
    DeleteFileW, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_READONLY,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAGS_AND_ATTRIBUTES, GetDriveTypeW, GetFileAttributesW,
    INVALID_FILE_ATTRIBUTES, RemoveDirectoryW, SetFileAttributesW,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_ENUMERATE_SUB_KEYS, KEY_QUERY_VALUE, KEY_READ,
    KEY_SET_VALUE, KEY_WOW64_32KEY, KEY_WOW64_64KEY, REG_EXPAND_SZ, REG_OPTION_NON_VOLATILE,
    REG_SAM_FLAGS, REG_SZ, REG_VALUE_TYPE, RegCreateKeyExW, RegDeleteValueW, RegEnumKeyExW,
    RegEnumValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::Shell::{SHEmptyRecycleBinW, SHQUERYRBINFO, SHQueryRecycleBinW};
use windows::core::{PCWSTR, PWSTR};

use crate::desktop_scan;

use super::uninstaller::{force_delete_path_tree, split_command_and_args};
use super::{
    CleanupExecutionSummary, HKeyGuard, HandleGuard, JunkCategoryInfo, JunkGroup,
    StartupEntryInfo, StartupSource, deskpilot_self_dir, expand_env_vars, is_critical_system_path,
    is_safe_removable_dir, is_same_or_under, is_shared_container_dir, normalize_win_path,
    normalize_win_path_key, normalized_path_depth, to_wide_null, windows_dir_normalized,
};

const RUN_SUBKEY_HKCU: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_SUBKEY_HKLM: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_SUBKEY_HKLM32: &str = r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Run";
const RUNONCE_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\RunOnce";
const RUNONCE_SUBKEY_32: &str = r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\RunOnce";
const UNINSTALL_SUBKEY_64: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall";
const UNINSTALL_SUBKEY_32: &str =
    r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall";
const APP_PATHS_SUBKEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths";
const SERVICES_SUBKEY: &str = r"SYSTEM\CurrentControlSet\Services";
const DESKPILOT_RUN_VALUE: &str = "DeskPilot";

const JUNK_SCAN_MAX_FILES: u64 = 40_000;
const JUNK_SCAN_TIMEOUT_MS: u32 = 2_500;
const ORPHAN_MIN_BYTES: u64 = 5 * 1024 * 1024;
const ORPHAN_MAX_CANDIDATES: usize = 60;
const ORPHAN_SCAN_MAX_FILES: u64 = 15_000;
const ORPHAN_SCAN_TIMEOUT_MS: u32 = 800;

const DRIVE_FIXED_TYPE: u32 = 3;
const SHERB_SILENT_ALL: u32 = 0x0000_0007;

const ORPHAN_WHITELIST_NAMES: &[&str] = &[
    "windows",
    "microsoft",
    "microsoft.net",
    "dotnet",
    "common files",
    "windowsapps",
    "windows defender",
    "windows defender advanced threat protection",
    "windows nt",
    "windows mail",
    "windows media player",
    "windows multimedia platform",
    "windows photo viewer",
    "windows portable devices",
    "windows security",
    "windows sidebar",
    "windowspowershell",
    "windows powershell",
    "internet explorer",
    "reference assemblies",
    "msbuild",
    "microsoft sdks",
    "windows kits",
    "package cache",
    "nvidia",
    "nvidia corporation",
    "amd",
    "ati",
    "ati technologies",
    "intel",
    "realtek",
    "qualcomm",
    "broadcom",
    "drivers",
    "driverstore",
    "temp",
    "crashdumps",
    "packages",
    "connecteddevicesplatform",
    "d3dscache",
    "comms",
    "publishers",
    "programs",
    "pip",
    "uv",
    "nuget",
    "npm",
    "npm-cache",
    "yarn",
    "pnpm",
    "node-gyp",
    "electron",
    "electron-builder",
    "cargo",
    "rustup",
    "go",
    "python",
    "google",
    "mozilla",
    "mozilla firefox",
    "bravesoftware",
    "opera software",
    "tencent",
    "wechat",
    "dingtalk",
    "larkshell",
    "discord",
    "steam",
    "valve",
    "epicgameslauncher",
    "epic games",
    "battle.net",
    "blizzard entertainment",
    "deskpilot",
    "system32",
    "syswow64",
    "appdata",
    "application data",
    "local settings",
    "start menu",
    "desktop",
    "documents",
    "downloads",
    "identities",
    "elevateddiagnostics",
    "fontcache",
    "iconcache",
    "squirreltemp",
    "low",
    "regid.1991-06.com.microsoft",
    "usoshared",
    "usoprivate",
    "ssh",
    "git",
    "vscode",
    "code",
    "jetbrains",
];

// ---------------------------------------------------------------------------
// Internal Win32 / Env / Pattern Helpers
// ---------------------------------------------------------------------------

#[inline]
fn is_cancelled(cancel: Option<&AtomicBool>) -> bool {
    cancel.is_some_and(|flag| flag.load(Ordering::Relaxed))
}

fn env_dir(var: &str) -> Option<PathBuf> {
    let val = std::env::var(var).ok()?;
    let norm = normalize_win_path(&val);
    if norm.is_empty() {
        None
    } else {
        Some(PathBuf::from(norm))
    }
}

fn system_drive_root() -> PathBuf {
    let raw = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".to_string());
    let trimmed = raw.trim().trim_end_matches('\\');
    if trimmed.len() == 2 && trimmed.as_bytes()[1] == b':' {
        PathBuf::from(format!("{}\\", trimmed.to_ascii_uppercase()))
    } else {
        PathBuf::from(r"C:\")
    }
}

fn local_appdata_low_dir() -> Option<PathBuf> {
    if let Some(p) = env_dir("LOCALAPPDATA")
        && let Some(appdata) = p.parent()
    {
        return Some(appdata.join("LocalLow"));
    }
    env_dir("USERPROFILE").map(|u| u.join("AppData").join("LocalLow"))
}

fn is_rooted_win_path(p: &str) -> bool {
    let s = p.trim();
    let bytes = s.as_bytes();
    (bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/'))
        || s.starts_with(r"\\")
}

fn is_reparse_point_path(path: &Path) -> bool {
    let wide = to_wide_null(&path.to_string_lossy());
    let attrs = unsafe { GetFileAttributesW(PCWSTR(wide.as_ptr())) };
    attrs != INVALID_FILE_ATTRIBUTES && (attrs & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0
}

fn is_existing_real_dir(path: &Path) -> bool {
    let wide = to_wide_null(&path.to_string_lossy());
    let attrs = unsafe { GetFileAttributesW(PCWSTR(wide.as_ptr())) };
    attrs != INVALID_FILE_ATTRIBUTES
        && (attrs & FILE_ATTRIBUTE_DIRECTORY.0) != 0
        && (attrs & FILE_ATTRIBUTE_REPARSE_POINT.0) == 0
}

/// ASCII case-insensitive wildcard pattern matcher supporting `*` and `?`.
pub(crate) fn matches_wildcard_ci(name: &str, pattern: &str) -> bool {
    let s: Vec<u8> = name
        .as_bytes()
        .iter()
        .map(u8::to_ascii_lowercase)
        .collect();
    let p: Vec<u8> = pattern
        .as_bytes()
        .iter()
        .map(u8::to_ascii_lowercase)
        .collect();

    let (mut si, mut pi) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_si: usize = 0;

    while si < s.len() {
        if pi < p.len() && (p[pi] == b'?' || p[pi] == s[si]) {
            si += 1;
            pi += 1;
        } else if pi < p.len() && p[pi] == b'*' {
            star_pi = Some(pi);
            pi += 1;
            star_si = si;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_si += 1;
            si = star_si;
        } else {
            return false;
        }
    }

    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }
    pi == p.len()
}

fn matches_any_pattern(file_name: &str, patterns: &[String]) -> bool {
    patterns.iter().any(|pat| matches_wildcard_ci(file_name, pat))
}

fn reg_open_key(root: HKEY, subkey: &str, access: REG_SAM_FLAGS) -> Result<HKeyGuard, WIN32_ERROR> {
    let wide = to_wide_null(subkey);
    let mut hkey = HKEY::default();
    let status = unsafe { RegOpenKeyExW(root, PCWSTR(wide.as_ptr()), Some(0), access, &mut hkey) };
    if status == ERROR_SUCCESS {
        Ok(HKeyGuard(hkey))
    } else {
        Err(status)
    }
}

fn reg_query_string(hkey: HKEY, value_name: &str) -> Option<String> {
    let wide_name = to_wide_null(value_name);
    let mut val_type = REG_VALUE_TYPE::default();
    let mut byte_len = 0u32;
    let status = unsafe {
        RegQueryValueExW(
            hkey,
            PCWSTR(wide_name.as_ptr()),
            None,
            Some(&mut val_type),
            None,
            Some(&mut byte_len),
        )
    };
    if status != ERROR_SUCCESS || byte_len == 0 {
        return None;
    }
    if val_type != REG_SZ && val_type != REG_EXPAND_SZ {
        return None;
    }
    let u16_len = (byte_len as usize).div_ceil(2);
    let mut buf = vec![0u16; u16_len];
    let mut actual_bytes = (buf.len() * 2) as u32;
    let status2 = unsafe {
        RegQueryValueExW(
            hkey,
            PCWSTR(wide_name.as_ptr()),
            None,
            Some(&mut val_type),
            Some(buf.as_mut_ptr().cast()),
            Some(&mut actual_bytes),
        )
    };
    if status2 != ERROR_SUCCESS {
        return None;
    }
    let valid_u16 = (actual_bytes as usize / 2).min(buf.len());
    let nul_pos = buf[..valid_u16]
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(valid_u16);
    Some(OsString::from_wide(&buf[..nul_pos]).to_string_lossy().into_owned())
}

fn reg_enum_string_values(hkey: HKEY) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut index = 0u32;
    let mut name_buf = vec![0u16; 512];
    let mut data_buf = vec![0u8; 4096];

    loop {
        let mut name_len = name_buf.len() as u32;
        let mut data_len = data_buf.len() as u32;
        let mut val_type = 0u32;

        let status = unsafe {
            RegEnumValueW(
                hkey,
                index,
                Some(PWSTR(name_buf.as_mut_ptr())),
                &mut name_len,
                None,
                Some(&mut val_type),
                Some(data_buf.as_mut_ptr()),
                Some(&mut data_len),
            )
        };

        if status == ERROR_NO_MORE_ITEMS {
            break;
        }
        if status == ERROR_MORE_DATA {
            if name_len as usize >= name_buf.len() {
                name_buf.resize(name_len as usize + 16, 0);
            }
            if data_len as usize > data_buf.len() {
                data_buf.resize(data_len as usize + 64, 0);
            }
            continue;
        }
        index += 1;
        if status != ERROR_SUCCESS {
            continue;
        }
        if REG_VALUE_TYPE(val_type) != REG_SZ && REG_VALUE_TYPE(val_type) != REG_EXPAND_SZ {
            continue;
        }

        let name = OsString::from_wide(&name_buf[..name_len as usize])
            .to_string_lossy()
            .into_owned();
        let u16_count = (data_len as usize) / 2;
        let mut wide_val = Vec::with_capacity(u16_count);
        for chunk in data_buf[..u16_count * 2].chunks_exact(2) {
            wide_val.push(u16::from_le_bytes([chunk[0], chunk[1]]));
        }
        let nul_pos = wide_val.iter().position(|&c| c == 0).unwrap_or(wide_val.len());
        let value = OsString::from_wide(&wide_val[..nul_pos])
            .to_string_lossy()
            .into_owned();
        out.push((name, value));
    }

    out
}

fn reg_enum_subkeys(hkey: HKEY) -> Vec<String> {
    let mut out = Vec::new();
    let mut index = 0u32;
    let mut name_buf = vec![0u16; 512];

    loop {
        let mut name_len = name_buf.len() as u32;
        let status = unsafe {
            RegEnumKeyExW(
                hkey,
                index,
                Some(PWSTR(name_buf.as_mut_ptr())),
                &mut name_len,
                None,
                None,
                None,
                None,
            )
        };
        if status == ERROR_NO_MORE_ITEMS {
            break;
        }
        if status == ERROR_MORE_DATA {
            name_buf.resize(name_buf.len() * 2, 0);
            continue;
        }
        index += 1;
        if status == ERROR_SUCCESS {
            let name = OsString::from_wide(&name_buf[..name_len as usize])
                .to_string_lossy()
                .into_owned();
            out.push(name);
        }
    }

    out
}

// ---------------------------------------------------------------------------
// Startup Manager
// ---------------------------------------------------------------------------

fn resolve_deskpilot_autostart_exe() -> Result<PathBuf, String> {
    let current = std::env::current_exe()
        .map_err(|e| format!("无法获取当前可执行文件路径: {e}"))?;
    if let Some(dir) = current.parent() {
        for preferred in ["deskpilot-host.exe", "DeskPilot.exe"] {
            let candidate = dir.join(preferred);
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }
    Ok(current)
}

/// Checks whether DeskPilot is currently registered in `HKCU\...\Run` under `"DeskPilot"`.
pub fn is_deskpilot_autostart_enabled() -> bool {
    let Ok(key) = reg_open_key(HKEY_CURRENT_USER, RUN_SUBKEY_HKCU, KEY_QUERY_VALUE) else {
        return false;
    };
    reg_query_string(key.raw(), DESKPILOT_RUN_VALUE)
        .is_some_and(|v| !v.trim().is_empty())
}

/// Enables or disables DeskPilot's per-user Windows login autostart entry.
pub fn set_deskpilot_autostart(enabled: bool) -> Result<(), String> {
    if !enabled {
        let key = match reg_open_key(HKEY_CURRENT_USER, RUN_SUBKEY_HKCU, KEY_SET_VALUE) {
            Ok(k) => k,
            Err(e) if e == ERROR_FILE_NOT_FOUND || e == ERROR_PATH_NOT_FOUND => return Ok(()),
            Err(e) => return Err(format!("打开自启动注册表项失败 (code={}): {:?}", e.0, e)),
        };
        let wide_val = to_wide_null(DESKPILOT_RUN_VALUE);
        let status = unsafe { RegDeleteValueW(key.raw(), PCWSTR(wide_val.as_ptr())) };
        if status == ERROR_SUCCESS
            || status == ERROR_FILE_NOT_FOUND
            || status == ERROR_PATH_NOT_FOUND
        {
            return Ok(());
        }
        return Err(format!("移除 DeskPilot 自启动项失败 (code={})", status.0));
    }

    let exe = resolve_deskpilot_autostart_exe()?;
    let cmd_value = format!("\"{}\" --tray", normalize_win_path(&exe.to_string_lossy()));

    let wide_subkey = to_wide_null(RUN_SUBKEY_HKCU);
    let mut hkey = HKEY::default();
    let create_status = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(wide_subkey.as_ptr()),
            Some(0),
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut hkey,
            None,
        )
    };
    if create_status != ERROR_SUCCESS {
        return Err(format!(
            "打开/创建自启动注册表项失败 (code={})",
            create_status.0
        ));
    }
    let key = HKeyGuard(hkey);

    let wide_name = to_wide_null(DESKPILOT_RUN_VALUE);
    let wide_data = to_wide_null(&cmd_value);
    let byte_slice = unsafe {
        std::slice::from_raw_parts(wide_data.as_ptr().cast::<u8>(), wide_data.len() * 2)
    };
    let set_status = unsafe {
        RegSetValueExW(
            key.raw(),
            PCWSTR(wide_name.as_ptr()),
            Some(0),
            REG_SZ,
            Some(byte_slice),
        )
    };
    if set_status != ERROR_SUCCESS {
        return Err(format!("写入 DeskPilot 自启动项失败 (code={})", set_status.0));
    }
    Ok(())
}

fn resolve_command_target(raw_command: &str) -> (String, bool) {
    let expanded = expand_env_vars(raw_command);
    let exe_candidate = split_command_and_args(&expanded)
        .map(|(exe, _)| exe)
        .unwrap_or_else(|| expanded.trim().trim_matches('"').to_string());
    let norm = normalize_win_path(&exe_candidate);
    if norm.is_empty() {
        return (String::new(), false);
    }
    if is_rooted_win_path(&norm) {
        let missing = !Path::new(&norm).exists();
        (norm, missing)
    } else {
        (norm, false)
    }
}

fn scan_run_registry_source(
    root: HKEY,
    subkey: &str,
    access: REG_SAM_FLAGS,
    source: StartupSource,
    source_label: &str,
    display_location: &str,
    cancel: Option<&AtomicBool>,
    out: &mut Vec<StartupEntryInfo>,
) {
    if is_cancelled(cancel) {
        return;
    }
    let Ok(key) = reg_open_key(root, subkey, access) else {
        return;
    };
    for (name, command) in reg_enum_string_values(key.raw()) {
        if is_cancelled(cancel) {
            return;
        }
        if name.trim().is_empty() {
            continue;
        }
        let (resolved_target, target_missing) = resolve_command_target(&command);
        out.push(StartupEntryInfo {
            id: format!("{source:?}:{name}"),
            name,
            command,
            resolved_target,
            source,
            source_label: source_label.to_string(),
            location_path: display_location.to_string(),
            target_missing,
        });
    }
}

fn scan_startup_folder_source(
    dir: &Path,
    source: StartupSource,
    source_label: &str,
    cancel: Option<&AtomicBool>,
    out: &mut Vec<StartupEntryInfo>,
) {
    if is_cancelled(cancel) || !dir.is_dir() {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if is_cancelled(cancel) {
            return;
        }
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let file_name = entry.file_name().to_string_lossy().into_owned();
        if file_name.eq_ignore_ascii_case("desktop.ini")
            || file_name.eq_ignore_ascii_case("thumbs.db")
        {
            continue;
        }
        let norm_loc = normalize_win_path(&path.to_string_lossy());
        let is_lnk = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("lnk"));

        let (command, resolved_target, target_missing) = if is_lnk {
            match desktop_scan::resolve_shortcut_target(&path) {
                Some(raw_target) => {
                    let expanded = expand_env_vars(&raw_target);
                    let norm_t = normalize_win_path(&expanded);
                    let missing = is_rooted_win_path(&norm_t) && !Path::new(&norm_t).exists();
                    (expanded, norm_t, missing)
                }
                None => (norm_loc.clone(), String::new(), false),
            }
        } else {
            let missing = is_rooted_win_path(&norm_loc) && !Path::new(&norm_loc).exists();
            (norm_loc.clone(), norm_loc.clone(), missing)
        };

        let display_name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&file_name)
            .to_string();

        out.push(StartupEntryInfo {
            id: format!("{source:?}:{norm_loc}"),
            name: display_name,
            command,
            resolved_target,
            source,
            source_label: source_label.to_string(),
            location_path: norm_loc,
            target_missing,
        });
    }
}

/// Scans all 5 Windows startup locations (HKCU/HKLM/HKLM32 Run keys + User/Common Startup folders).
pub fn scan_startup_entries(cancel: Option<&AtomicBool>) -> Vec<StartupEntryInfo> {
    let mut entries = Vec::new();

    scan_run_registry_source(
        HKEY_CURRENT_USER,
        RUN_SUBKEY_HKCU,
        KEY_READ,
        StartupSource::HkcuRun,
        "当前用户自启",
        r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
        cancel,
        &mut entries,
    );
    scan_run_registry_source(
        HKEY_LOCAL_MACHINE,
        RUN_SUBKEY_HKLM,
        KEY_READ | KEY_WOW64_64KEY,
        StartupSource::HklmRun,
        "系统全局自启",
        r"HKLM\Software\Microsoft\Windows\CurrentVersion\Run",
        cancel,
        &mut entries,
    );
    scan_run_registry_source(
        HKEY_LOCAL_MACHINE,
        RUN_SUBKEY_HKLM32,
        KEY_READ | KEY_WOW64_64KEY,
        StartupSource::Hklm32Run,
        "系统32位自启",
        r"HKLM\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Run",
        cancel,
        &mut entries,
    );

    if let Some(appdata) = env_dir("APPDATA") {
        let user_startup = appdata.join(r"Microsoft\Windows\Start Menu\Programs\Startup");
        scan_startup_folder_source(
            &user_startup,
            StartupSource::UserStartup,
            "用户启动文件夹",
            cancel,
            &mut entries,
        );
    }

    if let Some(program_data) = env_dir("ProgramData") {
        let common_startup = program_data.join(r"Microsoft\Windows\Start Menu\Programs\StartUp");
        scan_startup_folder_source(
            &common_startup,
            StartupSource::CommonStartup,
            "公共启动文件夹",
            cancel,
            &mut entries,
        );
    }

    entries.sort_by(|a, b| {
        let rank = |s: StartupSource| match s {
            StartupSource::HkcuRun => 0u8,
            StartupSource::UserStartup => 1,
            StartupSource::HklmRun => 2,
            StartupSource::Hklm32Run => 3,
            StartupSource::CommonStartup => 4,
        };
        rank(a.source)
            .cmp(&rank(b.source))
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
    });

    entries
}

/// Removes a startup entry: sends Startup folder shortcuts/files to the Windows Recycle Bin,
/// or removes Run registry values via `RegDeleteValueW`.
pub fn remove_startup_entry(entry: &StartupEntryInfo) -> Result<(), String> {
    match entry.source {
        StartupSource::UserStartup | StartupSource::CommonStartup => {
            desktop_scan::recycle_path(&entry.location_path)
        }
        StartupSource::HkcuRun | StartupSource::HklmRun | StartupSource::Hklm32Run => {
            let (root, subkey, access) = match entry.source {
                StartupSource::HkcuRun => (HKEY_CURRENT_USER, RUN_SUBKEY_HKCU, KEY_SET_VALUE),
                StartupSource::HklmRun => (
                    HKEY_LOCAL_MACHINE,
                    RUN_SUBKEY_HKLM,
                    KEY_SET_VALUE | KEY_WOW64_64KEY,
                ),
                StartupSource::Hklm32Run => (
                    HKEY_LOCAL_MACHINE,
                    RUN_SUBKEY_HKLM32,
                    KEY_SET_VALUE | KEY_WOW64_64KEY,
                ),
                _ => unreachable!(),
            };

            let key = match reg_open_key(root, subkey, access) {
                Ok(k) => k,
                Err(e) if e == ERROR_ACCESS_DENIED => {
                    return Err("需要管理员权限才能移除系统级自启动项。".to_string());
                }
                Err(e) if e == ERROR_FILE_NOT_FOUND || e == ERROR_PATH_NOT_FOUND => {
                    return Ok(());
                }
                Err(e) => {
                    return Err(format!("打开自启动注册表项失败 (code={})", e.0));
                }
            };

            let wide_name = to_wide_null(&entry.name);
            let status = unsafe { RegDeleteValueW(key.raw(), PCWSTR(wide_name.as_ptr())) };
            if status == ERROR_SUCCESS
                || status == ERROR_FILE_NOT_FOUND
                || status == ERROR_PATH_NOT_FOUND
            {
                Ok(())
            } else if status == ERROR_ACCESS_DENIED {
                Err("需要管理员权限才能移除系统级自启动项。".to_string())
            } else {
                Err(format!("移除自启动项失败 (code={})", status.0))
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Curated 13-Rule System Junk Scanner
// ---------------------------------------------------------------------------

struct JunkRuleSpec {
    id: &'static str,
    group: JunkGroup,
    name: &'static str,
    description: &'static str,
    risk_badge: &'static str,
    requires_admin: bool,
    default_selected: bool,
    paths: Vec<String>,
    file_patterns: Vec<String>,
    is_recycle_bin: bool,
}

fn push_unique_path(out: &mut Vec<String>, seen: &mut HashSet<String>, path: PathBuf) {
    let norm = normalize_win_path(&path.to_string_lossy());
    if norm.is_empty() {
        return;
    }
    let key = norm.to_ascii_lowercase();
    if seen.insert(key) {
        out.push(norm);
    }
}

fn resolve_documents_dir() -> Option<PathBuf> {
    if let Ok(key) = reg_open_key(
        HKEY_CURRENT_USER,
        r"Software\Microsoft\Windows\CurrentVersion\Explorer\User Shell Folders",
        KEY_QUERY_VALUE,
    ) && let Some(raw) = reg_query_string(key.raw(), "Personal")
    {
        let expanded = expand_env_vars(&raw);
        let norm = normalize_win_path(&expanded);
        if !norm.is_empty() {
            return Some(PathBuf::from(norm));
        }
    }
    env_dir("USERPROFILE").map(|u| u.join("Documents"))
}

fn resolve_wechat_files_root() -> Option<PathBuf> {
    if let Ok(key) = reg_open_key(
        HKEY_CURRENT_USER,
        r"Software\Tencent\WeChat",
        KEY_QUERY_VALUE,
    ) && let Some(raw) = reg_query_string(key.raw(), "FileSavePath")
    {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("MyDocument:") {
            let expanded = expand_env_vars(trimmed);
            let base = PathBuf::from(normalize_win_path(&expanded));
            let nested = base.join("WeChat Files");
            if nested.is_dir() {
                return Some(nested);
            }
            if base.is_dir() {
                return Some(base);
            }
        }
    }
    resolve_documents_dir().map(|d| d.join("WeChat Files"))
}

fn collect_browser_cache_paths() -> Vec<String> {
    let mut paths = Vec::new();
    let mut seen = HashSet::new();

    if let Some(local) = env_dir("LOCALAPPDATA") {
        let chromium_roots = [
            local.join(r"Google\Chrome\User Data"),
            local.join(r"Microsoft\Edge\User Data"),
            local.join(r"BraveSoftware\Brave-Browser\User Data"),
        ];
        for user_data in chromium_roots {
            if !is_existing_real_dir(&user_data) {
                continue;
            }
            let Ok(entries) = fs::read_dir(&user_data) else {
                continue;
            };
            for entry in entries.flatten() {
                let p = entry.path();
                if !is_existing_real_dir(&p) {
                    continue;
                }
                let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                if name == "default" || name.starts_with("profile ") {
                    // Strictly cache-only subdirectories; NEVER bookmarks/passwords/cookies/extensions.
                    for sub in [
                        r"Cache\Cache_Data",
                        "Code Cache",
                        "GPUCache",
                        r"Service Worker\CacheStorage",
                    ] {
                        let target = p.join(sub);
                        if is_existing_real_dir(&target) {
                            push_unique_path(&mut paths, &mut seen, target);
                        }
                    }
                }
            }
        }

        let ff_profiles = local.join(r"Mozilla\Firefox\Profiles");
        if is_existing_real_dir(&ff_profiles)
            && let Ok(entries) = fs::read_dir(&ff_profiles)
        {
            for entry in entries.flatten() {
                let cache2 = entry.path().join("cache2");
                if is_existing_real_dir(&cache2) {
                    push_unique_path(&mut paths, &mut seen, cache2);
                }
            }
        }
    }

    paths
}

fn collect_im_cache_paths() -> Vec<String> {
    let mut paths = Vec::new();
    let mut seen = HashSet::new();

    if let Some(appdata) = env_dir("APPDATA") {
        for rel in [
            r"Tencent\QQ\Temp",
            r"DingTalk\Cache",
            r"DingTalk\Code Cache",
            r"DingTalk\GPUCache",
            r"LarkShell\Cache",
            r"LarkShell\Code Cache",
            r"LarkShell\GPUCache",
            r"discord\Cache",
            r"discord\Cache\Cache_Data",
            r"discord\Code Cache",
            r"discord\GPUCache",
        ] {
            let p = appdata.join(rel);
            if is_existing_real_dir(&p) {
                push_unique_path(&mut paths, &mut seen, p);
            }
        }
    }

    if let Some(local) = env_dir("LOCALAPPDATA") {
        for rel in [
            r"Tencent\QQ\Temp",
            r"DingTalk\Cache",
            r"DingTalk\Code Cache",
            r"DingTalk\GPUCache",
            r"LarkShell\Cache",
            r"LarkShell\Code Cache",
            r"LarkShell\GPUCache",
        ] {
            let p = local.join(rel);
            if is_existing_real_dir(&p) {
                push_unique_path(&mut paths, &mut seen, p);
            }
        }
    }

    if let Some(docs) = resolve_documents_dir() {
        let qq_all_temp = docs.join(r"Tencent Files\All Users\QQ\Temp");
        if is_existing_real_dir(&qq_all_temp) {
            push_unique_path(&mut paths, &mut seen, qq_all_temp);
        }
    }

    // WeChat: ONLY All Users\CefResources and per-account Cache subdirs.
    // NEVER touches Msg, FileStorage\File, or FileStorage\Image.
    if let Some(wechat_root) = resolve_wechat_files_root()
        && is_existing_real_dir(&wechat_root)
    {
        let cef = wechat_root.join(r"All Users\CefResources");
        if is_existing_real_dir(&cef) {
            push_unique_path(&mut paths, &mut seen, cef);
        }
        if let Ok(entries) = fs::read_dir(&wechat_root) {
            for entry in entries.flatten() {
                let acct_dir = entry.path();
                if !is_existing_real_dir(&acct_dir) {
                    continue;
                }
                let name_lower = entry.file_name().to_string_lossy().to_ascii_lowercase();
                if matches!(name_lower.as_str(), "all users" | "applet" | "wmpf") {
                    continue;
                }
                for rel in [
                    r"FileStorage\Cache",
                    r"FileStorage\Sns\Cache",
                    r"FileStorage\General\Data\Cache",
                ] {
                    let target = acct_dir.join(rel);
                    if is_existing_real_dir(&target) {
                        push_unique_path(&mut paths, &mut seen, target);
                    }
                }
            }
        }
    }

    paths
}

fn collect_game_launcher_cache_paths() -> Vec<String> {
    let mut paths = Vec::new();
    let mut seen = HashSet::new();

    if let Some(local) = env_dir("LOCALAPPDATA") {
        for rel in [
            r"Steam\htmlcache\Cache",
            r"Steam\htmlcache\Code Cache",
            r"Steam\htmlcache\GPUCache",
            r"EpicGamesLauncher\Saved\Logs",
            r"Battle.net\Cache",
            r"Battle.net\BrowserCache",
        ] {
            let p = local.join(rel);
            if is_existing_real_dir(&p) {
                push_unique_path(&mut paths, &mut seen, p);
            }
        }

        let epic_saved = local.join(r"EpicGamesLauncher\Saved");
        if is_existing_real_dir(&epic_saved)
            && let Ok(entries) = fs::read_dir(&epic_saved)
        {
            for entry in entries.flatten() {
                let p = entry.path();
                if is_existing_real_dir(&p) {
                    let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                    if name.starts_with("webcache") {
                        push_unique_path(&mut paths, &mut seen, p);
                    }
                }
            }
        }
    }

    if let Some(prog_data) = env_dir("ProgramData") {
        let bnet = prog_data.join(r"Battle.net\Agent\data\cache");
        if is_existing_real_dir(&bnet) {
            push_unique_path(&mut paths, &mut seen, bnet);
        }
    }

    paths
}

fn build_builtin_junk_rules() -> Vec<JunkRuleSpec> {
    let windir = PathBuf::from(windows_dir_normalized());
    let sys_drive = system_drive_root();
    let local = env_dir("LOCALAPPDATA");
    let local_low = local_appdata_low_dir();
    let appdata = env_dir("APPDATA");
    let prog_data = env_dir("ProgramData");

    // 1. user_temp
    let mut user_temp_paths = Vec::new();
    let mut seen_tmp = HashSet::new();
    if let Some(t) = env_dir("TEMP") {
        push_unique_path(&mut user_temp_paths, &mut seen_tmp, t);
    }
    if let Some(t) = env_dir("TMP") {
        push_unique_path(&mut user_temp_paths, &mut seen_tmp, t);
    }

    // 2. win_temp
    let win_temp_paths = vec![normalize_win_path(&windir.join("Temp").to_string_lossy())];

    // 3. windows_update_cache
    let mut wu_paths = Vec::new();
    let mut seen_wu = HashSet::new();
    push_unique_path(
        &mut wu_paths,
        &mut seen_wu,
        windir.join(r"SoftwareDistribution\Download"),
    );
    push_unique_path(
        &mut wu_paths,
        &mut seen_wu,
        windir.join(
            r"ServiceProfiles\NetworkService\AppData\Local\Microsoft\Windows\DeliveryOptimization\Cache",
        ),
    );
    if let Some(ref pd) = prog_data {
        push_unique_path(
            &mut wu_paths,
            &mut seen_wu,
            pd.join(r"Microsoft\Windows\DeliveryOptimization\Cache"),
        );
    }

    // 4. wer_and_dumps
    let mut wer_paths = Vec::new();
    let mut seen_wer = HashSet::new();
    if let Some(ref l) = local {
        push_unique_path(&mut wer_paths, &mut seen_wer, l.join("CrashDumps"));
        push_unique_path(
            &mut wer_paths,
            &mut seen_wer,
            l.join(r"Microsoft\Windows\WER\ReportArchive"),
        );
        push_unique_path(
            &mut wer_paths,
            &mut seen_wer,
            l.join(r"Microsoft\Windows\WER\ReportQueue"),
        );
    }
    if let Some(ref pd) = prog_data {
        push_unique_path(
            &mut wer_paths,
            &mut seen_wer,
            pd.join(r"Microsoft\Windows\WER\ReportArchive"),
        );
        push_unique_path(
            &mut wer_paths,
            &mut seen_wer,
            pd.join(r"Microsoft\Windows\WER\ReportQueue"),
        );
    }
    push_unique_path(&mut wer_paths, &mut seen_wer, windir.join("Minidump"));

    // 5. explorer_thumb_cache
    let thumb_paths = local
        .as_ref()
        .map(|l| {
            vec![normalize_win_path(
                &l.join(r"Microsoft\Windows\Explorer").to_string_lossy(),
            )]
        })
        .unwrap_or_default();

    // 6. windows_inet_logs
    let mut inet_log_paths = Vec::new();
    let mut seen_il = HashSet::new();
    push_unique_path(&mut inet_log_paths, &mut seen_il, windir.join(r"Logs\CBS"));
    push_unique_path(&mut inet_log_paths, &mut seen_il, windir.join(r"Logs\DISM"));
    if let Some(ref l) = local {
        push_unique_path(
            &mut inet_log_paths,
            &mut seen_il,
            l.join(r"Microsoft\Windows\INetCache"),
        );
    }

    // 7. gpu_shader_cache
    let mut gpu_shader_paths = Vec::new();
    let mut seen_gs = HashSet::new();
    if let Some(ref l) = local {
        for rel in [
            "D3DSCache",
            r"NVIDIA\DXCache",
            r"NVIDIA\GLCache",
            r"AMD\DxCache",
            r"AMD\GLCache",
            r"AMD\VkCache",
            r"Intel\ShaderCache",
        ] {
            push_unique_path(&mut gpu_shader_paths, &mut seen_gs, l.join(rel));
        }
    }
    if let Some(ref ll) = local_low {
        for rel in [
            r"NVIDIA\PerDriverVersion\DXCache",
            r"NVIDIA\PerDriverVersion\GLCache",
            r"Intel\ShaderCache",
        ] {
            push_unique_path(&mut gpu_shader_paths, &mut seen_gs, ll.join(rel));
        }
    }
    if let Some(ref pd) = prog_data {
        push_unique_path(
            &mut gpu_shader_paths,
            &mut seen_gs,
            pd.join(r"NVIDIA Corporation\NV_Cache"),
        );
    }

    // 8. gpu_installer_cache
    let mut gpu_inst_paths = Vec::new();
    let mut seen_gi = HashSet::new();
    if let Some(ref pd) = prog_data {
        push_unique_path(
            &mut gpu_inst_paths,
            &mut seen_gi,
            pd.join(r"NVIDIA Corporation\Downloader"),
        );
    }
    push_unique_path(
        &mut gpu_inst_paths,
        &mut seen_gi,
        sys_drive.join(r"NVIDIA\DisplayDriver"),
    );
    push_unique_path(
        &mut gpu_inst_paths,
        &mut seen_gi,
        sys_drive.join(r"AMD\Chipset_Software"),
    );

    // 12. dev_pkg_cache
    let mut dev_paths = Vec::new();
    let mut seen_dev = HashSet::new();
    if let Some(ref l) = local {
        for rel in [
            "npm-cache",
            r"pip\cache",
            r"uv\cache",
            r"NuGet\v3-cache",
            r"NuGet\plugins-cache",
            r"node-gyp\Cache",
            r"electron\Cache",
            r"electron-builder\Cache",
            r"Yarn\Cache",
        ] {
            push_unique_path(&mut dev_paths, &mut seen_dev, l.join(rel));
        }
    }
    if let Some(ref a) = appdata {
        for rel in [
            "npm-cache",
            r"Code\Cache\Cache_Data",
            r"Code\CachedData",
            r"Code\Code Cache",
            r"Code\GPUCache",
        ] {
            push_unique_path(&mut dev_paths, &mut seen_dev, a.join(rel));
        }
    }

    vec![
        JunkRuleSpec {
            id: "user_temp",
            group: JunkGroup::System,
            name: "用户临时文件",
            description: "清理当前用户临时目录 (%TEMP%) 中的安装残留与程序临时文件。",
            risk_badge: "安全推荐",
            requires_admin: false,
            default_selected: true,
            paths: user_temp_paths,
            file_patterns: Vec::new(),
            is_recycle_bin: false,
        },
        JunkRuleSpec {
            id: "win_temp",
            group: JunkGroup::System,
            name: "系统临时文件",
            description: "清理 Windows 系统临时目录 (%WINDIR%\\Temp) 中的系统维护临时文件。",
            risk_badge: "安全推荐",
            requires_admin: true,
            default_selected: true,
            paths: win_temp_paths,
            file_patterns: Vec::new(),
            is_recycle_bin: false,
        },
        JunkRuleSpec {
            id: "windows_update_cache",
            group: JunkGroup::System,
            name: "Windows 更新下载缓存",
            description: "清理已下载的系统补丁与传递优化缓存，不影响已安装更新。",
            risk_badge: "安全推荐",
            requires_admin: true,
            default_selected: true,
            paths: wu_paths,
            file_patterns: Vec::new(),
            is_recycle_bin: false,
        },
        JunkRuleSpec {
            id: "wer_and_dumps",
            group: JunkGroup::System,
            name: "崩溃转储与错误报告",
            description: "清理应用程序 CrashDumps、系统 Minidump 与 Windows 错误报告归档。",
            risk_badge: "安全推荐",
            requires_admin: true,
            default_selected: true,
            paths: wer_paths,
            file_patterns: Vec::new(),
            is_recycle_bin: false,
        },
        JunkRuleSpec {
            id: "explorer_thumb_cache",
            group: JunkGroup::System,
            name: "资源管理器缩略图缓存",
            description: "清理 thumbcache_*.db 缩略图数据库，浏览目录时系统将自动重建。",
            risk_badge: "安全推荐",
            requires_admin: false,
            default_selected: true,
            paths: thumb_paths,
            file_patterns: vec!["thumbcache_*.db".to_string()],
            is_recycle_bin: false,
        },
        JunkRuleSpec {
            id: "windows_inet_logs",
            group: JunkGroup::System,
            name: "系统维护日志与网络临时文件",
            description: "清理 CBS/DISM 诊断日志及 WinINet 临时缓存文件。",
            risk_badge: "按需清理",
            requires_admin: true,
            default_selected: false,
            paths: inet_log_paths,
            file_patterns: vec![
                "*.log".to_string(),
                "*.cab".to_string(),
                "*.tmp".to_string(),
                "*.dat".to_string(),
                "*.etl".to_string(),
            ],
            is_recycle_bin: false,
        },
        JunkRuleSpec {
            id: "gpu_shader_cache",
            group: JunkGroup::Gpu,
            name: "显卡着色器缓存",
            description: "清理 Direct3D 及 NVIDIA/AMD/Intel 驱动着色器缓存（下次运行游戏自动重建）。",
            risk_badge: "安全推荐",
            requires_admin: false,
            default_selected: true,
            paths: gpu_shader_paths,
            file_patterns: Vec::new(),
            is_recycle_bin: false,
        },
        JunkRuleSpec {
            id: "gpu_installer_cache",
            group: JunkGroup::Gpu,
            name: "显卡驱动安装包残留",
            description: "清理 NVIDIA/AMD 驱动安装后残留的下载器与解压安装目录。",
            risk_badge: "按需清理",
            requires_admin: true,
            default_selected: false,
            paths: gpu_inst_paths,
            file_patterns: Vec::new(),
            is_recycle_bin: false,
        },
        JunkRuleSpec {
            id: "browser_cache",
            group: JunkGroup::Browser,
            name: "浏览器网页与代码缓存",
            description: "仅清理 Chrome/Edge/Brave/Firefox 缓存目录，绝不触碰书签、密码、Cookie 与扩展。",
            risk_badge: "安全推荐",
            requires_admin: false,
            default_selected: true,
            paths: collect_browser_cache_paths(),
            file_patterns: Vec::new(),
            is_recycle_bin: false,
        },
        JunkRuleSpec {
            id: "im_media_cache",
            group: JunkGroup::App,
            name: "即时通讯临时缓存",
            description: "仅清理 QQ/微信/钉钉/飞书/Discord 临时缓存，绝不触碰微信聊天记录、文件与图片。",
            risk_badge: "安全推荐",
            requires_admin: false,
            default_selected: true,
            paths: collect_im_cache_paths(),
            file_patterns: Vec::new(),
            is_recycle_bin: false,
        },
        JunkRuleSpec {
            id: "game_launcher_cache",
            group: JunkGroup::App,
            name: "游戏平台网页缓存",
            description: "清理 Steam / Epic / 战网内嵌浏览器缓存与日志，不影响已安装游戏。",
            risk_badge: "安全推荐",
            requires_admin: false,
            default_selected: true,
            paths: collect_game_launcher_cache_paths(),
            file_patterns: Vec::new(),
            is_recycle_bin: false,
        },
        JunkRuleSpec {
            id: "dev_pkg_cache",
            group: JunkGroup::App,
            name: "开发工具与包管理器缓存",
            description: "清理 npm / pip / uv / NuGet / Yarn / Electron / VS Code 缓存（按需重新下载）。",
            risk_badge: "按需清理",
            requires_admin: false,
            default_selected: false,
            paths: dev_paths,
            file_patterns: Vec::new(),
            is_recycle_bin: false,
        },
        JunkRuleSpec {
            id: "recycle_bin",
            group: JunkGroup::Recycle,
            name: "Windows 回收站",
            description: "清空所有固定磁盘上的 Windows 回收站内容（清空后不可直接还原）。",
            risk_badge: "谨慎确认",
            requires_admin: false,
            default_selected: false,
            paths: Vec::new(),
            file_patterns: Vec::new(),
            is_recycle_bin: true,
        },
    ]
}

fn query_recycle_bin_stats() -> (u64, u64) {
    let mut info = SHQUERYRBINFO {
        cbSize: std::mem::size_of::<SHQUERYRBINFO>() as u32,
        ..Default::default()
    };
    let hr = unsafe { SHQueryRecycleBinW(PCWSTR::null(), &mut info) };
    if hr.is_ok() {
        (info.i64Size.max(0) as u64, info.i64NumItems.max(0) as u64)
    } else {
        (0, 0)
    }
}

fn measure_dir_matching_patterns(
    root: &Path,
    patterns: &[String],
    max_files: u64,
    timeout_ms: u32,
    cancel: Option<&AtomicBool>,
) -> (u64, u64, bool) {
    if !is_existing_real_dir(root) {
        return (0, 0, false);
    }
    let deadline = Instant::now() + Duration::from_millis(timeout_ms as u64);
    let mut stack = vec![root.to_path_buf()];
    let mut total_bytes = 0u64;
    let mut matched_files = 0u64;
    let mut visited_files = 0u64;
    let mut truncated = false;

    while let Some(dir) = stack.pop() {
        if is_cancelled(cancel) {
            break;
        }
        if Instant::now() >= deadline {
            truncated = true;
            break;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if is_cancelled(cancel) {
                return (total_bytes, matched_files, truncated);
            }
            if visited_files >= max_files || Instant::now() >= deadline {
                truncated = true;
                return (total_bytes, matched_files, truncated);
            }
            let p = entry.path();
            if is_reparse_point_path(&p) {
                continue;
            }
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_dir() {
                stack.push(p);
            } else if ft.is_file() {
                visited_files += 1;
                let fname = entry.file_name().to_string_lossy().into_owned();
                if matches_any_pattern(&fname, patterns) {
                    matched_files += 1;
                    if let Ok(meta) = entry.metadata() {
                        total_bytes = total_bytes.saturating_add(meta.len());
                    }
                }
            }
        }
    }

    (total_bytes, matched_files, truncated)
}

fn measure_rule_paths(
    paths: &[String],
    file_patterns: &[String],
    cancel: Option<&AtomicBool>,
) -> (Vec<String>, u64, u64, bool) {
    let mut existing = Vec::new();
    let mut total_bytes = 0u64;
    let mut total_files = 0u64;
    let mut truncated = false;

    for raw in paths {
        if is_cancelled(cancel) {
            break;
        }
        let p = Path::new(raw);
        if !is_existing_real_dir(p) {
            continue;
        }
        existing.push(raw.clone());
        if file_patterns.is_empty() {
            if let Some(stats) =
                deskpilot_scan::scan_dir_stats_impl(raw, -1, JUNK_SCAN_MAX_FILES, JUNK_SCAN_TIMEOUT_MS)
            {
                total_bytes = total_bytes.saturating_add(stats.total_bytes);
                total_files = total_files.saturating_add(stats.file_count);
                if stats.truncated != 0 {
                    truncated = true;
                }
            }
        } else {
            let (b, f, t) = measure_dir_matching_patterns(
                p,
                file_patterns,
                JUNK_SCAN_MAX_FILES,
                JUNK_SCAN_TIMEOUT_MS,
                cancel,
            );
            total_bytes = total_bytes.saturating_add(b);
            total_files = total_files.saturating_add(f);
            truncated |= t;
        }
    }

    (existing, total_bytes, total_files, truncated)
}

// ---------------------------------------------------------------------------
// Unregistered Orphan App Radar
// ---------------------------------------------------------------------------

#[derive(Default)]
struct KnownAppEvidence {
    active_dirs: Vec<String>,
    active_dir_keys: HashSet<String>,
    registered_tokens: HashSet<String>,
}

impl KnownAppEvidence {
    fn add_dir(&mut self, raw: &str) {
        let norm = normalize_win_path(raw);
        if norm.is_empty() || normalized_path_depth(&norm) < 2 {
            return;
        }
        let key = norm.to_ascii_lowercase();
        if self.active_dir_keys.insert(key) {
            self.active_dirs.push(norm);
        }
    }

    fn add_file_parent(&mut self, raw_file: &str) {
        let norm = normalize_win_path(raw_file);
        if norm.is_empty() {
            return;
        }
        if let Some(parent) = Path::new(&norm).parent() {
            self.add_dir(&parent.to_string_lossy());
        }
    }

    fn add_command_dir(&mut self, raw_cmd: &str) {
        let expanded = expand_env_vars(raw_cmd);
        if let Some((exe, _)) = split_command_and_args(&expanded)
            && is_rooted_win_path(&exe)
        {
            self.add_file_parent(&exe);
        }
    }

    fn add_token_phrase(&mut self, text: &str) {
        let trimmed = text.trim();
        if trimmed.len() >= 3 {
            self.registered_tokens.insert(trimmed.to_ascii_lowercase());
            let compact: String = trimmed
                .chars()
                .filter(|c| c.is_alphanumeric())
                .flat_map(char::to_lowercase)
                .collect();
            if compact.len() >= 3 {
                self.registered_tokens.insert(compact);
            }
            for word in trimmed.split(|c: char| !c.is_alphanumeric()) {
                if word.len() >= 4 {
                    self.registered_tokens.insert(word.to_ascii_lowercase());
                }
            }
        }
    }

    fn is_dir_claimed(&self, candidate_norm: &str, folder_name: &str) -> bool {
        let cand_key = candidate_norm.to_ascii_lowercase();
        if self.active_dir_keys.contains(&cand_key) {
            return true;
        }
        for known in &self.active_dirs {
            if is_same_or_under(known, candidate_norm) || is_same_or_under(candidate_norm, known) {
                return true;
            }
        }
        let lower = folder_name.trim().to_ascii_lowercase();
        if self.registered_tokens.contains(&lower) {
            return true;
        }
        let compact: String = lower.chars().filter(|c| c.is_alphanumeric()).collect();
        if compact.len() >= 3 && self.registered_tokens.contains(&compact) {
            return true;
        }
        false
    }
}

fn collect_known_app_evidence(cancel: Option<&AtomicBool>) -> KnownAppEvidence {
    let mut ev = KnownAppEvidence::default();

    // 1. Uninstall keys (HKLM 64/32 + HKCU 64/32)
    let uninstall_roots = [
        (HKEY_LOCAL_MACHINE, UNINSTALL_SUBKEY_64, KEY_READ | KEY_WOW64_64KEY),
        (HKEY_LOCAL_MACHINE, UNINSTALL_SUBKEY_32, KEY_READ | KEY_WOW64_64KEY),
        (HKEY_CURRENT_USER, UNINSTALL_SUBKEY_64, KEY_READ | KEY_WOW64_64KEY),
        (HKEY_CURRENT_USER, UNINSTALL_SUBKEY_64, KEY_READ | KEY_WOW64_32KEY),
    ];
    for (root, subkey, access) in uninstall_roots {
        if is_cancelled(cancel) {
            return ev;
        }
        let Ok(parent) = reg_open_key(root, subkey, access | KEY_ENUMERATE_SUB_KEYS) else {
            continue;
        };
        for sub_name in reg_enum_subkeys(parent.raw()) {
            if is_cancelled(cancel) {
                return ev;
            }
            ev.add_token_phrase(&sub_name);
            let Ok(child) = reg_open_key(parent.raw(), &sub_name, KEY_QUERY_VALUE) else {
                continue;
            };
            if let Some(dn) = reg_query_string(child.raw(), "DisplayName") {
                ev.add_token_phrase(&dn);
            }
            if let Some(pub_name) = reg_query_string(child.raw(), "Publisher") {
                ev.add_token_phrase(&pub_name);
            }
            if let Some(loc) = reg_query_string(child.raw(), "InstallLocation") {
                let expanded = expand_env_vars(&loc);
                ev.add_dir(&expanded);
            }
            if let Some(icon) = reg_query_string(child.raw(), "DisplayIcon") {
                let clean = icon.split(',').next().unwrap_or(&icon);
                let expanded = expand_env_vars(clean);
                if is_rooted_win_path(&expanded) {
                    ev.add_file_parent(&expanded);
                }
            }
            if let Some(uninst) = reg_query_string(child.raw(), "UninstallString") {
                ev.add_command_dir(&uninst);
            }
            if let Some(quiet) = reg_query_string(child.raw(), "QuietUninstallString") {
                ev.add_command_dir(&quiet);
            }
        }
    }

    // 2. App Paths
    for (root, access) in [
        (HKEY_LOCAL_MACHINE, KEY_READ | KEY_WOW64_64KEY),
        (HKEY_CURRENT_USER, KEY_READ),
    ] {
        if is_cancelled(cancel) {
            return ev;
        }
        let Ok(parent) = reg_open_key(root, APP_PATHS_SUBKEY, access | KEY_ENUMERATE_SUB_KEYS)
        else {
            continue;
        };
        for sub_name in reg_enum_subkeys(parent.raw()) {
            let Ok(child) = reg_open_key(parent.raw(), &sub_name, KEY_QUERY_VALUE) else {
                continue;
            };
            if let Some(def_val) = reg_query_string(child.raw(), "") {
                let expanded = expand_env_vars(&def_val);
                if is_rooted_win_path(&expanded) {
                    ev.add_file_parent(&expanded);
                }
            }
            if let Some(p) = reg_query_string(child.raw(), "Path") {
                for seg in expand_env_vars(&p).split(';') {
                    ev.add_dir(seg);
                }
            }
        }
    }

    // 3. Services ImagePath
    if !is_cancelled(cancel)
        && let Ok(services) = reg_open_key(
            HKEY_LOCAL_MACHINE,
            SERVICES_SUBKEY,
            KEY_READ | KEY_ENUMERATE_SUB_KEYS,
        )
    {
        for svc_name in reg_enum_subkeys(services.raw()) {
            if is_cancelled(cancel) {
                return ev;
            }
            let Ok(child) = reg_open_key(services.raw(), &svc_name, KEY_QUERY_VALUE) else {
                continue;
            };
            if let Some(img) = reg_query_string(child.raw(), "ImagePath") {
                ev.add_command_dir(&img);
            }
        }
    }

    // 4. Run / RunOnce
    for (root, subkey, access) in [
        (HKEY_CURRENT_USER, RUN_SUBKEY_HKCU, KEY_READ),
        (HKEY_CURRENT_USER, RUNONCE_SUBKEY, KEY_READ),
        (HKEY_LOCAL_MACHINE, RUN_SUBKEY_HKLM, KEY_READ | KEY_WOW64_64KEY),
        (HKEY_LOCAL_MACHINE, RUN_SUBKEY_HKLM32, KEY_READ | KEY_WOW64_64KEY),
        (HKEY_LOCAL_MACHINE, RUNONCE_SUBKEY, KEY_READ | KEY_WOW64_64KEY),
        (HKEY_LOCAL_MACHINE, RUNONCE_SUBKEY_32, KEY_READ | KEY_WOW64_64KEY),
    ] {
        if is_cancelled(cancel) {
            return ev;
        }
        if let Ok(key) = reg_open_key(root, subkey, access) {
            for (_, cmd) in reg_enum_string_values(key.raw()) {
                ev.add_command_dir(&cmd);
            }
        }
    }

    // 5. Desktop & Start Menu .lnk targets
    let mut lnk_roots = Vec::new();
    if let Some(d) = desktop_scan::user_desktop_dir() {
        lnk_roots.push(d);
    }
    if let Some(d) = desktop_scan::public_desktop_dir() {
        lnk_roots.push(d);
    }
    if let Some(a) = env_dir("APPDATA") {
        lnk_roots.push(a.join(r"Microsoft\Windows\Start Menu\Programs"));
    }
    if let Some(pd) = env_dir("ProgramData") {
        lnk_roots.push(pd.join(r"Microsoft\Windows\Start Menu\Programs"));
    }
    for root in lnk_roots {
        if is_cancelled(cancel) {
            return ev;
        }
        collect_lnk_targets_bounded(&root, 2, cancel, &mut ev);
    }

    // 6. Running processes
    if !is_cancelled(cancel) {
        collect_running_process_dirs(&mut ev);
    }

    // 7. PATH env directories
    if let Ok(path_env) = std::env::var("PATH") {
        for seg in path_env.split(';') {
            let trimmed = seg.trim();
            if !trimmed.is_empty() {
                ev.add_dir(trimmed);
            }
        }
    }

    // 8. DeskPilot own paths
    if let Some(self_dir) = deskpilot_self_dir() {
        ev.add_dir(&self_dir.to_string_lossy());
    }
    if let Some(a) = env_dir("APPDATA") {
        ev.add_dir(&a.join("DeskPilot").to_string_lossy());
    }

    ev
}

fn collect_lnk_targets_bounded(
    dir: &Path,
    max_depth: usize,
    cancel: Option<&AtomicBool>,
    ev: &mut KnownAppEvidence,
) {
    if is_cancelled(cancel) || !is_existing_real_dir(dir) {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if is_cancelled(cancel) {
            return;
        }
        let p = entry.path();
        if is_reparse_point_path(&p) {
            continue;
        }
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_dir() && max_depth > 0 {
            collect_lnk_targets_bounded(&p, max_depth - 1, cancel, ev);
        } else if ft.is_file()
            && p.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("lnk"))
            && let Some(target) = desktop_scan::resolve_shortcut_target(&p)
        {
            let expanded = expand_env_vars(&target);
            if is_rooted_win_path(&expanded) {
                ev.add_file_parent(&expanded);
            }
        }
    }
}

fn collect_running_process_dirs(ev: &mut KnownAppEvidence) {
    let snap = match unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) } {
        Ok(h) if h != INVALID_HANDLE_VALUE => HandleGuard(h),
        _ => return,
    };
    let mut entry = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    if unsafe { Process32FirstW(snap.raw(), &mut entry) }.is_err() {
        return;
    }
    loop {
        if entry.th32ProcessID > 4
            && let Ok(proc_raw) =
                unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, entry.th32ProcessID) }
        {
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
                let exe = OsString::from_wide(&buf[..len as usize])
                    .to_string_lossy()
                    .into_owned();
                ev.add_file_parent(&exe);
            }
        }
        if unsafe { Process32NextW(snap.raw(), &mut entry) }.is_err() {
            break;
        }
    }
}

fn is_whitelisted_orphan_name(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    if lower.is_empty() || lower.starts_with('.') || lower.starts_with('$') {
        return true;
    }
    if ORPHAN_WHITELIST_NAMES.contains(&lower.as_str()) {
        return true;
    }
    if lower.starts_with("microsoft")
        || lower.starts_with("windows")
        || lower.contains("driver")
        || lower.contains("nvidia")
        || lower.contains("intel")
        || lower.contains("realtek")
    {
        return true;
    }
    false
}

fn list_non_system_fixed_drives() -> Vec<PathBuf> {
    let sys_letter = system_drive_root()
        .to_string_lossy()
        .chars()
        .next()
        .unwrap_or('C')
        .to_ascii_uppercase();
    let mut roots = Vec::new();
    for b in b'A'..=b'Z' {
        let ch = b as char;
        if ch == sys_letter {
            continue;
        }
        let root_str = format!("{ch}:\\");
        let wide = to_wide_null(&root_str);
        if unsafe { GetDriveTypeW(PCWSTR(wide.as_ptr())) } == DRIVE_FIXED_TYPE {
            roots.push(PathBuf::from(root_str));
        }
    }
    roots
}

fn dir_has_direct_exe(dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    for entry in entries.flatten().take(48) {
        let p = entry.path();
        if p.is_file()
            && p.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
        {
            return true;
        }
    }
    false
}

fn scan_orphan_app_candidates(cancel: Option<&AtomicBool>) -> Vec<JunkCategoryInfo> {
    if is_cancelled(cancel) {
        return Vec::new();
    }
    let evidence = collect_known_app_evidence(cancel);
    if is_cancelled(cancel) {
        return Vec::new();
    }

    // Roots with 1-level vendor drill-down (Program Files + %LocalAppData%\Programs + non-sys Program Files*)
    let mut pf_roots: Vec<(PathBuf, bool)> = Vec::new();
    let mut seen_roots = HashSet::new();
    let mut add_root = |p: PathBuf, admin: bool, list: &mut Vec<(PathBuf, bool)>| {
        let key = normalize_win_path_key(&p.to_string_lossy());
        if !key.is_empty() && seen_roots.insert(key) && is_existing_real_dir(&p) {
            list.push((p, admin));
        }
    };

    for var in ["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"] {
        if let Some(p) = env_dir(var) {
            add_root(p, true, &mut pf_roots);
        }
    }
    if let Some(local) = env_dir("LOCALAPPDATA") {
        add_root(local.join("Programs"), false, &mut pf_roots);
    }
    for drv in list_non_system_fixed_drives() {
        add_root(drv.join("Program Files"), true, &mut pf_roots);
        add_root(drv.join("Program Files (x86)"), true, &mut pf_roots);
    }

    // Data roots (direct children only)
    let mut data_roots: Vec<(PathBuf, bool)> = Vec::new();
    if let Some(pd) = env_dir("ProgramData") {
        add_root(pd, true, &mut data_roots);
    }
    if let Some(l) = env_dir("LOCALAPPDATA") {
        add_root(l, false, &mut data_roots);
    }
    if let Some(a) = env_dir("APPDATA") {
        add_root(a, false, &mut data_roots);
    }

    let mut raw_candidates: Vec<(String, String, bool)> = Vec::new(); // (display_name, norm_path, requires_admin)
    let mut seen_cand = HashSet::new();

    // Enumerate Program Files roots with 1-level vendor drill-down.
    for (root, requires_admin) in pf_roots {
        if is_cancelled(cancel) {
            return Vec::new();
        }
        let Ok(entries) = fs::read_dir(&root) else {
            continue;
        };
        for entry in entries.flatten() {
            if is_cancelled(cancel) {
                return Vec::new();
            }
            let p = entry.path();
            if !is_existing_real_dir(&p) {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if is_whitelisted_orphan_name(&name) {
                continue;
            }
            let norm = normalize_win_path(&p.to_string_lossy());
            let should_drill = is_shared_container_dir(&p)
                || (!dir_has_direct_exe(&p) && evidence.is_dir_claimed(&norm, &name));
            if should_drill {
                if let Ok(sub_entries) = fs::read_dir(&p) {
                    for sub in sub_entries.flatten() {
                        if is_cancelled(cancel) {
                            return Vec::new();
                        }
                        let sp = sub.path();
                        if !is_existing_real_dir(&sp) || !is_safe_removable_dir(&sp) {
                            continue;
                        }
                        let sub_name = sub.file_name().to_string_lossy().into_owned();
                        if is_whitelisted_orphan_name(&sub_name) {
                            continue;
                        }
                        let sub_norm = normalize_win_path(&sp.to_string_lossy());
                        if evidence.is_dir_claimed(&sub_norm, &sub_name) {
                            continue;
                        }
                        if seen_cand.insert(sub_norm.to_ascii_lowercase()) {
                            raw_candidates.push((
                                format!("{name} / {sub_name}"),
                                sub_norm,
                                requires_admin,
                            ));
                        }
                    }
                }
            } else if is_safe_removable_dir(&p)
                && !evidence.is_dir_claimed(&norm, &name)
                && seen_cand.insert(norm.to_ascii_lowercase())
            {
                raw_candidates.push((name, norm, requires_admin));
            }
        }
    }

    // Enumerate ProgramData / LocalAppData / Roaming direct children.
    for (root, requires_admin) in data_roots {
        if is_cancelled(cancel) {
            return Vec::new();
        }
        let Ok(entries) = fs::read_dir(&root) else {
            continue;
        };
        for entry in entries.flatten() {
            if is_cancelled(cancel) {
                return Vec::new();
            }
            let p = entry.path();
            if !is_existing_real_dir(&p) || !is_safe_removable_dir(&p) {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if is_whitelisted_orphan_name(&name) {
                continue;
            }
            let norm = normalize_win_path(&p.to_string_lossy());
            if evidence.is_dir_claimed(&norm, &name) {
                continue;
            }
            if seen_cand.insert(norm.to_ascii_lowercase()) {
                raw_candidates.push((name, norm, requires_admin));
            }
        }
    }

    let mut sized: Vec<JunkCategoryInfo> = Vec::new();
    for (display_name, norm_path, requires_admin) in raw_candidates {
        if is_cancelled(cancel) {
            break;
        }
        let Some(stats) = deskpilot_scan::scan_dir_stats_impl(
            &norm_path,
            -1,
            ORPHAN_SCAN_MAX_FILES,
            ORPHAN_SCAN_TIMEOUT_MS,
        ) else {
            continue;
        };
        if stats.total_bytes < ORPHAN_MIN_BYTES {
            continue;
        }
        sized.push(JunkCategoryInfo {
            id: format!("orphan_app:{}", norm_path.to_ascii_lowercase()),
            group: JunkGroup::OrphanApps,
            name: display_name,
            description: format!("未在系统卸载列表中登记的疑似孤儿目录：{norm_path}"),
            risk_badge: "谨慎确认".to_string(),
            requires_admin,
            default_selected: false,
            selected: false,
            paths: vec![norm_path.clone()],
            file_patterns: Vec::new(),
            size_bytes: stats.total_bytes,
            file_count: stats.file_count,
            truncated: stats.truncated != 0,
            is_recycle_bin: false,
            is_orphan_app: true,
            open_dir: norm_path,
        });
    }

    sized.sort_by(|a, b| b.size_bytes.cmp(&a.size_bytes));
    sized.truncate(ORPHAN_MAX_CANDIDATES);
    sized
}

/// Scans all 13 curated system junk rules and dynamically appends unregistered orphan app candidates.
/// Supports cooperative cancellation via `cancel` between rules and orphan candidates.
pub fn scan_system_junk(cancel: Option<&AtomicBool>) -> Vec<JunkCategoryInfo> {
    let rules = build_builtin_junk_rules();
    let mut results = Vec::with_capacity(rules.len() + 16);

    for rule in rules {
        if is_cancelled(cancel) {
            return results;
        }

        if rule.is_recycle_bin {
            let (size_bytes, file_count) = query_recycle_bin_stats();
            results.push(JunkCategoryInfo {
                id: rule.id.to_string(),
                group: rule.group,
                name: rule.name.to_string(),
                description: rule.description.to_string(),
                risk_badge: rule.risk_badge.to_string(),
                requires_admin: rule.requires_admin,
                default_selected: rule.default_selected,
                selected: rule.default_selected && size_bytes > 0,
                paths: Vec::new(),
                file_patterns: Vec::new(),
                size_bytes,
                file_count,
                truncated: false,
                is_recycle_bin: true,
                is_orphan_app: false,
                open_dir: String::new(),
            });
            continue;
        }

        let (existing_paths, size_bytes, file_count, truncated) =
            measure_rule_paths(&rule.paths, &rule.file_patterns, cancel);
        let open_dir = existing_paths.first().cloned().unwrap_or_default();

        results.push(JunkCategoryInfo {
            id: rule.id.to_string(),
            group: rule.group,
            name: rule.name.to_string(),
            description: rule.description.to_string(),
            risk_badge: rule.risk_badge.to_string(),
            requires_admin: rule.requires_admin,
            default_selected: rule.default_selected,
            selected: rule.default_selected && size_bytes > 0,
            paths: existing_paths,
            file_patterns: rule.file_patterns,
            size_bytes,
            file_count,
            truncated,
            is_recycle_bin: false,
            is_orphan_app: false,
            open_dir,
        });
    }

    if !is_cancelled(cancel) {
        let orphans = scan_orphan_app_candidates(cancel);
        results.extend(orphans);
    }

    results
}

// ---------------------------------------------------------------------------
// Transactional Junk Cleanup (Never Cancellable Mid-Flight)
// ---------------------------------------------------------------------------

fn clear_readonly_attr(wide_path: &[u16], attrs: u32) {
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

#[derive(Default)]
struct ContainerCleanStats {
    deleted_files: u64,
    freed_bytes: u64,
    skipped_locked: u64,
    access_denied: bool,
}

fn clean_children_inside_dir(
    dir: &Path,
    is_container_root: bool,
    patterns: &[String],
    stats: &mut ContainerCleanStats,
) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };

    for entry in entries.flatten() {
        let child = entry.path();
        let wide = to_wide_null(&child.to_string_lossy());
        let attrs = unsafe { GetFileAttributesW(PCWSTR(wide.as_ptr())) };
        if attrs == INVALID_FILE_ATTRIBUTES {
            continue;
        }
        // Reparse-point safety: never follow or recurse into junctions/symlinks.
        if (attrs & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0 {
            continue;
        }

        let is_dir = (attrs & FILE_ATTRIBUTE_DIRECTORY.0) != 0;
        if is_dir {
            clean_children_inside_dir(&child, false, patterns, stats);
            // When cleaning all children (no file patterns), remove now-empty child dirs,
            // NEVER removing the container root itself.
            if patterns.is_empty() {
                clear_readonly_attr(&wide, attrs);
                let _ = unsafe { RemoveDirectoryW(PCWSTR(wide.as_ptr())) };
            }
        } else {
            if !patterns.is_empty() {
                let fname = entry.file_name().to_string_lossy().into_owned();
                if !matches_any_pattern(&fname, patterns) {
                    continue;
                }
            }
            let file_len = fs::symlink_metadata(&child).map(|m| m.len()).unwrap_or(0);
            clear_readonly_attr(&wide, attrs);
            if unsafe { DeleteFileW(PCWSTR(wide.as_ptr())) }.is_ok() {
                stats.deleted_files += 1;
                stats.freed_bytes = stats.freed_bytes.saturating_add(file_len);
            } else {
                let err = unsafe { GetLastError() };
                if err == ERROR_ACCESS_DENIED {
                    stats.access_denied = true;
                }
                stats.skipped_locked += 1;
            }
        }
    }

    let _ = is_container_root;
}

/// Executes cleanup for all selected junk categories.
/// Intentionally takes NO cancellation token: in-flight file cleanup runs to completion.
pub fn clean_selected_junk(categories: &[JunkCategoryInfo]) -> CleanupExecutionSummary {
    let mut summary = CleanupExecutionSummary::default();
    let mut seen_paths: HashMap<String, ()> = HashMap::new();

    for cat in categories.iter().filter(|c| c.selected) {
        if cat.is_recycle_bin {
            let (before_bytes, before_items) = query_recycle_bin_stats();
            if before_items == 0 && before_bytes == 0 {
                summary.succeeded += 1;
                continue;
            }
            let res = unsafe { SHEmptyRecycleBinW(None, PCWSTR::null(), SHERB_SILENT_ALL) };
            let (after_bytes, _) = query_recycle_bin_stats();
            if res.is_ok() || after_bytes < before_bytes {
                summary.succeeded += 1;
                summary.freed_bytes = summary
                    .freed_bytes
                    .saturating_add(before_bytes.saturating_sub(after_bytes));
            } else if let Err(err) = res {
                summary.failed += 1;
                summary
                    .messages
                    .push(format!("清空回收站失败: {err}"));
            }
            continue;
        }

        if cat.is_orphan_app {
            let mut cat_ok = true;
            for raw in &cat.paths {
                let norm = normalize_win_path(raw);
                let p = Path::new(&norm);
                if !is_safe_removable_dir(p) || is_critical_system_path(p) {
                    cat_ok = false;
                    summary
                        .messages
                        .push(format!("安全拦截：拒绝删除受保护目录 {norm}"));
                    continue;
                }
                let outcome = force_delete_path_tree(p);
                summary.freed_bytes = summary.freed_bytes.saturating_add(outcome.deleted_bytes);
                summary.reboot_scheduled += outcome.reboot_scheduled;
                if outcome.access_denied {
                    summary.needs_elevation = true;
                }
                if outcome.still_exists && outcome.reboot_scheduled == 0 {
                    cat_ok = false;
                    summary
                        .messages
                        .push(format!("未能完全移除孤儿目录：{norm}"));
                }
            }
            if cat_ok {
                summary.succeeded += 1;
            } else {
                summary.failed += 1;
            }
            continue;
        }

        // Standard cache category: delete matching children INSIDE each container,
        // NEVER deleting the container directory itself.
        let mut stats = ContainerCleanStats::default();
        for raw in &cat.paths {
            let norm = normalize_win_path(raw);
            if norm.is_empty() || normalized_path_depth(&norm) < 3 {
                continue;
            }
            let dedup_key = format!("{}|{}", norm.to_ascii_lowercase(), cat.file_patterns.join(","));
            if seen_paths.insert(dedup_key, ()).is_some() {
                continue;
            }
            let container = Path::new(&norm);
            if !is_existing_real_dir(container) {
                continue;
            }
            clean_children_inside_dir(container, true, &cat.file_patterns, &mut stats);
        }

        summary.freed_bytes = summary.freed_bytes.saturating_add(stats.freed_bytes);
        if stats.access_denied && cat.requires_admin {
            summary.needs_elevation = true;
        }
        summary.succeeded += 1;
        if stats.skipped_locked > 0 {
            summary.messages.push(format!(
                "{}：已跳过 {} 个正在占用的文件",
                cat.name, stats.skipped_locked
            ));
        }
    }

    summary
}

// ---------------------------------------------------------------------------
// Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wildcard_matcher_handles_stars_question_and_case() {
        assert!(matches_wildcard_ci("thumbcache_256.db", "thumbcache_*.db"));
        assert!(matches_wildcard_ci("THUMBCACHE_96.DB", "thumbcache_*.db"));
        assert!(!matches_wildcard_ci("iconcache_256.db", "thumbcache_*.db"));
        assert!(matches_wildcard_ci("CBS.log", "*.log"));
        assert!(matches_wildcard_ci("dism.ETL", "*.etl"));
        assert!(!matches_wildcard_ci("readme.txt", "*.log"));
        assert!(matches_wildcard_ci("a1b.tmp", "a?b.tmp"));
        assert!(!matches_wildcard_ci("a12b.tmp", "a?b.tmp"));
    }

    #[test]
    fn builtin_junk_rules_cover_all_13_and_protect_sensitive_user_data() {
        let rules = build_builtin_junk_rules();
        assert_eq!(rules.len(), 13);

        let ids: Vec<&str> = rules.iter().map(|r| r.id).collect();
        for expected in [
            "user_temp",
            "win_temp",
            "windows_update_cache",
            "wer_and_dumps",
            "explorer_thumb_cache",
            "windows_inet_logs",
            "gpu_shader_cache",
            "gpu_installer_cache",
            "browser_cache",
            "im_media_cache",
            "game_launcher_cache",
            "dev_pkg_cache",
            "recycle_bin",
        ] {
            assert!(ids.contains(&expected), "missing junk rule: {expected}");
        }

        // Verify sensitive browser & WeChat paths are NEVER targeted.
        let browser = rules.iter().find(|r| r.id == "browser_cache").unwrap();
        for p in &browser.paths {
            let lower = p.to_ascii_lowercase();
            assert!(!lower.contains("bookmarks"), "browser rule must not touch bookmarks: {p}");
            assert!(!lower.contains("login data"), "browser rule must not touch passwords: {p}");
            assert!(!lower.contains("cookies"), "browser rule must not touch cookies: {p}");
            assert!(!lower.contains("extensions"), "browser rule must not touch extensions: {p}");
        }

        let im = rules.iter().find(|r| r.id == "im_media_cache").unwrap();
        for p in &im.paths {
            let lower = p.to_ascii_lowercase();
            assert!(!lower.ends_with(r"\msg"), "IM rule must not touch WeChat Msg: {p}");
            assert!(
                !lower.contains(r"\filestorage\file"),
                "IM rule must not touch WeChat FileStorage\\File: {p}"
            );
            assert!(
                !lower.contains(r"\filestorage\image"),
                "IM rule must not touch WeChat FileStorage\\Image: {p}"
            );
        }

        // Verify default unchecked safety rules.
        for unchecked_id in [
            "windows_inet_logs",
            "gpu_installer_cache",
            "dev_pkg_cache",
            "recycle_bin",
        ] {
            let r = rules.iter().find(|r| r.id == unchecked_id).unwrap();
            assert!(
                !r.default_selected,
                "rule {unchecked_id} must default to unchecked"
            );
        }
    }

    #[test]
    fn clean_standard_category_keeps_container_and_respects_patterns() {
        let base = std::env::temp_dir().join(format!(
            "dp_junk_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        fs::create_dir_all(&base).unwrap();
        let match_file = base.join("thumbcache_256.db");
        let keep_file = base.join("important.txt");
        fs::write(&match_file, b"0123456789").unwrap();
        fs::write(&keep_file, b"keep-me").unwrap();

        let cat = JunkCategoryInfo {
            id: "test_thumb".to_string(),
            group: JunkGroup::System,
            name: "Test".to_string(),
            description: String::new(),
            risk_badge: "安全推荐".to_string(),
            requires_admin: false,
            default_selected: true,
            selected: true,
            paths: vec![normalize_win_path(&base.to_string_lossy())],
            file_patterns: vec!["thumbcache_*.db".to_string()],
            size_bytes: 10,
            file_count: 1,
            truncated: false,
            is_recycle_bin: false,
            is_orphan_app: false,
            open_dir: String::new(),
        };

        let summary = clean_selected_junk(&[cat]);
        assert_eq!(summary.succeeded, 1);
        assert_eq!(summary.freed_bytes, 10);
        assert!(base.is_dir(), "container directory must be preserved");
        assert!(!match_file.exists(), "matching file must be deleted");
        assert!(keep_file.exists(), "non-matching file must be preserved");

        let _ = fs::remove_dir_all(&base);
    }
}
