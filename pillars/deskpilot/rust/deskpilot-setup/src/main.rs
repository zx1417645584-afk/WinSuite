//! deskpilot-setup — Zero-dependency pure-Rust multi-threaded self-extracting installer & uninstaller.
//!
//! Features:
//! - Runs on any clean Windows 10/11 with zero .NET Framework / VC++ Redistributable dependencies.
//! - Modern Lume Obsidian native DPI-aware rounded installer & uninstaller UI (`ui.rs`) with embedded DP icon.
//! - Zero black console window flash (`windows_subsystem = "windows"`).
//! - Multi-threaded parallel ZIP extraction (pure-Rust `flate2` deflate) with strict Zip-Slip defense.
//! - Lossless upgrades: preserves existing user `data/` and `%AppData%\DeskPilot\` untouched.
//! - Generates lean `<install_dir>\Uninstall.exe` by writing only the PE stub prefix (`0..payload_offset`).
//! - Creates & cleans up Desktop / Start Menu `.lnk` shortcuts via native COM `IShellLinkW` + `IPersistFile`.
//! - Graceful shutdown of running DeskPilot processes via `DeskPilot_GracefulExit_Event` + native taskbar fallback.
//! - Supports self-appended trailer payload (`DP_RUST_SETUP_V1`), external `--archive <zip>`, `--dir <target>`,
//!   `--silent`, `--autostart`, `--no-autostart`, `--no-launch`, `--uninstall`, and `--verify-self` headless probe.

#![cfg_attr(not(test), windows_subsystem = "windows")]

mod ui;

use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use flate2::read::DeflateDecoder;
use windows::Win32::Foundation::HWND as WinHwnd;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    CoUninitialize, IPersistFile,
};
use windows::Win32::UI::Shell::{
    FOLDERID_Desktop, FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog,
    IShellItem, IShellLinkW, KNOWN_FOLDER_FLAG, SHCreateItemFromParsingName, SHGetKnownFolderPath,
    SIGDN_FILESYSPATH, ShellLink,
};
use windows::core::{Interface, PCWSTR};
use windows_sys::Win32::Foundation::{CloseHandle, HWND, INVALID_HANDLE_VALUE, WAIT_OBJECT_0};
use windows_sys::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetDriveTypeW};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Registry::{
    HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ,
    RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW,
    RegSetValueExW,
};
use windows_sys::Win32::System::Threading::{
    EVENT_MODIFY_STATE, OpenEventW, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, QueryFullProcessImageNameW, SetEvent, TerminateProcess,
    WaitForSingleObject,
};
use windows_sys::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows_sys::Win32::UI::Shell::{
    ABM_SETSTATE, ABS_AUTOHIDE, APPBARDATA, SHAppBarMessage, SHCNE_ASSOCCHANGED, SHCNE_UPDATEDIR,
    SHCNF_FLUSH, SHCNF_IDLIST, SHCNF_PATHW, SHChangeNotify, ShellExecuteW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FindWindowExW, FindWindowW, IsWindowVisible, MB_ICONERROR, MB_OK,
    MessageBoxW, PostMessageW, SW_SHOWNORMAL,
    SetWindowPos,
};

pub const FOOTER_MAGIC: &[u8; 16] = b"DP_RUST_SETUP_V1";
pub const FOOTER_SIZE: usize = 32;
const GRACEFUL_EXIT_EVENT: &str = "DeskPilot_GracefulExit_Event";
const RUN_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const UNINSTALL_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\DeskPilot";
const DRIVE_FIXED: u32 = 3;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Deferred self-delete target recorded only after `perform_uninstall_with_progress` succeeds,
/// and flushed right before process exit so GUI "Finish" screen waits never miss deletion
/// and clicking Cancel never deletes `Uninstall.exe`.
static PENDING_SELF_DELETE: Mutex<Option<(PathBuf, PathBuf)>> = Mutex::new(None);

#[derive(Debug, Clone)]
pub struct SetupCli {
    pub archive_path: Option<PathBuf>,
    pub install_dir: PathBuf,
    pub explicit_dir: bool,
    pub silent: bool,
    pub autostart: bool,
    pub explicit_autostart: bool,
    pub no_launch: bool,
    pub uninstall: bool,
    pub verify_self: bool,
    pub render_preview: Option<PathBuf>,
    pub preview_wp: bool,
}

#[derive(Debug, Clone)]
pub struct PackageSummary {
    pub file_count: usize,
    pub uncompressed_bytes: u64,
    pub includes_wp_engine: bool,
}

#[derive(Debug, Clone)]
pub struct InstallOptions {
    pub install_dir: PathBuf,
    pub create_desktop_shortcut: bool,
    pub create_start_menu: bool,
    pub autostart: bool,
    pub launch_now: bool,
}

#[derive(Debug, Clone)]
pub struct InstallResult {
    pub extracted_count: usize,
    pub install_dir: PathBuf,
    pub primary_exe: PathBuf,
}

#[derive(Debug, Clone)]
struct ZipEntryMeta {
    name: String,
    compression_method: u16,
    compressed_size: u64,
    uncompressed_size: u64,
    local_header_offset: u64,
}

fn to_wide_z(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

fn show_msgbox(title: &str, text: &str, flags: u32) -> i32 {
    let tw = to_wide_z(title);
    let bw = to_wide_z(text);
    unsafe { MessageBoxW(null_mut(), bw.as_ptr(), tw.as_ptr(), flags) }
}

pub fn default_install_dir() -> PathBuf {
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        if !local.trim().is_empty() {
            return PathBuf::from(local).join("DeskPilot");
        }
    }
    PathBuf::from(r"C:\DeskPilot")
}

pub fn has_ready_fixed_d_drive() -> bool {
    let root = to_wide_z("D:\\");
    unsafe {
        if GetDriveTypeW(root.as_ptr()) != DRIVE_FIXED {
            return false;
        }
        let mut avail = 0u64;
        let mut total = 0u64;
        let mut free = 0u64;
        GetDiskFreeSpaceExW(root.as_ptr(), &mut avail, &mut total, &mut free) != 0 && total > 0
    }
}

pub fn query_drive_free_bytes(path: &Path) -> Option<(String, u64)> {
    let s = path.to_string_lossy();
    let trimmed = s.trim();
    if trimmed.len() < 2 {
        return None;
    }
    let bytes = trimmed.as_bytes();
    if !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' {
        return None;
    }
    let drive_label = format!("{}:", (bytes[0] as char).to_ascii_uppercase());
    let root_w = to_wide_z(&format!("{}\\", drive_label));
    let mut avail = 0u64;
    let mut total = 0u64;
    let mut free = 0u64;
    let ok = unsafe { GetDiskFreeSpaceExW(root_w.as_ptr(), &mut avail, &mut total, &mut free) != 0 };
    if ok {
        Some((drive_label, avail))
    } else {
        None
    }
}

fn read_hkcu_string(subkey: &str, value_name: &str) -> Option<String> {
    let sk = to_wide_z(subkey);
    let vn = to_wide_z(value_name);
    let mut hkey = null_mut();
    unsafe {
        if RegOpenKeyExW(HKEY_CURRENT_USER, sk.as_ptr(), 0, KEY_READ, &mut hkey) != 0 {
            return None;
        }
        let mut typ = 0u32;
        let mut size = 0u32;
        let q1 = RegQueryValueExW(hkey, vn.as_ptr(), null_mut(), &mut typ, null_mut(), &mut size);
        if q1 != 0 || typ != REG_SZ || size < 2 {
            RegCloseKey(hkey);
            return None;
        }
        let mut buf = vec![0u16; (size as usize + 1) / 2];
        let q2 = RegQueryValueExW(
            hkey,
            vn.as_ptr(),
            null_mut(),
            &mut typ,
            buf.as_mut_ptr() as *mut u8,
            &mut size,
        );
        RegCloseKey(hkey);
        if q2 != 0 {
            return None;
        }
        let nul = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let val = String::from_utf16_lossy(&buf[..nul]).trim().trim_matches('"').to_string();
        if val.is_empty() { None } else { Some(val) }
    }
}

pub fn detect_existing_install_dir() -> Option<PathBuf> {
    let loc = read_hkcu_string(UNINSTALL_SUBKEY, "InstallLocation")?;
    let p = PathBuf::from(loc);
    if p.is_dir() { Some(p) } else { None }
}

pub fn detect_existing_autostart() -> Option<bool> {
    if detect_existing_install_dir().is_none() {
        return None;
    }
    Some(read_hkcu_string(RUN_SUBKEY, "DeskPilot").is_some())
}

pub fn browse_for_folder(owner: HWND, initial_dir: &Path) -> Option<PathBuf> {
    unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let need_uninit = hr.is_ok();
        let res = (|| -> windows::core::Result<Option<PathBuf>> {
            let dlg: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
            let opts = dlg.GetOptions()?;
            dlg.SetOptions(opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM)?;
            let title_w = to_wide_z("请选择 DeskPilot 的本地安装文件夹");
            let _ = dlg.SetTitle(PCWSTR(title_w.as_ptr()));
            if initial_dir.is_dir() {
                let init_w = to_wide_z(&initial_dir.to_string_lossy());
                if let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(PCWSTR(init_w.as_ptr()), None) {
                    let _ = dlg.SetFolder(&item);
                }
            }
            if dlg.Show(Some(WinHwnd(owner as *mut _))).is_err() {
                return Ok(None);
            }
            let item = dlg.GetResult()?;
            let pwstr = item.GetDisplayName(SIGDN_FILESYSPATH)?;
            let raw_str = pwstr.to_string().unwrap_or_default();
            CoTaskMemFree(Some(pwstr.0 as *const _));
            let trimmed = raw_str.trim().trim_end_matches('\\');
            if trimmed.is_empty() {
                return Ok(None);
            }
            let mut picked = PathBuf::from(trimmed);
            let is_deskpilot_leaf = picked
                .file_name()
                .and_then(|s| s.to_str())
                .map(|s| s.eq_ignore_ascii_case("DeskPilot"))
                .unwrap_or(false);
            if !is_deskpilot_leaf {
                picked.push("DeskPilot");
            }
            Ok(Some(picked))
        })();
        if need_uninit {
            CoUninitialize();
        }
        res.ok().flatten()
    }
}

pub fn open_folder_in_explorer(dir: &Path) {
    if !dir.is_dir() {
        return;
    }
    let verb = to_wide_z("open");
    let target = to_wide_z(&dir.to_string_lossy());
    unsafe {
        ShellExecuteW(null_mut(), verb.as_ptr(), target.as_ptr(), null(), null(), SW_SHOWNORMAL);
    }
}

pub fn launch_installed_app(install_dir: &Path) {
    let entry = resolve_primary_entry_exe(install_dir);
    if entry.is_file() {
        let mut cmd = Command::new(&entry);
        if entry
            .file_name()
            .and_then(|s| s.to_str())
            .map(|s| s.eq_ignore_ascii_case("deskpilot-host.exe"))
            .unwrap_or(false)
        {
            cmd.arg("--open-console");
        }
        let _ = cmd.current_dir(install_dir).spawn();
    }
}

pub fn parse_cli<I: IntoIterator<Item = String>>(args: I) -> SetupCli {
    let vec: Vec<String> = args.into_iter().collect();
    let mut cli = SetupCli {
        archive_path: None,
        install_dir: default_install_dir(),
        explicit_dir: false,
        silent: false,
        autostart: true,
        explicit_autostart: false,
        no_launch: false,
        uninstall: false,
        verify_self: false,
        render_preview: None,
        preview_wp: false,
    };
    let mut i = 1usize;
    while i < vec.len() {
        match vec[i].as_str() {
            "--archive" if i + 1 < vec.len() => {
                cli.archive_path = Some(PathBuf::from(&vec[i + 1]));
                i += 2;
            }
            "--dir" if i + 1 < vec.len() => {
                cli.install_dir = PathBuf::from(&vec[i + 1]);
                cli.explicit_dir = true;
                i += 2;
            }
            "--silent" => {
                cli.silent = true;
                i += 1;
            }
            "--autostart" => {
                cli.autostart = true;
                cli.explicit_autostart = true;
                i += 1;
            }
            "--no-autostart" => {
                cli.autostart = false;
                cli.explicit_autostart = true;
                i += 1;
            }
            "--no-launch" => {
                cli.no_launch = true;
                i += 1;
            }
            "--uninstall" => {
                cli.uninstall = true;
                i += 1;
            }
            "--verify-self" => {
                cli.verify_self = true;
                i += 1;
            }
            "--render-preview" if i + 1 < vec.len() => {
                cli.render_preview = Some(PathBuf::from(&vec[i + 1]));
                i += 2;
            }
            "--preview-wp" => {
                cli.preview_wp = true;
                i += 1;
            }
            _ => i += 1,
        }
    }
    cli
}

/// Validates a ZIP entry path against Zip-Slip path traversal and absolute drive escapes.
pub fn sanitize_zip_rel_path(raw: &str) -> Option<PathBuf> {
    let norm = raw.replace('\\', "/");
    if norm.is_empty() || norm.starts_with('/') || norm.contains(':') {
        return None;
    }
    let mut out = PathBuf::new();
    for comp in Path::new(&norm).components() {
        match comp {
            Component::Normal(seg) => out.push(seg),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    if out.as_os_str().is_empty() {
        None
    } else {
        Some(out)
    }
}

/// Lossless upgrade guard: never overwrite existing user data inside `data/` on upgrade.
pub fn should_preserve_existing_user_file(rel: &Path, dest: &Path) -> bool {
    if !dest.exists() {
        return false;
    }
    let first = rel.components().next();
    matches!(first, Some(Component::Normal(seg)) if seg.eq_ignore_ascii_case("data"))
}

/// Migrates legacy `<dir>/data/config.json` to `%AppData%\DeskPilot\` if not already stored there,
/// ensuring zero settings loss even if the user changes the installation directory.
fn preserve_existing_config_to_appdata(old_dir: Option<&Path>, new_dir: &Path) {
    let Ok(roaming) = std::env::var("APPDATA") else {
        return;
    };
    if roaming.trim().is_empty() {
        return;
    }
    let appdata_dir = PathBuf::from(roaming).join("DeskPilot");
    if appdata_dir.join("config.json").is_file() {
        return;
    }
    let candidates: Vec<PathBuf> = old_dir
        .into_iter()
        .chain(std::iter::once(new_dir))
        .map(|d| d.join("data"))
        .collect();
    for src_dir in candidates {
        if !src_dir.join("config.json").is_file() {
            continue;
        }
        let _ = fs::create_dir_all(&appdata_dir);
        for fname in ["config.json", "transactions.json", "icon-layout-backup.json"] {
            let s = src_dir.join(fname);
            let d = appdata_dir.join(fname);
            if s.is_file() && !d.exists() {
                let _ = fs::copy(&s, &d);
            }
        }
        if appdata_dir.join("config.json").is_file() {
            return;
        }
    }
}

pub fn read_self_trailer(exe_path: &Path) -> Result<Option<(u64, u64)>, String> {
    let mut f = File::open(exe_path).map_err(|e| e.to_string())?;
    let len = f.metadata().map_err(|e| e.to_string())?.len();
    if len < FOOTER_SIZE as u64 {
        return Ok(None);
    }
    f.seek(SeekFrom::End(-(FOOTER_SIZE as i64)))
        .map_err(|e| e.to_string())?;
    let mut buf = [0u8; FOOTER_SIZE];
    f.read_exact(&mut buf).map_err(|e| e.to_string())?;
    if &buf[0..16] != FOOTER_MAGIC {
        return Ok(None);
    }
    let mut off_bytes = [0u8; 8];
    off_bytes.copy_from_slice(&buf[16..24]);
    let payload_offset = u64::from_le_bytes(off_bytes);
    let mut len_bytes = [0u8; 8];
    len_bytes.copy_from_slice(&buf[24..32]);
    let payload_len = u64::from_le_bytes(len_bytes);
    if payload_offset + payload_len > len - FOOTER_SIZE as u64 {
        return Err("Corrupted trailer bounds".into());
    }
    Ok(Some((payload_offset, payload_len)))
}

/// Extracts only the lean PE stub (`0..payload_offset`) into `dest_uninstall_exe` so `Uninstall.exe`
/// stays lean instead of duplicating the multi-MB embedded payload.
pub fn write_lean_uninstaller_stub(
    self_exe: &Path,
    payload_offset: Option<u64>,
    dest_uninstall_exe: &Path,
) -> Result<(), String> {
    if self_exe == dest_uninstall_exe {
        return Ok(());
    }
    let mut src = File::open(self_exe).map_err(|e| e.to_string())?;
    let total_len = src.metadata().map_err(|e| e.to_string())?.len();
    let copy_len = payload_offset.unwrap_or(total_len).min(total_len);
    let mut dst = File::create(dest_uninstall_exe).map_err(|e| e.to_string())?;
    let mut limited = std::io::Read::by_ref(&mut src).take(copy_len);
    std::io::copy(&mut limited, &mut dst).map_err(|e| e.to_string())?;
    Ok(())
}

fn read_u16_le(b: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([b[off], b[off + 1]])
}

fn read_u32_le(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

fn parse_zip_central_directory(archive_bytes: &[u8]) -> Result<Vec<ZipEntryMeta>, String> {
    if archive_bytes.len() < 22 {
        return Err("Archive too small".into());
    }
    let search_start = archive_bytes.len().saturating_sub(65_557);
    let mut eocd_pos = None;
    for pos in (search_start..=archive_bytes.len() - 22).rev() {
        if &archive_bytes[pos..pos + 4] == b"PK\x05\x06" {
            eocd_pos = Some(pos);
            break;
        }
    }
    let eocd = eocd_pos.ok_or_else(|| "Missing ZIP EOCD signature".to_string())?;
    let entry_count = read_u16_le(archive_bytes, eocd + 10) as usize;
    let cd_size = read_u32_le(archive_bytes, eocd + 12) as usize;
    let cd_offset = read_u32_le(archive_bytes, eocd + 16) as usize;
    if cd_offset.saturating_add(cd_size) > archive_bytes.len() {
        return Err("ZIP central directory out of bounds".into());
    }

    let mut entries = Vec::with_capacity(entry_count);
    let mut cur = cd_offset;
    for _ in 0..entry_count {
        if cur + 46 > archive_bytes.len() || &archive_bytes[cur..cur + 4] != b"PK\x01\x02" {
            return Err("Invalid ZIP central directory entry".into());
        }
        let method = read_u16_le(archive_bytes, cur + 10);
        let comp_size = read_u32_le(archive_bytes, cur + 20) as u64;
        let uncomp_size = read_u32_le(archive_bytes, cur + 24) as u64;
        let name_len = read_u16_le(archive_bytes, cur + 28) as usize;
        let extra_len = read_u16_le(archive_bytes, cur + 30) as usize;
        let comment_len = read_u16_le(archive_bytes, cur + 32) as usize;
        let local_off = read_u32_le(archive_bytes, cur + 42) as u64;
        let name_start = cur + 46;
        let name_end = name_start + name_len;
        if name_end > archive_bytes.len() {
            return Err("ZIP entry filename out of bounds".into());
        }
        let name = String::from_utf8_lossy(&archive_bytes[name_start..name_end]).into_owned();
        entries.push(ZipEntryMeta {
            name,
            compression_method: method,
            compressed_size: comp_size,
            uncompressed_size: uncomp_size,
            local_header_offset: local_off,
        });
        cur = name_end + extra_len + comment_len;
    }
    Ok(entries)
}

pub fn inspect_package_summary(archive_bytes: &[u8]) -> Result<PackageSummary, String> {
    let entries = parse_zip_central_directory(archive_bytes)?;
    let mut file_count = 0usize;
    let mut uncompressed_bytes = 0u64;
    let mut includes_wp_engine = false;
    for e in &entries {
        if e.name.ends_with('/') || e.name.ends_with('\\') {
            continue;
        }
        file_count += 1;
        uncompressed_bytes = uncompressed_bytes.saturating_add(e.uncompressed_size);
        let norm = e.name.replace('\\', "/");
        if norm.eq_ignore_ascii_case("DeskPilotRuntime/Renderer/version.json") {
            includes_wp_engine = true;
        }
    }
    Ok(PackageSummary {
        file_count,
        uncompressed_bytes,
        includes_wp_engine,
    })
}

/// Extracts all files from a ZIP payload in parallel across up to 4 threads,
/// enforcing Zip-Slip protection and lossless `data/` preservation.
pub fn extract_zip_parallel(archive_bytes: Arc<Vec<u8>>, dest_root: &Path) -> Result<usize, String> {
    let (count, _) = extract_zip_parallel_with_progress(archive_bytes, dest_root, |_, _| {})?;
    Ok(count)
}

pub fn extract_zip_parallel_with_progress<F>(
    archive_bytes: Arc<Vec<u8>>,
    dest_root: &Path,
    on_progress: F,
) -> Result<(usize, Vec<String>), String>
where
    F: Fn(usize, usize) + Send + Sync + 'static,
{
    let entries = parse_zip_central_directory(&archive_bytes)?;
    fs::create_dir_all(dest_root).map_err(|e| e.to_string())?;

    let mut files = Vec::new();
    let mut manifest_rels = Vec::new();
    for e in entries {
        if e.name.ends_with('/') || e.name.ends_with('\\') {
            if let Some(rel) = sanitize_zip_rel_path(&e.name) {
                let _ = fs::create_dir_all(dest_root.join(rel));
            }
            continue;
        }
        let rel = sanitize_zip_rel_path(&e.name)
            .ok_or_else(|| format!("Blocked unsafe Zip-Slip entry: {}", e.name))?;
        let target = dest_root.join(&rel);
        if should_preserve_existing_user_file(&rel, &target) {
            continue;
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|err| err.to_string())?;
        }
        manifest_rels.push(rel.to_string_lossy().replace('/', "\\"));
        files.push((e, target));
    }

    let total = files.len().max(1);
    let queue = Arc::new(Mutex::new(files));
    let first_err: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let done_counter = Arc::new(AtomicUsize::new(0));
    let progress_cb = Arc::new(on_progress);
    let workers = 4usize.min(queue.lock().unwrap_or_else(|e| e.into_inner()).len().max(1));

    let mut handles = Vec::with_capacity(workers);
    for _ in 0..workers {
        let q = Arc::clone(&queue);
        let data = Arc::clone(&archive_bytes);
        let err_slot = Arc::clone(&first_err);
        let done_slot = Arc::clone(&done_counter);
        let cb = Arc::clone(&progress_cb);
        handles.push(thread::spawn(move || loop {
            if err_slot.lock().unwrap_or_else(|e| e.into_inner()).is_some() {
                break;
            }
            let item = q.lock().unwrap_or_else(|e| e.into_inner()).pop();
            let Some((meta, target)) = item else {
                break;
            };
            if let Err(err) = extract_single_entry(&data, &meta, &target) {
                let mut g = err_slot.lock().unwrap_or_else(|e| e.into_inner());
                if g.is_none() {
                    *g = Some(err);
                }
                break;
            }
            let cur = done_slot.fetch_add(1, Ordering::Relaxed) + 1;
            if cur == total || (cur & 3) == 0 {
                cb(cur, total);
            }
        }));
    }
    for h in handles {
        let _ = h.join();
    }

    if let Some(err) = first_err.lock().unwrap_or_else(|e| e.into_inner()).take() {
        return Err(err);
    }
    let count = done_counter.load(Ordering::Relaxed);
    Ok((count, manifest_rels))
}

fn extract_single_entry(archive: &[u8], meta: &ZipEntryMeta, dest: &Path) -> Result<(), String> {
    let off = meta.local_header_offset as usize;
    if off + 30 > archive.len() || &archive[off..off + 4] != b"PK\x03\x04" {
        return Err(format!("Bad local ZIP header for {}", meta.name));
    }
    let name_len = read_u16_le(archive, off + 26) as usize;
    let extra_len = read_u16_le(archive, off + 28) as usize;
    let data_start = off + 30 + name_len + extra_len;
    let data_end = data_start + meta.compressed_size as usize;
    if data_end > archive.len() {
        return Err(format!("Truncated ZIP payload for {}", meta.name));
    }
    let payload = &archive[data_start..data_end];

    let mut out = File::create(dest).map_err(|e| format!("{}: {}", dest.display(), e))?;
    match meta.compression_method {
        0 => {
            out.write_all(payload).map_err(|e| e.to_string())?;
        }
        8 => {
            let mut dec = DeflateDecoder::new(payload);
            let mut buf = Vec::with_capacity((meta.uncompressed_size as usize).min(4 << 20));
            dec.read_to_end(&mut buf).map_err(|e| e.to_string())?;
            out.write_all(&buf).map_err(|e| e.to_string())?;
        }
        m => return Err(format!("Unsupported ZIP compression method {} for {}", m, meta.name)),
    }
    Ok(())
}

fn create_shell_shortcut(
    lnk_path: &Path,
    target_exe: &Path,
    args: &str,
    description: &str,
    work_dir: &Path,
    icon_exe: &Path,
) {
    if let Some(parent) = lnk_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let need_uninit = hr.is_ok();
        let _ = (|| -> windows::core::Result<()> {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            let target_w = to_wide_z(&target_exe.to_string_lossy());
            let args_w = to_wide_z(args);
            let desc_w = to_wide_z(description);
            let dir_w = to_wide_z(&work_dir.to_string_lossy());
            let icon_w = to_wide_z(&icon_exe.to_string_lossy());
            let lnk_w = to_wide_z(&lnk_path.to_string_lossy());

            link.SetPath(PCWSTR(target_w.as_ptr()))?;
            if !args.is_empty() {
                link.SetArguments(PCWSTR(args_w.as_ptr()))?;
            }
            link.SetDescription(PCWSTR(desc_w.as_ptr()))?;
            link.SetWorkingDirectory(PCWSTR(dir_w.as_ptr()))?;
            link.SetIconLocation(PCWSTR(icon_w.as_ptr()), 0)?;
            let pf: IPersistFile = link.cast()?;
            pf.Save(PCWSTR(lnk_w.as_ptr()), true)?;
            Ok(())
        })();
        if need_uninit {
            CoUninitialize();
        }
    }
}

fn resolve_real_desktop_dir() -> Option<PathBuf> {
    unsafe {
        if let Ok(pwstr) = SHGetKnownFolderPath(&FOLDERID_Desktop, KNOWN_FOLDER_FLAG(0), None) {
            if !pwstr.is_null() {
                let s = pwstr.to_string().ok();
                CoTaskMemFree(Some(pwstr.0 as *const core::ffi::c_void));
                if let Some(dir) = s.filter(|v| !v.trim().is_empty()) {
                    return Some(PathBuf::from(dir));
                }
            }
        }
    }
    std::env::var("USERPROFILE")
        .ok()
        .map(|p| PathBuf::from(p).join("Desktop"))
}

fn desktop_shortcut_path() -> Option<PathBuf> {
    resolve_real_desktop_dir().map(|d| d.join("DeskPilot.lnk"))
}

fn legacy_profile_desktop_shortcut_path() -> Option<PathBuf> {
    let profile = std::env::var("USERPROFILE").ok()?;
    Some(PathBuf::from(profile).join("Desktop").join("DeskPilot.lnk"))
}

fn start_menu_dir() -> Option<PathBuf> {
    let appdata = std::env::var("APPDATA").ok()?;
    Some(
        PathBuf::from(appdata)
            .join("Microsoft")
            .join("Windows")
            .join("Start Menu")
            .join("Programs")
            .join("DeskPilot"),
    )
}

fn install_shortcuts(install_dir: &Path, create_desktop: bool, create_start_menu: bool) {
    let primary = resolve_primary_entry_exe(install_dir);
    let icon_exe = install_dir.join("DeskPilot.exe");
    let icon_src = if icon_exe.is_file() {
        icon_exe.as_path()
    } else {
        primary.as_path()
    };
    let uninst = install_dir.join("Uninstall.exe");

    if create_desktop {
        if let Some(desk_lnk) = desktop_shortcut_path() {
            create_shell_shortcut(
                &desk_lnk,
                &primary,
                "--open-console",
                "DeskPilot 桌面空间与美化管家",
                install_dir,
                icon_src,
            );
            // If user redirected Desktop (e.g. D:\Users\...\Desktop), remove any stale duplicate in %USERPROFILE%\Desktop
            if let Some(legacy_lnk) = legacy_profile_desktop_shortcut_path() {
                if !legacy_lnk.to_string_lossy().eq_ignore_ascii_case(&desk_lnk.to_string_lossy())
                    && legacy_lnk.is_file()
                {
                    let _ = fs::remove_file(legacy_lnk);
                }
            }
        }
    }
    if create_start_menu {
        if let Some(sm_dir) = start_menu_dir() {
            create_shell_shortcut(
                &sm_dir.join("DeskPilot.lnk"),
                &primary,
                "--open-console",
                "DeskPilot 桌面空间与美化管家",
                install_dir,
                icon_src,
            );
            if uninst.is_file() {
                create_shell_shortcut(
                    &sm_dir.join("卸载 DeskPilot.lnk"),
                    &uninst,
                    "--uninstall",
                    "卸载 DeskPilot",
                    install_dir,
                    &uninst,
                );
            }
        }
    }
}

fn remove_start_menu_shortcuts() {
    if let Some(sm_dir) = start_menu_dir() {
        let _ = fs::remove_dir_all(sm_dir);
    }
}

fn remove_shortcuts() {
    if let Some(desk_lnk) = desktop_shortcut_path() {
        let _ = fs::remove_file(desk_lnk);
    }
    if let Some(legacy_lnk) = legacy_profile_desktop_shortcut_path() {
        let _ = fs::remove_file(legacy_lnk);
    }
    remove_start_menu_shortcuts();
}

pub fn is_deskpilot_process_name(name: &str) -> bool {
    name.eq_ignore_ascii_case("DeskPilot.exe")
        || name.eq_ignore_ascii_case("deskpilot-host.exe")
        || name.eq_ignore_ascii_case("deskpilot-console.exe")
        || name.eq_ignore_ascii_case("deskpilot-wallpaper.exe")
}

fn stop_running_deskpilot_gracefully() {
    unsafe {
        let ev_name = to_wide_z(GRACEFUL_EXIT_EVENT);
        let ev = OpenEventW(EVENT_MODIFY_STATE, 0, ev_name.as_ptr());
        if !ev.is_null() {
            SetEvent(ev);
            CloseHandle(ev);
        }

        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE || snap.is_null() {
            return;
        }
        let mut pe: PROCESSENTRY32W = core::mem::zeroed();
        pe.dwSize = core::mem::size_of::<PROCESSENTRY32W>() as u32;
        let self_pid = std::process::id();
        let mut had_force_kill = false;

        if Process32FirstW(snap, &mut pe) != 0 {
            loop {
                let len = pe.szExeFile.iter().position(|&c| c == 0).unwrap_or(0);
                let name = String::from_utf16_lossy(&pe.szExeFile[..len]);
                let is_deskpilot_proc = is_deskpilot_process_name(&name);
                let is_legacy_we_name = name.eq_ignore_ascii_case("wallpaper64.exe")
                    || name.eq_ignore_ascii_case("wallpaper32.exe")
                    || name.eq_ignore_ascii_case("webwallpaper64.exe")
                    || name.eq_ignore_ascii_case("webwallpaper32.exe");
                if pe.th32ProcessID != self_pid && (is_deskpilot_proc || is_legacy_we_name) {
                    let h = OpenProcess(
                        PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE | PROCESS_TERMINATE,
                        0,
                        pe.th32ProcessID,
                    );
                    if !h.is_null() {
                        let should_stop = if is_deskpilot_proc {
                            true
                        } else {
                            // Only stop legacy WE processes residing inside DeskPilotRuntime\Renderer;
                            // never touch an external Steam Wallpaper Engine installation.
                            let mut buf = [0u16; 1024];
                            let mut cap = buf.len() as u32;
                            if QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut cap) != 0 {
                                let img = String::from_utf16_lossy(&buf[..cap as usize]).to_ascii_lowercase();
                                img.contains(r"\deskpilotruntime\renderer\")
                            } else {
                                false
                            }
                        };
                        if should_stop {
                            let wait_ms = if is_deskpilot_proc { 3000 } else { 500 };
                            if WaitForSingleObject(h, wait_ms) != WAIT_OBJECT_0 {
                                TerminateProcess(h, 1);
                                WaitForSingleObject(h, 1000);
                                if is_deskpilot_proc {
                                    had_force_kill = true;
                                }
                            }
                        }
                        CloseHandle(h);
                    }
                }
                if Process32NextW(snap, &mut pe) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);

        if had_force_kill {
            let tray = FindWindowW(to_wide_z("Shell_TrayWnd").as_ptr(), null());
            if !tray.is_null() {
                let rebar = FindWindowExW(tray, null_mut(), to_wide_z("ReBarWindow32").as_ptr(), null());
                let mstask = if !rebar.is_null() {
                    FindWindowExW(rebar, null_mut(), to_wide_z("MSTaskSwWClass").as_ptr(), null())
                } else {
                    null_mut()
                };
                let list = if !mstask.is_null() {
                    FindWindowExW(mstask, null_mut(), to_wide_z("MSTaskListWClass").as_ptr(), null())
                } else {
                    null_mut()
                };
                if !list.is_null() {
                    SetWindowPos(list, null_mut(), 0, 0, 0, 0, 0x0001 | 0x0004 | 0x0010 | 0x4000);
                }
                PostMessageW(tray, 0x031A, 0, 0);
            }
        }
    }
}

/// M3 default entry resolver: prefers pure-Rust `deskpilot-host.exe`, falling back to `DeskPilot.exe`.
pub fn resolve_primary_entry_exe(install_dir: &Path) -> PathBuf {
    let rust_host = install_dir.join("deskpilot-host.exe");
    if rust_host.is_file() {
        rust_host
    } else {
        install_dir.join("DeskPilot.exe")
    }
}

pub fn build_autostart_command(install_dir: &Path) -> String {
    format!("\"{}\" --tray", resolve_primary_entry_exe(install_dir).display())
}

fn write_autostart_registry(install_dir: &Path, enable: bool) {
    let subkey = to_wide_z(RUN_SUBKEY);
    let val_name = to_wide_z("DeskPilot");
    let mut hkey = null_mut();
    unsafe {
        if RegCreateKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            null(),
            &mut hkey,
            null_mut(),
        ) != 0
        {
            return;
        }
        if enable {
            let cmd = to_wide_z(&build_autostart_command(install_dir));
            RegSetValueExW(
                hkey,
                val_name.as_ptr(),
                0,
                REG_SZ,
                cmd.as_ptr() as *const u8,
                (cmd.len() * 2) as u32,
            );
        } else {
            RegDeleteValueW(hkey, val_name.as_ptr());
        }
        RegCloseKey(hkey);
    }
}

fn delete_uninstall_registry() {
    unsafe {
        let subkey = to_wide_z(UNINSTALL_SUBKEY);
        RegDeleteTreeW(HKEY_CURRENT_USER, subkey.as_ptr());
    }
}

fn write_uninstall_registry(install_dir: &Path, estimated_kb: u32) {
    let subkey = to_wide_z(UNINSTALL_SUBKEY);
    let mut hkey = null_mut();
    unsafe {
        if RegCreateKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            null(),
            &mut hkey,
            null_mut(),
        ) != 0
        {
            return;
        }
        let icon_exe = install_dir.join("DeskPilot.exe");
        let icon_src = if icon_exe.is_file() {
            icon_exe
        } else {
            resolve_primary_entry_exe(install_dir)
        };
        let exe = format!("{},0", icon_src.display());
        let uninst = format!(
            "\"{}\" --uninstall --dir \"{}\"",
            install_dir.join("Uninstall.exe").display(),
            install_dir.display()
        );
        let pairs = [
            ("DisplayName", "DeskPilot 桌面空间与美化管家".to_string()),
            ("DisplayVersion", env!("CARGO_PKG_VERSION").to_string()),
            ("Publisher", "DeskPilot".to_string()),
            ("InstallLocation", install_dir.to_string_lossy().into_owned()),
            ("DisplayIcon", exe),
            ("UninstallString", uninst.clone()),
            ("QuietUninstallString", format!("{} --silent", uninst)),
        ];
        for (k, v) in pairs {
            let kw = to_wide_z(k);
            let vw = to_wide_z(&v);
            RegSetValueExW(
                hkey,
                kw.as_ptr(),
                0,
                REG_SZ,
                vw.as_ptr() as *const u8,
                (vw.len() * 2) as u32,
            );
        }
        let dwords = [
            ("EstimatedSize", estimated_kb.max(1024)),
            ("NoModify", 1u32),
            ("NoRepair", 1u32),
        ];
        for (k, v) in dwords {
            let kw = to_wide_z(k);
            RegSetValueExW(
                hkey,
                kw.as_ptr(),
                0,
                REG_DWORD,
                &v as *const u32 as *const u8,
                4,
            );
        }
        RegCloseKey(hkey);
        SHChangeNotify(SHCNE_ASSOCCHANGED as i32, SHCNF_IDLIST, null(), null());
    }
}

/// Removes obsolete legacy Wallpaper Engine binaries (`wallpaper64.exe`, `bin/`, etc.) left over
/// from pre-Rust installs while strictly preserving `config.json`, `projects/`, and `assets/`.
pub fn purge_legacy_we_renderer_binaries(install_dir: &Path) {
    let renderer_dir = install_dir.join("DeskPilotRuntime").join("Renderer");
    if !renderer_dir.is_dir() {
        return;
    }
    for file in [
        "wallpaper64.exe",
        "wallpaper32.exe",
        "launcher.exe",
        "ChromaAppInfo.xml",
        ".deskpilot-renderer-2.7.3",
    ] {
        let p = renderer_dir.join(file);
        if p.is_file() {
            let _ = fs::remove_file(&p);
        }
    }
    let bin_dir = renderer_dir.join("bin");
    if bin_dir.is_dir() {
        let _ = fs::remove_dir_all(&bin_dir);
    }
}

fn normalized_rel_components_lower(rel: &Path) -> Option<Vec<String>> {
    let mut parts = Vec::new();
    for comp in rel.components() {
        match comp {
            Component::Normal(seg) => {
                let s = seg.to_string_lossy().to_ascii_lowercase();
                if s.is_empty() {
                    return None;
                }
                parts.push(s);
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    if parts.is_empty() { None } else { Some(parts) }
}

fn normalize_rel_key(rel: &Path) -> String {
    rel.to_string_lossy().replace('/', "\\").to_ascii_lowercase()
}

fn is_path_under_dir_case_insensitive(candidate: &Path, dir: &Path) -> bool {
    let cand_norm = normalize_win_path_lower(candidate);
    let dir_norm = normalize_win_path_lower(dir);
    if dir_norm.is_empty() {
        return false;
    }
    cand_norm == dir_norm || cand_norm.starts_with(&format!("{}\\", dir_norm))
}

/// Hard red-line guard for relative paths inside an installation directory:
/// strictly forbids touching `data\`, `DeskPilotRuntime\Renderer\projects\`,
/// `DeskPilotRuntime\Renderer\config.json`, `DeskPilotRuntime\app-manifest.txt`,
/// `Uninstall.exe`, or any path traversal / invalid relative path.
pub fn is_protected_user_rel_path(rel: &Path) -> bool {
    let Some(parts) = normalized_rel_components_lower(rel) else {
        return true;
    };
    if parts[0] == "data" {
        return true;
    }
    if parts.len() >= 3
        && parts[0] == "deskpilotruntime"
        && parts[1] == "renderer"
        && (parts[2] == "projects" || parts[2] == "config.json")
    {
        return true;
    }
    if parts.len() == 2 && parts[0] == "deskpilotruntime" && parts[1] == "app-manifest.txt" {
        return true;
    }
    if parts.len() == 1 && parts[0] == "uninstall.exe" {
        return true;
    }
    false
}

/// Full path-protection guard for upgrade cleanup targets:
/// rejects path traversal (`..`), absolute/drive escapes, protected user paths (`data\`,
/// `DeskPilotRuntime\Renderer\projects\`, `DeskPilotRuntime\Renderer\config.json`),
/// and anything resolving inside `%APPDATA%\DeskPilot\`.
pub fn is_protected_cleanup_target(
    install_dir: &Path,
    raw_rel: &str,
    appdata_dir: Option<&Path>,
) -> bool {
    let Some(rel) = sanitize_zip_rel_path(raw_rel) else {
        return true;
    };
    if is_protected_user_rel_path(&rel) {
        return true;
    }
    let full = install_dir.join(&rel);
    if !is_path_under_dir_case_insensitive(&full, install_dir) {
        return true;
    }
    if let Some(ad) = appdata_dir {
        let dp_appdata = ad.join("DeskPilot");
        if is_path_under_dir_case_insensitive(&full, &dp_appdata) {
            return true;
        }
    }
    false
}

/// Matches obsolete `.NET 8` runtime / managed WPF / native-interop orphan filenames
/// in the installation root directory for safe pure-Rust upgrade cleanup.
pub fn is_legacy_dotnet_orphan_filename(name: &str) -> bool {
    if name.contains('\\') || name.contains('/') {
        return false;
    }
    let lower = name.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    if matches!(
        lower.as_str(),
        "coreclr.dll"
            | "clrjit.dll"
            | "clrgc.dll"
            | "clretwrc.dll"
            | "createdump.exe"
            | "deskpilot.dll"
            | "deskpilot.deps.json"
            | "deskpilot.runtimeconfig.json"
            | "wpfgfx_cor3.dll"
            | "hostfxr.dll"
            | "hostpolicy.dll"
            | "d3dcompiler_47_cor3.dll"
            | "penimc_cor3.dll"
            | "vcruntime140_cor3.dll"
            | "vcruntime140_1_cor3.dll"
            | "windowsbase.dll"
            | "mscorlib.dll"
            | "netstandard.dll"
            | "deskpilot.fastscan.dll"
            | "directwriteforwarder.dll"
            | "reachframework.dll"
            | "winrt.runtime.dll"
            | "mscordbi.dll"
    ) {
        return true;
    }
    if lower.ends_with(".pdb") {
        return true;
    }
    if lower.ends_with(".dll")
        && (lower.starts_with("presentation")
            || lower.starts_with("system.")
            || lower.starts_with("microsoft.")
            || lower.starts_with("deskpilot.native")
            || lower.starts_with("mscordaccore")
            || lower.starts_with("uiautomation"))
    {
        return true;
    }
    false
}

fn read_existing_manifest_lines(install_dir: &Path) -> Vec<String> {
    let manifest_path = install_dir.join("DeskPilotRuntime").join("app-manifest.txt");
    fs::read_to_string(manifest_path)
        .map(|raw| raw.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect())
        .unwrap_or_default()
}

fn remove_empty_ancestors_guarded(path: &Path, stop_root: &Path) {
    let mut cur = path.parent();
    while let Some(p) = cur {
        if p == stop_root || !p.starts_with(stop_root) {
            break;
        }
        if let Ok(rel) = p.strip_prefix(stop_root) {
            if is_protected_user_rel_path(rel) {
                break;
            }
        }
        let is_empty = fs::read_dir(p).map(|mut it| it.next().is_none()).unwrap_or(false);
        if !is_empty {
            break;
        }
        let _ = fs::remove_dir(p);
        cur = p.parent();
    }
}

/// Safely removes obsolete files during an upgrade:
/// 1) Diffs previous `DeskPilotRuntime\app-manifest.txt` against `new_manifest_rels` and removes
///    retired program files (plus now-empty non-protected ancestor dirs).
/// 2) Sweeps legacy `.NET 8` runtime/managed orphans in the install root when not present in
///    `new_manifest_rels` (covers legacy installs without a manifest).
/// Strictly obeys `is_protected_cleanup_target` and never follows symlinks or deletes user data.
pub fn cleanup_obsolete_files_on_upgrade_with_appdata(
    install_dir: &Path,
    old_manifest_lines: &[String],
    new_manifest_rels: &[String],
    appdata_dir: Option<&Path>,
) -> usize {
    let mut new_set: HashSet<String> = HashSet::with_capacity(new_manifest_rels.len());
    for entry in new_manifest_rels {
        if let Some(rel) = sanitize_zip_rel_path(entry) {
            new_set.insert(normalize_rel_key(&rel));
        }
    }

    let mut removed = 0usize;

    // 1. Manifest diff cleanup
    for raw_line in old_manifest_lines {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || is_protected_cleanup_target(install_dir, trimmed, appdata_dir) {
            continue;
        }
        let Some(rel) = sanitize_zip_rel_path(trimmed) else {
            continue;
        };
        if new_set.contains(&normalize_rel_key(&rel)) {
            continue;
        }
        let target = install_dir.join(&rel);
        let is_regular_file = fs::symlink_metadata(&target)
            .map(|m| m.file_type().is_file())
            .unwrap_or(false);
        if is_regular_file && fs::remove_file(&target).is_ok() {
            removed += 1;
            remove_empty_ancestors_guarded(&target, install_dir);
        }
    }

    // 2. Root-level `.NET 8` orphan sweep (handles installs without manifest or stale leftovers)
    if let Ok(entries) = fs::read_dir(install_dir) {
        for ent in entries.flatten() {
            let fname = ent.file_name();
            let Some(name_str) = fname.to_str() else {
                continue;
            };
            if !is_legacy_dotnet_orphan_filename(name_str) {
                continue;
            }
            if is_protected_cleanup_target(install_dir, name_str, appdata_dir) {
                continue;
            }
            if new_set.contains(&name_str.to_ascii_lowercase()) {
                continue;
            }
            let p = ent.path();
            let is_regular_file = fs::symlink_metadata(&p)
                .map(|m| m.file_type().is_file())
                .unwrap_or(false);
            if is_regular_file && fs::remove_file(&p).is_ok() {
                removed += 1;
            }
        }
    }

    removed
}

pub fn cleanup_obsolete_files_on_upgrade(
    install_dir: &Path,
    old_manifest_lines: &[String],
    new_manifest_rels: &[String],
) -> usize {
    let appdata = std::env::var_os("APPDATA").map(PathBuf::from);
    cleanup_obsolete_files_on_upgrade_with_appdata(
        install_dir,
        old_manifest_lines,
        new_manifest_rels,
        appdata.as_deref(),
    )
}

pub fn perform_install_with_progress<F>(
    self_exe: &Path,
    archive_bytes: Arc<Vec<u8>>,
    trailer_offset: Option<u64>,
    existing_dir: Option<&Path>,
    opts: &InstallOptions,
    on_progress: F,
) -> Result<InstallResult, String>
where
    F: Fn(u32, &str) + Send + Sync + 'static,
{
    let cb = Arc::new(on_progress);
    cb(4, "正在优雅停止运行中的 DeskPilot 进程...");
    stop_running_deskpilot_gracefully();

    cb(10, "正在校验并保护已有用户配置...");
    preserve_existing_config_to_appdata(existing_dir, &opts.install_dir);
    purge_legacy_we_renderer_binaries(&opts.install_dir);
    let old_manifest_lines = read_existing_manifest_lines(&opts.install_dir);

    let summary = inspect_package_summary(&archive_bytes)?;
    let cb_ext = Arc::clone(&cb);
    let (count, manifest_rels) = extract_zip_parallel_with_progress(
        archive_bytes,
        &opts.install_dir,
        move |done, total| {
            let pct = 12 + ((done as u64 * 78) / (total.max(1) as u64)) as u32;
            let msg = format!("正在多线程极速解压程序文件 ({}/{})...", done, total);
            cb_ext(pct.min(90), &msg);
        },
    )?;

    cb(91, "正在清理旧版废弃运行库与残留文件...");
    let _ = cleanup_obsolete_files_on_upgrade(&opts.install_dir, &old_manifest_lines, &manifest_rels);

    cb(92, "正在写入卸载引导与安装清单...");
    let uninst_dst = opts.install_dir.join("Uninstall.exe");
    let _ = write_lean_uninstaller_stub(self_exe, trailer_offset, &uninst_dst);
    let rt_dir = opts.install_dir.join("DeskPilotRuntime");
    let _ = fs::create_dir_all(&rt_dir);
    let _ = fs::write(rt_dir.join("app-manifest.txt"), manifest_rels.join("\n"));

    cb(96, "正在创建快捷方式与系统注册信息...");
    install_shortcuts(&opts.install_dir, opts.create_desktop_shortcut, opts.create_start_menu);
    if opts.create_start_menu {
        let est_kb = (summary.uncompressed_bytes / 1024).min(u32::MAX as u64) as u32;
        write_uninstall_registry(&opts.install_dir, est_kb);
    } else {
        remove_start_menu_shortcuts();
        delete_uninstall_registry();
    }
    write_autostart_registry(&opts.install_dir, opts.autostart);
    unsafe {
        SHChangeNotify(SHCNE_ASSOCCHANGED as i32, SHCNF_IDLIST, null(), null());
    }

    let primary_exe = resolve_primary_entry_exe(&opts.install_dir);
    cb(100, "安装完成！");
    Ok(InstallResult {
        extracted_count: count,
        install_dir: opts.install_dir.clone(),
        primary_exe,
    })
}

fn remove_empty_ancestors(path: &Path, stop_root: &Path) {
    let mut cur = path.parent();
    while let Some(p) = cur {
        if p == stop_root || !p.starts_with(stop_root) {
            break;
        }
        let is_empty = fs::read_dir(p).map(|mut it| it.next().is_none()).unwrap_or(false);
        if !is_empty {
            break;
        }
        let _ = fs::remove_dir(p);
        cur = p.parent();
    }
}

fn restore_dword_or_delete_on_uninstall(subkey: &str, name: &str, orig: i32) -> bool {
    let sk_w = to_wide_z(subkey);
    let mut hkey = null_mut();
    let rc = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            sk_w.as_ptr(),
            0,
            null(),
            REG_OPTION_NON_VOLATILE,
            KEY_READ | KEY_WRITE,
            null(),
            &mut hkey,
            null_mut(),
        )
    };
    if rc != 0 || hkey.is_null() {
        return false;
    }
    let val_w = to_wide_z(name);
    let changed = if orig < 0 {
        unsafe { RegDeleteValueW(hkey, val_w.as_ptr()) == 0 }
    } else {
        let v = orig as u32;
        unsafe {
            RegSetValueExW(
                hkey,
                val_w.as_ptr(),
                0,
                REG_DWORD,
                &v as *const u32 as *const u8,
                4,
            ) == 0
        }
    };
    unsafe { RegCloseKey(hkey) };
    changed
}

fn find_json_section_str<'a>(json: &'a str, key: &str) -> Option<&'a str> {
    let needle = format!("\"{}\"", key);
    let idx = json.find(&needle)?;
    let rest = json[idx + needle.len()..].split_once(':')?.1.trim_start();
    if !rest.starts_with('{') {
        return None;
    }
    let mut depth = 0i32;
    let mut in_str = false;
    let mut esc = false;
    for (i, ch) in rest.char_indices() {
        if in_str {
            if esc { esc = false; } else if ch == '\\' { esc = true; } else if ch == '"' { in_str = false; }
            continue;
        }
        match ch {
            '"' => in_str = true,
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&rest[..=i]);
                }
            }
            _ => {}
        }
    }
    None
}

fn find_i32_in_json(obj: &str, key: &str) -> Option<i32> {
    let needle = format!("\"{}\"", key);
    let idx = obj.find(&needle)?;
    let rest = obj[idx + needle.len()..].split_once(':')?.1.trim_start();
    let end = rest.find(|c: char| !c.is_ascii_digit() && c != '-').unwrap_or(rest.len());
    rest[..end].parse::<i32>().ok()
}

unsafe extern "system" fn enum_restore_all_taskbars_proc(hwnd: HWND, _lp: windows_sys::Win32::Foundation::LPARAM) -> windows_sys::core::BOOL {
    let mut buf = [0u16; 64];
    let len = unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    if len > 0 {
        let cls = String::from_utf16_lossy(&buf[..len as usize]);
        if cls.eq_ignore_ascii_case("Shell_TrayWnd") || cls.eq_ignore_ascii_case("Shell_SecondaryTrayWnd") {
            unsafe { windows_sys::Win32::UI::WindowsAndMessaging::ShowWindow(hwnd, 5) };
            let rebar = unsafe { FindWindowExW(hwnd, null_mut(), to_wide_z("ReBarWindow32").as_ptr(), null()) };
            if !rebar.is_null() {
                let mstask = unsafe { FindWindowExW(rebar, null_mut(), to_wide_z("MSTaskSwWClass").as_ptr(), null()) };
                let list = if !mstask.is_null() {
                    unsafe { FindWindowExW(mstask, null_mut(), to_wide_z("MSTaskListWClass").as_ptr(), null()) }
                } else {
                    unsafe { FindWindowExW(rebar, null_mut(), to_wide_z("MSTaskListWClass").as_ptr(), null()) }
                };
                if !list.is_null() {
                    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::SetWindowPos(list, null_mut(), 0, 0, 0, 0, 0x0001 | 0x0004 | 0x0010 | 0x4000) };
                }
            }
            unsafe { PostMessageW(hwnd, 0x031A, 0, 0) };
        }
    }
    1
}

/// Idempotent uninstall fallback: even if DeskPilot wasn't running at uninstall time,
/// restores native 5 desktop system icons, taskbar AutoHide/Search/TaskView/Theme, and desktop icons.
fn restore_persisted_os_state_on_uninstall(install_dir: &Path) {
    let mut cfg_candidates = Vec::new();
    if let Some(appdata) = std::env::var_os("APPDATA") {
        cfg_candidates.push(PathBuf::from(appdata).join("DeskPilot").join("config.json"));
    }
    cfg_candidates.push(install_dir.join("data").join("config.json"));

    let raw = cfg_candidates
        .into_iter()
        .find_map(|p| fs::read_to_string(p).ok())
        .unwrap_or_default();

    let mut shell_changed = false;
    if let Some(top_sec) = find_json_section_str(&raw, "TopSystemBar") {
        if let Some(icon_map) = find_json_section_str(top_sec, "OriginalIconStates") {
            const GUIDS: [&str; 5] = [
                "{20D04FE0-3AEA-1069-A2D8-08002B30309D}",
                "{59031a47-3f72-44a7-89c5-5595fe6b30ee}",
                "{645FF040-5081-101B-9F08-00AA002F954E}",
                "{5399E694-6CE5-4D6C-8FCE-1D8870FDCBA0}",
                "{F02C1A0D-BE21-4350-88B0-7367FC96EF3C}",
            ];
            for g in GUIDS {
                if let Some(orig) = find_i32_in_json(icon_map, g) {
                    if restore_dword_or_delete_on_uninstall(
                        r"Software\Microsoft\Windows\CurrentVersion\Explorer\HideDesktopIcons\NewStartPanel",
                        g,
                        orig,
                    ) {
                        shell_changed = true;
                    }
                }
            }
        }
    }

    if let Some(tb_sec) = find_json_section_str(&raw, "TaskbarBeauty") {
        if let Some(orig_ah) = find_i32_in_json(tb_sec, "OriginalAutoHideState").filter(|&v| v >= 0) {
            let tray = unsafe { FindWindowW(to_wide_z("Shell_TrayWnd").as_ptr(), null()) };
            let mut abd: APPBARDATA = unsafe { core::mem::zeroed() };
            abd.cbSize = core::mem::size_of::<APPBARDATA>() as u32;
            abd.hWnd = tray;
            abd.lParam = if orig_ah == 1 { ABS_AUTOHIDE as isize } else { 0 };
            unsafe { SHAppBarMessage(ABM_SETSTATE, &mut abd) };
        }
        if let Some(orig_s) = find_i32_in_json(tb_sec, "OriginalSearchMode").filter(|&v| v >= 0) {
            restore_dword_or_delete_on_uninstall(r"Software\Microsoft\Windows\CurrentVersion\Search", "SearchboxTaskbarMode", orig_s);
        }
        if let Some(orig_tv) = find_i32_in_json(tb_sec, "OriginalTaskViewState").filter(|&v| v >= 0) {
            restore_dword_or_delete_on_uninstall(r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced", "ShowTaskViewButton", orig_tv);
        }
        if let Some(orig_lt) = find_i32_in_json(tb_sec, "OriginalSystemUsesLightTheme").filter(|&v| v >= 0) {
            restore_dword_or_delete_on_uninstall(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize", "SystemUsesLightTheme", orig_lt);
        }
        if find_i32_in_json(tb_sec, "OriginalDesktopIconsVisible") == Some(1) {
            unsafe {
                let prog = FindWindowW(to_wide_z("Progman").as_ptr(), null());
                let def = if !prog.is_null() {
                    FindWindowExW(prog, null_mut(), to_wide_z("SHELLDLL_DefView").as_ptr(), null())
                } else {
                    null_mut()
                };
                if !def.is_null() {
                    let lv = FindWindowExW(def, null_mut(), to_wide_z("SysListView32").as_ptr(), null());
                    if !lv.is_null() && IsWindowVisible(lv) == 0 {
                        PostMessageW(def, 0x0111, 0x7402, 0);
                    }
                }
            }
        }
    }

    unsafe {
        EnumWindows(Some(enum_restore_all_taskbars_proc), 0);
    }
    if shell_changed {
        if let Some(desk) = resolve_real_desktop_dir() {
            let w = to_wide_z(&desk.to_string_lossy());
            unsafe {
                SHChangeNotify(SHCNE_UPDATEDIR as i32, SHCNF_PATHW | SHCNF_FLUSH, w.as_ptr() as *const _, null());
            }
        }
    }
}

fn normalize_win_path_lower(path: &Path) -> String {
    let mut s = path.to_string_lossy().replace('/', "\\").to_ascii_lowercase();
    while s.len() > 3 && s.ends_with('\\') {
        s.pop();
    }
    s
}

/// Returns true only when `self_exe` is `Uninstall.exe` located strictly inside a non-root `install_dir`.
pub fn should_schedule_self_delete(self_exe: &Path, install_dir: &Path) -> bool {
    let is_uninstall_exe = self_exe
        .file_name()
        .and_then(|s| s.to_str())
        .map(|s| s.eq_ignore_ascii_case("Uninstall.exe"))
        .unwrap_or(false);
    if !is_uninstall_exe {
        return false;
    }
    let dir_norm = normalize_win_path_lower(install_dir);
    if dir_norm.len() <= 4 {
        return false;
    }
    let exe_norm = normalize_win_path_lower(self_exe);
    let prefix = format!("{}\\", dir_norm);
    exe_norm.starts_with(&prefix)
}

/// Builds a silent `cmd.exe /q /c` retry command that polls up to 30 seconds for `Uninstall.exe`
/// to unlock after process exit, deletes it, and non-recursively removes `install_dir` only if empty.
pub fn build_self_delete_cmd_arg(self_exe: &Path, install_dir: &Path) -> String {
    let exe = self_exe.to_string_lossy().replace('"', "");
    let dir = install_dir.to_string_lossy().replace('"', "");
    format!(
        "/q /c for /L %i in (1,1,30) do (if exist \"{exe}\" (del /f /q \"{exe}\" >nul 2>&1 & if exist \"{exe}\" ping -n 2 127.0.0.1 >nul)) & rmdir \"{dir}\" >nul 2>&1"
    )
}

fn spawn_self_delete_helper(self_exe: &Path, install_dir: &Path) -> bool {
    let script = build_self_delete_cmd_arg(self_exe, install_dir);
    Command::new("cmd.exe")
        .raw_arg(script)
        .current_dir(std::env::temp_dir())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .is_ok()
}

fn record_pending_self_delete(self_exe: &Path, install_dir: &Path) {
    if should_schedule_self_delete(self_exe, install_dir) {
        if let Ok(mut guard) = PENDING_SELF_DELETE.lock() {
            *guard = Some((self_exe.to_path_buf(), install_dir.to_path_buf()));
        }
    }
}

fn take_pending_self_delete() -> Option<(PathBuf, PathBuf)> {
    PENDING_SELF_DELETE.lock().ok().and_then(|mut g| g.take())
}

fn flush_pending_self_delete() {
    if let Some((exe, dir)) = take_pending_self_delete() {
        let _ = spawn_self_delete_helper(&exe, &dir);
    }
}

pub fn perform_uninstall_with_progress<F>(
    self_exe: &Path,
    install_dir: &Path,
    on_progress: F,
) -> Result<(), String>
where
    F: Fn(u32, &str),
{
    on_progress(15, "正在优雅退出 DeskPilot 并还原任务栏...");
    stop_running_deskpilot_gracefully();
    restore_persisted_os_state_on_uninstall(install_dir);

    on_progress(45, "正在清理 DeskPilot 程序文件（保留 data/ 与个人配置）...");
    let manifest_path = install_dir.join("DeskPilotRuntime").join("app-manifest.txt");
    if let Ok(raw) = fs::read_to_string(&manifest_path) {
        for line in raw.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Some(rel) = sanitize_zip_rel_path(trimmed) else {
                continue;
            };
            if matches!(rel.components().next(), Some(Component::Normal(seg)) if seg.eq_ignore_ascii_case("data")) {
                continue;
            }
            let target = install_dir.join(&rel);
            if target.is_file() {
                let _ = fs::remove_file(&target);
                remove_empty_ancestors(&target, install_dir);
            }
        }
        let _ = fs::remove_file(&manifest_path);
        remove_empty_ancestors(&manifest_path, install_dir);
    } else if let Ok(entries) = fs::read_dir(install_dir) {
        // Fallback for older installs without manifest: preserve `data/` strictly
        for ent in entries.flatten() {
            let name = ent.file_name();
            if name.eq_ignore_ascii_case("data") {
                continue;
            }
            let p = ent.path();
            if p == self_exe {
                continue;
            }
            if p.is_dir() {
                let _ = fs::remove_dir_all(&p);
            } else {
                let _ = fs::remove_file(&p);
            }
        }
    }

    on_progress(78, "正在移除快捷方式、开机自启与卸载注册项...");
    remove_shortcuts();
    delete_uninstall_registry();
    write_autostart_registry(install_dir, false);
    unsafe {
        SHChangeNotify(SHCNE_ASSOCCHANGED as i32, SHCNF_IDLIST, null(), null());
    }

    // Record deferred self-delete target; spawned right before process exit in `main()`
    // so GUI "Finish" screen waits never miss deletion and Cancel never deletes `Uninstall.exe`.
    record_pending_self_delete(self_exe, install_dir);

    on_progress(100, "DeskPilot 已安全卸载（用户配置已完整保留）。");
    Ok(())
}

fn main() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    let mut cli = parse_cli(std::env::args());

    if let Some(ref preview_out) = cli.render_preview {
        match ui::render_install_preview_bmp(preview_out, cli.preview_wp, 96) {
            Ok(()) => std::process::exit(0),
            Err(_) => std::process::exit(1),
        }
    }

    let self_exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(_) => std::process::exit(1),
    };

    // Launching `Uninstall.exe` directly enters uninstall mode automatically
    if let Some(stem) = self_exe.file_name().and_then(|s| s.to_str()) {
        if stem.eq_ignore_ascii_case("Uninstall.exe") && !cli.verify_self {
            cli.uninstall = true;
            if let Some(parent) = self_exe.parent() {
                if !cli.explicit_dir {
                    cli.install_dir = parent.to_path_buf();
                }
            }
        }
    }

    if cli.uninstall {
        let code = if cli.silent {
            match perform_uninstall_with_progress(&self_exe, &cli.install_dir, |_, _| {}) {
                Ok(()) => 0,
                Err(_) => 1,
            }
        } else {
            ui::run_uninstall_wizard(self_exe, cli.install_dir)
        };
        flush_pending_self_delete();
        std::process::exit(code);
    }

    if cli.verify_self {
        match read_self_trailer(&self_exe) {
            Ok(Some((off, len))) => {
                let mut f = match File::open(&self_exe) {
                    Ok(f) => f,
                    Err(_) => std::process::exit(3),
                };
                if f.seek(SeekFrom::Start(off)).is_err() {
                    std::process::exit(3);
                }
                let mut buf = vec![0u8; len as usize];
                if f.read_exact(&mut buf).is_err() {
                    std::process::exit(3);
                }
                match parse_zip_central_directory(&buf) {
                    Ok(_) => std::process::exit(0),
                    Err(_) => std::process::exit(2),
                }
            }
            Ok(None) => std::process::exit(0),
            Err(_) => std::process::exit(3),
        }
    }

    let (archive_bytes, trailer_offset) = if let Some(ref archive_path) = cli.archive_path {
        match fs::read(archive_path) {
            Ok(b) => (Arc::new(b), None),
            Err(e) => {
                if !cli.silent {
                    show_msgbox("安装失败", &format!("无法读取安装包数据：{}", e), MB_OK | MB_ICONERROR);
                }
                std::process::exit(2);
            }
        }
    } else {
        match read_self_trailer(&self_exe) {
            Ok(Some((off, len))) => {
                let mut f = match File::open(&self_exe) {
                    Ok(f) => f,
                    Err(e) => {
                        if !cli.silent {
                            show_msgbox("安装失败", &format!("读取内嵌安装数据失败：{}", e), MB_OK | MB_ICONERROR);
                        }
                        std::process::exit(3);
                    }
                };
                if let Err(e) = f.seek(SeekFrom::Start(off)) {
                    if !cli.silent {
                        show_msgbox("安装失败", &format!("读取内嵌安装数据失败：{}", e), MB_OK | MB_ICONERROR);
                    }
                    std::process::exit(3);
                }
                let mut buf = vec![0u8; len as usize];
                if let Err(e) = f.read_exact(&mut buf) {
                    if !cli.silent {
                        show_msgbox("安装失败", &format!("读取内嵌安装数据失败：{}", e), MB_OK | MB_ICONERROR);
                    }
                    std::process::exit(3);
                }
                (Arc::new(buf), Some(off))
            }
            _ => {
                if !cli.silent {
                    show_msgbox(
                        "DeskPilot 安装程序",
                        "未检测到内嵌安装包数据，请通过 build-installer.ps1 打包或传入 --archive <zip>。",
                        MB_OK | MB_ICONERROR,
                    );
                }
                std::process::exit(4);
            }
        }
    };

    let summary = match inspect_package_summary(&archive_bytes) {
        Ok(s) => s,
        Err(e) => {
            if !cli.silent {
                show_msgbox("安装包校验失败", &format!("安装包数据损坏：{}", e), MB_OK | MB_ICONERROR);
            }
            std::process::exit(4);
        }
    };

    let existing_dir = detect_existing_install_dir();
    let initial_dir = if cli.explicit_dir {
        cli.install_dir.clone()
    } else if let Some(ref ex) = existing_dir {
        ex.clone()
    } else if has_ready_fixed_d_drive() {
        PathBuf::from(r"D:\DeskPilot")
    } else {
        default_install_dir()
    };
    let initial_autostart = if cli.explicit_autostart {
        cli.autostart
    } else {
        detect_existing_autostart().unwrap_or(true)
    };

    if cli.silent {
        let opts = InstallOptions {
            install_dir: initial_dir,
            create_desktop_shortcut: true,
            create_start_menu: true,
            autostart: initial_autostart,
            launch_now: !cli.no_launch,
        };
        match perform_install_with_progress(
            &self_exe,
            archive_bytes,
            trailer_offset,
            existing_dir.as_deref(),
            &opts,
            |_, _| {},
        ) {
            Ok(res) => {
                if opts.launch_now {
                    launch_installed_app(&res.install_dir);
                }
                std::process::exit(0);
            }
            Err(_) => std::process::exit(5),
        }
    }

    let code = ui::run_install_wizard(
        self_exe,
        archive_bytes,
        trailer_offset,
        summary,
        initial_dir,
        existing_dir,
        initial_autostart,
        !cli.no_launch,
    );
    std::process::exit(code);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut cd = Vec::new();
        for (name, data) in entries {
            let local_off = out.len() as u32;
            let nb = name.as_bytes();
            let sz = data.len() as u32;
            out.extend_from_slice(b"PK\x03\x04");
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&sz.to_le_bytes());
            out.extend_from_slice(&sz.to_le_bytes());
            out.extend_from_slice(&(nb.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(nb);
            out.extend_from_slice(data);

            cd.extend_from_slice(b"PK\x01\x02");
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&sz.to_le_bytes());
            cd.extend_from_slice(&sz.to_le_bytes());
            cd.extend_from_slice(&(nb.len() as u16).to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&local_off.to_le_bytes());
            cd.extend_from_slice(nb);
        }
        let cd_off = out.len() as u32;
        let cd_len = cd.len() as u32;
        out.extend_from_slice(&cd);
        out.extend_from_slice(b"PK\x05\x06");
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&cd_len.to_le_bytes());
        out.extend_from_slice(&cd_off.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    #[test]
    fn blocks_zip_slip_paths() {
        assert!(sanitize_zip_rel_path("../evil.dll").is_none());
        assert!(sanitize_zip_rel_path(r"a\..\..\evil.exe").is_none());
        assert!(sanitize_zip_rel_path(r"C:\Windows\a.exe").is_none());
        assert_eq!(sanitize_zip_rel_path("bin/DeskPilot.exe"), Some(PathBuf::from("bin/DeskPilot.exe")));
    }

    #[test]
    fn extracts_parallel_and_preserves_existing_user_data() {
        let dir = std::env::temp_dir().join(format!("dp_setup_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("data")).unwrap();
        fs::write(dir.join("data").join("config.json"), b"USER_CUSTOM").unwrap();

        let zip = build_stored_zip(&[
            ("DeskPilot.exe", b"BINARY_V2"),
            ("data/config.json", b"DEFAULT_SNAPSHOT"),
            ("wallpapers/pack.txt", b"PACK"),
        ]);
        let summary = inspect_package_summary(&zip).unwrap();
        assert_eq!(summary.file_count, 3);
        assert!(!summary.includes_wp_engine);

        let count = extract_zip_parallel(Arc::new(zip), &dir).unwrap();
        assert_eq!(count, 2);
        assert_eq!(fs::read(dir.join("DeskPilot.exe")).unwrap(), b"BINARY_V2");
        assert_eq!(fs::read(dir.join("data").join("config.json")).unwrap(), b"USER_CUSTOM");
        assert_eq!(fs::read(dir.join("wallpapers").join("pack.txt")).unwrap(), b"PACK");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn detects_wp_edition_from_central_directory() {
        let zip = build_stored_zip(&[
            ("deskpilot-host.exe", b"HOST"),
            ("DeskPilotRuntime/Renderer/version.json", br#"{"version":"2.9.99-rust"}"#),
        ]);
        let summary = inspect_package_summary(&zip).unwrap();
        assert!(summary.includes_wp_engine);
        assert_eq!(summary.file_count, 2);
    }

    #[test]
    fn resolves_rust_host_as_primary_entry_and_autostart_target() {
        let dir = std::env::temp_dir().join(format!("dp_setup_m3_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        assert_eq!(resolve_primary_entry_exe(&dir), dir.join("DeskPilot.exe"));

        fs::write(dir.join("deskpilot-host.exe"), b"RUST_HOST").unwrap();
        assert_eq!(resolve_primary_entry_exe(&dir), dir.join("deskpilot-host.exe"));
        let cmd = build_autostart_command(&dir);
        assert!(cmd.contains("deskpilot-host.exe\" --tray"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn trailer_roundtrip_and_lean_uninstaller_stub() {
        let dir = std::env::temp_dir().join(format!("dp_setup_trailer_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let stub = b"MZ_FAKE_RUST_SETUP_STUB_BYTES";
        let zip = build_stored_zip(&[("deskpilot-host.exe", b"HOST_BIN")]);
        let fake_setup = dir.join("DeskPilot-Setup.exe");
        let mut f = File::create(&fake_setup).unwrap();
        f.write_all(stub).unwrap();
        let off = stub.len() as u64;
        let len = zip.len() as u64;
        f.write_all(&zip).unwrap();
        f.write_all(FOOTER_MAGIC).unwrap();
        f.write_all(&off.to_le_bytes()).unwrap();
        f.write_all(&len.to_le_bytes()).unwrap();
        drop(f);

        let parsed = read_self_trailer(&fake_setup).unwrap().unwrap();
        assert_eq!(parsed, (off, len));

        let uninst = dir.join("Uninstall.exe");
        write_lean_uninstaller_stub(&fake_setup, Some(off), &uninst).unwrap();
        assert_eq!(fs::read(&uninst).unwrap(), stub);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn purges_legacy_we_binaries_while_preserving_user_config_and_assets() {
        let dir = std::env::temp_dir().join(format!("dp_setup_purge_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let renderer = dir.join("DeskPilotRuntime").join("Renderer");
        fs::create_dir_all(renderer.join("bin")).unwrap();
        fs::create_dir_all(renderer.join("assets").join("shaders")).unwrap();
        fs::create_dir_all(renderer.join("projects").join("myprojects")).unwrap();
        fs::write(renderer.join("wallpaper64.exe"), b"LEGACY_WE").unwrap();
        fs::write(renderer.join("bin").join("libcef.dll"), b"LEGACY_CEF").unwrap();
        fs::write(renderer.join(".deskpilot-renderer-2.7.3"), b"2.7.3").unwrap();
        fs::write(renderer.join("config.json"), b"USER_CONFIG").unwrap();
        fs::write(renderer.join("assets").join("shaders").join("base.frag"), b"SHADER").unwrap();
        fs::write(renderer.join("projects").join("myprojects").join("demo.txt"), b"USER_WP").unwrap();

        purge_legacy_we_renderer_binaries(&dir);

        assert!(!renderer.join("wallpaper64.exe").exists());
        assert!(!renderer.join("bin").exists());
        assert!(!renderer.join(".deskpilot-renderer-2.7.3").exists());
        assert_eq!(fs::read(renderer.join("config.json")).unwrap(), b"USER_CONFIG");
        assert!(renderer.join("assets").join("shaders").join("base.frag").is_file());
        assert!(renderer.join("projects").join("myprojects").join("demo.txt").is_file());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn self_delete_guard_and_cmd_builder_checks() {
        assert!(should_schedule_self_delete(
            Path::new(r"d:\DeskPilot\Uninstall.exe"),
            Path::new(r"D:\DeskPilot\"),
        ));
        assert!(should_schedule_self_delete(
            Path::new(r"C:\Program Files (x86)\DeskPilot\uninstall.exe"),
            Path::new(r"C:\Program Files (x86)\DeskPilot"),
        ));
        assert!(!should_schedule_self_delete(
            Path::new(r"D:\DeskPilot\DeskPilot-Setup.exe"),
            Path::new(r"D:\DeskPilot"),
        ));
        assert!(!should_schedule_self_delete(
            Path::new(r"D:\Uninstall.exe"),
            Path::new(r"D:\"),
        ));
        assert!(!should_schedule_self_delete(
            Path::new(r"C:\Temp\Uninstall.exe"),
            Path::new(r"D:\DeskPilot"),
        ));
        assert!(!should_schedule_self_delete(
            Path::new(r"D:\DeskPilotExtra\Uninstall.exe"),
            Path::new(r"D:\DeskPilot"),
        ));

        let cmd = build_self_delete_cmd_arg(
            Path::new(r"D:\DeskPilot\Uninstall.exe"),
            Path::new(r"D:\DeskPilot"),
        );
        assert!(cmd.contains("for /L %i in (1,1,30)"));
        assert!(cmd.contains(r#"del /f /q "D:\DeskPilot\Uninstall.exe""#));
        assert!(cmd.contains(r#"rmdir "D:\DeskPilot""#));
        assert!(!cmd.to_ascii_lowercase().contains("rmdir /s"));
    }

    #[test]
    fn pending_self_delete_only_records_valid_targets_and_clears_on_take() {
        let _ = take_pending_self_delete();
        record_pending_self_delete(Path::new(r"D:\DeskPilot\Setup.exe"), Path::new(r"D:\DeskPilot"));
        assert!(take_pending_self_delete().is_none());

        record_pending_self_delete(Path::new(r"D:\DeskPilot\Uninstall.exe"), Path::new(r"D:\DeskPilot"));
        let taken = take_pending_self_delete();
        assert_eq!(
            taken,
            Some((PathBuf::from(r"D:\DeskPilot\Uninstall.exe"), PathBuf::from(r"D:\DeskPilot")))
        );
        assert!(take_pending_self_delete().is_none());
    }

    #[test]
    fn self_delete_helper_retries_locked_file_and_cleans_empty_dir() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = std::env::temp_dir().join(format!("dp setup (x86) test {}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let uninst = dir.join("Uninstall.exe");
        fs::write(&uninst, b"FAKE_UNINSTALL_STUB").unwrap();

        // Hold an exclusive lock (share_mode = 0) briefly to simulate Uninstall.exe still exiting
        let locked = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0)
            .open(&uninst)
            .unwrap();
        let unlock_thread = thread::spawn(move || {
            thread::sleep(std::time::Duration::from_millis(450));
            drop(locked);
        });

        assert!(spawn_self_delete_helper(&uninst, &dir));
        let _ = unlock_thread.join();

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while std::time::Instant::now() < deadline && (uninst.exists() || dir.exists()) {
            thread::sleep(std::time::Duration::from_millis(100));
        }
        assert!(!uninst.exists(), "Uninstall.exe should be deleted after unlock");
        assert!(!dir.exists(), "Empty install_dir should be removed cleanly");
    }

    #[test]
    fn self_delete_helper_preserves_non_empty_data_dir() {
        let dir = std::env::temp_dir().join(format!("dp_setup_keep_data_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("data")).unwrap();
        let uninst = dir.join("Uninstall.exe");
        let cfg = dir.join("data").join("config.json");
        fs::write(&uninst, b"FAKE_UNINSTALL_STUB").unwrap();
        fs::write(&cfg, b"KEEP_ME").unwrap();

        assert!(spawn_self_delete_helper(&uninst, &dir));

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while std::time::Instant::now() < deadline && uninst.exists() {
            thread::sleep(std::time::Duration::from_millis(100));
        }
        // Give rmdir a moment after del completes
        thread::sleep(std::time::Duration::from_millis(200));
        assert!(!uninst.exists(), "Uninstall.exe should be deleted");
        assert!(cfg.is_file(), "User data/config.json must never be deleted");
        assert_eq!(fs::read(&cfg).unwrap(), b"KEEP_ME");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn recognizes_deskpilot_console_and_resident_process_names() {
        assert!(is_deskpilot_process_name("DeskPilot.exe"));
        assert!(is_deskpilot_process_name("deskpilot-host.exe"));
        assert!(is_deskpilot_process_name("deskpilot-console.exe"));
        assert!(is_deskpilot_process_name("DESKPILOT-CONSOLE.EXE"));
        assert!(is_deskpilot_process_name("deskpilot-wallpaper.exe"));
        assert!(!is_deskpilot_process_name("explorer.exe"));
        assert!(!is_deskpilot_process_name("notepad.exe"));
    }

    #[test]
    fn cleanup_path_protection_guard_blocks_all_redline_paths() {
        let install = Path::new(r"D:\DeskPilot");
        let appdata = Path::new(r"C:\Users\Tester\AppData\Roaming");

        // Protected user data & renderer paths
        assert!(is_protected_cleanup_target(install, r"data\config.json", Some(appdata)));
        assert!(is_protected_cleanup_target(install, r"DATA/transactions.json", Some(appdata)));
        assert!(is_protected_cleanup_target(
            install,
            r"DeskPilotRuntime\Renderer\projects\mywp\scene.pkg",
            Some(appdata)
        ));
        assert!(is_protected_cleanup_target(
            install,
            r"deskpilotruntime/renderer/config.json",
            Some(appdata)
        ));
        assert!(is_protected_cleanup_target(
            install,
            r"DeskPilotRuntime\app-manifest.txt",
            Some(appdata)
        ));
        assert!(is_protected_cleanup_target(install, "Uninstall.exe", Some(appdata)));

        // Path traversal & absolute path escapes
        assert!(is_protected_cleanup_target(install, r"..\outside.dll", Some(appdata)));
        assert!(is_protected_cleanup_target(install, r"a\..\..\coreclr.dll", Some(appdata)));
        assert!(is_protected_cleanup_target(
            install,
            r"C:\Users\Tester\AppData\Roaming\DeskPilot\config.json",
            Some(appdata)
        ));
        assert!(is_protected_cleanup_target(install, "", Some(appdata)));

        // If install_dir itself points inside %APPDATA%\DeskPilot\, guard must refuse cleanup
        let appdata_dp = appdata.join("DeskPilot");
        assert!(is_protected_cleanup_target(&appdata_dp, "coreclr.dll", Some(appdata)));

        // Legitimate obsolete files inside normal install_dir are allowed
        assert!(!is_protected_cleanup_target(install, "coreclr.dll", Some(appdata)));
        assert!(!is_protected_cleanup_target(install, "DeskPilot.dll", Some(appdata)));
        assert!(!is_protected_cleanup_target(
            install,
            r"DeskPilotRuntime\Renderer\assets\obsolete.frag",
            Some(appdata)
        ));
    }

    #[test]
    fn upgrade_cleanup_removes_manifest_diff_and_dotnet_orphans_while_preserving_user_data() {
        let base = std::env::temp_dir().join(format!("dp_setup_dotnet_cleanup_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let install_dir = base.join("DeskPilot");
        let fake_appdata = base.join("AppData");
        let appdata_dp = fake_appdata.join("DeskPilot");

        // Protected files & directories
        fs::create_dir_all(install_dir.join("data")).unwrap();
        fs::create_dir_all(install_dir.join("DeskPilotRuntime").join("Renderer").join("projects").join("demo")).unwrap();
        fs::create_dir_all(install_dir.join("zh-Hans")).unwrap();
        fs::create_dir_all(&appdata_dp).unwrap();

        fs::write(install_dir.join("data").join("config.json"), b"USER_DATA_CFG").unwrap();
        fs::write(
            install_dir.join("DeskPilotRuntime").join("Renderer").join("config.json"),
            b"RENDERER_USER_CFG",
        )
        .unwrap();
        fs::write(
            install_dir
                .join("DeskPilotRuntime")
                .join("Renderer")
                .join("projects")
                .join("demo")
                .join("project.json"),
            b"USER_PROJECT",
        )
        .unwrap();
        fs::write(appdata_dp.join("config.json"), b"APPDATA_CFG").unwrap();
        fs::write(base.join("outside_secret.txt"), b"OUTSIDE").unwrap();

        // New pure-Rust binaries (kept)
        fs::write(install_dir.join("deskpilot-host.exe"), b"RUST_HOST").unwrap();
        fs::write(install_dir.join("deskpilot-console.exe"), b"RUST_CONSOLE").unwrap();
        fs::write(install_dir.join("DeskPilot.exe"), b"RUST_ENTRY").unwrap();
        fs::write(install_dir.join("Uninstall.exe"), b"UNINST").unwrap();

        // Obsolete files from old manifest (including satellite subdir + custom old asset)
        fs::write(install_dir.join("zh-Hans").join("DeskPilot.resources.dll"), b"OLD_RES").unwrap();
        fs::write(install_dir.join("legacy-plugin.dat"), b"OLD_MANIFEST_ONLY").unwrap();

        // Legacy .NET 8 orphans NOT listed in old manifest (must still be cleaned by orphan sweep)
        let orphans = [
            "coreclr.dll",
            "clrjit.dll",
            "DeskPilot.dll",
            "DeskPilot.deps.json",
            "DeskPilot.runtimeconfig.json",
            "wpfgfx_cor3.dll",
            "hostfxr.dll",
            "hostpolicy.dll",
            "D3DCompiler_47_cor3.dll",
            "PenImc_cor3.dll",
            "vcruntime140_cor3.dll",
            "PresentationCore.dll",
            "PresentationFramework.dll",
            "System.Runtime.dll",
            "Microsoft.Win32.Primitives.dll",
            "WindowsBase.dll",
            "mscorlib.dll",
            "netstandard.dll",
            "DeskPilot.NativeCore.dll",
            "DeskPilot.NativeGlass.dll",
            "DeskPilot.FastScan.dll",
            "DeskPilot.pdb",
        ];
        for f in orphans {
            fs::write(install_dir.join(f), b"LEGACY_DOTNET").unwrap();
        }

        // Simulate a hostile/stale old manifest attempting to list protected files & traversal
        let old_manifest: Vec<String> = [
            "DeskPilot.exe",
            "deskpilot-host.exe",
            "legacy-plugin.dat",
            r"zh-Hans\DeskPilot.resources.dll",
            r"data\config.json",
            r"DeskPilotRuntime\Renderer\config.json",
            r"DeskPilotRuntime\Renderer\projects\demo\project.json",
            r"..\outside_secret.txt",
            "Uninstall.exe",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();

        let new_manifest: Vec<String> = [
            "DeskPilot.exe",
            "deskpilot-host.exe",
            "deskpilot-console.exe",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();

        let removed = cleanup_obsolete_files_on_upgrade_with_appdata(
            &install_dir,
            &old_manifest,
            &new_manifest,
            Some(&fake_appdata),
        );
        assert_eq!(removed, orphans.len() + 2);

        // All .NET 8 orphans & obsolete manifest items must be gone
        for f in orphans {
            assert!(!install_dir.join(f).exists(), "orphan should be removed: {}", f);
        }
        assert!(!install_dir.join("legacy-plugin.dat").exists());
        assert!(!install_dir.join("zh-Hans").exists(), "empty obsolete subdir should be pruned");

        // All new Rust binaries & protected user data must remain intact
        assert_eq!(fs::read(install_dir.join("deskpilot-host.exe")).unwrap(), b"RUST_HOST");
        assert_eq!(fs::read(install_dir.join("deskpilot-console.exe")).unwrap(), b"RUST_CONSOLE");
        assert_eq!(fs::read(install_dir.join("DeskPilot.exe")).unwrap(), b"RUST_ENTRY");
        assert_eq!(fs::read(install_dir.join("Uninstall.exe")).unwrap(), b"UNINST");
        assert_eq!(fs::read(install_dir.join("data").join("config.json")).unwrap(), b"USER_DATA_CFG");
        assert_eq!(
            fs::read(install_dir.join("DeskPilotRuntime").join("Renderer").join("config.json")).unwrap(),
            b"RENDERER_USER_CFG"
        );
        assert_eq!(
            fs::read(
                install_dir
                    .join("DeskPilotRuntime")
                    .join("Renderer")
                    .join("projects")
                    .join("demo")
                    .join("project.json")
            )
            .unwrap(),
            b"USER_PROJECT"
        );
        assert_eq!(fs::read(appdata_dp.join("config.json")).unwrap(), b"APPDATA_CFG");
        assert_eq!(fs::read(base.join("outside_secret.txt")).unwrap(), b"OUTSIDE");

        let _ = fs::remove_dir_all(&base);
    }
}
