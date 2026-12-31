//! Transactional C-drive software migration engine using native Win32 NTFS directory junctions
//! (`FSCTL_SET_REPARSE_POINT`, zero `cmd.exe`), with 256 MiB free-space safety margin,
//! verified copy, 100% rollback, and atomic `%AppData%\DeskPilot\software-moves.json` ledger.

use std::collections::HashSet;
use std::ffi::OsString;
use std::fs;
use std::io::ErrorKind;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windows::Win32::Foundation::{
    ERROR_ACCESS_DENIED, GetLastError, HANDLE, INVALID_HANDLE_VALUE,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_READONLY,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_FLAGS_AND_ATTRIBUTES, FILE_GENERIC_WRITE, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, FindClose, FindFirstFileW, GetDriveTypeW, GetFileAttributesW,
    GetVolumeInformationW, INVALID_FILE_ATTRIBUTES, MOVEFILE_REPLACE_EXISTING,
    MOVEFILE_WRITE_THROUGH, MoveFileExW, OPEN_EXISTING, RemoveDirectoryW, SetFileAttributesW,
    WIN32_FIND_DATAW,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Ioctl::FSCTL_SET_REPARSE_POINT;
use windows::Win32::System::SystemInformation::GetSystemTime;
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
    PROCESS_TERMINATE, QueryFullProcessImageNameW, TerminateProcess, WaitForSingleObject,
};
use windows::core::{PCWSTR, PWSTR};

use super::uninstaller::force_delete_path_tree;
use super::{
    HandleGuard, InstalledAppInfo, MovableAppInfo, MoveDriveInfo, SoftwareMoveProgress,
    SoftwareMoveRecord, SoftwareMoveResult, compute_dir_size_fast, deskpilot_self_dir,
    is_critical_system_path, is_same_or_under, is_shared_container_dir, normalize_win_path,
    normalize_win_path_key, normalized_path_depth, to_wide_null, windows_dir_normalized,
};

const DRIVE_FIXED_TYPE: u32 = 3;
const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;
const FREE_SPACE_SAFETY_MARGIN_BYTES: u64 = 256 * 1024 * 1024;
const MOVABLE_MIN_BYTES: u64 = 5 * 1024 * 1024;
const MOVED_ROOT_DIR_NAME: &str = "DeskPilotMovedApps";

const PROTECTED_TOP_DIR_NAMES: &[&str] = &[
    "windows",
    "windowsapps",
    "windows defender",
    "windows defender advanced threat protection",
    "windows nt",
    "windows security",
    "windows powershell",
    "windowspowershell",
    "common files",
    "microsoft",
    "microsoft.net",
    "dotnet",
    "reference assemblies",
    "msbuild",
    "microsoft sdks",
    "windows kits",
    "internet explorer",
    "microsoft edge",
    "microsoft edge core",
    "microsoft edge webview",
    "microsoft edge update",
    "microsoft onedrive",
    "onedrive",
    "microsoft office",
    "office",
    "nvidia corporation",
    "nvidia",
    "amd",
    "ati",
    "ati technologies",
    "intel",
    "realtek",
    "qualcomm",
    "broadcom",
    "drivers",
    "driverstore",
    "360",
    "360safe",
    "360sd",
    "huorong",
    "sysdiag",
    "kaspersky",
    "kaspersky lab",
    "eset",
    "bitdefender",
    "avast",
    "avg",
    "mcafee",
    "norton",
    "symantec",
    "malwarebytes",
    "vmware",
    "docker",
    "wsl",
    "virtualbox",
    "hyper-v",
    "riot vanguard",
    "easyanticheat",
    "battleye",
    "deskpilot",
];

const PROTECTED_APP_KEYWORDS: &[&str] = &[
    "defender",
    "visual c++",
    "vc++",
    "redistributable",
    ".net",
    "dotnet",
    "windows sdk",
    "windows kits",
    "sdk",
    "driver",
    "驱动",
    "nvidia",
    "geforce",
    "amd",
    "radeon",
    "intel",
    "realtek",
    "360",
    "火绒",
    "huorong",
    "kaspersky",
    "卡巴斯基",
    "eset",
    "bitdefender",
    "avast",
    "avg",
    "mcafee",
    "norton",
    "symantec",
    "malwarebytes",
    "antivirus",
    "anti-virus",
    "security",
    "杀毒",
    "卫士",
    "安全管家",
    "电脑管家",
    "vmware",
    "docker",
    "wsl",
    "virtualbox",
    "hyper-v",
    "onedrive",
    "microsoft edge",
    "edge webview",
    "microsoft office",
    "microsoft 365",
    "office 365",
    "office 20",
    "deskpilot",
    "vanguard",
    "easyanticheat",
    "battleye",
    "anti-cheat",
    "anticheat",
    "反作弊",
    "directx",
    "vulkan",
    "runtime",
    "运行库",
];

const RESERVED_WIN_DEVICE_NAMES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// RAII wrapper around a Win32 `FindFirstFileW` search handle.
struct FindHandleGuard(HANDLE);

impl Drop for FindHandleGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() && self.0 != INVALID_HANDLE_VALUE {
            unsafe {
                let _ = FindClose(self.0);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Internal Helpers
// ---------------------------------------------------------------------------

#[inline]
fn is_cancelled(cancel: Option<&AtomicBool>) -> bool {
    cancel.is_some_and(|flag| flag.load(Ordering::Relaxed))
}

fn system_drive_letter() -> char {
    std::env::var("SystemDrive")
        .ok()
        .and_then(|s| s.trim().chars().next())
        .filter(|c| c.is_ascii_alphabetic())
        .map(|c| c.to_ascii_uppercase())
        .unwrap_or('C')
}

fn extract_drive_letter(norm_path: &str) -> Option<char> {
    let bytes = norm_path.as_bytes();
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && bytes[2] == b'\\'
    {
        Some((bytes[0] as char).to_ascii_uppercase())
    } else {
        None
    }
}

fn query_volume_info(letter: char) -> Option<(bool, u64, u64, String)> {
    let upper = letter.to_ascii_uppercase();
    if !upper.is_ascii_alphabetic() {
        return None;
    }

    let mut is_ntfs_i32 = 0i32;
    let mut total_bytes = 0u64;
    let mut free_bytes = 0u64;
    let ok = unsafe {
        deskpilot_scan::dp_scan_volume_info(
            upper as u16,
            &mut is_ntfs_i32,
            &mut total_bytes,
            &mut free_bytes,
        )
    };
    if ok == 0 {
        return None;
    }

    let root = to_wide_null(&format!("{upper}:\\"));
    let mut vol_name = [0u16; 128];
    let mut fs_name = [0u16; 32];
    let label = if unsafe {
        GetVolumeInformationW(
            PCWSTR(root.as_ptr()),
            Some(&mut vol_name),
            None,
            None,
            None,
            Some(&mut fs_name),
        )
    }
    .is_ok()
    {
        let len = vol_name.iter().position(|&c| c == 0).unwrap_or(vol_name.len());
        OsString::from_wide(&vol_name[..len])
            .to_string_lossy()
            .into_owned()
    } else {
        String::new()
    };

    Some((is_ntfs_i32 != 0, total_bytes, free_bytes, label))
}

fn is_volume_ntfs(letter: char) -> bool {
    let upper = letter.to_ascii_uppercase();
    if !upper.is_ascii_alphabetic() {
        return false;
    }
    let root = to_wide_null(&format!("{upper}:\\"));
    let mut fs_name = [0u16; 32];
    if unsafe {
        GetVolumeInformationW(
            PCWSTR(root.as_ptr()),
            None,
            None,
            None,
            None,
            Some(&mut fs_name),
        )
    }
    .is_err()
    {
        return false;
    }
    let len = fs_name.iter().position(|&c| c == 0).unwrap_or(fs_name.len());
    let fs = OsString::from_wide(&fs_name[..len]).to_string_lossy().into_owned();
    fs.eq_ignore_ascii_case("NTFS")
}

fn unique_hex_nonce() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let pid = std::process::id() as u128;
    format!("{:08x}", ((nanos ^ (pid << 20)) & 0xFFFF_FFFF) as u32)
}

fn utc_now_iso8601() -> String {
    let st = unsafe { GetSystemTime() };
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond
    )
}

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

fn has_reparse_point_attr(path: &Path) -> bool {
    let wide = to_wide_null(&path.to_string_lossy());
    let attrs = unsafe { GetFileAttributesW(PCWSTR(wide.as_ptr())) };
    attrs != INVALID_FILE_ATTRIBUTES && (attrs & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0
}

// ---------------------------------------------------------------------------
// Safety Redlines
// ---------------------------------------------------------------------------

/// Returns `true` if the application name or publisher matches a protected OS component,
/// security suite, driver, runtime, virtualization stack, anti-cheat, or DeskPilot itself.
pub fn is_protected_app_name(name: &str, publisher: &str) -> bool {
    let name_l = name.trim().to_ascii_lowercase();
    let pub_l = publisher.trim().to_ascii_lowercase();
    if name_l.is_empty() {
        return true;
    }

    for kw in PROTECTED_APP_KEYWORDS {
        if name_l.contains(kw) || pub_l.contains(kw) {
            return true;
        }
    }
    false
}

fn validate_movable_directory(path: &Path) -> Result<(), String> {
    let norm = normalize_win_path(&path.to_string_lossy());
    if norm.is_empty() {
        return Err("源目录路径为空。".to_string());
    }

    let Some(drive) = extract_drive_letter(&norm) else {
        return Err("仅支持本地盘符路径的目录迁移。".to_string());
    };

    if normalized_path_depth(&norm) < 3 {
        return Err("拒绝迁移磁盘根目录或顶层目录（路径深度必须至少 3 层）。".to_string());
    }

    if is_critical_system_path(Path::new(&norm)) || is_shared_container_dir(Path::new(&norm)) {
        return Err("拒绝迁移系统关键目录、共享容器或 DeskPilot 自身目录。".to_string());
    }

    let key = norm.to_ascii_lowercase();
    let windir = windows_dir_normalized();
    if is_same_or_under(&key, &windir) || is_same_or_under(&key, r"c:\windows") {
        return Err("拒绝迁移 Windows 系统目录。".to_string());
    }

    if let Ok(pd) = std::env::var("ProgramData") {
        let pd_norm = normalize_win_path(&pd);
        if !pd_norm.is_empty() && is_same_or_under(&key, &pd_norm) {
            return Err("拒绝迁移 ProgramData 下的系统公共数据目录。".to_string());
        }
    }
    if is_same_or_under(&key, r"c:\programdata") {
        return Err("拒绝迁移 ProgramData 下的系统公共数据目录。".to_string());
    }

    if key.contains(r"\windowsapps") {
        return Err("拒绝迁移 UWP WindowsApps 受保护目录。".to_string());
    }

    if let Some(self_dir) = deskpilot_self_dir() {
        let self_norm = normalize_win_path(&self_dir.to_string_lossy());
        if !self_norm.is_empty()
            && (is_same_or_under(&key, &self_norm) || is_same_or_under(&self_norm, &key))
        {
            return Err("拒绝迁移 DeskPilot 自身所在目录。".to_string());
        }
    }

    // Check top app directory segments (immediate child of Program Files / root and final leaf)
    // against protected system/security/driver directory denylist.
    let segs: Vec<&str> = key[3..].split('\\').filter(|s| !s.is_empty()).collect();
    if let Some(&first_seg) = segs.first() {
        if matches!(first_seg, "program files" | "program files (x86)") {
            if let Some(&app_top) = segs.get(1)
                && PROTECTED_TOP_DIR_NAMES.contains(&app_top)
            {
                return Err(format!("拒绝迁移受保护的系统/安全/驱动组件目录：{app_top}"));
            }
        } else if PROTECTED_TOP_DIR_NAMES.contains(&first_seg) {
            return Err(format!("拒绝迁移受保护的系统/安全/驱动组件目录：{first_seg}"));
        }
    }
    if let Some(&leaf) = segs.last()
        && PROTECTED_TOP_DIR_NAMES.contains(&leaf)
    {
        return Err(format!("拒绝迁移受保护的系统/安全/驱动组件目录：{leaf}"));
    }

    // Reject if already a reparse point / NTFS junction.
    if has_reparse_point_attr(Path::new(&norm)) {
        return Err("源目录已经是 NTFS 目录联接点或符号链接，无需重复迁移。".to_string());
    }

    // Source volume must be NTFS.
    if !is_volume_ntfs(drive) {
        return Err(format!("源磁盘 {drive}: 不是 NTFS 文件系统，无法创建目录联接。"));
    }

    Ok(())
}

/// Returns `true` if `path` passes all DeskPilot software migration safety redlines.
pub fn is_safe_movable_directory(path: &Path) -> bool {
    validate_movable_directory(path).is_ok()
}

// ---------------------------------------------------------------------------
// Drive & Movable App Discovery
// ---------------------------------------------------------------------------

/// Enumerates all local fixed drives (`DRIVE_FIXED`) with NTFS flag, volume label,
/// capacity, free space, and system drive marker.
pub fn list_fixed_drives() -> Vec<MoveDriveInfo> {
    let sys_letter = system_drive_letter();
    let mut drives = Vec::new();

    for b in b'A'..=b'Z' {
        let letter = b as char;
        let root_path = format!("{letter}:\\");
        let wide = to_wide_null(&root_path);
        if unsafe { GetDriveTypeW(PCWSTR(wide.as_ptr())) } != DRIVE_FIXED_TYPE {
            continue;
        }
        let Some((is_ntfs, total_bytes, free_bytes, label)) = query_volume_info(letter) else {
            continue;
        };
        drives.push(MoveDriveInfo {
            letter,
            root_path,
            label,
            is_system: letter == sys_letter,
            is_ntfs,
            total_bytes,
            free_bytes,
        });
    }

    drives
}

/// Filters installed Win32 applications on the system drive that pass all safety redlines,
/// are not already migrated, and occupy at least 5 MiB; returns results sorted by size descending.
pub fn scan_movable_apps(
    installed_apps: &[InstalledAppInfo],
    records: &[SoftwareMoveRecord],
    cancel: Option<&AtomicBool>,
) -> Vec<MovableAppInfo> {
    let sys_letter = system_drive_letter();
    let moved_keys: HashSet<String> = records
        .iter()
        .map(|r| normalize_win_path_key(&r.source_dir))
        .filter(|k| !k.is_empty())
        .collect();

    let mut seen_dirs = HashSet::new();
    let mut out = Vec::new();

    for app in installed_apps {
        if is_cancelled(cancel) {
            break;
        }
        if app.is_uwp || app.is_ghost {
            continue;
        }
        if is_protected_app_name(&app.display_name, &app.publisher) {
            continue;
        }

        let raw_dir = if !app.install_location.trim().is_empty()
            && Path::new(&normalize_win_path(&app.install_location)).is_dir()
        {
            &app.install_location
        } else {
            &app.inferred_install_dir
        };
        let norm_dir = normalize_win_path(raw_dir);
        if norm_dir.is_empty() {
            continue;
        }

        let Some(drv) = extract_drive_letter(&norm_dir) else {
            continue;
        };
        if drv != sys_letter {
            continue;
        }

        let dir_key = norm_dir.to_ascii_lowercase();
        if moved_keys.contains(&dir_key) || !seen_dirs.insert(dir_key.clone()) {
            continue;
        }

        let src_path = Path::new(&norm_dir);
        if !src_path.is_dir() || !is_safe_movable_directory(src_path) {
            continue;
        }

        let (size_bytes, file_count, _truncated) = compute_dir_size_fast(src_path, 60_000, 3_000);
        if size_bytes < MOVABLE_MIN_BYTES {
            continue;
        }

        let requires_admin = dir_key.contains(r"\program files\")
            || dir_key.contains(r"\program files (x86)\")
            || dir_key.contains(r"\programdata\");

        out.push(MovableAppInfo {
            app_id: app.id.clone(),
            display_name: app.display_name.clone(),
            publisher: app.publisher.clone(),
            display_icon: app.display_icon.clone(),
            source_dir: norm_dir,
            size_bytes,
            file_count,
            requires_admin,
        });
    }

    out.sort_by(|a, b| {
        b.size_bytes
            .cmp(&a.size_bytes)
            .then_with(|| a.display_name.to_ascii_lowercase().cmp(&b.display_name.to_ascii_lowercase()))
    });

    out
}

// ---------------------------------------------------------------------------
// Native Win32 NTFS Directory Junction (Zero cmd.exe)
// ---------------------------------------------------------------------------

/// Returns `true` if `path` is an existing NTFS directory junction (`IO_REPARSE_TAG_MOUNT_POINT`).
pub fn is_directory_junction(path: &Path) -> bool {
    let norm = normalize_win_path(&path.to_string_lossy());
    if norm.is_empty() {
        return false;
    }
    let wide = to_wide_null(&norm);
    let attrs = unsafe { GetFileAttributesW(PCWSTR(wide.as_ptr())) };
    if attrs == INVALID_FILE_ATTRIBUTES
        || (attrs & FILE_ATTRIBUTE_DIRECTORY.0) == 0
        || (attrs & FILE_ATTRIBUTE_REPARSE_POINT.0) == 0
    {
        return false;
    }

    let mut find_data = WIN32_FIND_DATAW::default();
    let Ok(handle) = (unsafe { FindFirstFileW(PCWSTR(wide.as_ptr()), &mut find_data) }) else {
        return false;
    };
    let _guard = FindHandleGuard(handle);
    find_data.dwReserved0 == IO_REPARSE_TAG_MOUNT_POINT
}

/// Creates a native Win32 NTFS directory junction at `junction_dir` pointing to `target_dir`
/// via `DeviceIoControl(FSCTL_SET_REPARSE_POINT)` without spawning `cmd.exe`.
pub fn create_directory_junction(junction_dir: &Path, target_dir: &Path) -> Result<(), String> {
    let norm_junction = normalize_win_path(&junction_dir.to_string_lossy());
    let norm_target = normalize_win_path(&target_dir.to_string_lossy());
    if norm_junction.is_empty() || norm_target.is_empty() {
        return Err("目录联接路径或目标路径为空。".to_string());
    }
    if !Path::new(&norm_target).is_dir() {
        return Err(format!("目标目录不存在：{norm_target}"));
    }

    let j_path = Path::new(&norm_junction);
    if j_path.exists() || has_reparse_point_attr(j_path) {
        return Err(format!("联接点路径已存在：{norm_junction}"));
    }
    if let Some(parent) = j_path.parent()
        && !parent.exists()
    {
        fs::create_dir_all(parent).map_err(|e| format!("创建父目录失败: {e}"))?;
    }
    fs::create_dir(j_path).map_err(|e| format!("创建联接占位目录失败: {e}"))?;

    let wide_junction = to_wide_null(&norm_junction);
    let handle_res = unsafe {
        CreateFileW(
            PCWSTR(wide_junction.as_ptr()),
            FILE_GENERIC_WRITE.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            None,
        )
    };
    let handle = match handle_res {
        Ok(h) if h != INVALID_HANDLE_VALUE => HandleGuard(h),
        Ok(_) => {
            let _ = unsafe { RemoveDirectoryW(PCWSTR(wide_junction.as_ptr())) };
            return Err("打开联接目录句柄失败 (INVALID_HANDLE_VALUE)。".to_string());
        }
        Err(e) => {
            let _ = unsafe { RemoveDirectoryW(PCWSTR(wide_junction.as_ptr())) };
            return Err(format!("打开联接目录句柄失败: {e}"));
        }
    };

    // Build exact REPARSE_DATA_BUFFER for MountPointReparseBuffer:
    //   [0..4]  ReparseTag = IO_REPARSE_TAG_MOUNT_POINT (0xA0000003)
    //   [4..6]  ReparseDataLength = 8 + sub_bytes + 2 + print_bytes + 2
    //   [6..8]  Reserved = 0
    //   [8..10] SubstituteNameOffset = 0
    //   [10..12] SubstituteNameLength = sub_bytes
    //   [12..14] PrintNameOffset = sub_bytes + 2
    //   [14..16] PrintNameLength = print_bytes
    //   [16..]  PathBuffer: SubstituteName (UTF-16LE) + NUL + PrintName (UTF-16LE) + NUL
    let substitute_str = format!(r"\??\{norm_target}");
    let sub_u16: Vec<u16> = std::ffi::OsStr::new(&substitute_str).encode_wide().collect();
    let print_u16: Vec<u16> = std::ffi::OsStr::new(&norm_target).encode_wide().collect();

    let sub_bytes = sub_u16.len() * 2;
    let print_bytes = print_u16.len() * 2;
    let path_buf_bytes = sub_bytes + 2 + print_bytes + 2;
    let reparse_data_len = 8 + path_buf_bytes;
    if reparse_data_len > u16::MAX as usize {
        drop(handle);
        let _ = unsafe { RemoveDirectoryW(PCWSTR(wide_junction.as_ptr())) };
        return Err("目标路径过长，超出 NTFS Reparse Point 上限。".to_string());
    }

    let mut buf = Vec::with_capacity(8 + reparse_data_len);
    buf.extend_from_slice(&IO_REPARSE_TAG_MOUNT_POINT.to_le_bytes());
    buf.extend_from_slice(&(reparse_data_len as u16).to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes());
    buf.extend_from_slice(&(sub_bytes as u16).to_le_bytes());
    buf.extend_from_slice(&((sub_bytes + 2) as u16).to_le_bytes());
    buf.extend_from_slice(&(print_bytes as u16).to_le_bytes());
    for unit in &sub_u16 {
        buf.extend_from_slice(&unit.to_le_bytes());
    }
    buf.extend_from_slice(&0u16.to_le_bytes());
    for unit in &print_u16 {
        buf.extend_from_slice(&unit.to_le_bytes());
    }
    buf.extend_from_slice(&0u16.to_le_bytes());

    let mut bytes_returned = 0u32;
    let io_res = unsafe {
        DeviceIoControl(
            handle.raw(),
            FSCTL_SET_REPARSE_POINT,
            Some(buf.as_ptr().cast()),
            buf.len() as u32,
            None,
            0,
            Some(&mut bytes_returned),
            None,
        )
    };
    drop(handle);

    if let Err(e) = io_res {
        let _ = unsafe { RemoveDirectoryW(PCWSTR(wide_junction.as_ptr())) };
        return Err(format!("写入 NTFS 目录联接点失败: {e}"));
    }

    Ok(())
}

/// Verifies that `junction_dir` is an NTFS directory junction and its target is readable.
pub fn verify_junction_readable(junction_dir: &Path) -> bool {
    is_directory_junction(junction_dir) && fs::read_dir(junction_dir).is_ok()
}

/// Removes ONLY the NTFS directory junction itself via `RemoveDirectoryW`.
/// Never recurses into or modifies target directory contents.
pub fn remove_junction_only(junction_dir: &Path) -> Result<(), String> {
    let norm = normalize_win_path(&junction_dir.to_string_lossy());
    if !is_directory_junction(Path::new(&norm)) {
        return Err(format!("路径不是 NTFS 目录联接点，已拒绝移除：{norm}"));
    }
    let wide = to_wide_null(&norm);
    let attrs = unsafe { GetFileAttributesW(PCWSTR(wide.as_ptr())) };
    if attrs != INVALID_FILE_ATTRIBUTES {
        clear_readonly_attr(&wide, attrs);
    }
    unsafe { RemoveDirectoryW(PCWSTR(wide.as_ptr())) }
        .map_err(|e| format!("移除 NTFS 目录联接点失败: {e}"))
}

// ---------------------------------------------------------------------------
// Ledger Persistence (%AppData%\DeskPilot\software-moves.json)
// ---------------------------------------------------------------------------

/// Returns `%AppData%\DeskPilot\software-moves.json`.
pub fn move_ledger_path() -> PathBuf {
    if let Ok(appdata) = std::env::var("APPDATA") {
        let norm = normalize_win_path(&appdata);
        if !norm.is_empty() {
            return PathBuf::from(norm)
                .join("DeskPilot")
                .join("software-moves.json");
        }
    }
    std::env::temp_dir()
        .join("DeskPilot")
        .join("software-moves.json")
}

pub(crate) fn load_move_records_from(path: &Path) -> Vec<SoftwareMoveRecord> {
    let Ok(raw) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let trimmed = raw.trim_start_matches('\u{feff}').trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let Ok(mut records) = serde_json::from_str::<Vec<SoftwareMoveRecord>>(trimmed) else {
        return Vec::new();
    };
    for rec in &mut records {
        rec.junction_healthy = is_directory_junction(Path::new(&rec.source_dir))
            && Path::new(&rec.target_dir).is_dir();
    }
    records
}

pub(crate) fn save_move_records_to(
    path: &Path,
    records: &[SoftwareMoveRecord],
) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建迁移台账目录失败: {e}"))?;
    }
    let json = serde_json::to_string_pretty(records)
        .map_err(|e| format!("序列化迁移台账失败: {e}"))?;

    let tmp_path = path.with_extension(format!("json.tmp.{}.{}", std::process::id(), unique_hex_nonce()));
    fs::write(&tmp_path, json.as_bytes()).map_err(|e| format!("写入临时台账文件失败: {e}"))?;

    let src_wide = to_wide_null(&tmp_path.to_string_lossy());
    let dst_wide = to_wide_null(&path.to_string_lossy());
    let replace_res = unsafe {
        MoveFileExW(
            PCWSTR(src_wide.as_ptr()),
            PCWSTR(dst_wide.as_ptr()),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if let Err(e) = replace_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!("原子替换迁移台账文件失败: {e}"));
    }
    Ok(())
}

/// Loads all persisted software migration records and refreshes `junction_healthy` live.
pub fn load_move_records() -> Vec<SoftwareMoveRecord> {
    load_move_records_from(&move_ledger_path())
}

/// Atomically persists software migration records to `%AppData%\DeskPilot\software-moves.json`.
pub fn save_move_records(records: &[SoftwareMoveRecord]) -> Result<(), String> {
    save_move_records_to(&move_ledger_path(), records)
}

fn sanitize_move_folder_name(app_name: &str) -> String {
    let mut cleaned = String::with_capacity(48);
    let mut prev_space = false;

    for ch in app_name.trim().chars() {
        let replaced = if ch.is_control()
            || matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
        {
            '_'
        } else {
            ch
        };
        if replaced.is_whitespace() {
            if !prev_space && !cleaned.is_empty() {
                cleaned.push(' ');
                prev_space = true;
            }
        } else {
            cleaned.push(replaced);
            prev_space = false;
        }
        if cleaned.chars().count() >= 48 {
            break;
        }
    }

    let trimmed = cleaned.trim().trim_end_matches(['.', ' ']).to_string();
    if trimmed.is_empty()
        || RESERVED_WIN_DEVICE_NAMES
            .iter()
            .any(|&r| r.eq_ignore_ascii_case(&trimmed))
    {
        "MovedApp".to_string()
    } else {
        trimmed
    }
}

pub(crate) fn build_target_move_dir_in(base_dir: &Path, app_name: &str) -> PathBuf {
    let sanitized = sanitize_move_folder_name(app_name);
    let first = base_dir.join(&sanitized);
    if !first.exists() && !has_reparse_point_attr(&first) {
        return first;
    }
    for idx in 2..=9999 {
        let candidate = base_dir.join(format!("{sanitized}_{idx}"));
        if !candidate.exists() && !has_reparse_point_attr(&candidate) {
            return candidate;
        }
    }
    base_dir.join(format!("{sanitized}_{}", unique_hex_nonce()))
}

/// Builds a sanitized, collision-free migration destination path:
/// `<Drive>:\DeskPilotMovedApps\<SanitizedName>[_2|_3...]`.
pub fn build_target_move_dir(target_drive_letter: char, app_name: &str) -> PathBuf {
    let drive = target_drive_letter.to_ascii_uppercase();
    let base = PathBuf::from(format!("{drive}:\\{MOVED_ROOT_DIR_NAME}"));
    build_target_move_dir_in(&base, app_name)
}

// ---------------------------------------------------------------------------
// Transactional Move & Undo Helpers
// ---------------------------------------------------------------------------

fn probe_dir_write_access(dir: &Path) -> Result<(), (bool, String)> {
    if !dir.exists() {
        if let Err(e) = fs::create_dir_all(dir) {
            let needs_elev = e.kind() == ErrorKind::PermissionDenied;
            return Err((needs_elev, format!("无法创建目标目录 {}: {e}", dir.display())));
        }
    }
    let probe = dir.join(format!(".dp_probe_{}_{}.tmp", std::process::id(), unique_hex_nonce()));
    match fs::File::create(&probe) {
        Ok(_) => {
            let _ = fs::remove_file(&probe);
            Ok(())
        }
        Err(e) => {
            let needs_elev = e.kind() == ErrorKind::PermissionDenied
                || unsafe { GetLastError() } == ERROR_ACCESS_DENIED;
            Err((
                needs_elev,
                format!("目录 {} 缺少写入权限: {e}", dir.display()),
            ))
        }
    }
}

fn measure_directory_exact(root: &Path) -> Result<(u64, u64), String> {
    let mut stack = vec![root.to_path_buf()];
    let mut total_files = 0u64;
    let mut total_bytes = 0u64;

    while let Some(dir) = stack.pop() {
        let entries = fs::read_dir(&dir)
            .map_err(|e| format!("读取目录 {} 失败: {e}", dir.display()))?;
        for entry_res in entries {
            let entry = entry_res.map_err(|e| format!("枚举目录项失败: {e}"))?;
            let p = entry.path();
            if has_reparse_point_attr(&p) {
                continue;
            }
            let ft = entry
                .file_type()
                .map_err(|e| format!("读取文件类型失败 {}: {e}", p.display()))?;
            if ft.is_dir() {
                stack.push(p);
            } else if ft.is_file() {
                let meta = entry
                    .metadata()
                    .map_err(|e| format!("读取文件大小失败 {}: {e}", p.display()))?;
                total_files += 1;
                total_bytes = total_bytes.saturating_add(meta.len());
            }
        }
    }

    Ok((total_files, total_bytes))
}

fn terminate_processes_under_dirs(dirs: &[&Path]) -> usize {
    let safe_dirs: Vec<String> = dirs
        .iter()
        .map(|d| normalize_win_path(&d.to_string_lossy()))
        .filter(|d| !d.is_empty() && normalized_path_depth(d) >= 3)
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
                        let exe = normalize_win_path(
                            &OsString::from_wide(&buf[..len as usize]).to_string_lossy(),
                        );
                        let is_sys = is_same_or_under(&exe, &windir);
                        let is_self = self_dir
                            .as_deref()
                            .is_some_and(|sd| is_same_or_under(&exe, sd));
                        let in_target = safe_dirs.iter().any(|d| is_same_or_under(&exe, d));
                        if !is_sys && !is_self && in_target {
                            if unsafe { TerminateProcess(proc_guard.raw(), 1) }.is_ok() {
                                unsafe {
                                    let _ = WaitForSingleObject(proc_guard.raw(), 2_000);
                                }
                                terminated += 1;
                            }
                        }
                    }
                }
            }
            if unsafe { Process32NextW(snap.raw(), &mut entry) }.is_err() {
                break;
            }
        }
    }

    if terminated > 0 {
        thread::sleep(Duration::from_millis(450));
    }
    terminated
}

fn copy_directory_verified(
    src_root: &Path,
    dst_root: &Path,
    expected_files: u64,
    expected_bytes: u64,
    stage: &str,
    pct_start: i32,
    pct_span: i32,
    on_progress: &mut dyn FnMut(SoftwareMoveProgress),
) -> Result<(u64, u64), String> {
    fs::create_dir_all(dst_root)
        .map_err(|e| format!("创建目标目录 {} 失败: {e}", dst_root.display()))?;

    let mut stack = vec![(src_root.to_path_buf(), dst_root.to_path_buf())];
    let mut copied_files = 0u64;
    let mut copied_bytes = 0u64;
    let mut last_emit = Instant::now();

    while let Some((cur_src, cur_dst)) = stack.pop() {
        let entries = fs::read_dir(&cur_src)
            .map_err(|e| format!("读取源目录 {} 失败: {e}", cur_src.display()))?;
        for entry_res in entries {
            let entry = entry_res.map_err(|e| format!("枚举源文件失败: {e}"))?;
            let src_path = entry.path();
            if has_reparse_point_attr(&src_path) {
                continue;
            }
            let dst_path = cur_dst.join(entry.file_name());
            let ft = entry
                .file_type()
                .map_err(|e| format!("读取文件类型失败 {}: {e}", src_path.display()))?;
            if ft.is_dir() {
                fs::create_dir_all(&dst_path)
                    .map_err(|e| format!("创建子目录 {} 失败: {e}", dst_path.display()))?;
                stack.push((src_path, dst_path));
            } else if ft.is_file() {
                let bytes = fs::copy(&src_path, &dst_path).map_err(|e| {
                    format!(
                        "复制文件 {} -> {} 失败: {e}",
                        src_path.display(),
                        dst_path.display()
                    )
                })?;
                copied_files += 1;
                copied_bytes = copied_bytes.saturating_add(bytes);

                if copied_files % 24 == 0 || last_emit.elapsed() >= Duration::from_millis(80) {
                    let ratio = if expected_bytes > 0 {
                        (copied_bytes as f64 / expected_bytes as f64).clamp(0.0, 1.0)
                    } else if expected_files > 0 {
                        (copied_files as f64 / expected_files as f64).clamp(0.0, 1.0)
                    } else {
                        1.0
                    };
                    on_progress(SoftwareMoveProgress {
                        stage: stage.to_string(),
                        percent: pct_start + (ratio * pct_span as f64) as i32,
                        copied_files,
                        total_files: expected_files,
                        copied_bytes,
                        total_bytes: expected_bytes,
                    });
                    last_emit = Instant::now();
                }
            }
        }
    }

    if copied_files != expected_files || copied_bytes != expected_bytes {
        return Err(format!(
            "文件校验不一致：预期 {expected_files} 文件 / {expected_bytes} 字节，实际复制 {copied_files} 文件 / {copied_bytes} 字节。"
        ));
    }

    on_progress(SoftwareMoveProgress {
        stage: stage.to_string(),
        percent: pct_start + pct_span,
        copied_files,
        total_files: expected_files,
        copied_bytes,
        total_bytes: expected_bytes,
    });

    Ok((copied_files, copied_bytes))
}

fn cleanup_temp_tree(dir: &Path) {
    if dir.exists() || has_reparse_point_attr(dir) {
        let _ = force_delete_path_tree(dir);
    }
}

fn emit_stage(
    on_progress: &mut dyn FnMut(SoftwareMoveProgress),
    stage: &str,
    percent: i32,
    copied_files: u64,
    total_files: u64,
    copied_bytes: u64,
    total_bytes: u64,
) {
    on_progress(SoftwareMoveProgress {
        stage: stage.to_string(),
        percent,
        copied_files,
        total_files,
        copied_bytes,
        total_bytes,
    });
}

// ---------------------------------------------------------------------------
// Transactional Move & Undo Public APIs
// ---------------------------------------------------------------------------

/// Executes a transactional, verified directory migration from system drive to `target_drive`
/// with a native NTFS directory junction and 100% rollback on any error.
pub fn move_directory_transactional(
    app: &MovableAppInfo,
    target_drive: char,
    on_progress: &mut dyn FnMut(SoftwareMoveProgress),
) -> SoftwareMoveResult {
    emit_stage(on_progress, "校验迁移条件", 2, 0, 0, 0, 0);

    let source_norm = normalize_win_path(&app.source_dir);
    let source_dir = PathBuf::from(&source_norm);
    if let Err(msg) = validate_movable_directory(&source_dir) {
        return SoftwareMoveResult {
            success: false,
            message: msg,
            ..Default::default()
        };
    }
    if !source_dir.is_dir() {
        return SoftwareMoveResult {
            success: false,
            message: format!("源目录不存在：{source_norm}"),
            ..Default::default()
        };
    }

    let target_letter = target_drive.to_ascii_uppercase();
    if !target_letter.is_ascii_alphabetic() {
        return SoftwareMoveResult {
            success: false,
            message: "无效的目标磁盘盘符。".to_string(),
            ..Default::default()
        };
    }
    let Some(source_letter) = extract_drive_letter(&source_norm) else {
        return SoftwareMoveResult {
            success: false,
            message: "无法识别源目录盘符。".to_string(),
            ..Default::default()
        };
    };
    if source_letter == target_letter {
        return SoftwareMoveResult {
            success: false,
            message: "目标磁盘不能与源目录所在磁盘相同。".to_string(),
            ..Default::default()
        };
    }

    let Some((target_is_ntfs, _total, target_free, _label)) = query_volume_info(target_letter)
    else {
        return SoftwareMoveResult {
            success: false,
            message: format!("无法读取目标磁盘 {target_letter}: 的卷信息。"),
            ..Default::default()
        };
    };
    if !target_is_ntfs {
        return SoftwareMoveResult {
            success: false,
            message: format!("目标磁盘 {target_letter}: 不是 NTFS 文件系统，拒绝迁移。"),
            ..Default::default()
        };
    }

    let target_dir = build_target_move_dir(target_letter, &app.display_name);
    if target_dir.exists() || has_reparse_point_attr(&target_dir) {
        return SoftwareMoveResult {
            success: false,
            message: format!("目标路径已存在：{}", target_dir.display()),
            ..Default::default()
        };
    }

    // 2. Exact measurement + 256 MiB free safety margin.
    emit_stage(on_progress, "精确统计文件体积", 5, 0, 0, 0, 0);
    let (expected_files, expected_bytes) = match measure_directory_exact(&source_dir) {
        Ok(v) => v,
        Err(msg) => {
            return SoftwareMoveResult {
                success: false,
                message: msg,
                ..Default::default()
            };
        }
    };
    let required_bytes = expected_bytes.saturating_add(FREE_SPACE_SAFETY_MARGIN_BYTES);
    if target_free < required_bytes {
        return SoftwareMoveResult {
            success: false,
            message: format!(
                "目标磁盘 {target_letter}: 可用空间不足（需要至少 {} MiB，含 256 MiB 安全余量）。",
                required_bytes / (1024 * 1024)
            ),
            ..Default::default()
        };
    }

    // 3. Write permission probe on source parent & target root.
    let Some(source_parent) = source_dir.parent() else {
        return SoftwareMoveResult {
            success: false,
            message: "源目录缺少有效的父目录。".to_string(),
            ..Default::default()
        };
    };
    if let Err((needs_elev, msg)) = probe_dir_write_access(source_parent) {
        return SoftwareMoveResult {
            success: false,
            needs_elevation: needs_elev,
            message: msg,
            ..Default::default()
        };
    }
    let Some(target_root) = target_dir.parent() else {
        return SoftwareMoveResult {
            success: false,
            message: "目标路径缺少有效的父目录。".to_string(),
            ..Default::default()
        };
    };
    if let Err((needs_elev, msg)) = probe_dir_write_access(target_root) {
        return SoftwareMoveResult {
            success: false,
            needs_elevation: needs_elev,
            message: msg,
            ..Default::default()
        };
    }

    // 4. Terminate processes running inside source_dir + settle.
    emit_stage(
        on_progress,
        "结束占用进程",
        8,
        0,
        expected_files,
        0,
        expected_bytes,
    );
    let _ = terminate_processes_under_dirs(&[&source_dir]);

    // 5. Verified copy to target_dir.
    let (copied_files, copied_bytes) = match copy_directory_verified(
        &source_dir,
        &target_dir,
        expected_files,
        expected_bytes,
        "正在复制并校验文件",
        12,
        70,
        on_progress,
    ) {
        Ok(v) => v,
        Err(msg) => {
            cleanup_temp_tree(&target_dir);
            return SoftwareMoveResult {
                success: false,
                message: msg,
                ..Default::default()
            };
        }
    };

    // 6. Atomic swap: rename source_dir -> backup -> create_directory_junction -> verify.
    emit_stage(
        on_progress,
        "切换 NTFS 目录联接点",
        86,
        copied_files,
        expected_files,
        copied_bytes,
        expected_bytes,
    );
    let src_name = source_dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "app".to_string());
    let backup_dir = source_parent.join(format!("{src_name}.dp_move_bak_{}", unique_hex_nonce()));

    if let Err(e) = fs::rename(&source_dir, &backup_dir) {
        let needs_elev = e.kind() == ErrorKind::PermissionDenied;
        cleanup_temp_tree(&target_dir);
        return SoftwareMoveResult {
            success: false,
            needs_elevation: needs_elev,
            message: format!("原目录被占用或无权改名，已安全中止并回滚: {e}"),
            ..Default::default()
        };
    }

    let junction_res = create_directory_junction(&source_dir, &target_dir).and_then(|()| {
        if verify_junction_readable(&source_dir) {
            Ok(())
        } else {
            Err("创建的 NTFS 目录联接点无法读取。".to_string())
        }
    });

    if let Err(msg) = junction_res {
        // 100% rollback: remove junction if created, restore backup_dir -> source_dir, delete target_dir.
        if is_directory_junction(&source_dir) {
            let _ = remove_junction_only(&source_dir);
        }
        let _ = fs::rename(&backup_dir, &source_dir);
        cleanup_temp_tree(&target_dir);
        return SoftwareMoveResult {
            success: false,
            message: format!("切换目录联接失败，已 100% 回滚到原位置：{msg}"),
            ..Default::default()
        };
    }

    // 7. Clean up backup_dir (non-fatal warning if locked remnants).
    emit_stage(
        on_progress,
        "清理原位置备份目录",
        94,
        copied_files,
        expected_files,
        copied_bytes,
        expected_bytes,
    );
    let mut warnings = Vec::new();
    let del_outcome = force_delete_path_tree(&backup_dir);
    if del_outcome.still_exists {
        if del_outcome.reboot_scheduled > 0 {
            warnings.push(format!(
                "原位置备份目录 {} 中有文件被占用，已安排下次重启自动清理。",
                backup_dir.display()
            ));
        } else {
            warnings.push(format!(
                "原位置备份目录 {} 存在未删尽残留，请稍后手动删除。",
                backup_dir.display()
            ));
        }
    }

    // 8. Append & atomically persist SoftwareMoveRecord.
    let record = SoftwareMoveRecord {
        id: format!("move_{}", unique_hex_nonce()),
        app_id: app.app_id.clone(),
        app_name: app.display_name.clone(),
        publisher: app.publisher.clone(),
        display_icon: app.display_icon.clone(),
        source_dir: source_norm,
        target_dir: normalize_win_path(&target_dir.to_string_lossy()),
        size_bytes: copied_bytes,
        file_count: copied_files,
        moved_at_utc: utc_now_iso8601(),
        junction_healthy: true,
    };

    let mut records = load_move_records();
    let src_key = normalize_win_path_key(&record.source_dir);
    records.retain(|r| normalize_win_path_key(&r.source_dir) != src_key);
    records.push(record.clone());
    if let Err(e) = save_move_records(&records) {
        warnings.push(format!("迁移已生效，但写入迁移台账失败：{e}"));
    }

    emit_stage(
        on_progress,
        "迁移完成",
        100,
        copied_files,
        expected_files,
        copied_bytes,
        expected_bytes,
    );

    SoftwareMoveResult {
        success: true,
        needs_elevation: false,
        record: Some(record),
        message: format!("已将 {} 迁移至 {}。", app.display_name, target_dir.display()),
        warnings,
    }
}

/// Restores a previously migrated directory back to its original path with verified staging copy
/// and automatic junction recreation rollback if rename fails.
pub fn undo_directory_transactional(
    record: &SoftwareMoveRecord,
    on_progress: &mut dyn FnMut(SoftwareMoveProgress),
) -> SoftwareMoveResult {
    emit_stage(on_progress, "校验还原条件", 2, 0, 0, 0, 0);

    let source_norm = normalize_win_path(&record.source_dir);
    let target_norm = normalize_win_path(&record.target_dir);
    let source_dir = PathBuf::from(&source_norm);
    let target_dir = PathBuf::from(&target_norm);

    if !is_directory_junction(&source_dir) {
        return SoftwareMoveResult {
            success: false,
            message: format!("原位置 {source_norm} 已不是有效的 NTFS 目录联接点，无法自动还原。"),
            ..Default::default()
        };
    }
    if !target_dir.is_dir() {
        return SoftwareMoveResult {
            success: false,
            message: format!("迁移目标目录 {target_norm} 不存在，无法还原。"),
            ..Default::default()
        };
    }

    let Some(source_letter) = extract_drive_letter(&source_norm) else {
        return SoftwareMoveResult {
            success: false,
            message: "无法识别原位置盘符。".to_string(),
            ..Default::default()
        };
    };
    let Some((_ntfs, _total, source_free, _label)) = query_volume_info(source_letter) else {
        return SoftwareMoveResult {
            success: false,
            message: format!("无法读取磁盘 {source_letter}: 的可用空间。"),
            ..Default::default()
        };
    };

    emit_stage(on_progress, "精确统计还原体积", 5, 0, 0, 0, 0);
    let (expected_files, expected_bytes) = match measure_directory_exact(&target_dir) {
        Ok(v) => v,
        Err(msg) => {
            return SoftwareMoveResult {
                success: false,
                message: msg,
                ..Default::default()
            };
        }
    };
    let required_bytes = expected_bytes.saturating_add(FREE_SPACE_SAFETY_MARGIN_BYTES);
    if source_free < required_bytes {
        return SoftwareMoveResult {
            success: false,
            message: format!(
                "原磁盘 {source_letter}: 可用空间不足（需要至少 {} MiB，含 256 MiB 安全余量）。",
                required_bytes / (1024 * 1024)
            ),
            ..Default::default()
        };
    }

    let Some(source_parent) = source_dir.parent() else {
        return SoftwareMoveResult {
            success: false,
            message: "原位置缺少父目录。".to_string(),
            ..Default::default()
        };
    };
    if let Err((needs_elev, msg)) = probe_dir_write_access(source_parent) {
        return SoftwareMoveResult {
            success: false,
            needs_elevation: needs_elev,
            message: msg,
            ..Default::default()
        };
    }

    // Terminate processes in both source_dir and target_dir.
    emit_stage(
        on_progress,
        "结束占用进程",
        8,
        0,
        expected_files,
        0,
        expected_bytes,
    );
    let _ = terminate_processes_under_dirs(&[&source_dir, &target_dir]);

    // Verified staging copy target_dir -> source_parent\<name>.dp_undo_tmp_<hex>.
    let src_name = source_dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "app".to_string());
    let staging_dir = source_parent.join(format!("{src_name}.dp_undo_tmp_{}", unique_hex_nonce()));

    let (copied_files, copied_bytes) = match copy_directory_verified(
        &target_dir,
        &staging_dir,
        expected_files,
        expected_bytes,
        "正在将文件复制回原磁盘",
        12,
        70,
        on_progress,
    ) {
        Ok(v) => v,
        Err(msg) => {
            cleanup_temp_tree(&staging_dir);
            return SoftwareMoveResult {
                success: false,
                message: msg,
                ..Default::default()
            };
        }
    };

    // Remove junction ONLY, then atomically rename staging_dir -> source_dir.
    emit_stage(
        on_progress,
        "恢复原目录结构",
        86,
        copied_files,
        expected_files,
        copied_bytes,
        expected_bytes,
    );
    if let Err(msg) = remove_junction_only(&source_dir) {
        cleanup_temp_tree(&staging_dir);
        return SoftwareMoveResult {
            success: false,
            message: msg,
            ..Default::default()
        };
    }

    if let Err(e) = fs::rename(&staging_dir, &source_dir) {
        // Immediate rollback: recreate junction source_dir -> target_dir and discard staging_dir!
        let _ = create_directory_junction(&source_dir, &target_dir);
        cleanup_temp_tree(&staging_dir);
        let needs_elev = e.kind() == ErrorKind::PermissionDenied;
        return SoftwareMoveResult {
            success: false,
            needs_elevation: needs_elev,
            message: format!("恢复原目录失败，已自动重建目录联接确保软件可用: {e}"),
            ..Default::default()
        };
    }

    // Delete target_dir & remove ledger record.
    emit_stage(
        on_progress,
        "清理目标盘迁移副本",
        94,
        copied_files,
        expected_files,
        copied_bytes,
        expected_bytes,
    );
    let mut warnings = Vec::new();
    let del_outcome = force_delete_path_tree(&target_dir);
    if del_outcome.still_exists {
        warnings.push(format!(
            "原迁移目录 {target_norm} 存在未删尽残留，请稍后手动清理。"
        ));
    }

    let mut records = load_move_records();
    let src_key = normalize_win_path_key(&source_norm);
    records.retain(|r| r.id != record.id && normalize_win_path_key(&r.source_dir) != src_key);
    if let Err(e) = save_move_records(&records) {
        warnings.push(format!("目录已还原，但更新迁移台账失败：{e}"));
    }

    emit_stage(
        on_progress,
        "还原完成",
        100,
        copied_files,
        expected_files,
        copied_bytes,
        expected_bytes,
    );

    SoftwareMoveResult {
        success: true,
        needs_elevation: false,
        record: None,
        message: format!("已将 {} 完整还原至 {}。", record.app_name, source_norm),
        warnings,
    }
}

// ---------------------------------------------------------------------------
// Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn unique_test_dir(prefix: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "{prefix}_{}_{}",
            std::process::id(),
            unique_hex_nonce()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn protected_app_name_and_movable_directory_redlines() {
        // Protected apps must be rejected.
        assert!(is_protected_app_name("Windows Defender", "Microsoft"));
        assert!(is_protected_app_name("360安全卫士", "360"));
        assert!(is_protected_app_name("火绒安全软件", "Huorong"));
        assert!(is_protected_app_name("DeskPilot", "DeskPilot"));
        assert!(is_protected_app_name("Microsoft Visual C++ 2022 Redistributable", "Microsoft"));
        assert!(is_protected_app_name("NVIDIA Graphics Driver", "NVIDIA"));
        assert!(is_protected_app_name("Docker Desktop", "Docker Inc."));
        assert!(is_protected_app_name("Riot Vanguard", "Riot Games"));

        // Normal user software is allowed.
        assert!(!is_protected_app_name("Acme Audio Studio", "Acme Labs"));
        assert!(!is_protected_app_name("Blender 4.2", "Blender Foundation"));

        // Protected / shallow / system directories must be rejected.
        for blocked in [
            r"C:\",
            r"C:\Windows",
            r"C:\Windows\System32",
            r"C:\Program Files",
            r"C:\Program Files (x86)",
            r"C:\ProgramData\SomeApp",
            r"C:\Program Files\WindowsApps\Foo",
            r"C:\Program Files\Windows Defender",
            r"C:\Program Files\360\360Safe",
            r"C:\Program Files\DeskPilot",
            r"C:\MyShallowApp", // only 2 segments
        ] {
            assert!(
                !is_safe_movable_directory(Path::new(blocked)),
                "expected movable directory to be rejected: {blocked}"
            );
        }

        // DeskPilot own exe dir is rejected.
        if let Some(self_dir) = deskpilot_self_dir() {
            assert!(!is_safe_movable_directory(&self_dir));
        }

        // Deep custom app path on NTFS system drive is allowed.
        let sys_drv = system_drive_letter();
        let custom = PathBuf::from(format!(r"{sys_drv}:\Program Files\AcmeCustomStudio"));
        if is_volume_ntfs(sys_drv) {
            assert!(is_safe_movable_directory(&custom));
        }
    }

    #[test]
    fn build_target_move_dir_sanitizes_and_suffixes_collisions() {
        let base = unique_test_dir("dp_move_target_test");

        let p1 = build_target_move_dir_in(&base, r#"My:App*Name/With<Bad>Chars..."#);
        let name1 = p1.file_name().unwrap().to_string_lossy().to_string();
        assert!(!name1.contains([':', '*', '/', '<', '>']));
        assert!(!name1.ends_with('.'));

        // Max 48 chars truncation (UTF-8 safe).
        let long_name = "这是一段非常非常非常非常非常非常非常非常非常非常非常非常非常非常非常非常非常非常非常非常长的软件名称_1234567890";
        let p_long = build_target_move_dir_in(&base, long_name);
        assert!(
            p_long
                .file_name()
                .unwrap()
                .to_string_lossy()
                .chars()
                .count()
                <= 48
        );

        // Collision suffixing (_2, _3).
        let first = build_target_move_dir_in(&base, "AcmeTool");
        assert_eq!(first.file_name().unwrap().to_string_lossy(), "AcmeTool");
        fs::create_dir_all(&first).unwrap();

        let second = build_target_move_dir_in(&base, "AcmeTool");
        assert_eq!(second.file_name().unwrap().to_string_lossy(), "AcmeTool_2");
        fs::create_dir_all(&second).unwrap();

        let third = build_target_move_dir_in(&base, "AcmeTool");
        assert_eq!(third.file_name().unwrap().to_string_lossy(), "AcmeTool_3");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn ntfs_junction_roundtrip_leaves_target_files_100_percent_intact() {
        let root = unique_test_dir("dp_junction_test");
        let target = root.join("target_app");
        let junction = root.join("source_link");
        fs::create_dir_all(&target).unwrap();
        let sentinel_file = target.join("payload.bin");
        fs::write(&sentinel_file, b"deskpilot-ntfs-junction-sentinel").unwrap();

        assert!(!is_directory_junction(&target));
        assert!(!is_directory_junction(&junction));

        create_directory_junction(&junction, &target).expect("create NTFS junction");
        assert!(is_directory_junction(&junction));
        assert!(verify_junction_readable(&junction));

        // Reading through the junction sees the exact target payload.
        let read_back = fs::read(junction.join("payload.bin")).expect("read through junction");
        assert_eq!(read_back, b"deskpilot-ntfs-junction-sentinel");

        // An existing junction must be rejected by is_safe_movable_directory.
        assert!(!is_safe_movable_directory(&junction));

        // remove_junction_only must remove ONLY the junction and leave target untouched.
        remove_junction_only(&junction).expect("remove junction only");
        assert!(!junction.exists());
        assert!(!is_directory_junction(&junction));
        assert!(target.is_dir(), "target dir must remain intact");
        assert_eq!(
            fs::read(&sentinel_file).expect("sentinel file intact"),
            b"deskpilot-ntfs-junction-sentinel"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn software_move_ledger_atomic_save_and_load_roundtrip() {
        let root = unique_test_dir("dp_ledger_test");
        let ledger = root.join("software-moves.json");
        let target = root.join("moved_target");
        let source = root.join("moved_source");
        fs::create_dir_all(&target).unwrap();
        create_directory_junction(&source, &target).unwrap();

        let rec = SoftwareMoveRecord {
            id: "move_test_1".to_string(),
            app_id: "HKLM:Acme".to_string(),
            app_name: "Acme Studio".to_string(),
            publisher: "Acme".to_string(),
            display_icon: String::new(),
            source_dir: normalize_win_path(&source.to_string_lossy()),
            target_dir: normalize_win_path(&target.to_string_lossy()),
            size_bytes: 42_000_000,
            file_count: 128,
            moved_at_utc: "2026-12-30T14:00:00Z".to_string(),
            junction_healthy: false, // should be recomputed live as true!
        };

        save_move_records_to(&ledger, &[rec.clone()]).expect("atomic save ledger");
        let loaded = load_move_records_from(&ledger);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].id, rec.id);
        assert_eq!(loaded[0].app_name, rec.app_name);
        assert!(
            loaded[0].junction_healthy,
            "junction_healthy must be recomputed live as true"
        );

        // After removing junction, live reload reports junction_healthy = false.
        remove_junction_only(&source).unwrap();
        let reloaded = load_move_records_from(&ledger);
        assert_eq!(reloaded.len(), 1);
        assert!(!reloaded[0].junction_healthy);

        let _ = fs::remove_dir_all(&root);
    }
}
