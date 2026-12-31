//! Silent isolated SteamCMD installer, process runner, log analyzer, and Workshop download engine.
//!
//! Security & isolation invariants:
//! - Pure-Rust ZIP flat extractor (`flate2::read::DeflateDecoder`), rejecting path traversal.
//! - Every `steamcmd.exe` spawn uses `CREATE_NO_WINDOW` (`0x0800_0000`) and never logs passwords.
//! - `abort_active_steamcmd()` terminates ONLY tracked child PIDs or `steamcmd.exe` instances
//!   residing strictly inside DeskPilot's isolated sandbox directories (never host Steam).
//! - All Win32 process `HANDLE`s use deterministic RAII [`HandleGuard`].

use std::ffi::OsStr;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use flate2::read::DeflateDecoder;
use windows::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows::Win32::Storage::FileSystem::{
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
};
use windows::Win32::System::ProcessStatus::EnumProcesses;
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
    QueryFullProcessImageNameW, TerminateProcess,
};
use windows::core::PWSTR;

use super::{
    WALLPAPER_ENGINE_APP_ID, WorkshopConfig, WorkshopDownloadProgress, WorkshopRunResult,
    absolutize_clean_path, cleanup_transient_junk, default_steamcmd_dir, dir_size_safe,
    effective_download_dir, format_bytes_compact, has_cached_steam_token_for_exe,
    http_gif::http_get_bytes, is_isolated_steamcmd_path, normalize_path_key,
    protect_steam_password, resolve_steamcmd_path, save_config, unprotect_steam_password,
};

/// Official Valve SteamCMD bootstrap ZIP archive URL.
pub const OFFICIAL_STEAMCMD_ZIP_URL: &str =
    "https://steamcdn-a.akamaihd.net/client/installer/steamcmd.zip";

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const STEAMCMD_ZIP_MAX_BYTES: usize = 32 * 1024 * 1024;
const STEAMCMD_ZIP_MIN_BYTES: usize = 1024;
const STEAMCMD_ZIP_TIMEOUT_MS: u32 = 60_000;

const ZIP_EOCD_SIG: u32 = 0x0605_4b50;
const ZIP_CD_SIG: u32 = 0x0201_4b50;
const ZIP_LFH_SIG: u32 = 0x0403_4b50;
const ZIP_METHOD_STORE: u16 = 0;
const ZIP_METHOD_DEFLATE: u16 = 8;
const MAX_ZIP_ENTRY_UNCOMPRESSED_BYTES: usize = 128 * 1024 * 1024;

const LOG_TAIL_CHUNK_BYTES: usize = 65_536;
const MAX_LOG_ACCUM_BYTES: usize = 2 * 1024 * 1024;
const POLL_INTERVAL_MS: u64 = 120;
const SPEED_SAMPLE_MIN_SECS: f64 = 0.45;

static ACTIVE_STEAMCMD_PID: AtomicU32 = AtomicU32::new(0);

// ============================================================================
// RAII Guards
// ============================================================================

struct HandleGuard(HANDLE);

impl HandleGuard {
    fn new(handle: HANDLE) -> Option<Self> {
        if handle.is_invalid() || handle.0.is_null() || handle == INVALID_HANDLE_VALUE {
            None
        } else {
            Some(Self(handle))
        }
    }

    fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for HandleGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() && !self.0.0.is_null() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
            self.0 = HANDLE::default();
        }
    }
}

struct ActivePidGuard(u32);

impl ActivePidGuard {
    fn register(pid: u32) -> Self {
        ACTIVE_STEAMCMD_PID.store(pid, Ordering::Release);
        Self(pid)
    }
}

impl Drop for ActivePidGuard {
    fn drop(&mut self) {
        let _ = ACTIVE_STEAMCMD_PID.compare_exchange(
            self.0,
            0,
            Ordering::AcqRel,
            Ordering::Relaxed,
        );
    }
}

// ============================================================================
// Pure-Rust ZIP Flat Extractor
// ============================================================================

/// Extracts all regular file entries from a ZIP byte slice directly (flat) into `dest_dir`.
///
/// - Parses End of Central Directory (`0x06054b50`), Central Directory headers (`0x02014b50`),
///   and Local File Headers (`0x04034b50`).
/// - Supports Store (method 0) and Deflate (method 8), verifying uncompressed byte length.
/// - Skips directory entries and rejects path traversal (`..`), absolute paths, drive prefixes,
///   NUL bytes, or empty leaf names.
pub fn extract_zip_flat(zip_bytes: &[u8], dest_dir: &Path) -> Result<usize, String> {
    if zip_bytes.len() < 22 {
        return Err("ZIP 数据过短，无法解析目录尾记录。".to_string());
    }

    let eocd_pos = find_zip_eocd(zip_bytes)
        .ok_or_else(|| "未找到有效的 ZIP End of Central Directory 签名。".to_string())?;
    let total_entries = read_u16_le(zip_bytes, eocd_pos + 10)? as usize;
    let cd_size = read_u32_le(zip_bytes, eocd_pos + 12)? as usize;
    let cd_offset = read_u32_le(zip_bytes, eocd_pos + 16)? as usize;

    let cd_end = cd_offset
        .checked_add(cd_size)
        .ok_or_else(|| "ZIP Central Directory 偏移溢出。".to_string())?;
    if cd_end > eocd_pos {
        return Err("ZIP Central Directory 超出文件范围。".to_string());
    }

    fs::create_dir_all(dest_dir)
        .map_err(|e| format!("创建解压目标目录 {} 失败: {e}", dest_dir.display()))?;

    let mut pos = cd_offset;
    let mut extracted_count = 0usize;

    for _ in 0..total_entries {
        if pos + 46 > cd_end {
            return Err("ZIP Central Directory 条目头截断。".to_string());
        }
        let sig = read_u32_le(zip_bytes, pos)?;
        if sig != ZIP_CD_SIG {
            return Err(format!("ZIP Central Directory 签名无效: 0x{sig:08x}"));
        }

        let method = read_u16_le(zip_bytes, pos + 10)?;
        let compressed_size = read_u32_le(zip_bytes, pos + 20)? as usize;
        let uncompressed_size = read_u32_le(zip_bytes, pos + 24)? as usize;
        let name_len = read_u16_le(zip_bytes, pos + 28)? as usize;
        let extra_len = read_u16_le(zip_bytes, pos + 30)? as usize;
        let comment_len = read_u16_le(zip_bytes, pos + 32)? as usize;
        let local_header_offset = read_u32_le(zip_bytes, pos + 42)? as usize;

        let name_start = pos + 46;
        let name_end = name_start
            .checked_add(name_len)
            .ok_or_else(|| "ZIP 条目名长度溢出。".to_string())?;
        let next_pos = name_end
            .checked_add(extra_len)
            .and_then(|v| v.checked_add(comment_len))
            .ok_or_else(|| "ZIP 条目长度溢出。".to_string())?;
        if next_pos > cd_end {
            return Err("ZIP Central Directory 条目超出范围。".to_string());
        }

        let raw_name = String::from_utf8_lossy(&zip_bytes[name_start..name_end]);
        pos = next_pos;

        let Some(leaf_name) = sanitize_zip_leaf_name(&raw_name)? else {
            continue; // Skip benign directory entry
        };

        if uncompressed_size > MAX_ZIP_ENTRY_UNCOMPRESSED_BYTES {
            return Err(format!(
                "ZIP 条目 {leaf_name} 解压体积超出安全上限（{uncompressed_size} 字节）。"
            ));
        }

        // Parse Local File Header
        let lfh_min_end = local_header_offset
            .checked_add(30)
            .ok_or_else(|| "ZIP Local File Header 偏移溢出。".to_string())?;
        if lfh_min_end > zip_bytes.len() {
            return Err(format!("ZIP 条目 {leaf_name} Local File Header 截断。"));
        }
        let lfh_sig = read_u32_le(zip_bytes, local_header_offset)?;
        if lfh_sig != ZIP_LFH_SIG {
            return Err(format!(
                "ZIP 条目 {leaf_name} Local File Header 签名无效: 0x{lfh_sig:08x}"
            ));
        }

        let lfh_name_len = read_u16_le(zip_bytes, local_header_offset + 26)? as usize;
        let lfh_extra_len = read_u16_le(zip_bytes, local_header_offset + 28)? as usize;
        let data_start = lfh_min_end
            .checked_add(lfh_name_len)
            .and_then(|v| v.checked_add(lfh_extra_len))
            .ok_or_else(|| "ZIP 数据偏移溢出。".to_string())?;
        let data_end = data_start
            .checked_add(compressed_size)
            .ok_or_else(|| "ZIP 压缩数据长度溢出。".to_string())?;
        if data_end > zip_bytes.len() {
            return Err(format!("ZIP 条目 {leaf_name} 压缩数据截断。"));
        }

        let compressed = &zip_bytes[data_start..data_end];
        let dest_path = dest_dir.join(&leaf_name);

        match method {
            ZIP_METHOD_STORE => {
                if compressed.len() != uncompressed_size {
                    return Err(format!(
                        "ZIP 条目 {leaf_name} Store 大小不一致（期望 {uncompressed_size}，实际 {}）。",
                        compressed.len()
                    ));
                }
                fs::write(&dest_path, compressed)
                    .map_err(|e| format!("写入解压文件 {} 失败: {e}", dest_path.display()))?;
            }
            ZIP_METHOD_DEFLATE => {
                let mut decoder =
                    DeflateDecoder::new(compressed).take(uncompressed_size as u64 + 1);
                let mut out = Vec::with_capacity(uncompressed_size.min(4 * 1024 * 1024));
                decoder
                    .read_to_end(&mut out)
                    .map_err(|e| format!("解压 ZIP 条目 {leaf_name} 失败: {e}"))?;
                if out.len() != uncompressed_size {
                    return Err(format!(
                        "ZIP 条目 {leaf_name} 解压大小校验失败（期望 {uncompressed_size}，实际 {}）。",
                        out.len()
                    ));
                }
                fs::write(&dest_path, &out)
                    .map_err(|e| format!("写入解压文件 {} 失败: {e}", dest_path.display()))?;
            }
            other => {
                return Err(format!(
                    "ZIP 条目 {leaf_name} 使用了不支持的压缩方法: {other}"
                ));
            }
        }

        extracted_count += 1;
    }

    Ok(extracted_count)
}

fn find_zip_eocd(zip_bytes: &[u8]) -> Option<usize> {
    let len = zip_bytes.len();
    if len < 22 {
        return None;
    }
    let min_pos = len.saturating_sub(22 + 65_535);
    let max_pos = len - 22;
    for pos in (min_pos..=max_pos).rev() {
        if read_u32_le(zip_bytes, pos).ok() == Some(ZIP_EOCD_SIG) {
            if let Ok(comment_len) = read_u16_le(zip_bytes, pos + 20) {
                if pos + 22 + comment_len as usize == len {
                    return Some(pos);
                }
            }
        }
    }
    None
}

fn sanitize_zip_leaf_name(raw_name: &str) -> Result<Option<String>, String> {
    if raw_name.is_empty() {
        return Err("ZIP 条目文件名为空。".to_string());
    }
    if raw_name.contains('\0') {
        return Err("ZIP 条目文件名包含非法空字节。".to_string());
    }
    if raw_name.starts_with('/') || raw_name.starts_with('\\') {
        return Err(format!("ZIP 条目包含非法绝对路径: {raw_name}"));
    }

    let is_dir = raw_name.ends_with('/') || raw_name.ends_with('\\');
    let mut last_segment = "";
    for seg in raw_name.split(['/', '\\']) {
        if seg == ".." {
            return Err(format!("ZIP 条目包含非法路径穿越: {raw_name}"));
        }
        if seg.contains(':') {
            return Err(format!("ZIP 条目包含非法驱动器路径: {raw_name}"));
        }
        if !seg.is_empty() {
            last_segment = seg;
        }
    }

    if is_dir {
        return Ok(None);
    }
    if last_segment.is_empty() || last_segment == "." || last_segment == ".." {
        return Err(format!("ZIP 条目文件名无效: {raw_name}"));
    }
    Ok(Some(last_segment.to_string()))
}

fn read_u16_le(bytes: &[u8], offset: usize) -> Result<u16, String> {
    let slice = bytes
        .get(offset..offset + 2)
        .ok_or_else(|| "ZIP 读取 u16 越界。".to_string())?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32_le(bytes: &[u8], offset: usize) -> Result<u32, String> {
    let slice = bytes
        .get(offset..offset + 4)
        .ok_or_else(|| "ZIP 读取 u32 越界。".to_string())?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

// ============================================================================
// CLI Builders
// ============================================================================

/// Returns `["-skipinitialbootstrap"]` when `steamclient.dll` already exists in `cmd_dir`.
pub fn build_fast_startup_prefix(cmd_dir: &Path) -> Vec<String> {
    if !cmd_dir.as_os_str().is_empty() && cmd_dir.join("steamclient.dll").is_file() {
        vec!["-skipinitialbootstrap".to_string()]
    } else {
        Vec::new()
    }
}

/// Returns Valve SteamCMD HTTP/2 + multi-source download acceleration CVars (10 exact pairs).
pub fn build_fast_download_cvars() -> Vec<String> {
    [
        "+@nClientDownloadEnableHTTP2RelBranch",
        "1",
        "+@nClientDownloadProbUseHTTP2IfAvailable",
        "100",
        "+@nClientDownloadInitWindowSizeHTTP2Stream",
        "4194304",
        "+@nClientDownloadInitWindowSizeHTTP2Connection",
        "16777216",
        "+@cDefaultInitialDownloadSources",
        "8",
        "+@csecUpdateTargetNumConnectionsEpoch",
        "3",
        "+@fMinDataRateToAttemptTwoConnectionsMbps",
        "0.5",
        "+@fDownloadRateImprovementToAddAnotherConnection",
        "1.05",
        "+@nCSClientRateLimitKbps",
        "0",
        "+bVerifyAllDownloads",
        "0",
    ]
    .into_iter()
    .map(str::to_string)
    .collect()
}

/// Builds sanitized SteamCMD login arguments without ever logging plaintext credentials.
pub fn build_login_args(
    user: &str,
    pass: &str,
    guard_code: &str,
    no_prompt_for_password: bool,
) -> Vec<String> {
    let u = user.replace('"', "");
    let p = pass.replace('"', "");
    let g = guard_code.trim().replace('"', "");

    let mut args = Vec::with_capacity(8);
    if no_prompt_for_password {
        args.push("+@NoPromptForPassword".to_string());
        args.push("1".to_string());
    }
    if !g.is_empty() {
        args.push("+set_steam_guard_code".to_string());
        args.push(g);
    }
    args.push("+login".to_string());
    args.push(u);
    if !p.is_empty() {
        args.push(p);
    }
    args
}

// ============================================================================
// Log / Stdout Chunk Analyzer (Zero-Regex)
// ============================================================================

/// Incremental parser state accumulated across SteamCMD stdout and `logs/*.txt` chunks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SteamLogState {
    pub stage: String,
    pub percent: i32,
    pub bootstrap_percent: Option<i32>,
    pub bootstrap_stage: String,
    pub needs_login: bool,
    pub needs_guard: bool,
    pub waiting_mobile: bool,
    pub invalid_pass: bool,
    pub login_ok: bool,
    pub downloaded_success: bool,
    pub reusing_cached_session: bool,
}

impl Default for SteamLogState {
    fn default() -> Self {
        Self {
            stage: "正在启动 Steam 官方引擎…".to_string(),
            percent: -1,
            bootstrap_percent: None,
            bootstrap_stage: String::new(),
            needs_login: false,
            needs_guard: false,
            waiting_mobile: false,
            invalid_pass: false,
            login_ok: false,
            downloaded_success: false,
            reusing_cached_session: false,
        }
    }
}

/// Analyzes an incremental stdout or log chunk from SteamCMD and updates [`SteamLogState`].
pub fn analyze_steam_log_chunk(chunk: &str, state: &mut SteamLogState) {
    if chunk.is_empty() {
        return;
    }

    if let Some((pct, text)) = parse_latest_bootstrap_progress(chunk) {
        state.bootstrap_percent = Some(pct);
        state.bootstrap_stage = text.to_string();
        state.percent = pct;
        state.stage = format!("初始化组件：{text} ({pct}%)");
    }

    let lower = chunk.to_ascii_lowercase();

    if lower.contains("loading steam api") {
        state.stage = if state.reusing_cached_session {
            "正在复用已登录会话连接 Steam 下载节点…".to_string()
        } else {
            "正在启动 Steam 官方引擎…".to_string()
        };
    }
    if lower.contains("pingwebsocketcm") || lower.contains("connect() starting connection") {
        state.stage = if state.reusing_cached_session {
            "正在接入 Steam 下载通道（免重新登录）…".to_string()
        } else {
            "正在连接 Steam 服务器节点…".to_string()
        };
    }
    if lower.contains("connectioncompleted")
        || lower.contains("logging on [")
        || lower.contains("logging in user")
    {
        state.stage = if state.reusing_cached_session {
            "已接通下载通道，正在请求工坊壁纸…".to_string()
        } else {
            "已连上 Steam，正在校验账号登录状态…".to_string()
        };
    }

    // Mobile 2FA confirmation (keep running; cleared below if Login OK arrives in the same chunk)
    if lower.contains("waiting for confirmation")
        || lower.contains("steam mobile app")
        || lower.contains("confirmation in your steam")
    {
        state.waiting_mobile = true;
        state.stage = "请在手机 Steam App 中点击「允许登录」确认…".to_string();
    }

    // Login OK signals
    if lower.contains("recvmsgclientlogonresponse() : [") && lower.contains("'ok'") {
        state.login_ok = true;
        state.waiting_mobile = false;
        state.stage = if state.reusing_cached_session {
            "已接入工坊服务器，正在拉取壁纸数据…".to_string()
        } else {
            "✓ Steam 登录成功，正在拉取壁纸数据…".to_string()
        };
    }
    if lower.contains("waiting for client config") || lower.contains("waiting for user info") {
        state.login_ok = true;
        state.waiting_mobile = false;
        state.stage = if state.reusing_cached_session {
            "正在同步壁纸清单并准备下载…".to_string()
        } else {
            "✓ Steam 登录成功，正在同步工坊信息…".to_string()
        };
    }
    if lower.contains("downloading item") {
        state.login_ok = true;
        state.waiting_mobile = false;
        state.stage = "正在从 Steam 创意工坊高速下载壁纸…".to_string();
    }
    if lower.contains("success. downloaded item") {
        state.login_ok = true;
        state.waiting_mobile = false;
        state.downloaded_success = true;
        state.percent = 100;
        state.stage = "✓ 下载完成，正在整理壁纸文件…".to_string();
    }

    // Dynamic Steam Guard / Email / 2FA code prompts (triggers immediate process termination)
    if lower.contains("cannot call updateauthsessionwithsteamguardcode")
        || lower.contains("two-factor code")
        || lower.contains("steam guard code")
        || lower.contains("steam guard email")
        || lower.contains("check your email for the message from steam")
        || lower.contains("two-factor code mismatch")
    {
        state.needs_guard = true;
        state.stage = "Steam 已发送动态验证码，请在弹窗中输入…".to_string();
    }

    // Invalid password (triggers immediate process termination)
    if lower.contains("invalid password") || lower.contains("invalidpassword") {
        state.invalid_pass = true;
    }

    // Missing cached token or interactive password prompt (triggers immediate termination)
    if lower.contains("cached credentials not found") || has_password_prompt_line(&lower) {
        state.needs_login = true;
    }
}

fn parse_latest_bootstrap_progress(chunk: &str) -> Option<(i32, &str)> {
    let bytes = chunk.as_bytes();
    let mut found: Option<(i32, &str)> = None;
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i] != b'[' {
            i += 1;
            continue;
        }
        let mut p = i + 1;
        while p < bytes.len() && (bytes[p] == b' ' || bytes[p] == b'\t') {
            p += 1;
        }
        let digit_start = p;
        while p < bytes.len() && bytes[p].is_ascii_digit() && (p - digit_start) < 3 {
            p += 1;
        }
        let digit_len = p - digit_start;
        if digit_len > 0 && p + 1 < bytes.len() && bytes[p] == b'%' && bytes[p + 1] == b']' {
            if let Ok(val) = chunk[digit_start..p].parse::<i32>() {
                let mut text_start = p + 2;
                while text_start < bytes.len()
                    && (bytes[text_start] == b' ' || bytes[text_start] == b'\t')
                {
                    text_start += 1;
                }
                let mut text_end = text_start;
                while text_end < bytes.len()
                    && bytes[text_end] != b'\r'
                    && bytes[text_end] != b'\n'
                {
                    text_end += 1;
                }
                let text = chunk[text_start..text_end].trim();
                if !text.is_empty() {
                    found = Some((val.clamp(0, 99), text));
                }
                i = text_end;
                continue;
            }
        }
        i += 1;
    }

    found
}

fn has_password_prompt_line(lower: &str) -> bool {
    lower
        .split(['\r', '\n'])
        .any(|line| line.trim_start().starts_with("password:"))
}

// ============================================================================
// Active Process Abort (Strictly Isolated SteamCMD Only)
// ============================================================================

/// Immediately terminates the tracked active `steamcmd.exe` child process as well as any
/// orphaned `steamcmd.exe` process residing strictly inside DeskPilot's isolated SteamCMD
/// sandbox directories. Never touches host Steam installations.
pub fn abort_active_steamcmd() {
    let tracked = ACTIVE_STEAMCMD_PID.load(Ordering::Acquire);
    if tracked != 0 {
        terminate_pid(tracked);
    }

    let current_pid = std::process::id();
    let pids = enumerate_all_pids();
    let mut name_buf = [0u16; 1024];

    for pid in pids {
        if pid == 0 || pid == current_pid {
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
        let ok = unsafe {
            QueryFullProcessImageNameW(
                guard.raw(),
                PROCESS_NAME_WIN32,
                PWSTR(name_buf.as_mut_ptr()),
                &mut len,
            )
        };
        if ok.is_ok() && len > 0 {
            let full = String::from_utf16_lossy(&name_buf[..len as usize]);
            let exe_path = Path::new(&full);
            let is_steamcmd = exe_path
                .file_name()
                .and_then(OsStr::to_str)
                .is_some_and(|n| n.eq_ignore_ascii_case("steamcmd.exe"));
            if is_steamcmd && is_isolated_steamcmd_path(exe_path) {
                drop(guard);
                terminate_pid(pid);
            }
        }
    }
}

fn enumerate_all_pids() -> Vec<u32> {
    let mut cap = 2048usize;
    loop {
        let mut pids = vec![0u32; cap];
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
        if count < pids.len() || cap >= 16_384 {
            pids.truncate(count);
            return pids;
        }
        cap = cap.saturating_mul(2);
    }
}

fn terminate_pid(pid: u32) {
    if pid == 0 || pid == std::process::id() {
        return;
    }
    if let Ok(raw) = unsafe { OpenProcess(PROCESS_TERMINATE, false, pid) } {
        if let Some(guard) = HandleGuard::new(raw) {
            unsafe {
                let _ = TerminateProcess(guard.raw(), 1);
            }
        }
    }
}

// ============================================================================
// Official SteamCMD Auto-Installer
// ============================================================================

/// Downloads, verifies, flat-extracts, and initializes Valve's official `steamcmd.exe` inside
/// `%APPDATA%\DeskPilot\SteamCMD`, persisting `cfg.steam_cmd_path`.
pub fn install_official_steamcmd(
    cfg: &mut WorkshopConfig,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(WorkshopDownloadProgress),
) -> Result<PathBuf, String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("已取消安装官方 SteamCMD。".to_string());
    }

    emit_progress(
        on_progress,
        "正在下载 Valve 官方 SteamCMD 引导包…",
        10,
        0,
        0,
        false,
    );

    let dest_dir = default_steamcmd_dir();
    fs::create_dir_all(&dest_dir)
        .map_err(|e| format!("创建 SteamCMD 目录 {} 失败: {e}", dest_dir.display()))?;

    let zip_bytes = http_get_bytes(
        OFFICIAL_STEAMCMD_ZIP_URL,
        STEAMCMD_ZIP_MAX_BYTES,
        STEAMCMD_ZIP_TIMEOUT_MS,
        Some(cancel),
    )?;
    if zip_bytes.len() < STEAMCMD_ZIP_MIN_BYTES {
        return Err("下载官方 SteamCMD 压缩包失败（内容过小）。".to_string());
    }

    if cancel.load(Ordering::Relaxed) {
        return Err("已取消安装官方 SteamCMD。".to_string());
    }

    emit_progress(on_progress, "正在解压 SteamCMD…", 25, 0, 0, false);
    extract_zip_flat(&zip_bytes, &dest_dir)?;

    let exe_path = dest_dir.join("steamcmd.exe");
    if !exe_path.is_file() {
        return Err("解压完成但未找到 steamcmd.exe。".to_string());
    }

    cfg.steam_cmd_path = exe_path.to_string_lossy().into_owned();
    save_config(cfg)?;

    if !dest_dir.join("steamclient.dll").is_file() {
        emit_progress(
            on_progress,
            "正在后台静默初始化 SteamCMD 组件（首次约 30 MB）…",
            35,
            0,
            0,
            false,
        );
        let init_args = vec!["+quit".to_string()];
        let init_res = run_hidden_steamcmd(
            &exe_path,
            &init_args,
            &[],
            0,
            None,
            false,
            cancel,
            on_progress,
        );
        if init_res.cancelled || cancel.load(Ordering::Relaxed) {
            return Err("已取消初始化官方 SteamCMD。".to_string());
        }
    }

    emit_progress(on_progress, "✓ 官方下载引擎已就绪", 100, 0, 0, false);
    Ok(exe_path)
}

// ============================================================================
// High-Level Flows: Verify Login, Single Download, Batch Download
// ============================================================================

/// Verifies Steam login credentials (or cached VDF token) inside the isolated SteamCMD sandbox.
pub fn verify_login(
    cfg: &mut WorkshopConfig,
    plain_password: &str,
    guard_code: &str,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(WorkshopDownloadProgress),
) -> WorkshopRunResult {
    let user = cfg.steam_username.trim().to_string();
    if user.is_empty() {
        return WorkshopRunResult {
            needs_login: true,
            message: "请先填写 Steam 用户名。".to_string(),
            ..Default::default()
        };
    }

    let steamcmd_exe = match ensure_steamcmd_installed(cfg, cancel, on_progress) {
        Ok(p) => p,
        Err(msg) => {
            return WorkshopRunResult {
                cancelled: cancel.load(Ordering::Relaxed),
                message: format!("安装官方 SteamCMD 失败：{msg}"),
                ..Default::default()
            };
        }
    };
    let Some(cmd_dir) = steamcmd_exe.parent() else {
        return WorkshopRunResult {
            message: "无效的 SteamCMD 目录。".to_string(),
            ..Default::default()
        };
    };

    let pass = resolve_effective_password(cfg, plain_password);
    let has_token = has_cached_steam_token_for_exe(&steamcmd_exe, &user);
    let try_cached_only = has_token && guard_code.trim().is_empty();
    let startup_prefix = build_fast_startup_prefix(cmd_dir);

    let mut args = startup_prefix.clone();
    args.extend(build_login_args(
        &user,
        if try_cached_only { "" } else { &pass },
        guard_code,
        try_cached_only,
    ));
    args.push("+quit".to_string());

    emit_progress(
        on_progress,
        if try_cached_only {
            "检测到本地持久登录态，正在快速验证连接…"
        } else {
            "正在后台连接 Steam 并验证账号…"
        },
        -1,
        0,
        0,
        false,
    );

    let mut res = run_hidden_steamcmd(
        &steamcmd_exe,
        &args,
        &[],
        0,
        None,
        try_cached_only,
        cancel,
        on_progress,
    );

    if !res.cancelled && !res.success && try_cached_only && !pass.is_empty() {
        emit_progress(
            on_progress,
            "本地令牌已失效，正在使用密码重新认证…",
            -1,
            0,
            0,
            false,
        );
        let mut retry_args = startup_prefix;
        retry_args.extend(build_login_args(&user, &pass, guard_code, false));
        retry_args.push("+quit".to_string());
        res = run_hidden_steamcmd(
            &steamcmd_exe,
            &retry_args,
            &[],
            0,
            None,
            false,
            cancel,
            on_progress,
        );
    }

    if res.success {
        cfg.steam_cmd_path = steamcmd_exe.to_string_lossy().into_owned();
        cfg.login_verified = true;
        if !pass.is_empty() && cfg.remember_password {
            if let Ok(enc) = protect_steam_password(&pass) {
                cfg.encrypted_password = enc;
            }
        }
        let _ = save_config(cfg);
        res.message = "✓ Steam 账号登录验证成功！已在本机独立沙盒持久化保存官方登录态，后续下载免重复登录。"
            .to_string();
    }

    res
}

/// Downloads a single Wallpaper Engine Steam Workshop item, moves it into
/// `<download_root>\<workshop_id>`, registers the library folder, and cleans transient junk.
#[allow(clippy::too_many_arguments)]
pub fn download_item(
    cfg: &mut WorkshopConfig,
    workshop_id: &str,
    title: &str,
    expected_bytes: u64,
    plain_password: &str,
    guard_code: &str,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(WorkshopDownloadProgress),
) -> WorkshopRunResult {
    let wid = workshop_id.trim();
    if wid.is_empty() {
        return WorkshopRunResult {
            message: "无效的工坊壁纸 ID。".to_string(),
            ..Default::default()
        };
    }

    let user = cfg.steam_username.trim().to_string();
    if user.is_empty() {
        return WorkshopRunResult {
            needs_login: true,
            message: "请先登录你拥有 Wallpaper Engine 的 Steam 账号。".to_string(),
            ..Default::default()
        };
    }

    let steamcmd_exe = match ensure_steamcmd_installed(cfg, cancel, on_progress) {
        Ok(p) => p,
        Err(msg) => {
            return WorkshopRunResult {
                cancelled: cancel.load(Ordering::Relaxed),
                message: format!("自动安装官方 SteamCMD 失败：{msg}"),
                ..Default::default()
            };
        }
    };
    let Some(cmd_dir) = steamcmd_exe.parent() else {
        return WorkshopRunResult {
            message: "无效的 SteamCMD 目录。".to_string(),
            ..Default::default()
        };
    };

    let download_root = effective_download_dir(cfg);
    if let Err(e) = fs::create_dir_all(&download_root) {
        return WorkshopRunResult {
            message: format!("创建下载目录 {} 失败：{e}", download_root.display()),
            ..Default::default()
        };
    }
    let _ = crate::wallpaper_store::register_library_directory(&download_root);

    let pass = resolve_effective_password(cfg, plain_password);
    let has_token = has_cached_steam_token_for_exe(&steamcmd_exe, &user);
    let try_cached_only = (cfg.login_verified || has_token)
        && guard_code.trim().is_empty()
        && plain_password.is_empty();

    let startup_prefix = build_fast_startup_prefix(cmd_dir);
    let accel_cvars = build_fast_download_cvars();
    let dl_root_clean = download_root.to_string_lossy().replace('"', "");

    let build_args = |cached_mode: bool| -> Vec<String> {
        let mut a = Vec::with_capacity(startup_prefix.len() + accel_cvars.len() + 14);
        a.extend(startup_prefix.iter().cloned());
        a.extend(accel_cvars.iter().cloned());
        a.push("+force_install_dir".to_string());
        a.push(dl_root_clean.clone());
        a.extend(build_login_args(
            &user,
            if cached_mode { "" } else { &pass },
            guard_code,
            cached_mode,
        ));
        a.push("+workshop_download_item".to_string());
        a.push(WALLPAPER_ENGINE_APP_ID.to_string());
        a.push(wid.to_string());
        a.push("+quit".to_string());
        a
    };

    let display_title = title.trim();
    let initial_stage = if try_cached_only {
        if display_title.is_empty() {
            "极速模式：正在复用持久化会话接入高速节点…".to_string()
        } else {
            format!("极速模式：正在下载「{display_title}」…")
        }
    } else if display_title.is_empty() {
        "正在连接 Steam 并准备高速下载壁纸…".to_string()
    } else {
        format!("正在连接 Steam 并下载「{display_title}」…")
    };
    emit_progress(on_progress, &initial_stage, -1, 0, expected_bytes, false);

    let mut res = run_hidden_steamcmd(
        &steamcmd_exe,
        &build_args(try_cached_only),
        &[wid],
        expected_bytes,
        Some(&download_root),
        try_cached_only,
        cancel,
        on_progress,
    );

    if !res.cancelled && res.needs_login && try_cached_only && !pass.is_empty() {
        emit_progress(
            on_progress,
            "持久化登录令牌已过期，正在使用加密密码静默续期…",
            -1,
            0,
            expected_bytes,
            false,
        );
        res = run_hidden_steamcmd(
            &steamcmd_exe,
            &build_args(false),
            &[wid],
            expected_bytes,
            Some(&download_root),
            false,
            cancel,
            on_progress,
        );
    }

    if res.cancelled {
        let _ = cleanup_transient_junk(cfg, true);
        return res;
    }

    if let Some(found_source) =
        find_downloaded_item_folder(&download_root, cmd_dir, wid, res.success)
    {
        let clean_target = download_root.join(wid);
        let final_dir = move_or_sync_to_target_dir(&found_source, &clean_target);
        let _ = cleanup_transient_junk(cfg, false);
        let _ = crate::wallpaper_store::register_library_directory(&download_root);
        cfg.steam_cmd_path = steamcmd_exe.to_string_lossy().into_owned();
        cfg.login_verified = true;
        let _ = save_config(cfg);

        emit_progress(
            on_progress,
            "✓ 下载完成，已自动入库",
            100,
            expected_bytes,
            expected_bytes,
            false,
        );
        return WorkshopRunResult {
            success: true,
            message: format!("壁纸已下载至 {}", final_dir.display()),
            output_path: Some(final_dir),
            ..Default::default()
        };
    }

    if res.needs_login || res.needs_guard_code {
        return res;
    }

    let _ = cleanup_transient_junk(cfg, false);
    WorkshopRunResult {
        success: false,
        message: if res.message.is_empty() {
            "未能检测到下载完成的壁纸文件，请确认该 Steam 账号已拥有 Wallpaper Engine 且网络畅通。"
                .to_string()
        } else {
            res.message
        },
        ..Default::default()
    }
}

/// Downloads multiple Wallpaper Engine Workshop items in a single pipelined SteamCMD session.
/// Each tuple in `items` is `(workshop_id, title, expected_bytes)`.
pub fn download_batch(
    cfg: &mut WorkshopConfig,
    items: &[(String, String, u64)],
    plain_password: &str,
    guard_code: &str,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(WorkshopDownloadProgress),
) -> WorkshopRunResult {
    if items.is_empty() {
        return WorkshopRunResult {
            message: "下载队列为空。".to_string(),
            ..Default::default()
        };
    }
    if items.len() == 1 {
        let (ref id, ref title, expected) = items[0];
        return download_item(
            cfg,
            id,
            title,
            expected,
            plain_password,
            guard_code,
            cancel,
            on_progress,
        );
    }

    let user = cfg.steam_username.trim().to_string();
    if user.is_empty() {
        return WorkshopRunResult {
            needs_login: true,
            message: "请先登录 Steam 账号。".to_string(),
            ..Default::default()
        };
    }

    let steamcmd_exe = match ensure_steamcmd_installed(cfg, cancel, on_progress) {
        Ok(p) => p,
        Err(msg) => {
            return WorkshopRunResult {
                cancelled: cancel.load(Ordering::Relaxed),
                message: format!("安装 SteamCMD 失败：{msg}"),
                ..Default::default()
            };
        }
    };
    let Some(cmd_dir) = steamcmd_exe.parent() else {
        return WorkshopRunResult {
            message: "无效的 SteamCMD 目录。".to_string(),
            ..Default::default()
        };
    };

    let download_root = effective_download_dir(cfg);
    if let Err(e) = fs::create_dir_all(&download_root) {
        return WorkshopRunResult {
            message: format!("创建下载目录 {} 失败：{e}", download_root.display()),
            ..Default::default()
        };
    }
    let _ = crate::wallpaper_store::register_library_directory(&download_root);

    let pass = resolve_effective_password(cfg, plain_password);
    let has_token = has_cached_steam_token_for_exe(&steamcmd_exe, &user);
    let try_cached_only = (cfg.login_verified || has_token)
        && guard_code.trim().is_empty()
        && plain_password.is_empty();

    let startup_prefix = build_fast_startup_prefix(cmd_dir);
    let accel_cvars = build_fast_download_cvars();
    let dl_root_clean = download_root.to_string_lossy().replace('"', "");

    let valid_ids: Vec<&str> = items
        .iter()
        .map(|(id, _, _)| id.trim())
        .filter(|id| !id.is_empty())
        .collect();
    if valid_ids.is_empty() {
        return WorkshopRunResult {
            message: "下载队列中没有有效的壁纸 ID。".to_string(),
            ..Default::default()
        };
    }
    let total_expected: u64 = items
        .iter()
        .map(|(_, _, sz)| *sz)
        .fold(0u64, u64::saturating_add);

    let build_batch_args = |cached_mode: bool| -> Vec<String> {
        let mut a =
            Vec::with_capacity(startup_prefix.len() + accel_cvars.len() + valid_ids.len() * 3 + 14);
        a.extend(startup_prefix.iter().cloned());
        a.extend(accel_cvars.iter().cloned());
        a.push("+@ShutdownOnFailedCommand".to_string());
        a.push("0".to_string());
        a.push("+force_install_dir".to_string());
        a.push(dl_root_clean.clone());
        a.extend(build_login_args(
            &user,
            if cached_mode { "" } else { &pass },
            guard_code,
            cached_mode,
        ));
        for &wid in &valid_ids {
            a.push("+workshop_download_item".to_string());
            a.push(WALLPAPER_ENGINE_APP_ID.to_string());
            a.push(wid.to_string());
        }
        a.push("+quit".to_string());
        a
    };

    emit_progress(
        on_progress,
        &format!(
            "极速批量通道：单次连接下载 {} 张壁纸（HTTP/2 多源加速）…",
            valid_ids.len()
        ),
        -1,
        0,
        total_expected,
        false,
    );

    let mut res = run_hidden_steamcmd(
        &steamcmd_exe,
        &build_batch_args(try_cached_only),
        &valid_ids,
        total_expected,
        Some(&download_root),
        try_cached_only,
        cancel,
        on_progress,
    );

    if !res.cancelled && res.needs_login && try_cached_only && !pass.is_empty() {
        emit_progress(
            on_progress,
            "持久化登录令牌已过期，正在静默续期并继续批量下载…",
            -1,
            0,
            total_expected,
            false,
        );
        res = run_hidden_steamcmd(
            &steamcmd_exe,
            &build_batch_args(false),
            &valid_ids,
            total_expected,
            Some(&download_root),
            false,
            cancel,
            on_progress,
        );
    }

    if res.cancelled {
        let _ = cleanup_transient_junk(cfg, true);
        return res;
    }

    let mut ok_count = 0usize;
    let mut last_out: Option<PathBuf> = None;
    for &wid in &valid_ids {
        if let Some(found) = find_downloaded_item_folder(&download_root, cmd_dir, wid, res.success)
        {
            let moved = move_or_sync_to_target_dir(&found, &download_root.join(wid));
            last_out = Some(moved);
            ok_count += 1;
        }
    }

    let _ = cleanup_transient_junk(cfg, false);
    if ok_count > 0 {
        let _ = crate::wallpaper_store::register_library_directory(&download_root);
        cfg.steam_cmd_path = steamcmd_exe.to_string_lossy().into_owned();
        cfg.login_verified = true;
        let _ = save_config(cfg);
        emit_progress(
            on_progress,
            "✓ 批量下载完成，已自动入库",
            100,
            total_expected,
            total_expected,
            false,
        );
        return WorkshopRunResult {
            success: true,
            output_path: last_out,
            message: format!("批量下载完成：成功入库 {ok_count}/{} 张壁纸", valid_ids.len()),
            ..Default::default()
        };
    }

    res
}

// ============================================================================
// Post-Download Folder Location & Move / Sync Helpers
// ============================================================================

/// Locates a downloaded Workshop item folder under `<download_root>\steamapps\workshop\content\431960\<id>`,
/// `<steamcmd_dir>\steamapps\workshop\content\431960\<id>`, or (when `allow_pre_existing_final` is true)
/// `<download_root>\<id>`. Requires at least one file/directory inside.
pub fn find_downloaded_item_folder(
    download_root: &Path,
    steamcmd_dir: &Path,
    workshop_id: &str,
    allow_pre_existing_final: bool,
) -> Option<PathBuf> {
    let wid = workshop_id.trim();
    if wid.is_empty() {
        return None;
    }

    let mut candidates = Vec::with_capacity(3);
    if !download_root.as_os_str().is_empty() {
        candidates.push(
            download_root
                .join("steamapps")
                .join("workshop")
                .join("content")
                .join(WALLPAPER_ENGINE_APP_ID)
                .join(wid),
        );
    }
    if !steamcmd_dir.as_os_str().is_empty() {
        candidates.push(
            steamcmd_dir
                .join("steamapps")
                .join("workshop")
                .join("content")
                .join(WALLPAPER_ENGINE_APP_ID)
                .join(wid),
        );
    }
    if allow_pre_existing_final && !download_root.as_os_str().is_empty() {
        candidates.push(download_root.join(wid));
    }

    for candidate in candidates {
        if dir_has_any_entry(&candidate) {
            return Some(candidate);
        }
    }
    None
}

/// Moves (fast same-volume rename) or copies + cleans `source_dir` into `target_dir`,
/// returning the final directory path (falling back to `source_dir` on I/O failure).
pub fn move_or_sync_to_target_dir(source_dir: &Path, target_dir: &Path) -> PathBuf {
    let src_abs = absolutize_clean_path(source_dir);
    let dst_abs = absolutize_clean_path(target_dir);

    if normalize_path_key(&src_abs) == normalize_path_key(&dst_abs) {
        return dst_abs;
    }

    if dst_abs.exists() {
        let _ = fs::remove_dir_all(&dst_abs);
    }
    if let Some(parent) = dst_abs.parent() {
        if fs::create_dir_all(parent).is_err() {
            return source_dir.to_path_buf();
        }
    }

    if fs::rename(&src_abs, &dst_abs).is_ok() {
        return dst_abs;
    }

    if copy_dir_recursive(&src_abs, &dst_abs).is_ok() {
        let _ = fs::remove_dir_all(&src_abs);
        return dst_abs;
    }

    source_dir.to_path_buf()
}

fn dir_has_any_entry(dir: &Path) -> bool {
    if !dir.is_dir() {
        return false;
    }
    fs::read_dir(dir)
        .ok()
        .and_then(|mut rd| rd.next())
        .is_some()
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        let meta = fs::symlink_metadata(&src_path)?;
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            copy_dir_recursive(&src_path, &dst_path)?;
        } else if meta.is_file() {
            fs::copy(&src_path, &dst_path)?;
        }
    }
    Ok(())
}

// ============================================================================
// Silent Hidden SteamCMD Runner
// ============================================================================

#[allow(clippy::too_many_arguments)]
fn run_hidden_steamcmd(
    steamcmd_exe: &Path,
    args: &[String],
    workshop_ids: &[&str],
    expected_bytes: u64,
    download_root: Option<&Path>,
    reusing_cached_session: bool,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(WorkshopDownloadProgress),
) -> WorkshopRunResult {
    if cancel.load(Ordering::Relaxed) {
        return WorkshopRunResult {
            cancelled: true,
            message: "已取消下载。".to_string(),
            ..Default::default()
        };
    }

    let Some(cmd_dir) = steamcmd_exe.parent() else {
        return WorkshopRunResult {
            message: "无效的 SteamCMD 可执行路径。".to_string(),
            ..Default::default()
        };
    };

    let logs_dir = cmd_dir.join("logs");
    let console_log = logs_dir.join("console_log.txt");
    let bootstrap_log = logs_dir.join("bootstrap_log.txt");
    let connection_log = logs_dir.join("connection_log.txt");
    let workshop_log = logs_dir.join("workshop_log.txt");

    let mut console_off = get_file_len_safe(&console_log);
    let mut bootstrap_off = get_file_len_safe(&bootstrap_log);
    let mut connection_off = get_file_len_safe(&connection_log);
    let mut workshop_off = get_file_len_safe(&workshop_log);

    let mut child = match Command::new(steamcmd_exe)
        .args(args)
        .current_dir(cmd_dir)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            return WorkshopRunResult {
                message: format!("无法启动后台 SteamCMD 进程：{e}"),
                ..Default::default()
            };
        }
    };

    let _active_pid_guard = ActivePidGuard::register(child.id());

    // Keep stdin piped until exit so SteamCMD does not inherit a console handle.
    let child_stdin = child.stdin.take();

    let (stdout_tx, stdout_rx) = mpsc::channel::<String>();
    let stdout_handle = child.stdout.take().map(|mut stdout| {
        thread::spawn(move || {
            let mut buf = [0u8; 4096];
            loop {
                match stdout.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let chunk = String::from_utf8_lossy(&buf[..n]).into_owned();
                        if stdout_tx.send(chunk).is_err() {
                            break;
                        }
                    }
                }
            }
        })
    });

    let stderr_handle = child.stderr.take().map(|mut stderr| {
        thread::spawn(move || {
            let _ = io::copy(&mut stderr, &mut io::sink());
        })
    });

    let mut state = SteamLogState {
        reusing_cached_session,
        ..Default::default()
    };
    let mut log_buf = String::new();
    let mut last_bytes = 0u64;
    let mut speed_sample_bytes = 0u64;
    let mut speed_clock = Instant::now();
    let mut smoothed_bps = 0.0f64;
    let mut early_terminated = false;
    let mut exit_code: Option<i32> = None;

    loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            drop(child_stdin);
            let _ = child.wait();
            join_io_threads(stdout_handle, stderr_handle);
            return WorkshopRunResult {
                cancelled: true,
                message: "已取消下载。".to_string(),
                ..Default::default()
            };
        }

        let mut combined = String::new();
        append_non_empty(&mut combined, &read_appended_text(&console_log, &mut console_off));
        append_non_empty(
            &mut combined,
            &read_appended_text(&bootstrap_log, &mut bootstrap_off),
        );
        append_non_empty(
            &mut combined,
            &read_appended_text(&connection_log, &mut connection_off),
        );
        append_non_empty(
            &mut combined,
            &read_appended_text(&workshop_log, &mut workshop_off),
        );
        while let Ok(out_chunk) = stdout_rx.try_recv() {
            append_non_empty(&mut combined, &out_chunk);
        }

        if !combined.is_empty() {
            append_capped(&mut log_buf, &combined);
            analyze_steam_log_chunk(&combined, &mut state);
        }

        // Immediately terminate once Steam asks for Guard code, rejects password, or lacks cache.
        if state.needs_guard || state.invalid_pass || state.needs_login {
            let _ = child.kill();
            early_terminated = true;
            break;
        }

        if !workshop_ids.is_empty() {
            let cur_bytes = measure_downloading_bytes(download_root, cmd_dir, workshop_ids);
            if cur_bytes > last_bytes {
                let dt = speed_clock.elapsed().as_secs_f64();
                if dt >= SPEED_SAMPLE_MIN_SECS {
                    let inst = (cur_bytes - speed_sample_bytes) as f64 / dt;
                    smoothed_bps = if smoothed_bps <= 0.0 {
                        inst
                    } else {
                        smoothed_bps * 0.55 + inst * 0.45
                    };
                    speed_sample_bytes = cur_bytes;
                    speed_clock = Instant::now();
                }
                last_bytes = cur_bytes;
                let pct = if expected_bytes > 0 {
                    let raw = cur_bytes.saturating_mul(100) / expected_bytes;
                    i32::try_from(raw).unwrap_or(99).clamp(1, 99)
                } else {
                    -1
                };
                state.percent = pct;
                let speed_suffix = if smoothed_bps >= 1024.0 {
                    format!(" · {}/s", format_bytes_compact(smoothed_bps as u64))
                } else {
                    String::new()
                };
                state.stage = if expected_bytes > 0 {
                    format!(
                        "高速下载中… {} / {} ({pct}%){speed_suffix}",
                        format_bytes_compact(cur_bytes),
                        format_bytes_compact(expected_bytes)
                    )
                } else {
                    format!(
                        "高速下载中… 已接收 {}{speed_suffix}",
                        format_bytes_compact(cur_bytes)
                    )
                };
            }
        }

        emit_progress(
            on_progress,
            &state.stage,
            state.percent,
            last_bytes,
            expected_bytes,
            state.waiting_mobile,
        );

        match child.try_wait() {
            Ok(Some(status)) => {
                exit_code = status.code();
                break;
            }
            Ok(None) => thread::sleep(Duration::from_millis(POLL_INTERVAL_MS)),
            Err(_) => break,
        }
    }

    drop(child_stdin);
    if exit_code.is_none() {
        exit_code = child.wait().ok().and_then(|s| s.code());
    }
    join_io_threads(stdout_handle, stderr_handle);

    // Drain any final stdout & log tails written right before process exit.
    let mut final_tail = String::new();
    while let Ok(out_chunk) = stdout_rx.try_recv() {
        append_non_empty(&mut final_tail, &out_chunk);
    }
    append_non_empty(
        &mut final_tail,
        &read_appended_text(&console_log, &mut console_off),
    );
    append_non_empty(
        &mut final_tail,
        &read_appended_text(&bootstrap_log, &mut bootstrap_off),
    );
    append_non_empty(
        &mut final_tail,
        &read_appended_text(&connection_log, &mut connection_off),
    );
    append_non_empty(
        &mut final_tail,
        &read_appended_text(&workshop_log, &mut workshop_off),
    );
    if !final_tail.is_empty() {
        append_capped(&mut log_buf, &final_tail);
        analyze_steam_log_chunk(&final_tail, &mut state);
    }

    // Strict result precedence: cancelled -> needs_guard > invalid_pass > needs_login -> post-exit errors.
    if cancel.load(Ordering::Relaxed) {
        return WorkshopRunResult {
            cancelled: true,
            message: "已取消下载。".to_string(),
            ..Default::default()
        };
    }
    if state.needs_guard {
        return WorkshopRunResult {
            needs_guard_code: true,
            message: "Steam 已向你的绑定邮箱/令牌发送了 5 位动态验证码，请输入后完成验证。"
                .to_string(),
            ..Default::default()
        };
    }
    if state.invalid_pass {
        return WorkshopRunResult {
            needs_login: true,
            message: "Steam 用户名或密码不正确，请重新输入。".to_string(),
            ..Default::default()
        };
    }
    if state.needs_login {
        return WorkshopRunResult {
            needs_login: true,
            message: "需要输入 Steam 密码完成登录验证。".to_string(),
            ..Default::default()
        };
    }

    let full_lower = log_buf.to_ascii_lowercase();
    if full_lower.contains("no subscription") || full_lower.contains("access denied") {
        return WorkshopRunResult {
            message: "下载被拒绝：请确认当前 Steam 账号已购买正版 Wallpaper Engine。".to_string(),
            ..Default::default()
        };
    }
    if full_lower.contains("rate limit exceeded") {
        return WorkshopRunResult {
            message: "登录尝试过于频繁（Steam 限流），请稍等几分钟后再试。".to_string(),
            ..Default::default()
        };
    }
    if full_lower.contains("error! download item") {
        return WorkshopRunResult {
            message: "Steam 报告下载壁纸失败（可能是网络超时或该壁纸已被作者移除）。".to_string(),
            ..Default::default()
        };
    }

    let code = exit_code.unwrap_or(-1);
    let ok = (!early_terminated && code == 0)
        || state.login_ok
        || state.downloaded_success
        || full_lower.contains("success. downloaded item");

    WorkshopRunResult {
        success: ok,
        message: if ok {
            "操作成功".to_string()
        } else {
            format!("SteamCMD 退出（代码 {code}），请检查网络连接或账号状态。")
        },
        ..Default::default()
    }
}

fn join_io_threads(
    stdout_handle: Option<thread::JoinHandle<()>>,
    stderr_handle: Option<thread::JoinHandle<()>>,
) {
    if let Some(h) = stdout_handle {
        let _ = h.join();
    }
    if let Some(h) = stderr_handle {
        let _ = h.join();
    }
}

fn ensure_steamcmd_installed(
    cfg: &mut WorkshopConfig,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(WorkshopDownloadProgress),
) -> Result<PathBuf, String> {
    if let Some(exe) = resolve_steamcmd_path(cfg) {
        if exe.is_file() {
            return Ok(exe);
        }
    }
    install_official_steamcmd(cfg, cancel, on_progress)
}

fn resolve_effective_password(cfg: &WorkshopConfig, plain_password: &str) -> String {
    if !plain_password.is_empty() {
        plain_password.to_string()
    } else if !cfg.encrypted_password.trim().is_empty() {
        unprotect_steam_password(&cfg.encrypted_password).unwrap_or_default()
    } else {
        String::new()
    }
}

fn emit_progress(
    on_progress: &mut dyn FnMut(WorkshopDownloadProgress),
    stage: &str,
    percent: i32,
    downloaded_bytes: u64,
    total_bytes: u64,
    waiting_mobile_confirm: bool,
) {
    on_progress(WorkshopDownloadProgress {
        stage: stage.to_string(),
        percent,
        downloaded_bytes,
        total_bytes,
        waiting_mobile_confirm,
    });
}

fn measure_downloading_bytes(
    download_root: Option<&Path>,
    cmd_dir: &Path,
    workshop_ids: &[&str],
) -> u64 {
    let mut sum = 0u64;
    for &wid in workshop_ids {
        if wid.is_empty() {
            continue;
        }
        let mut item_max = 0u64;
        if let Some(dl_root) = download_root {
            let dl = dl_root
                .join("steamapps")
                .join("workshop")
                .join("downloads")
                .join(WALLPAPER_ENGINE_APP_ID)
                .join(wid);
            let ct = dl_root
                .join("steamapps")
                .join("workshop")
                .join("content")
                .join(WALLPAPER_ENGINE_APP_ID)
                .join(wid);
            item_max = item_max.max(dir_size_safe(&dl)).max(dir_size_safe(&ct));
        }
        if !cmd_dir.as_os_str().is_empty() {
            let dl = cmd_dir
                .join("steamapps")
                .join("workshop")
                .join("downloads")
                .join(WALLPAPER_ENGINE_APP_ID)
                .join(wid);
            let ct = cmd_dir
                .join("steamapps")
                .join("workshop")
                .join("content")
                .join(WALLPAPER_ENGINE_APP_ID)
                .join(wid);
            item_max = item_max.max(dir_size_safe(&dl)).max(dir_size_safe(&ct));
        }
        sum = sum.saturating_add(item_max);
    }
    sum
}

fn get_file_len_safe(path: &Path) -> u64 {
    fs::metadata(path).map(|m| m.len()).unwrap_or(0)
}

fn read_appended_text(path: &Path, offset: &mut u64) -> String {
    let share_flags = FILE_SHARE_READ.0 | FILE_SHARE_WRITE.0 | FILE_SHARE_DELETE.0;
    let Ok(mut file) = OpenOptions::new()
        .read(true)
        .share_mode(share_flags)
        .open(path)
    else {
        return String::new();
    };
    let Ok(len) = file.metadata().map(|m| m.len()) else {
        return String::new();
    };
    if len < *offset {
        *offset = 0;
    }
    if len == *offset {
        return String::new();
    }
    if file.seek(SeekFrom::Start(*offset)).is_err() {
        return String::new();
    }
    let to_read = (len - *offset).min(LOG_TAIL_CHUNK_BYTES as u64) as usize;
    let mut buf = vec![0u8; to_read];
    let Ok(read_n) = file.read(&mut buf) else {
        return String::new();
    };
    if read_n == 0 {
        return String::new();
    }
    *offset = offset.saturating_add(read_n as u64);
    String::from_utf8_lossy(&buf[..read_n]).into_owned()
}

fn append_non_empty(dst: &mut String, piece: &str) {
    if piece.is_empty() {
        return;
    }
    if !dst.is_empty() {
        dst.push('\n');
    }
    dst.push_str(piece);
}

fn append_capped(dst: &mut String, piece: &str) {
    if dst.len() >= MAX_LOG_ACCUM_BYTES {
        return;
    }
    let remaining = MAX_LOG_ACCUM_BYTES - dst.len();
    if piece.len() <= remaining {
        append_non_empty(dst, piece);
    } else {
        let mut end = remaining;
        while end > 0 && !piece.is_char_boundary(end) {
            end -= 1;
        }
        append_non_empty(dst, &piece[..end]);
    }
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::DeflateEncoder;
    use std::io::Write;
    use std::sync::atomic::AtomicU64;

    static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_test_dir(tag: &str) -> PathBuf {
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "deskpilot_steamcmd_test_{tag}_{}_{}",
            std::process::id(),
            seq
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp test dir");
        dir
    }

    struct ZipEntrySpec<'a> {
        name: &'a str,
        data: &'a [u8],
        method: u16,
    }

    fn build_test_zip(entries: &[ZipEntrySpec<'_>]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut cd_entries: Vec<(u32, u16, u32, u32, Vec<u8>)> = Vec::new();

        for e in entries {
            let lfh_offset = out.len() as u32;
            let payload: Vec<u8> = match e.method {
                ZIP_METHOD_STORE => e.data.to_vec(),
                ZIP_METHOD_DEFLATE => {
                    let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
                    enc.write_all(e.data).expect("deflate write");
                    enc.finish().expect("deflate finish")
                }
                _ => panic!("unsupported test method"),
            };
            let name_bytes = e.name.as_bytes().to_vec();
            let comp_len = payload.len() as u32;
            let uncomp_len = e.data.len() as u32;

            // Local File Header (30 bytes + name)
            out.extend_from_slice(&ZIP_LFH_SIG.to_le_bytes());
            out.extend_from_slice(&20u16.to_le_bytes()); // version needed
            out.extend_from_slice(&0u16.to_le_bytes()); // flags
            out.extend_from_slice(&e.method.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes()); // mod time
            out.extend_from_slice(&0u16.to_le_bytes()); // mod date
            out.extend_from_slice(&0u32.to_le_bytes()); // crc32 (unused by flat extractor)
            out.extend_from_slice(&comp_len.to_le_bytes());
            out.extend_from_slice(&uncomp_len.to_le_bytes());
            out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes()); // extra len
            out.extend_from_slice(&name_bytes);
            out.extend_from_slice(&payload);

            cd_entries.push((lfh_offset, e.method, comp_len, uncomp_len, name_bytes));
        }

        let cd_offset = out.len() as u32;
        for (lfh_offset, method, comp_len, uncomp_len, name_bytes) in &cd_entries {
            // Central Directory Header (46 bytes + name)
            out.extend_from_slice(&ZIP_CD_SIG.to_le_bytes());
            out.extend_from_slice(&20u16.to_le_bytes()); // version made by
            out.extend_from_slice(&20u16.to_le_bytes()); // version needed
            out.extend_from_slice(&0u16.to_le_bytes()); // flags
            out.extend_from_slice(&method.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes()); // mod time
            out.extend_from_slice(&0u16.to_le_bytes()); // mod date
            out.extend_from_slice(&0u32.to_le_bytes()); // crc32
            out.extend_from_slice(&comp_len.to_le_bytes());
            out.extend_from_slice(&uncomp_len.to_le_bytes());
            out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes()); // extra len
            out.extend_from_slice(&0u16.to_le_bytes()); // comment len
            out.extend_from_slice(&0u16.to_le_bytes()); // disk number
            out.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
            out.extend_from_slice(&0u32.to_le_bytes()); // external attrs
            out.extend_from_slice(&lfh_offset.to_le_bytes());
            out.extend_from_slice(name_bytes);
        }

        let cd_size = (out.len() as u32) - cd_offset;
        let count = cd_entries.len() as u16;

        // End of Central Directory (22 bytes)
        out.extend_from_slice(&ZIP_EOCD_SIG.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // disk num
        out.extend_from_slice(&0u16.to_le_bytes()); // cd disk
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // comment len

        out
    }

    #[test]
    fn extract_zip_flat_supports_store_deflate_and_skips_dirs() {
        let dir = temp_test_dir("zip_ok");
        let deflate_payload = "SteamCMD deflate payload ".repeat(120);
        let zip = build_test_zip(&[
            ZipEntrySpec {
                name: "nested/",
                data: b"",
                method: ZIP_METHOD_STORE,
            },
            ZipEntrySpec {
                name: "steamcmd.exe",
                data: b"MZ_FAKE_STEAMCMD",
                method: ZIP_METHOD_STORE,
            },
            ZipEntrySpec {
                name: "nested/readme.txt",
                data: deflate_payload.as_bytes(),
                method: ZIP_METHOD_DEFLATE,
            },
        ]);

        let count = extract_zip_flat(&zip, &dir).expect("extract zip");
        assert_eq!(count, 2);
        assert_eq!(
            fs::read(dir.join("steamcmd.exe")).unwrap(),
            b"MZ_FAKE_STEAMCMD"
        );
        assert_eq!(
            fs::read_to_string(dir.join("readme.txt")).unwrap(),
            deflate_payload
        );
        assert!(!dir.join("nested").exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn extract_zip_flat_rejects_path_traversal_and_absolute_paths() {
        let dir = temp_test_dir("zip_traversal");
        for bad_name in [
            "../evil.exe",
            "sub/../../evil.exe",
            "..\\evil.exe",
            "/etc/passwd",
            "C:\\Windows\\evil.dll",
        ] {
            let zip = build_test_zip(&[ZipEntrySpec {
                name: bad_name,
                data: b"boom",
                method: ZIP_METHOD_STORE,
            }]);
            let err = extract_zip_flat(&zip, &dir).expect_err("must reject unsafe zip path");
            assert!(
                !err.is_empty(),
                "expected descriptive error for {bad_name}"
            );
        }
        assert!(fs::read_dir(&dir).unwrap().next().is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn analyze_steam_log_chunk_detects_all_auth_and_progress_states() {
        // Bootstrap percentage
        let mut s = SteamLogState::default();
        analyze_steam_log_chunk("[  42%] Downloading update (12,345 of 30,000 KB)...\r\n", &mut s);
        assert_eq!(s.bootstrap_percent, Some(42));
        assert_eq!(s.percent, 42);
        assert!(s.bootstrap_stage.contains("Downloading update"));
        assert!(s.stage.contains("42%"));

        // Dynamic Steam Guard immediate trigger via connection_log
        let mut g = SteamLogState::default();
        analyze_steam_log_chunk(
            "[2026-12-30] cannot call UpdateAuthSessionWithSteamGuardCode (no code supplied)",
            &mut g,
        );
        assert!(g.needs_guard);
        assert!(!g.login_ok);

        // Mobile 2FA confirmation keeps running, then clears once Login OK arrives
        let mut m = SteamLogState::default();
        analyze_steam_log_chunk("Waiting for confirmation in your Steam Mobile App...", &mut m);
        assert!(m.waiting_mobile);
        assert!(!m.needs_guard);
        analyze_steam_log_chunk("RecvMsgClientLogOnResponse() : [U:1:12345] 'OK'", &mut m);
        assert!(m.login_ok);
        assert!(!m.waiting_mobile);

        // Invalid password
        let mut ip = SteamLogState::default();
        analyze_steam_log_chunk("FAILED (Invalid Password)", &mut ip);
        assert!(ip.invalid_pass);

        // Missing cached credentials & interactive password prompt
        let mut nl1 = SteamLogState::default();
        analyze_steam_log_chunk("Cached credentials not found for user", &mut nl1);
        assert!(nl1.needs_login);

        let mut nl2 = SteamLogState::default();
        analyze_steam_log_chunk("Logging in user 'alice'\r\n  password: ", &mut nl2);
        assert!(nl2.needs_login);

        // Success. Downloaded item
        let mut dl = SteamLogState::default();
        analyze_steam_log_chunk("Success. Downloaded item 2987654321 to ...", &mut dl);
        assert!(dl.login_ok);
        assert!(dl.downloaded_success);
        assert_eq!(dl.percent, 100);
    }

    #[test]
    fn cli_builders_match_exact_cvars_and_sanitize_quotes() {
        let dir = temp_test_dir("cli_prefix");
        assert!(build_fast_startup_prefix(&dir).is_empty());
        fs::write(dir.join("steamclient.dll"), b"dll").unwrap();
        assert_eq!(
            build_fast_startup_prefix(&dir),
            vec!["-skipinitialbootstrap".to_string()]
        );
        let _ = fs::remove_dir_all(&dir);

        let cvars = build_fast_download_cvars();
        assert_eq!(cvars.len(), 20);
        assert_eq!(cvars[0], "+@nClientDownloadEnableHTTP2RelBranch");
        assert_eq!(cvars[1], "1");
        assert_eq!(cvars[8], "+@cDefaultInitialDownloadSources");
        assert_eq!(cvars[9], "8");
        assert_eq!(cvars[18], "+bVerifyAllDownloads");
        assert_eq!(cvars[19], "0");

        let login_cached = build_login_args("al\"ice", "", "", true);
        assert_eq!(
            login_cached,
            vec!["+@NoPromptForPassword", "1", "+login", "alice"]
        );

        let login_full = build_login_args("alice", "p@\"ss", "  AB12\"C ", false);
        assert_eq!(
            login_full,
            vec![
                "+set_steam_guard_code",
                "AB12C",
                "+login",
                "alice",
                "p@ss"
            ]
        );
    }

    #[test]
    fn find_and_move_downloaded_item_folder_works_cleanly() {
        let root = temp_test_dir("move_item");
        let dl_root = root.join("downloads");
        let cmd_dir = root.join("steamcmd");
        let wid = "2987654321";

        // Initially absent
        assert!(find_downloaded_item_folder(&dl_root, &cmd_dir, wid, true).is_none());

        // Populate under steamcmd content folder
        let src = cmd_dir
            .join("steamapps")
            .join("workshop")
            .join("content")
            .join(WALLPAPER_ENGINE_APP_ID)
            .join(wid);
        fs::create_dir_all(src.join("materials")).unwrap();
        fs::write(src.join("project.json"), r#"{"title":"Demo"}"#).unwrap();
        fs::write(src.join("materials").join("bg.tex"), b"TEX").unwrap();

        let found = find_downloaded_item_folder(&dl_root, &cmd_dir, wid, false)
            .expect("should find downloaded folder under steamcmd content");
        assert_eq!(found, src);

        let target = dl_root.join(wid);
        let moved = move_or_sync_to_target_dir(&found, &target);
        assert_eq!(normalize_path_key(&moved), normalize_path_key(&target));
        assert!(target.join("project.json").is_file());
        assert!(target.join("materials").join("bg.tex").is_file());

        // Pre-existing final folder only returned when allow_pre_existing_final == true
        assert!(find_downloaded_item_folder(&dl_root, &cmd_dir, wid, false).is_none());
        let final_found = find_downloaded_item_folder(&dl_root, &cmd_dir, wid, true)
            .expect("should find final folder when allowed");
        assert_eq!(final_found, target);

        // Moving onto itself is an idempotent no-op
        let same = move_or_sync_to_target_dir(&target, &target);
        assert_eq!(normalize_path_key(&same), normalize_path_key(&target));
        assert!(target.join("project.json").is_file());

        let _ = fs::remove_dir_all(&root);
    }
}
