//! Pure-Rust M2b 1:1 port of `AutoWatcherDaemon.cs`:
//! True 0.00% idle-CPU event-driven desktop watcher using Win32 overlapped `ReadDirectoryChangesW`:
//! - Watches User Desktop + Public Desktop with zero periodic polling
//! - 4-stage file readiness pipeline (temp filter -> sliding cooldown -> 350ms size stability -> exclusive lock probe)
//! - 30-minute Anti-Tug-of-War DND when user pulls an archived file back onto the Desktop
//! - Exponential retry backoff `[5, 15, 30, 60, 120]` seconds on locked files
//! - Exclusive D3D fullscreen deferral (`SHQueryUserNotificationState == QUNS_RUNNING_D3D_FULL_SCREEN`)
//! - Atomic stop event for instant 0ms thread teardown without leaks

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_IO_PENDING, GetLastError, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
    WAIT_TIMEOUT,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ACTION_ADDED, FILE_ACTION_MODIFIED, FILE_ACTION_REMOVED,
    FILE_ACTION_RENAMED_NEW_NAME, FILE_ACTION_RENAMED_OLD_NAME, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OVERLAPPED, FILE_LIST_DIRECTORY, FILE_NOTIFY_CHANGE_ATTRIBUTES,
    FILE_NOTIFY_CHANGE_DIR_NAME, FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE,
    FILE_NOTIFY_INFORMATION, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    ReadDirectoryChangesW,
};
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Threading::{
    CreateEventW, ResetEvent, SetEvent, WaitForMultipleObjects,
};
use windows_sys::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_PublicDesktop,
    QUNS_RUNNING_D3D_FULL_SCREEN, SHGetKnownFolderPath, SHQueryUserNotificationState,
};
use windows_sys::core::GUID;

use crate::config::AutoWatchConfig;
use crate::desktop::to_wide_z;

pub const RETRY_BACKOFF_SECS: &[u64] = &[5, 15, 30, 60, 120];
const ANTI_TUG_DND_SECS: u64 = 30 * 60;
const UI_REFRESH_DEBOUNCE_MS: u64 = 350;

#[derive(Debug, Clone)]
pub struct PendingWorkItem {
    pub full_path: String,
    pub last_event_at: Instant,
    pub next_due_at: Instant,
    pub retry_count: usize,
    pub last_observed_size: u64,
}

/// Exact 1:1 port of `AutoWatcherDaemon.ShouldIgnorePath`.
pub fn should_ignore_path(full_path: &str) -> bool {
    let trimmed = full_path.trim();
    if trimmed.is_empty() {
        return true;
    }
    let Some(name) = Path::new(trimmed).file_name().map(|s| s.to_string_lossy()) else {
        return true;
    };
    let lower = name.to_ascii_lowercase();
    if lower == "desktop.ini"
        || lower == "thumbs.db"
        || lower.starts_with("~$")
        || lower.ends_with(".crdownload")
        || lower.ends_with(".part")
        || lower.ends_with(".tmp")
        || lower.ends_with(".download")
        || lower.ends_with(".opdownload")
    {
        return true;
    }
    false
}

/// Matches `DesktopEngine.IsLooseCandidatePath`: whitelisted loose user-desktop data files.
pub fn is_loose_candidate_path(full_path: &str) -> bool {
    let ext = Path::new(full_path)
        .extension()
        .map(|s| format!(".{}", s.to_string_lossy().to_ascii_lowercase()))
        .unwrap_or_default();
    matches!(
        ext.as_str(),
        ".txt"
            | ".md"
            | ".pdf"
            | ".doc"
            | ".docx"
            | ".xls"
            | ".xlsx"
            | ".ppt"
            | ".pptx"
            | ".csv"
            | ".json"
            | ".xml"
            | ".har"
            | ".html"
            | ".htm"
            | ".png"
            | ".jpg"
            | ".jpeg"
            | ".gif"
            | ".webp"
            | ".bmp"
            | ".svg"
            | ".mp3"
            | ".wav"
            | ".flac"
            | ".mp4"
            | ".mkv"
            | ".mov"
            | ".zip"
            | ".rar"
            | ".7z"
            | ".tar"
            | ".gz"
    )
}

/// Exact 1:1 port of `DesktopEngine.GetLooseFileTargetFolder`.
pub fn loose_file_target_folder(full_path: &str) -> &'static str {
    let ext = Path::new(full_path)
        .extension()
        .map(|s| format!(".{}", s.to_string_lossy().to_ascii_lowercase()))
        .unwrap_or_default();
    match ext.as_str() {
        ".har" | ".json" | ".html" | ".htm" => "【开发与抓包临时】",
        ".png" | ".jpg" | ".jpeg" | ".gif" | ".webp" | ".bmp" | ".svg" | ".mp3" | ".wav"
        | ".flac" | ".mp4" | ".mkv" | ".mov" => "【散落图片与素材】",
        ".txt" | ".md" | ".pdf" | ".doc" | ".docx" | ".xls" | ".xlsx" | ".ppt" | ".pptx"
        | ".csv" | ".xml" => "【文档与表格】",
        ".zip" | ".rar" | ".7z" | ".tar" | ".gz" => "【压缩包归档】",
        _ => "【其他散落文件】",
    }
}

fn unique_dest_path(dir: &Path, file_name: &str) -> PathBuf {
    let cand = dir.join(file_name);
    if !cand.exists() {
        return cand;
    }
    let stem = Path::new(file_name)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| file_name.to_string());
    let ext = Path::new(file_name)
        .extension()
        .map(|s| format!(".{}", s.to_string_lossy()))
        .unwrap_or_default();
    for i in 1..1000 {
        let next = dir.join(format!("{} ({}){}", stem, i, ext));
        if !next.exists() {
            return next;
        }
    }
    dir.join(format!("{}_{}{}", stem, std::process::id(), ext))
}

struct ArchiveBatchResult {
    remaining: Vec<String>,
    moved_any: bool,
}

fn archive_loose_files(
    user_desktop: &Path,
    ready_paths: Vec<String>,
    state: &Mutex<WatcherStateMachine>,
) -> ArchiveBatchResult {
    let user_norm = normalize_path(&user_desktop.to_string_lossy());
    let mut remaining = Vec::with_capacity(ready_paths.len());
    let mut created_folders = Vec::new();
    let mut moved_any = false;
    let now = Instant::now();

    for p_str in ready_paths {
        let p = Path::new(&p_str);
        let parent_norm = p
            .parent()
            .map(|pr| normalize_path(&pr.to_string_lossy()))
            .unwrap_or_default();
        if !p.is_file() || parent_norm != user_norm || !is_loose_candidate_path(&p_str) {
            remaining.push(p_str);
            continue;
        }
        let Some(fname_os) = p.file_name() else {
            remaining.push(p_str);
            continue;
        };
        let fname = fname_os.to_string_lossy().into_owned();
        let folder_name = loose_file_target_folder(&p_str);
        let folder_dir = user_desktop.join(folder_name);
        let folder_existed = folder_dir.is_dir();
        if !folder_existed && fs::create_dir_all(&folder_dir).is_err() {
            remaining.push(p_str);
            continue;
        }
        let dest = unique_dest_path(&folder_dir, &fname);
        if fs::rename(p, &dest).is_ok() {
            moved_any = true;
            if let Ok(mut guard) = state.lock() {
                guard.mark_recently_archived(&fname, now);
            }
            if !folder_existed {
                let fs_path = folder_dir.to_string_lossy().into_owned();
                if !created_folders.contains(&fs_path) {
                    created_folders.push(fs_path);
                }
            }
        } else {
            remaining.push(p_str);
        }
    }
    remaining.extend(created_folders);
    ArchiveBatchResult {
        remaining,
        moved_any,
    }
}

/// Summary produced by an explicit user-triggered manual desktop organize pass.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ManualOrganizeReport {
    pub scanned_files: usize,
    pub scanned_folders: usize,
    pub archived_files: usize,
    pub archived_names: Vec<String>,
}

fn is_archive_category_folder_name(name: &str) -> bool {
    let trimmed = name.trim();
    trimmed.starts_with('【') && trimmed.ends_with('】')
}

/// Synchronously scans loose desktop files AND folders inside `user_desktop` (ignoring `AutoWatch.Enabled`),
/// archiving eligible loose data files into DeskPilot category folders while preserving pinned/overridden
/// items and user project folders (which are subsequently arranged into zones by `arrange_icons_into_zones`).
pub fn organize_desktop_dir_manual<F>(user_desktop: &Path, skip_archive: F) -> ManualOrganizeReport
where
    F: Fn(&str) -> bool,
{
    let mut report = ManualOrganizeReport::default();
    let Ok(entries) = fs::read_dir(user_desktop) else {
        return report;
    };
    for ent in entries.flatten() {
        let p = ent.path();
        let full_str = p.to_string_lossy().into_owned();
        if should_ignore_path(&full_str) {
            continue;
        }
        let Some(fname_os) = p.file_name() else {
            continue;
        };
        let fname = fname_os.to_string_lossy().into_owned();
        if p.is_dir() {
            if !is_archive_category_folder_name(&fname) {
                report.scanned_folders += 1;
            }
            continue;
        }
        if !p.is_file() {
            continue;
        }
        report.scanned_files += 1;
        if skip_archive(&full_str)
            || !is_loose_candidate_path(&full_str)
            || !is_file_exclusively_readable(&full_str)
        {
            continue;
        }
        let folder_name = loose_file_target_folder(&full_str);
        let folder_dir = user_desktop.join(folder_name);
        if !folder_dir.is_dir() && fs::create_dir_all(&folder_dir).is_err() {
            continue;
        }
        let dest = unique_dest_path(&folder_dir, &fname);
        if fs::rename(&p, &dest).is_ok() {
            report.archived_files += 1;
            report.archived_names.push(fname);
        }
    }
    report
}

/// Runs a manual one-shot loose-file collection pass on the active User Desktop directory.
pub fn run_manual_desktop_organize<F>(skip_archive: F) -> ManualOrganizeReport
where
    F: Fn(&str) -> bool,
{
    let (user_opt, _) = resolve_desktop_dirs();
    match user_opt {
        Some(user_dir) => organize_desktop_dir_manual(&user_dir, skip_archive),
        None => ManualOrganizeReport::default(),
    }
}

pub fn normalize_path(p: &str) -> String {
    p.trim().trim_end_matches('\\').to_ascii_lowercase()
}

/// Pure, deterministic state machine for sliding cooldown, Anti-Tug-of-War DND, and retry backoff.
#[derive(Debug)]
pub struct WatcherStateMachine {
    pub cooldown_secs: u64,
    pub auto_folder_loose: bool,
    pub user_desktop_norm: String,
    pub pending: HashMap<String, PendingWorkItem>,
    pub recently_archived_names: HashMap<String, Instant>,
    pub user_pulled_back_until: HashMap<String, Instant>,
    pub ui_refresh_due_at: Option<Instant>,
}

impl WatcherStateMachine {
    pub fn new(cooldown_secs: i32, auto_folder_loose: bool, user_desktop_dir: &str) -> Self {
        Self {
            cooldown_secs: cooldown_secs.clamp(3, 3600) as u64,
            auto_folder_loose,
            user_desktop_norm: normalize_path(user_desktop_dir),
            pending: HashMap::new(),
            recently_archived_names: HashMap::new(),
            user_pulled_back_until: HashMap::new(),
            ui_refresh_due_at: None,
        }
    }

    pub fn schedule_ui_refresh(&mut self, full_path: &str, now: Instant) -> bool {
        if should_ignore_path(full_path) {
            return false;
        }
        self.ui_refresh_due_at = Some(now + Duration::from_millis(UI_REFRESH_DEBOUNCE_MS));
        true
    }

    pub fn take_due_ui_refresh(&mut self, now: Instant) -> bool {
        match self.ui_refresh_due_at {
            Some(due) if due <= now => {
                self.ui_refresh_due_at = None;
                true
            }
            _ => false,
        }
    }

    #[allow(dead_code)]
    pub fn mark_recently_archived(&mut self, file_name: &str, now: Instant) {
        let key = file_name.trim().to_ascii_lowercase();
        if !key.is_empty() {
            self.recently_archived_names.insert(key, now);
        }
    }

    #[allow(dead_code)]
    pub fn mark_user_restored(&mut self, full_path: &str, now: Instant) {
        let norm = normalize_path(full_path);
        if norm.is_empty() {
            return;
        }
        self.user_pulled_back_until
            .insert(norm.clone(), now + Duration::from_secs(ANTI_TUG_DND_SECS));
        self.pending.remove(&norm);
    }

    pub fn on_fs_deleted(&mut self, full_path: &str) {
        let norm = normalize_path(full_path);
        self.pending.remove(&norm);
    }

    pub fn on_fs_event(&mut self, full_path: &str, is_create_or_rename: bool, size: u64, now: Instant) -> bool {
        if should_ignore_path(full_path) {
            return false;
        }
        let norm = normalize_path(full_path);
        let file_name = Path::new(full_path)
            .file_name()
            .map(|s| s.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();

        if !is_create_or_rename {
            if !self.auto_folder_loose || !is_loose_candidate_path(full_path) {
                return false;
            }
            let parent_norm = Path::new(full_path)
                .parent()
                .map(|p| normalize_path(&p.to_string_lossy()))
                .unwrap_or_default();
            if parent_norm != self.user_desktop_norm {
                return false;
            }
        }

        // Anti-Tug-of-War: user dragged an archived file back within 30 min -> 30-min DND!
        if is_create_or_rename {
            if let Some(&archived_at) = self.recently_archived_names.get(&file_name) {
                if now.saturating_duration_since(archived_at) <= Duration::from_secs(ANTI_TUG_DND_SECS) {
                    self.recently_archived_names.remove(&file_name);
                    self.user_pulled_back_until
                        .insert(norm, now + Duration::from_secs(ANTI_TUG_DND_SECS));
                    return false;
                }
            }
        }

        if let Some(&dnd_until) = self.user_pulled_back_until.get(&norm) {
            if now < dnd_until {
                return false;
            }
            self.user_pulled_back_until.remove(&norm);
        }

        let due = now + Duration::from_secs(self.cooldown_secs);
        self.pending
            .entry(norm)
            .and_modify(|item| {
                item.full_path = full_path.to_string();
                item.last_event_at = now;
                item.next_due_at = due;
                item.last_observed_size = size;
            })
            .or_insert_with(|| PendingWorkItem {
                full_path: full_path.to_string(),
                last_event_at: now,
                next_due_at: due,
                retry_count: 0,
                last_observed_size: size,
            });
        true
    }

    pub fn next_wait_duration(&self, now: Instant) -> Option<Duration> {
        let pending_min = self
            .pending
            .values()
            .map(|it| it.next_due_at.saturating_duration_since(now))
            .min();
        let refresh_wait = self
            .ui_refresh_due_at
            .map(|due| due.saturating_duration_since(now));
        match (pending_min, refresh_wait) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        }
    }

    pub fn take_due_items(&mut self, now: Instant) -> Vec<PendingWorkItem> {
        let due_keys: Vec<String> = self
            .pending
            .iter()
            .filter(|(_, it)| it.next_due_at <= now)
            .map(|(k, _)| k.clone())
            .collect();
        let mut out = Vec::with_capacity(due_keys.len());
        for k in due_keys {
            if let Some(it) = self.pending.remove(&k) {
                out.push(it);
            }
        }
        out
    }

    pub fn schedule_retry(&mut self, mut item: PendingWorkItem, now: Instant) -> bool {
        if item.retry_count >= RETRY_BACKOFF_SECS.len() {
            return false;
        }
        let backoff = RETRY_BACKOFF_SECS[item.retry_count];
        item.retry_count += 1;
        item.next_due_at = now + Duration::from_secs(backoff);
        self.pending.insert(normalize_path(&item.full_path), item);
        true
    }

    pub fn prune_expired(&mut self, now: Instant) {
        self.recently_archived_names
            .retain(|_, &mut t| now.saturating_duration_since(t) <= Duration::from_secs(ANTI_TUG_DND_SECS));
        self.user_pulled_back_until.retain(|_, &mut until| now < until);
    }
}

/// Checks if an exclusive D3D fullscreen game/video is running (`QUNS_RUNNING_D3D_FULL_SCREEN == 3`).
pub fn is_d3d_fullscreen_active() -> bool {
    let mut state: i32 = 0;
    let hr = unsafe { SHQueryUserNotificationState(&mut state) };
    hr == 0 && state == QUNS_RUNNING_D3D_FULL_SCREEN
}

/// Probes whether a file is unlocked (share mode = 0) and not actively being written.
pub fn is_file_exclusively_readable(path: &str) -> bool {
    let p = Path::new(path);
    if !p.exists() {
        return false;
    }
    if p.is_dir() {
        return true;
    }
    let w = to_wide_z(path);
    unsafe {
        let h = CreateFileW(
            w.as_ptr(),
            0x8000_0000, // GENERIC_READ
            0,           // Exclusive probe: fails if another writer holds the file open
            null(),
            OPEN_EXISTING,
            0,
            null_mut(),
        );
        if h == INVALID_HANDLE_VALUE || h.is_null() {
            return false;
        }
        CloseHandle(h);
        true
    }
}

fn try_file_size(path: &str) -> u64 {
    fs::metadata(path).map(|m| if m.is_file() { m.len() } else { 0 }).unwrap_or(0)
}

fn resolve_known_folder(folder_id: &GUID) -> Option<PathBuf> {
    let mut raw_ptr: *mut u16 = null_mut();
    let hr = unsafe { SHGetKnownFolderPath(folder_id, 0, null_mut(), &mut raw_ptr) };
    if hr == 0 && !raw_ptr.is_null() {
        let mut len = 0usize;
        unsafe {
            while *raw_ptr.add(len) != 0 {
                len += 1;
            }
            let slice = core::slice::from_raw_parts(raw_ptr, len);
            let s = String::from_utf16_lossy(slice);
            CoTaskMemFree(raw_ptr as *const _);
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                let pb = PathBuf::from(trimmed);
                if pb.is_dir() {
                    return Some(pb);
                }
            }
        }
    }
    None
}

fn profile_subdir_fallback(sub: &str) -> Option<PathBuf> {
    std::env::var("USERPROFILE")
        .ok()
        .map(|u| PathBuf::from(u).join(sub))
        .filter(|p| p.is_dir())
}

pub fn resolve_desktop_dirs() -> (Option<PathBuf>, Option<PathBuf>) {
    let user = resolve_known_folder(&FOLDERID_Desktop)
        .or_else(|| profile_subdir_fallback("Desktop"));
    let public = resolve_known_folder(&FOLDERID_PublicDesktop).or_else(|| {
        std::env::var("PUBLIC")
            .ok()
            .map(|u| PathBuf::from(u).join("Desktop"))
            .filter(|p| p.is_dir())
    });
    (user, public)
}

pub fn resolve_downloads_dir() -> Option<PathBuf> {
    resolve_known_folder(&FOLDERID_Downloads).or_else(|| profile_subdir_fallback("Downloads"))
}

pub fn resolve_documents_dir() -> Option<PathBuf> {
    resolve_known_folder(&FOLDERID_Documents).or_else(|| profile_subdir_fallback("Documents"))
}

pub struct AutoWatcherHandle {
    stop_flag: Arc<AtomicBool>,
    stop_event: usize,
    wake_event: usize,
    threads: Vec<JoinHandle<()>>,
    state: Arc<Mutex<WatcherStateMachine>>,
    #[allow(dead_code)]
    user_dir: PathBuf,
    enabled: bool,
    #[allow(dead_code)]
    auto_folder_loose: bool,
    cooldown_secs: i32,
}

impl AutoWatcherHandle {
    /// Starts pure event-driven `ReadDirectoryChangesW` watchers on User + Public Desktop.
    /// Calls `on_batch_ready(paths)` when settled, unlocked files pass cooldown & 350ms stability.
    #[allow(dead_code)]
    pub fn start<F>(cfg: &AutoWatchConfig, on_batch_ready: F) -> Option<Self>
    where
        F: Fn(Vec<String>) + Send + Sync + 'static,
    {
        Self::start_with_refresh(cfg, false, on_batch_ready, || {})
    }

    /// Starts watchers when `cfg.enabled || watch_for_ui_refresh` is true.
    /// Non-ignored desktop changes schedule a short (~350ms) debounced `on_ui_refresh()`,
    /// while auto-archiving and `on_alert` run only when `cfg.enabled` is true.
    pub fn start_with_refresh<F, R>(
        cfg: &AutoWatchConfig,
        watch_for_ui_refresh: bool,
        on_alert: F,
        on_ui_refresh: R,
    ) -> Option<Self>
    where
        F: Fn(Vec<String>) + Send + 'static,
        R: Fn() + Send + 'static,
    {
        if !cfg.enabled && !watch_for_ui_refresh {
            return None;
        }
        let (user_opt, pub_opt) = resolve_desktop_dirs();
        let user_dir = user_opt?;
        let user_str = user_dir.to_string_lossy().into_owned();
        let mut dirs = vec![user_dir];
        if let Some(pub_dir) = pub_opt {
            if !pub_dir
                .to_string_lossy()
                .eq_ignore_ascii_case(&user_str)
            {
                dirs.push(pub_dir);
            }
        }
        Self::start_for_dirs_with_refresh(dirs, cfg, watch_for_ui_refresh, on_alert, on_ui_refresh)
    }

    #[allow(dead_code)]
    pub fn start_for_dirs<F>(
        dirs: Vec<PathBuf>,
        cfg: &AutoWatchConfig,
        on_batch_ready: F,
    ) -> Option<Self>
    where
        F: Fn(Vec<String>) + Send + Sync + 'static,
    {
        Self::start_for_dirs_with_refresh(dirs, cfg, false, on_batch_ready, || {})
    }

    pub fn start_for_dirs_with_refresh<F, R>(
        dirs: Vec<PathBuf>,
        cfg: &AutoWatchConfig,
        watch_for_ui_refresh: bool,
        on_alert: F,
        on_ui_refresh: R,
    ) -> Option<Self>
    where
        F: Fn(Vec<String>) + Send + 'static,
        R: Fn() + Send + 'static,
    {
        if (!cfg.enabled && !watch_for_ui_refresh) || dirs.is_empty() {
            return None;
        }
        let stop_ev = unsafe { CreateEventW(null(), 1, 0, null()) };
        if stop_ev.is_null() {
            return None;
        }
        let wake_ev = unsafe { CreateEventW(null(), 0, 0, null()) };
        if wake_ev.is_null() {
            unsafe { CloseHandle(stop_ev) };
            return None;
        }

        let stop_flag = Arc::new(AtomicBool::new(false));
        let user_norm = dirs[0].to_string_lossy().into_owned();
        let state = Arc::new(Mutex::new(WatcherStateMachine::new(
            cfg.cooldown_seconds,
            cfg.auto_folder_loose_files,
            &user_norm,
        )));
        let mut threads = Vec::new();

        let stop_ev_raw = stop_ev as usize;
        let wake_ev_raw = wake_ev as usize;
        let user_dir = dirs[0].clone();
        let auto_watch_enabled = cfg.enabled;
        let auto_folder_loose = cfg.auto_folder_loose_files;

        // One-shot scheduler thread: sleeps indefinitely (`INFINITE`) when queue is empty -> 0.00% idle CPU!
        {
            let stop_f = Arc::clone(&stop_flag);
            let st = Arc::clone(&state);
            let user_dir_c = user_dir.clone();
            threads.push(thread::spawn(move || {
                let handles = [stop_ev_raw as HANDLE, wake_ev_raw as HANDLE];
                while !stop_f.load(Ordering::Relaxed) {
                    let wait_ms = {
                        let guard = st.lock().unwrap_or_else(|e| e.into_inner());
                        match guard.next_wait_duration(Instant::now()) {
                            Some(d) => (d.as_millis().min(60_000) as u32).max(1),
                            None => 0xFFFF_FFFF, // INFINITE when idle!
                        }
                    };
                    let wr = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, wait_ms) };
                    if wr == WAIT_OBJECT_0 || stop_f.load(Ordering::Relaxed) {
                        break;
                    }
                    if wr == WAIT_TIMEOUT || wr == WAIT_OBJECT_0 + 1 {
                        let (due, ui_due) = {
                            let mut guard = st.lock().unwrap_or_else(|e| e.into_inner());
                            let now = Instant::now();
                            guard.prune_expired(now);
                            let ui_due = guard.take_due_ui_refresh(now);
                            let due = if auto_watch_enabled {
                                guard.take_due_items(now)
                            } else {
                                Vec::new()
                            };
                            (due, ui_due)
                        };
                        if ui_due {
                            on_ui_refresh();
                        }
                        if due.is_empty() {
                            continue;
                        }
                        if is_d3d_fullscreen_active() {
                            let mut guard = st.lock().unwrap_or_else(|e| e.into_inner());
                            let now = Instant::now();
                            for item in due {
                                guard.schedule_retry(item, now);
                            }
                            continue;
                        }
                        // Stage 3 + 4: 350ms size stability + exclusive lock probe
                        let mut sizes_before = Vec::with_capacity(due.len());
                        for it in &due {
                            sizes_before.push(try_file_size(&it.full_path));
                        }
                        thread::sleep(Duration::from_millis(350));
                        if stop_f.load(Ordering::Relaxed) {
                            break;
                        }
                        let mut ready_paths = Vec::new();
                        let mut retry_items = Vec::new();
                        for (it, sz0) in due.into_iter().zip(sizes_before.into_iter()) {
                            if !Path::new(&it.full_path).exists() {
                                continue;
                            }
                            let sz1 = try_file_size(&it.full_path);
                            if sz1 != sz0 || !is_file_exclusively_readable(&it.full_path) {
                                retry_items.push(it);
                            } else {
                                ready_paths.push(it.full_path);
                            }
                        }
                        if !retry_items.is_empty() {
                            let mut guard = st.lock().unwrap_or_else(|e| e.into_inner());
                            let now = Instant::now();
                            for it in retry_items {
                                guard.schedule_retry(it, now);
                            }
                        }
                        let mut refreshed_in_batch = false;
                        if auto_watch_enabled && !ready_paths.is_empty() {
                            let res = if auto_folder_loose {
                                archive_loose_files(&user_dir_c, ready_paths, &st)
                            } else {
                                ArchiveBatchResult {
                                    remaining: ready_paths,
                                    moved_any: false,
                                }
                            };
                            let has_remaining = !res.remaining.is_empty();
                            if has_remaining {
                                on_alert(res.remaining);
                            }
                            if has_remaining || res.moved_any {
                                on_ui_refresh();
                                refreshed_in_batch = true;
                            }
                        }
                        if !refreshed_in_batch {
                            let post_ui_due = st
                                .lock()
                                .map(|mut guard| guard.take_due_ui_refresh(Instant::now()))
                                .unwrap_or(false);
                            if post_ui_due {
                                on_ui_refresh();
                            }
                        }
                    }
                }
            }));
        }

        // One overlapped ReadDirectoryChangesW thread per watched directory
        for dir in dirs {
            let stop_f = Arc::clone(&stop_flag);
            let st = Arc::clone(&state);
            threads.push(thread::spawn(move || {
                watch_directory_loop(
                    &dir,
                    &stop_f,
                    stop_ev_raw as HANDLE,
                    wake_ev_raw as HANDLE,
                    auto_watch_enabled,
                    &st,
                );
            }));
        }

        Some(Self {
            stop_flag,
            stop_event: stop_ev_raw,
            wake_event: wake_ev_raw,
            threads,
            state,
            user_dir,
            enabled: auto_watch_enabled,
            auto_folder_loose,
            cooldown_secs: cfg.cooldown_seconds,
        })
    }

    #[allow(dead_code)]
    pub fn stop(mut self) {
        self.stop_inner();
    }

    #[allow(dead_code)]
    pub fn trigger_check_now(&self) {
        if !self.enabled {
            if let Ok(mut guard) = self.state.lock() {
                guard.ui_refresh_due_at = Some(Instant::now());
            }
            if self.wake_event != 0 {
                unsafe { SetEvent(self.wake_event as HANDLE) };
            }
            return;
        }
        if let Ok(entries) = fs::read_dir(&self.user_dir) {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.user_pulled_back_until.clear();
            let now = Instant::now();
            let mut woke = false;
            for ent in entries.flatten() {
                let p = ent.path();
                if p.is_file() {
                    let s = p.to_string_lossy().into_owned();
                    if !should_ignore_path(&s) && (!self.auto_folder_loose || is_loose_candidate_path(&s)) {
                        let norm = normalize_path(&s);
                        let sz = try_file_size(&s);
                        guard.pending.insert(
                            norm,
                            PendingWorkItem {
                                full_path: s,
                                last_event_at: now,
                                next_due_at: now,
                                retry_count: 0,
                                last_observed_size: sz,
                            },
                        );
                        woke = true;
                    }
                }
            }
            if woke && self.wake_event != 0 {
                unsafe { SetEvent(self.wake_event as HANDLE) };
            }
        }
    }

    /// Records manually archived filenames into the Anti-Tug-of-War DND table so pulling
    /// a file back onto the Desktop still gets the 30-minute grace period.
    pub fn record_manual_archive(&self, archived_names: &[String]) {
        if let Ok(mut guard) = self.state.lock() {
            guard.user_pulled_back_until.clear();
            let now = Instant::now();
            for name in archived_names {
                guard.mark_recently_archived(name, now);
            }
        }
    }

    pub fn status_summary(&self) -> String {
        if !self.enabled {
            return "桌面变更实时监听中（仅视图同步 · 空闲 0% CPU）".to_string();
        }
        let pending_cnt = self.state.lock().map(|g| g.pending.len()).unwrap_or(0);
        format!(
            "纯事件休眠守护中（冷静期 {} 秒 · 待处理 {} 项 · 空闲 0% CPU）",
            self.cooldown_secs, pending_cnt
        )
    }

    fn stop_inner(&mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        if self.stop_event != 0 {
            unsafe { SetEvent(self.stop_event as HANDLE) };
        }
        for th in self.threads.drain(..) {
            let _ = th.join();
        }
        if self.stop_event != 0 {
            unsafe { CloseHandle(self.stop_event as HANDLE) };
            self.stop_event = 0;
        }
        if self.wake_event != 0 {
            unsafe { CloseHandle(self.wake_event as HANDLE) };
            self.wake_event = 0;
        }
    }
}

impl Drop for AutoWatcherHandle {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

fn watch_directory_loop(
    dir: &Path,
    stop_flag: &AtomicBool,
    stop_ev: HANDLE,
    wake_ev: HANDLE,
    auto_watch_enabled: bool,
    state: &Mutex<WatcherStateMachine>,
) {
    let dir_w = to_wide_z(&dir.to_string_lossy());
    let dir_handle = unsafe {
        CreateFileW(
            dir_w.as_ptr(),
            FILE_LIST_DIRECTORY,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED,
            null_mut(),
        )
    };
    if dir_handle == INVALID_HANDLE_VALUE || dir_handle.is_null() {
        return;
    }

    let io_ev = unsafe { CreateEventW(null(), 1, 0, null()) };
    if io_ev.is_null() {
        unsafe { CloseHandle(dir_handle) };
        return;
    }

    let mut buf = vec![0u8; 65536];
    let notify_filter = FILE_NOTIFY_CHANGE_FILE_NAME
        | FILE_NOTIFY_CHANGE_DIR_NAME
        | FILE_NOTIFY_CHANGE_LAST_WRITE
        | FILE_NOTIFY_CHANGE_ATTRIBUTES;

    while !stop_flag.load(Ordering::Relaxed) {
        unsafe { ResetEvent(io_ev) };
        let mut ov: OVERLAPPED = unsafe { core::mem::zeroed() };
        ov.hEvent = io_ev;
        let mut returned = 0u32;

        let ok = unsafe {
            ReadDirectoryChangesW(
                dir_handle,
                buf.as_mut_ptr() as *mut _,
                buf.len() as u32,
                0,
                notify_filter,
                &mut returned,
                &mut ov,
                None,
            )
        };
        if ok == 0 && unsafe { GetLastError() } != ERROR_IO_PENDING {
            break;
        }

        let handles = [stop_ev, io_ev];
        let wr = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, 0xFFFF_FFFF) };
        if wr == WAIT_OBJECT_0 || stop_flag.load(Ordering::Relaxed) {
            unsafe { CancelIoEx(dir_handle, &ov) };
            break;
        }
        if wr != WAIT_OBJECT_0 + 1 {
            break;
        }

        let mut bytes_tx = 0u32;
        if unsafe { GetOverlappedResult(dir_handle, &ov, &mut bytes_tx, 0) } == 0 || bytes_tx == 0 {
            continue;
        }

        let mut offset = 0usize;
        let mut woke = false;
        let now = Instant::now();
        while offset + core::mem::size_of::<FILE_NOTIFY_INFORMATION>() <= bytes_tx as usize {
            let fni = unsafe { &*(buf.as_ptr().add(offset) as *const FILE_NOTIFY_INFORMATION) };
            let name_len = (fni.FileNameLength as usize) / 2;
            let name_ptr = unsafe {
                buf.as_ptr()
                    .add(offset + core::mem::offset_of!(FILE_NOTIFY_INFORMATION, FileName))
                    as *const u16
            };
            let name_slice = unsafe { core::slice::from_raw_parts(name_ptr, name_len) };
            let rel = String::from_utf16_lossy(name_slice);
            let full = dir.join(&rel).to_string_lossy().into_owned();

            {
                let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
                match fni.Action {
                    FILE_ACTION_REMOVED | FILE_ACTION_RENAMED_OLD_NAME => {
                        if guard.schedule_ui_refresh(&full, now) {
                            woke = true;
                        }
                        if auto_watch_enabled {
                            guard.on_fs_deleted(&full);
                        }
                    }
                    FILE_ACTION_ADDED | FILE_ACTION_RENAMED_NEW_NAME => {
                        if guard.schedule_ui_refresh(&full, now) {
                            woke = true;
                        }
                        if auto_watch_enabled {
                            let sz = try_file_size(&full);
                            if guard.on_fs_event(&full, true, sz, now) {
                                woke = true;
                            }
                        }
                    }
                    FILE_ACTION_MODIFIED => {
                        if guard.schedule_ui_refresh(&full, now) {
                            woke = true;
                        }
                        if auto_watch_enabled {
                            let sz = try_file_size(&full);
                            if guard.on_fs_event(&full, false, sz, now) {
                                woke = true;
                            }
                        }
                    }
                    _ => {}
                }
            }

            if fni.NextEntryOffset == 0 {
                break;
            }
            offset += fni.NextEntryOffset as usize;
        }
        if woke {
            unsafe { SetEvent(wake_ev) };
        }
    }

    unsafe {
        CloseHandle(io_ev);
        CloseHandle(dir_handle);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use super::*;

    #[test]
    fn archive_loose_files_moves_and_marks_anti_tug_dnd() {
        let tmp = std::env::temp_dir().join(format!("dp_watcher_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let f_doc = tmp.join("report.pdf");
        let f_img = tmp.join("shot.png");
        let f_lnk = tmp.join("app.lnk");
        fs::write(&f_doc, b"pdf").unwrap();
        fs::write(&f_img, b"png").unwrap();
        fs::write(&f_lnk, b"lnk").unwrap();

        let state = Mutex::new(WatcherStateMachine::new(5, true, &tmp.to_string_lossy()));
        let res = archive_loose_files(
            &tmp,
            vec![
                f_doc.to_string_lossy().into_owned(),
                f_img.to_string_lossy().into_owned(),
                f_lnk.to_string_lossy().into_owned(),
            ],
            &state,
        );
        assert!(!f_doc.exists());
        assert!(tmp.join("【文档与表格】").join("report.pdf").exists());
        assert!(tmp.join("【散落图片与素材】").join("shot.png").exists());
        assert!(f_lnk.exists());
        assert!(res.moved_any);
        // Remaining includes f_lnk + the 2 newly created category folders for auto-positioning
        assert_eq!(res.remaining.len(), 3);
        let guard = state.lock().unwrap();
        assert!(guard.recently_archived_names.contains_key("report.pdf"));
        drop(guard);
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn archive_loose_files_reports_moved_when_target_dir_already_exists() {
        let tmp = std::env::temp_dir().join(format!(
            "dp_watcher_existing_dir_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp);
        let target_dir = tmp.join("【散落图片与素材】");
        fs::create_dir_all(&target_dir).unwrap();
        let f_img = tmp.join("fresh.png");
        fs::write(&f_img, b"png").unwrap();

        let state = Mutex::new(WatcherStateMachine::new(30, true, &tmp.to_string_lossy()));
        let res = archive_loose_files(&tmp, vec![f_img.to_string_lossy().into_owned()], &state);
        assert!(!f_img.exists());
        assert!(target_dir.join("fresh.png").exists());
        assert!(res.moved_any);
        assert!(res.remaining.is_empty());

        let f_lnk = tmp.join("keep.lnk");
        fs::write(&f_lnk, b"lnk").unwrap();
        let no_move = archive_loose_files(&tmp, vec![f_lnk.to_string_lossy().into_owned()], &state);
        assert!(!no_move.moved_any);
        assert_eq!(no_move.remaining.len(), 1);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn ui_refresh_only_mode_triggers_fast_refresh_without_alert_or_archiving() {
        let tmp = std::env::temp_dir().join(format!(
            "dp_watcher_ui_refresh_only_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let cfg = AutoWatchConfig {
            enabled: false,
            auto_position_new_icons: true,
            auto_folder_loose_files: true,
            cooldown_seconds: 30,
        };
        let alerts = Arc::new(AtomicUsize::new(0));
        let refreshes = Arc::new(AtomicUsize::new(0));
        let alerts_c = Arc::clone(&alerts);
        let refreshes_c = Arc::clone(&refreshes);

        let handle = AutoWatcherHandle::start_for_dirs_with_refresh(
            vec![tmp.clone()],
            &cfg,
            true,
            move |_| {
                alerts_c.fetch_add(1, Ordering::SeqCst);
            },
            move || {
                refreshes_c.fetch_add(1, Ordering::SeqCst);
            },
        )
        .expect("watcher should start in ui_refresh-only mode");

        // Give ReadDirectoryChangesW thread a brief moment to post the initial overlapped read
        thread::sleep(Duration::from_millis(80));
        let shot = tmp.join("saved_shot.png");
        fs::write(&shot, b"png").unwrap();

        let deadline = Instant::now() + Duration::from_secs(3);
        while refreshes.load(Ordering::SeqCst) == 0 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(40));
        }
        assert!(
            refreshes.load(Ordering::SeqCst) >= 1,
            "expected fast (~350ms) UI refresh even with enabled=false & 30s cooldown"
        );
        assert_eq!(alerts.load(Ordering::SeqCst), 0);
        assert!(shot.exists(), "must NOT archive files when cfg.enabled=false");

        let before_del = refreshes.load(Ordering::SeqCst);
        fs::remove_file(&shot).unwrap();
        let del_deadline = Instant::now() + Duration::from_secs(3);
        while refreshes.load(Ordering::SeqCst) <= before_del && Instant::now() < del_deadline {
            thread::sleep(Duration::from_millis(40));
        }
        assert!(
            refreshes.load(Ordering::SeqCst) > before_del,
            "file removal must also trigger UI refresh to avoid stale icon"
        );

        handle.stop();
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn manual_desktop_organize_archives_loose_files_counts_folders_and_respects_skip() {
        let tmp = std::env::temp_dir().join(format!(
            "dp_watcher_manual_org_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(tmp.join("MyProject")).unwrap();
        fs::create_dir_all(tmp.join("【文档与表格】")).unwrap();

        let f_pdf = tmp.join("spec.pdf");
        let f_pinned = tmp.join("pinned.png");
        let f_lnk = tmp.join("Code.lnk");
        fs::write(&f_pdf, b"pdf").unwrap();
        fs::write(&f_pinned, b"png").unwrap();
        fs::write(&f_lnk, b"lnk").unwrap();

        let pinned_norm = normalize_path(&f_pinned.to_string_lossy());
        let rep = organize_desktop_dir_manual(&tmp, |p| normalize_path(p) == pinned_norm);

        assert_eq!(rep.scanned_folders, 1);
        assert_eq!(rep.scanned_files, 3);
        assert_eq!(rep.archived_files, 1);
        assert_eq!(rep.archived_names, vec!["spec.pdf".to_string()]);
        assert!(!f_pdf.exists());
        assert!(tmp.join("【文档与表格】").join("spec.pdf").exists());
        assert!(f_pinned.exists(), "pinned loose file must not be archived");
        assert!(f_lnk.exists(), "shortcut must remain on desktop for zone arrange");
        assert!(tmp.join("MyProject").is_dir(), "user folder must stay intact for zone arrange");

        let _ = fs::remove_dir_all(&tmp);
    }
}
