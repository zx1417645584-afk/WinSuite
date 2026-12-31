//! Zero-FFI static bridge from pure-Rust `deskpilot-host` to pure-Rust `deskpilot-core`.
//!
//! Uses event-driven WinRT SMTC watcher + non-blocking cached snapshot so UI thread queries
//! complete in <0.01ms (zero 2.2s WinRT stalls!) and suspend cleanly during lock screen / games.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::HWND;

pub use deskpilot_core::{
    DesktopIconPos, SMTC_CMD_NEXT, SMTC_CMD_PLAY_PAUSE, SMTC_CMD_PREV, SmtcSnapshot,
};

static SMTC_CACHE: OnceLock<Mutex<SmtcSnapshot>> = OnceLock::new();
static SMTC_WATCHER_STARTED: AtomicBool = AtomicBool::new(false);
static SMTC_WATCHER_STARTING: AtomicBool = AtomicBool::new(false);
static SMTC_REFRESH_INFLIGHT: AtomicBool = AtomicBool::new(false);
static SMTC_REFRESH_PENDING: AtomicBool = AtomicBool::new(false);
static LAST_REFRESH_AT: Mutex<Option<Instant>> = Mutex::new(None);
static LAST_WATCHER_ATTEMPT_AT: Mutex<Option<Instant>> = Mutex::new(None);

fn cache_lock() -> &'static Mutex<SmtcSnapshot> {
    SMTC_CACHE.get_or_init(|| Mutex::new(SmtcSnapshot::default()))
}

fn spawn_async_smtc_refresh() {
    if SMTC_REFRESH_INFLIGHT
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        SMTC_REFRESH_PENDING.store(true, Ordering::Release);
        return;
    }
    let _ = std::thread::Builder::new()
        .name("deskpilot-smtc-refresh".into())
        .spawn(|| {
            loop {
                SMTC_REFRESH_PENDING.store(false, Ordering::Release);
                if let Some(snap) = deskpilot_core::smtc_query_snapshot() {
                    if let Ok(mut g) = cache_lock().lock() {
                        *g = snap;
                    }
                    if let Ok(mut t) = LAST_REFRESH_AT.lock() {
                        *t = Some(Instant::now());
                    }
                }
                if !SMTC_REFRESH_PENDING.load(Ordering::Acquire) {
                    SMTC_REFRESH_INFLIGHT.store(false, Ordering::Release);
                    if !SMTC_REFRESH_PENDING.swap(false, Ordering::AcqRel) {
                        break;
                    }
                    if SMTC_REFRESH_INFLIGHT.swap(true, Ordering::AcqRel) {
                        break;
                    }
                }
            }
        });
}

fn ensure_watcher_started_async() {
    if SMTC_WATCHER_STARTED.load(Ordering::Acquire) {
        return;
    }
    let cooldown_ok = LAST_WATCHER_ATTEMPT_AT
        .lock()
        .ok()
        .and_then(|g| *g)
        .is_none_or(|t| t.elapsed() >= Duration::from_millis(2000));
    if !cooldown_ok {
        return;
    }
    if SMTC_WATCHER_STARTING
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    if let Ok(mut g) = LAST_WATCHER_ATTEMPT_AT.lock() {
        *g = Some(Instant::now());
    }
    let _ = std::thread::Builder::new()
        .name("deskpilot-smtc-boot".into())
        .spawn(|| {
            let started = deskpilot_core::smtc_start_watcher(Some(on_smtc_changed));
            SMTC_WATCHER_STARTED.store(started, Ordering::Release);
            SMTC_WATCHER_STARTING.store(false, Ordering::Release);
            spawn_async_smtc_refresh();
        });
}

extern "system" fn on_smtc_changed() {
    spawn_async_smtc_refresh();
}

pub struct NativeCoreSmtc;

impl NativeCoreSmtc {
    /// Always succeeds immediately because `deskpilot-core` is statically compiled into `deskpilot-host`.
    /// Starts the event-driven SMTC watcher (retrying if cold-start failed) and populates cache asynchronously.
    pub fn try_load() -> Option<Self> {
        ensure_watcher_started_async();
        spawn_async_smtc_refresh();
        Some(Self)
    }

    pub fn is_available(&self) -> bool {
        deskpilot_core::smtc_is_available()
    }

    /// Non-blocking (<0.01ms) cached SMTC snapshot; never stalls the UI thread on WinRT COM!
    /// Lazily retries watcher startup if cold-start failed and refreshes stale cache asynchronously.
    pub fn query_snapshot(&self) -> SmtcSnapshot {
        if !SMTC_WATCHER_STARTED.load(Ordering::Acquire) {
            ensure_watcher_started_async();
        }
        let snap = cache_lock()
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        let stale = LAST_REFRESH_AT
            .lock()
            .ok()
            .and_then(|g| *g)
            .is_none_or(|t| t.elapsed() >= Duration::from_millis(1800));
        if stale && (snap.is_playing || !SMTC_WATCHER_STARTED.load(Ordering::Acquire)) {
            spawn_async_smtc_refresh();
        }
        snap
    }

    /// Suspends/resumes the underlying WinRT SMTC watcher (called by Resource Governor on lock/fullscreen).
    pub fn set_suspended(&self, suspended: bool) {
        deskpilot_core::smtc_set_suspended(suspended);
        if !suspended {
            spawn_async_smtc_refresh();
        }
    }

    pub fn send_command(&self, cmd: i32) -> bool {
        deskpilot_core::smtc_send_command(cmd)
    }

    /// Reads all live `SysListView32` desktop icon coordinates & labels via pure-Rust `deskpilot-core`.
    pub fn read_desktop_icons(&self, listview_hwnd: HWND) -> Vec<DesktopIconPos> {
        if listview_hwnd.is_null() {
            return Vec::new();
        }
        deskpilot_core::read_desktop_icons(listview_hwnd as *mut core::ffi::c_void)
    }

    /// Repositions desktop `SysListView32` icons cleanly with collision-free staging.
    pub fn move_desktop_icons(&self, listview_hwnd: HWND, moves: &[(i32, i32, i32)]) -> usize {
        if listview_hwnd.is_null() || moves.is_empty() {
            return 0;
        }
        deskpilot_core::move_desktop_icons(listview_hwnd as *mut core::ffi::c_void, moves)
    }
}
