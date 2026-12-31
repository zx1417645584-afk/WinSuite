//! Pure-Rust 1:1 port of `RunningAppLinker.cs`:
//! Zero-polling Win32 helper matching Dock pinned targets (`.exe` / `.lnk`) to live top-level
//! windows (including tray-hidden main windows such as WeChat 4.0 / QQ / Steam / KuGou) so
//! clicking a pinned Dock icon smoothly activates, cycles, restores, or minimizes without duplicates.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use windows_sys::core::BOOL;
use windows_sys::Win32::Foundation::{CloseHandle, HWND, LPARAM, RECT};
use windows_sys::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, EnumWindows, GWL_EXSTYLE, GWL_STYLE, GetClassNameW,
    GetForegroundWindow, GetWindowLongW, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId,
    IsHungAppWindow, IsIconic, IsWindowVisible, PostMessageW, SC_MINIMIZE, SW_MINIMIZE, SW_RESTORE,
    SW_SHOW, SetForegroundWindow, ShowWindowAsync, WM_SYSCOMMAND, WS_CAPTION, WS_EX_APPWINDOW,
    WS_EX_TOOLWINDOW, WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_SYSMENU, WS_THICKFRAME,
};

const ASFW_ANY: u32 = u32::MAX;
const CP_ACP: u32 = 0;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn MultiByteToWideChar(
        code_page: u32,
        dw_flags: u32,
        lp_multi_byte_str: *const u8,
        cb_multi_byte: i32,
        lp_wide_char_str: *mut u16,
        cch_wide_char: i32,
    ) -> i32;
}

pub(crate) fn decode_with_code_page(bytes: &[u8], code_page: u32) -> Option<String> {
    if bytes.is_empty() || bytes.len() > i32::MAX as usize {
        return None;
    }
    unsafe {
        let needed = MultiByteToWideChar(
            code_page,
            0,
            bytes.as_ptr(),
            bytes.len() as i32,
            core::ptr::null_mut(),
            0,
        );
        if needed <= 0 {
            return None;
        }
        let mut wide = vec![0u16; needed as usize];
        let written = MultiByteToWideChar(
            code_page,
            0,
            bytes.as_ptr(),
            bytes.len() as i32,
            wide.as_mut_ptr(),
            needed,
        );
        if written <= 0 {
            return None;
        }
        Some(String::from_utf16_lossy(&wide[..written as usize]))
    }
}

/// Decodes an MS-SHLLINK ANSI `LocalBasePath` byte slice cleanly via `MultiByteToWideChar(CP_ACP)`
/// whenever the bytes are non-ASCII (preventing GBK CJK paths & trail-byte `0x5C` from turning
/// into U+FFFD mojibake), falling back to UTF-8 lossy only if the OS conversion fails.
pub(crate) fn decode_lnk_ansi_path(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return String::new();
    }
    if bytes.is_ascii() {
        return String::from_utf8_lossy(bytes).into_owned();
    }
    decode_with_code_page(bytes, CP_ACP)
        .unwrap_or_else(|| String::from_utf8_lossy(bytes).into_owned())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppInstancePolicy {
    MultiWindowReuse,
    SingleInstanceTrayReuse,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DockActivateResult {
    NotRunning,
    ActivatedOrToggled,
    RunningInTrayBlockedDuplicate,
    WakeByRelaunch,
}

const RELAUNCH_WAKE_TRAY_APPS: &[&str] = &[
    "weixin",
    "wechat",
    "qq",
    "qqnt",
    "tim",
    "wxwork",
    "dingtalk",
    "feishu",
    "lark",
    "telegram",
    "discord",
    "slack",
    "teams",
    "ms-teams",
];

/// Returns `true` for verified single-instance IPC Qt/Electron/CEF tray apps whose hidden or
/// destroyed tray-resident main windows must be woken via relaunch IPC rather than raw `ShowWindow`.
pub fn is_relaunch_wake_tray_app(exe_name: &str) -> bool {
    let clean = exe_name.trim().to_ascii_lowercase();
    let stem = clean.strip_suffix(".exe").unwrap_or(&clean);
    RELAUNCH_WAKE_TRAY_APPS.contains(&stem)
}

const TRAY_RESIDENT_REUSE_APPS: &[&str] = &[
    "weixin",
    "wechat",
    "qq",
    "tim",
    "wxwork",
    "dingtalk",
    "feishu",
    "lark",
    "telegram",
    "discord",
    "slack",
    "teams",
    "ms-teams",
    "steam",
    "epicgameslauncher",
    "wegame",
    "battle.net",
    "kugou",
    "cloudmusic",
    "qqmusic",
    "spotify",
    "foobar2000",
    "potplayer",
    "potplayermini64",
    "v2rayn",
    "clash-verge",
    "clash for windows",
    "mihomo-party",
    "flclash",
    "quarkclouddrive",
    "baidunetdisk",
    "aliyundrive",
    "thunder",
    "qbittorrent",
    "obs64",
    "snipaste",
    "pixpin",
    "everything",
    "clipboardx",
];

fn alias_exe_names(exe_lower: &str) -> &'static [&'static str] {
    match exe_lower {
        "wechat" => &["weixin"],
        "weixin" => &["wechat"],
        "steam" => &["steamwebhelper"],
        _ => &[],
    }
}

pub fn classify_app_policy(exe_name: &str) -> AppInstancePolicy {
    let clean = exe_name.trim().to_ascii_lowercase();
    let stem = clean.strip_suffix(".exe").unwrap_or(&clean);
    if TRAY_RESIDENT_REUSE_APPS.contains(&stem) {
        AppInstancePolicy::SingleInstanceTrayReuse
    } else {
        AppInstancePolicy::MultiWindowReuse
    }
}

/// Pure classifier matching `RunningAppLinker.IsLikelyHiddenMainWindow` 1:1.
pub fn is_likely_hidden_main_window(
    class_name: &str,
    title: &str,
    width_px: i32,
    height_px: i32,
    style: i32,
    ex_style: i32,
) -> bool {
    if (ex_style as u32 & WS_EX_TOOLWINDOW) != 0 {
        return false;
    }
    if title.trim().is_empty() {
        return false;
    }
    if width_px < 260 || height_px < 200 {
        return false;
    }
    let cls_l = class_name.to_ascii_lowercase();
    if cls_l.contains("messagewindow")
        || cls_l.contains("trayicon")
        || cls_l == "ime"
        || cls_l == "msctfime ui"
        || cls_l == "gdi+ hook window class"
    {
        return false;
    }
    let ttl_l = title.to_ascii_lowercase();
    if ttl_l.contains("messagewindow") || ttl_l == "default ime" {
        return false;
    }
    let main_mask = WS_CAPTION | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_SYSMENU;
    ((style as u32) & main_mask) != 0 || ((ex_style as u32) & WS_EX_APPWINDOW) != 0
}

/// Lightweight zero-COM `.lnk` (MS-SHLLINK) binary parser extracting the target `.exe` stem.
pub fn parse_lnk_target_exe_stem(bytes: &[u8]) -> Option<String> {
    if bytes.len() < 76 {
        return None;
    }
    let header_size = u32::from_le_bytes(bytes[0..4].try_into().ok()?);
    if header_size != 0x4C {
        return None;
    }
    let flags = u32::from_le_bytes(bytes[20..24].try_into().ok()?);
    let mut pos = 76usize;

    // HasLinkTargetIDList (bit 0)
    if (flags & 0x01) != 0 {
        if pos + 2 > bytes.len() {
            return None;
        }
        let idlist_len = u16::from_le_bytes(bytes[pos..pos + 2].try_into().ok()?) as usize;
        pos = pos.checked_add(2 + idlist_len)?;
    }

    // HasLinkInfo (bit 1) -> contains LocalBasePath pointing directly to the .exe
    if (flags & 0x02) != 0 && pos + 28 <= bytes.len() {
        let info_size = u32::from_le_bytes(bytes[pos..pos + 4].try_into().ok()?) as usize;
        let info_hdr_size = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().ok()?) as usize;
        let info_flags = u32::from_le_bytes(bytes[pos + 8..pos + 12].try_into().ok()?);
        if (info_flags & 0x01) != 0 && info_size >= 28 && pos + info_size <= bytes.len() {
            // Prefer Unicode LocalBasePathOffsetUnicode when header >= 0x24
            if info_hdr_size >= 0x24 && pos + 32 <= bytes.len() {
                let u_off = u32::from_le_bytes(bytes[pos + 28..pos + 32].try_into().ok()?) as usize;
                if u_off > 0 && pos + u_off < pos + info_size {
                    let s = read_utf16_z(&bytes[pos + u_off..pos + info_size]);
                    if let Some(stem) = exe_stem_from_path(&s) {
                        return Some(stem);
                    }
                }
            }
            let a_off = u32::from_le_bytes(bytes[pos + 16..pos + 20].try_into().ok()?) as usize;
            if a_off > 0 && pos + a_off < pos + info_size {
                let slice = &bytes[pos + a_off..pos + info_size];
                let end = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
                let s = decode_lnk_ansi_path(&slice[..end]);
                if let Some(stem) = exe_stem_from_path(&s) {
                    return Some(stem);
                }
            }
        }
    }

    // Fallback scan for any UTF-16LE or ASCII `.exe` substring inside the shortcut payload
    scan_exe_stem_fallback(bytes)
}

fn read_utf16_z(slice: &[u8]) -> String {
    let mut u16s = Vec::new();
    let mut i = 0;
    while i + 1 < slice.len() {
        let ch = u16::from_le_bytes([slice[i], slice[i + 1]]);
        if ch == 0 {
            break;
        }
        u16s.push(ch);
        i += 2;
    }
    String::from_utf16_lossy(&u16s)
}

fn exe_stem_from_path(raw: &str) -> Option<String> {
    let clean = raw.trim().trim_matches('"');
    if !clean.to_ascii_lowercase().ends_with(".exe") {
        return None;
    }
    Path::new(clean)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
}

fn scan_exe_stem_fallback(bytes: &[u8]) -> Option<String> {
    let lower_ascii: String = bytes
        .iter()
        .map(|&b| if b.is_ascii_graphic() || b == b' ' { b as char } else { '\0' })
        .collect();
    for seg in lower_ascii.split('\0') {
        if let Some(stem) = exe_stem_from_path(seg) {
            return Some(stem);
        }
    }
    None
}

pub fn resolve_executable_name(target_path: &str) -> String {
    let clean = target_path.trim().trim_matches('"');
    if clean.is_empty() {
        return String::new();
    }
    let lower = clean.to_ascii_lowercase();
    if lower.ends_with(".exe") {
        return Path::new(clean)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
    }
    if lower.ends_with(".lnk") {
        if let Some(resolved_target) = crate::icons::resolve_shortcut_target(clean) {
            if let Some(stem) = exe_stem_from_path(&resolved_target) {
                return stem;
            }
        }
        if let Ok(bytes) = fs::read(clean) {
            if let Some(stem) = parse_lnk_target_exe_stem(&bytes) {
                return stem;
            }
        }
    }
    String::new()
}

pub fn matches_target_exe(candidate_exe: &str, target_exe: &str) -> bool {
    if candidate_exe.is_empty() || target_exe.is_empty() {
        return false;
    }
    if candidate_exe.eq_ignore_ascii_case(target_exe) {
        return true;
    }
    let target_l = target_exe.to_ascii_lowercase();
    alias_exe_names(&target_l)
        .iter()
        .any(|a| candidate_exe.eq_ignore_ascii_case(a))
}

pub fn contains_running_exe(running_map: &HashMap<String, HWND>, target_exe: &str) -> bool {
    if target_exe.is_empty() {
        return false;
    }
    let tl = target_exe.to_ascii_lowercase();
    if running_map.contains_key(&tl) {
        return true;
    }
    alias_exe_names(&tl).iter().any(|a| running_map.contains_key(*a))
}

fn query_process_image_path(pid: u32) -> String {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return String::new();
        }
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len);
        CloseHandle(h);
        if ok == 0 || len == 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..len as usize])
    }
}

fn query_process_name_without_ext(pid: u32) -> String {
    let full = query_process_image_path(pid);
    if full.is_empty() {
        return String::new();
    }
    Path::new(&full)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Normalize install directory prefix for launcher-to-main-app grouping (ignores generic system dirs).
pub fn normalize_install_group_dir(path_str: &str) -> Option<String> {
    let cleaned = path_str.trim().trim_matches('"');
    if cleaned.is_empty() {
        return None;
    }
    let parent = Path::new(cleaned).parent()?;
    let norm = parent
        .to_string_lossy()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase();
    if norm.len() < 6
        || norm.ends_with("\\windows")
        || norm.ends_with("\\system32")
        || norm.ends_with("\\syswow64")
        || norm.ends_with("\\program files")
        || norm.ends_with("\\program files (x86)")
        || norm.ends_with("\\desktop")
    {
        return None;
    }
    Some(norm)
}

fn install_dirs_overlap(c_dir: &str, t_dir: &str) -> bool {
    c_dir == t_dir
        || (c_dir.starts_with(t_dir) && c_dir.as_bytes().get(t_dir.len()) == Some(&b'\\'))
        || (t_dir.starts_with(c_dir) && t_dir.as_bytes().get(c_dir.len()) == Some(&b'\\'))
}

/// Check if a candidate window process belongs to the same application group as `target_path`
/// via: (1) direct/alias exe match, (2) same install directory subtree (Launcher -> Game/Main app),
/// or (3) parent-child process tree ancestry.
pub fn matches_app_group(
    candidate_exe: &str,
    candidate_full_path: &str,
    candidate_pid: u32,
    target_exe: &str,
    target_install_dir: Option<&str>,
    launcher_pids: &[u32],
    parent_map: &HashMap<u32, u32>,
) -> bool {
    if matches_target_exe(candidate_exe, target_exe) {
        return true;
    }
    if let (Some(t_dir), Some(c_dir)) = (
        target_install_dir,
        normalize_install_group_dir(candidate_full_path).as_deref(),
    ) {
        if install_dirs_overlap(c_dir, t_dir) {
            return true;
        }
    }
    if !launcher_pids.is_empty() {
        let mut cur = candidate_pid;
        for _ in 0..6 {
            let Some(&ppid) = parent_map.get(&cur) else {
                break;
            };
            if ppid == 0 || ppid == cur {
                break;
            }
            if launcher_pids.contains(&ppid) {
                return true;
            }
            cur = ppid;
        }
    }
    false
}

fn snapshot_process_tree(target_exe: &str) -> (HashMap<u32, u32>, Vec<u32>) {
    let mut parent_map = HashMap::new();
    let mut launcher_pids = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE || snap.is_null() {
            return (parent_map, launcher_pids);
        }
        let mut entry: PROCESSENTRY32W = core::mem::zeroed();
        entry.dwSize = core::mem::size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(snap, &mut entry) != 0 {
            loop {
                parent_map.insert(entry.th32ProcessID, entry.th32ParentProcessID);
                if !target_exe.is_empty() {
                    let end = entry
                        .szExeFile
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(entry.szExeFile.len());
                    let raw = String::from_utf16_lossy(&entry.szExeFile[..end]);
                    let stem = Path::new(&raw)
                        .file_stem()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or(raw);
                    if matches_target_exe(&stem, target_exe) {
                        launcher_pids.push(entry.th32ProcessID);
                    }
                }
                if Process32NextW(snap, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
    }
    (parent_map, launcher_pids)
}

fn is_window_cloaked(hwnd: HWND) -> bool {
    let mut cloaked: i32 = 0;
    let hr = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED as u32,
            &mut cloaked as *mut i32 as *mut _,
            core::mem::size_of::<i32>() as u32,
        )
    };
    hr == 0 && cloaked != 0
}

fn get_window_text_str(hwnd: HWND) -> String {
    let mut buf = [0u16; 128];
    let n = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    if n <= 0 {
        String::new()
    } else {
        String::from_utf16_lossy(&buf[..n as usize])
    }
}

fn get_class_name_str(hwnd: HWND) -> String {
    let mut buf = [0u16; 128];
    let n = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    if n <= 0 {
        String::new()
    } else {
        String::from_utf16_lossy(&buf[..n as usize])
    }
}

fn has_running_process(exe_name: &str) -> bool {
    if exe_name.trim().is_empty() {
        return false;
    }
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE || snap.is_null() {
            return false;
        }
        let mut entry: PROCESSENTRY32W = core::mem::zeroed();
        entry.dwSize = core::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut found = false;
        if Process32FirstW(snap, &mut entry) != 0 {
            loop {
                let end = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let raw = String::from_utf16_lossy(&entry.szExeFile[..end]);
                let stem = Path::new(&raw)
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or(raw);
                if matches_target_exe(&stem, exe_name) {
                    found = true;
                    break;
                }
                if Process32NextW(snap, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
        found
    }
}

struct SnapshotCtx {
    include_hidden: bool,
    self_pid: u32,
    pid_cache: HashMap<u32, String>,
    visible_map: HashMap<String, HWND>,
    hidden_best: HashMap<String, (HWND, i64)>,
}

unsafe extern "system" fn enum_snapshot_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let ctx = unsafe { &mut *(lparam as *mut SnapshotCtx) };
    let vis = unsafe { IsWindowVisible(hwnd) != 0 };
    if !vis && !ctx.include_hidden {
        return 1;
    }
    let ex = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) };
    if (ex as u32 & WS_EX_TOOLWINDOW) != 0 {
        return 1;
    }
    let title = get_window_text_str(hwnd);
    if title.is_empty() {
        return 1;
    }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    if pid == 0 || pid == ctx.self_pid {
        return 1;
    }
    let exe_name = ctx
        .pid_cache
        .entry(pid)
        .or_insert_with(|| query_process_name_without_ext(pid))
        .clone();
    if exe_name.is_empty() {
        return 1;
    }
    let key = exe_name.to_ascii_lowercase();
    if vis {
        if is_window_cloaked(hwnd) {
            return 1;
        }
        ctx.visible_map.entry(key).or_insert(hwnd);
    } else if !ctx.visible_map.contains_key(&key)
        && classify_app_policy(&exe_name) == AppInstancePolicy::SingleInstanceTrayReuse
    {
        let mut rc: RECT = unsafe { core::mem::zeroed() };
        if unsafe { GetWindowRect(hwnd, &mut rc) } != 0 {
            let w = rc.right - rc.left;
            let h = rc.bottom - rc.top;
            let st = unsafe { GetWindowLongW(hwnd, GWL_STYLE) };
            let cls = get_class_name_str(hwnd);
            if is_likely_hidden_main_window(&cls, &title, w, h, st, ex) {
                let area = (w as i64) * (h as i64);
                let replace = ctx
                    .hidden_best
                    .get(&key)
                    .map(|prev| area > prev.1)
                    .unwrap_or(true);
                if replace {
                    ctx.hidden_best.insert(key, (hwnd, area));
                }
            }
        }
    }
    1
}

/// Snapshots running app lowercase exe stems -> primary HWND (including tray-hidden mains).
pub fn snapshot_running_app_windows(include_hidden_tray_mains: bool) -> HashMap<String, HWND> {
    let mut ctx = SnapshotCtx {
        include_hidden: include_hidden_tray_mains,
        self_pid: std::process::id(),
        pid_cache: HashMap::new(),
        visible_map: HashMap::new(),
        hidden_best: HashMap::new(),
    };
    unsafe {
        EnumWindows(
            Some(enum_snapshot_proc),
            &mut ctx as *mut SnapshotCtx as LPARAM,
        );
    }
    for (k, (hwnd, _)) in ctx.hidden_best {
        ctx.visible_map.entry(k).or_insert(hwnd);
    }
    ctx.visible_map
}

struct ActivateCtx {
    target_exe: String,
    target_install_dir: Option<String>,
    launcher_pids: Vec<u32>,
    parent_map: HashMap<u32, u32>,
    self_pid: u32,
    pid_cache: HashMap<u32, (String, String)>,
    visible_matches: Vec<HWND>,
    best_hidden: HWND,
    best_hidden_area: i64,
}

unsafe extern "system" fn enum_activate_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let ctx = unsafe { &mut *(lparam as *mut ActivateCtx) };
    let ex = unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) };
    if (ex as u32 & WS_EX_TOOLWINDOW) != 0 {
        return 1;
    }
    let title = get_window_text_str(hwnd);
    if title.is_empty() {
        return 1;
    }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    if pid == 0 || pid == ctx.self_pid {
        return 1;
    }
    let (proc_exe, proc_full) = ctx
        .pid_cache
        .entry(pid)
        .or_insert_with(|| {
            let full = query_process_image_path(pid);
            let stem = Path::new(&full)
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            (stem, full)
        })
        .clone();
    if !matches_app_group(
        &proc_exe,
        &proc_full,
        pid,
        &ctx.target_exe,
        ctx.target_install_dir.as_deref(),
        &ctx.launcher_pids,
        &ctx.parent_map,
    ) {
        return 1;
    }
    if unsafe { IsWindowVisible(hwnd) != 0 } {
        if !is_window_cloaked(hwnd) {
            ctx.visible_matches.push(hwnd);
        }
    } else {
        let mut rc: RECT = unsafe { core::mem::zeroed() };
        if unsafe { GetWindowRect(hwnd, &mut rc) } != 0 {
            let w = rc.right - rc.left;
            let h = rc.bottom - rc.top;
            let st = unsafe { GetWindowLongW(hwnd, GWL_STYLE) };
            let cls = get_class_name_str(hwnd);
            if is_likely_hidden_main_window(&cls, &title, w, h, st, ex) {
                let area = (w as i64) * (h as i64);
                if area > ctx.best_hidden_area {
                    ctx.best_hidden_area = area;
                    ctx.best_hidden = hwnd;
                }
            }
        }
    }
    1
}

fn bring_window_to_front(hwnd: HWND, was_hidden: bool) {
    if hwnd.is_null() {
        return;
    }
    unsafe {
        AllowSetForegroundWindow(ASFW_ANY);
        if was_hidden {
            ShowWindowAsync(hwnd, SW_SHOW);
        }
        if IsIconic(hwnd) != 0 {
            ShowWindowAsync(hwnd, SW_RESTORE);
        }
        SetForegroundWindow(hwnd);
    }
}

fn restore_or_focus_window(hwnd: HWND, was_hidden: bool, is_deskpilot: bool) {
    if is_deskpilot && (was_hidden || unsafe { IsIconic(hwnd) != 0 }) {
        if crate::ipc::restore_console_window_on_demand() {
            return;
        }
    }
    bring_window_to_front(hwnd, was_hidden);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ForegroundMatchAction {
    MinimizeForeground,
    CycleToWindow(usize),
}

/// Decides what clicking a Dock icon should do when `fg` is already in `visible_matches`.
/// Counts only non-minimized (`!iconic`) visible windows for multi-window cycling so a lone
/// active foreground window is never blocked from minimizing by minimized helper windows.
pub(crate) fn decide_foreground_match_action(
    fg_idx: usize,
    is_iconic_flags: &[bool],
) -> ForegroundMatchAction {
    let active_indices: Vec<usize> = is_iconic_flags
        .iter()
        .enumerate()
        .filter_map(|(i, &iconic)| (!iconic).then_some(i))
        .collect();
    if active_indices.len() <= 1 {
        return ForegroundMatchAction::MinimizeForeground;
    }
    if let Some(pos) = active_indices.iter().position(|&i| i == fg_idx) {
        ForegroundMatchAction::CycleToWindow(active_indices[(pos + 1) % active_indices.len()])
    } else {
        ForegroundMatchAction::CycleToWindow(active_indices[0])
    }
}

/// Activates/cycles/minimizes/restores running windows for `target_path` with single-instance
/// tray protection and launcher-to-main-app grouping.
pub fn try_activate_or_toggle_running_app(target_path: &str) -> DockActivateResult {
    let exe_name = resolve_executable_name(target_path);
    if exe_name.is_empty() {
        return DockActivateResult::NotRunning;
    }
    let is_deskpilot = exe_name.eq_ignore_ascii_case("deskpilot");
    let policy = classify_app_policy(&exe_name);
    let (parent_map, launcher_pids) = snapshot_process_tree(&exe_name);
    let resolved_for_dir = if target_path.trim().to_ascii_lowercase().ends_with(".lnk") {
        crate::icons::resolve_shortcut_target(target_path).unwrap_or_else(|| target_path.to_string())
    } else {
        target_path.to_string()
    };
    let target_install_dir = normalize_install_group_dir(&resolved_for_dir);

    let mut ctx = ActivateCtx {
        target_exe: exe_name.clone(),
        target_install_dir,
        launcher_pids,
        parent_map,
        self_pid: std::process::id(),
        pid_cache: HashMap::new(),
        visible_matches: Vec::new(),
        best_hidden: core::ptr::null_mut(),
        best_hidden_area: -1,
    };
    unsafe {
        EnumWindows(
            Some(enum_activate_proc),
            &mut ctx as *mut ActivateCtx as LPARAM,
        );
    }

    if !ctx.visible_matches.is_empty() {
        let fg = unsafe { GetForegroundWindow() };
        if let Some(fg_idx) = ctx.visible_matches.iter().position(|&h| h == fg) {
            let iconic_flags: Vec<bool> = ctx
                .visible_matches
                .iter()
                .map(|&h| unsafe { IsIconic(h) != 0 })
                .collect();
            match decide_foreground_match_action(fg_idx, &iconic_flags) {
                ForegroundMatchAction::CycleToWindow(next_idx) => {
                    let next = ctx.visible_matches[next_idx];
                    restore_or_focus_window(next, false, is_deskpilot);
                }
                ForegroundMatchAction::MinimizeForeground => unsafe {
                    let has_min_box = (GetWindowLongW(fg, GWL_STYLE) as u32 & WS_MINIMIZEBOX) != 0;
                    if has_min_box && IsHungAppWindow(fg) == 0 {
                        if PostMessageW(fg, WM_SYSCOMMAND, SC_MINIMIZE as usize, 0) == 0 {
                            let _ = ShowWindowAsync(fg, SW_MINIMIZE);
                        }
                    } else {
                        let _ = ShowWindowAsync(fg, SW_MINIMIZE);
                    }
                },
            }
            return DockActivateResult::ActivatedOrToggled;
        }
        let pick = ctx
            .visible_matches
            .iter()
            .copied()
            .find(|&h| unsafe { IsIconic(h) == 0 })
            .unwrap_or(ctx.visible_matches[0]);
        restore_or_focus_window(pick, false, is_deskpilot);
        return DockActivateResult::ActivatedOrToggled;
    }

    if is_relaunch_wake_tray_app(&exe_name)
        && (!ctx.best_hidden.is_null() || has_running_process(&exe_name))
    {
        return DockActivateResult::WakeByRelaunch;
    }

    if !ctx.best_hidden.is_null() {
        restore_or_focus_window(ctx.best_hidden, true, is_deskpilot);
        return DockActivateResult::ActivatedOrToggled;
    }

    if policy == AppInstancePolicy::SingleInstanceTrayReuse && has_running_process(&exe_name) {
        return DockActivateResult::RunningInTrayBlockedDuplicate;
    }

    DockActivateResult::NotRunning
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_minimal_lnk_with_ansi_local_path(local_base_path_bytes: &[u8]) -> Vec<u8> {
        // 76-byte ShellLinkHeader with HasLinkInfo (0x02)
        let mut out = vec![0u8; 76];
        out[0..4].copy_from_slice(&0x4Cu32.to_le_bytes());
        out[20..24].copy_from_slice(&0x02u32.to_le_bytes());

        // LinkInfo header (28 bytes) + LocalBasePath (null-terminated)
        let hdr_size = 28u32;
        let info_size = hdr_size + local_base_path_bytes.len() as u32 + 1;
        let mut info = vec![0u8; info_size as usize];
        info[0..4].copy_from_slice(&info_size.to_le_bytes());
        info[4..8].copy_from_slice(&hdr_size.to_le_bytes());
        info[8..12].copy_from_slice(&0x01u32.to_le_bytes()); // VolumeIDAndLocalBasePath
        info[16..20].copy_from_slice(&hdr_size.to_le_bytes()); // LocalBasePathOffset
        info[28..28 + local_base_path_bytes.len()].copy_from_slice(local_base_path_bytes);
        info[28 + local_base_path_bytes.len()] = 0;

        out.extend_from_slice(&info);
        out
    }

    #[test]
    fn decode_gbk_chinese_lnk_path_without_mojibake() {
        // GBK bytes for "C:\生产工作台\Atlas 生产工作台.exe"
        let mut gbk = Vec::new();
        gbk.extend_from_slice(b"C:\\");
        gbk.extend_from_slice(&[0xC9, 0xFA, 0xB2, 0xFA, 0xB9, 0xA4, 0xD7, 0xF7, 0xCC, 0xA8]);
        gbk.extend_from_slice(b"\\Atlas ");
        gbk.extend_from_slice(&[0xC9, 0xFA, 0xB2, 0xFA, 0xB9, 0xA4, 0xD7, 0xF7, 0xCC, 0xA8]);
        gbk.extend_from_slice(b".exe");

        let decoded = decode_with_code_page(&gbk, 936).expect("GBK code page 936 decode");
        assert_eq!(decoded, "C:\\生产工作台\\Atlas 生产工作台.exe");
        assert_eq!(
            exe_stem_from_path(&decoded).as_deref(),
            Some("Atlas 生产工作台")
        );

        // ASCII fast path stays exact
        assert_eq!(
            decode_lnk_ansi_path(b"D:\\Tools\\Atlas\\Atlas.exe"),
            "D:\\Tools\\Atlas\\Atlas.exe"
        );

        // Synthetic MS-SHLLINK with non-ASCII directory + ASCII exe stem parses cleanly on any ACP
        let mut lnk_path = Vec::new();
        lnk_path.extend_from_slice(b"D:\\");
        lnk_path.extend_from_slice(&[0xC9, 0xFA, 0xB2, 0xFA, 0xB9, 0xA4, 0xD7, 0xF7, 0xCC, 0xA8]);
        lnk_path.extend_from_slice(b"\\Atlas.exe");
        let lnk = build_minimal_lnk_with_ansi_local_path(&lnk_path);
        assert_eq!(parse_lnk_target_exe_stem(&lnk).as_deref(), Some("Atlas"));
    }

    #[test]
    fn decide_foreground_match_action_minimizes_when_only_one_non_minimized_window() {
        // Single active foreground window -> minimize
        assert_eq!(
            decide_foreground_match_action(0, &[false]),
            ForegroundMatchAction::MinimizeForeground
        );
        // Active foreground window + minimized sibling/helper windows -> still minimize!
        assert_eq!(
            decide_foreground_match_action(0, &[false, true]),
            ForegroundMatchAction::MinimizeForeground
        );
        assert_eq!(
            decide_foreground_match_action(1, &[true, false, true]),
            ForegroundMatchAction::MinimizeForeground
        );
        // Two or more non-minimized visible windows -> cycle strictly among active windows
        assert_eq!(
            decide_foreground_match_action(0, &[false, false]),
            ForegroundMatchAction::CycleToWindow(1)
        );
        assert_eq!(
            decide_foreground_match_action(0, &[false, true, false]),
            ForegroundMatchAction::CycleToWindow(2)
        );
        assert_eq!(
            decide_foreground_match_action(2, &[false, true, false]),
            ForegroundMatchAction::CycleToWindow(0)
        );
    }

    #[test]
    fn install_dirs_overlap_matches_subdirectories_without_prefix_false_positives() {
        assert!(install_dirs_overlap(r"d:\games\myapp\bin", r"d:\games\myapp"));
        assert!(!install_dirs_overlap(r"d:\games\myapp2", r"d:\games\myapp"));
    }

    #[test]
    fn relaunch_wake_tray_allowlist_is_tight_and_excludes_non_ipc_tray_apps() {
        // Included single-instance IPC Qt/Electron/CEF tray apps (with/without .exe & mixed case)
        for allowed in [
            "Weixin.exe",
            "WeChat.exe",
            "QQ.exe",
            "QQNT.exe",
            "TIM.exe",
            "WXWork.exe",
            "DingTalk.exe",
            "Feishu.exe",
            "Lark.exe",
            "Telegram.exe",
            "Discord.exe",
            "Slack.exe",
            "Teams.exe",
            "ms-teams.exe",
            "weixin",
            "  QQ.EXE ",
        ] {
            assert!(
                is_relaunch_wake_tray_app(allowed),
                "expected {allowed} to be in RELAUNCH_WAKE_TRAY_APPS"
            );
        }

        // Excluded non-IPC tray tools & multi-instance browsers
        for excluded in [
            "obs64.exe",
            "potplayermini64.exe",
            "potplayer.exe",
            "snipaste.exe",
            "pixpin.exe",
            "v2rayn.exe",
            "chrome.exe",
            "steam.exe",
            "wechatappex.exe",
            "",
        ] {
            assert!(
                !is_relaunch_wake_tray_app(excluded),
                "expected {excluded} to be excluded from RELAUNCH_WAKE_TRAY_APPS"
            );
        }
    }
}
