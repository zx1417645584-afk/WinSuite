//! Shared Win32 watchdog handles, non-blocking dedicated Win32 message-pump host,
//! GPU context/surface helpers, and memory telemetry used across Scene, Video, Web,
//! and Application wallpaper hosts.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use frame_desktop_host::{
    CursorSnapshot, DesktopHost, DesktopHostConfig, FullscreenPauseScope, MonitorInfo,
    MonitorWindowHandle, PausePolicy, PauseReason, SurfaceCompositionHint,
    evaluate_pause_states, sample_cursor_snapshot, sample_live_pause_signals,
};
use frame_render::{
    Dx12PresentationMode, GpuContext, GpuContextConfig, GpuPowerProfile, GraphicsBackendPreference,
    SceneMonitorSurface, wgpu,
};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, GetLastError, HANDLE, HWND, WAIT_OBJECT_0,
};
use windows_sys::Win32::System::ProcessStatus::{
    K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentThread, OpenProcess, PROCESS_SYNCHRONIZE, SetThreadPriority,
    THREAD_PRIORITY_ABOVE_NORMAL, WaitForSingleObject,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

const WM_PUMP_WAKE: u32 = WM_APP + 0x101;

/// RAII guard for 1 ms Windows multimedia timer resolution (`timeBeginPeriod(1)`),
/// eliminating 15.6 ms OS sleep quantization judder for smooth 60/120/144 FPS wallpaper pacing.
pub struct HighPrecisionTimerGuard {
    active: bool,
}

impl HighPrecisionTimerGuard {
    pub fn acquire() -> Self {
        #[link(name = "winmm")]
        unsafe extern "system" {
            fn timeBeginPeriod(uperiod: u32) -> u32;
        }
        // SAFETY: Requests 1 ms timer resolution; balanced unconditionally in `Drop`.
        let ok = unsafe { timeBeginPeriod(1) == 0 };
        Self { active: ok }
    }
}

impl Drop for HighPrecisionTimerGuard {
    fn drop(&mut self) {
        if self.active {
            #[link(name = "winmm")]
            unsafe extern "system" {
                fn timeEndPeriod(uperiod: u32) -> u32;
            }
            // SAFETY: Balances the matching `timeBeginPeriod(1)` call from `acquire()`.
            unsafe {
                let _ = timeEndPeriod(1);
            }
        }
    }
}

/// Sub-millisecond Win32 waitable timer using `CREATE_WAITABLE_TIMER_HIGH_RESOLUTION`
/// (Win10 1803+ / Win11), giving ~0.5ms sleep precision WITHOUT calling `timeBeginPeriod(1)`
/// (no global OS timer-tick power penalty). Falls back to a standard waitable timer on older OS.
pub struct HighResWaitTimer {
    handle: OwnedHandle,
    high_res: bool,
}

impl HighResWaitTimer {
    pub fn create() -> Option<Self> {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn CreateWaitableTimerExW(
                attrs: *const core::ffi::c_void,
                name: *const u16,
                flags: u32,
                desired_access: u32,
            ) -> HANDLE;
        }
        const CREATE_WAITABLE_TIMER_HIGH_RESOLUTION: u32 = 0x0000_0002;
        const TIMER_ALL_ACCESS: u32 = 0x001F_0003;
        unsafe {
            let h = CreateWaitableTimerExW(
                core::ptr::null(),
                core::ptr::null(),
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS,
            );
            if !h.is_null() {
                return Some(Self {
                    handle: OwnedHandle(h),
                    high_res: true,
                });
            }
            let h = CreateWaitableTimerExW(
                core::ptr::null(),
                core::ptr::null(),
                0,
                TIMER_ALL_ACCESS,
            );
            if !h.is_null() {
                return Some(Self {
                    handle: OwnedHandle(h),
                    high_res: false,
                });
            }
            None
        }
    }

    #[allow(dead_code)]
    pub fn is_high_resolution(&self) -> bool {
        self.high_res
    }

    /// Waits up to `dur` on this high-res timer while waking instantaneously if `watchdog`
    /// (stop event / parent PID exit) or `extra_wake_handle` (Win32 pump wakeup event) signals.
    pub fn wait_for(
        &self,
        dur: Duration,
        watchdog: Option<&WatchdogHandles>,
        extra_wake_handle: Option<HANDLE>,
    ) {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn SetWaitableTimer(
                timer: HANDLE,
                due_time: *const i64,
                period: i32,
                completion_routine: *const core::ffi::c_void,
                arg: *const core::ffi::c_void,
                resume: i32,
            ) -> i32;
            fn CancelWaitableTimer(timer: HANDLE) -> i32;
            fn WaitForMultipleObjects(
                count: u32,
                handles: *const HANDLE,
                wait_all: i32,
                timeout_ms: u32,
            ) -> u32;
        }
        if dur.is_zero() {
            return;
        }
        let rel_100ns = -((dur.as_nanos() / 100).clamp(1, i64::MAX as u128) as i64);
        let mut handles: [HANDLE; 4] = [core::ptr::null_mut(); 4];
        let mut count: u32 = 0;
        handles[count as usize] = self.handle.0;
        count += 1;
        if let Some(h) = extra_wake_handle
            && !h.is_null()
        {
            handles[count as usize] = h;
            count += 1;
        }
        if let Some(wd) = watchdog {
            if let Some(h) = wd.stop_handle() {
                handles[count as usize] = h;
                count += 1;
            }
            if let Some(h) = wd.parent_handle() {
                handles[count as usize] = h;
                count += 1;
            }
        }
        let timeout_ms = (dur.as_millis() as u32).saturating_add(250);
        unsafe {
            if SetWaitableTimer(
                self.handle.0,
                &rel_100ns,
                0,
                core::ptr::null(),
                core::ptr::null(),
                0,
            ) != 0
            {
                let res = WaitForMultipleObjects(count, handles.as_ptr(), 0, timeout_ms);
                if res != WAIT_OBJECT_0 {
                    let _ = CancelWaitableTimer(self.handle.0);
                }
            } else {
                std::thread::sleep(dur);
            }
        }
    }
}

/// Grace period before unloading GPU VRAM when paused by a borderless fullscreen window
/// (e.g. screenshot overlay, F11 browser, fullscreen media preview, or borderless game).
/// Rendering is already paused at 0% GPU; keeping the swapchain/textures warm for 30s ensures
/// brief overlays/screenshots NEVER destroy the wallpaper surface or make it disappear on close,
/// while sustained borderless fullscreen sessions still reclaim 100% of VRAM.
pub const BORDERLESS_VRAM_UNLOAD_DELAY_SECS: u64 = 30;

/// Grace period before unloading GPU VRAM when paused solely by an ordinary maximized desktop
/// application (e.g. browser/IDE). Rendering is already paused at 0% GPU; keeping the bundle warm
/// briefly enables instant (<16ms) resume when switching back to the desktop.
pub const MAXIMIZED_VRAM_UNLOAD_DELAY_SECS: u64 = 60;

/// Computes how long continuous all-monitor pause must last before unloading VRAM (`bundle = None`).
///
/// - True exclusive D3D fullscreen games (`ExclusiveFullscreen`) and locked sessions
///   (`SessionLocked`) release VRAM rapidly (`fullscreen_delay_sec`, default 2s).
/// - Borderless fullscreen windows (`BorderlessFullscreen`, which also includes transient
///   third-party screenshot/capture overlays and F11 previews) keep the GPU bundle warm for
///   `BORDERLESS_VRAM_UNLOAD_DELAY_SECS` (30s) at 0% GPU compute so closing a screenshot never
///   causes a multi-second wallpaper disappearance.
/// - Ordinary maximized desktop apps keep the GPU bundle warm for `MAXIMIZED_VRAM_UNLOAD_DELAY_SECS`
///   (60s) to avoid cold-reload jank on routine app <-> desktop switches.
pub fn effective_vram_unload_delay(
    pause_states: &HashMap<String, PauseReason>,
    fullscreen_delay_sec: u64,
) -> Duration {
    if pause_states
        .values()
        .any(|r| matches!(r, PauseReason::ExclusiveFullscreen | PauseReason::SessionLocked))
    {
        Duration::from_secs(fullscreen_delay_sec.max(1))
    } else if pause_states
        .values()
        .any(|r| matches!(r, PauseReason::BorderlessFullscreen))
    {
        Duration::from_secs(fullscreen_delay_sec.max(BORDERLESS_VRAM_UNLOAD_DELAY_SECS))
    } else {
        Duration::from_secs(fullscreen_delay_sec.max(MAXIMIZED_VRAM_UNLOAD_DELAY_SECS))
    }
}

/// Decides whether the GPU bundle should be unloaded right now (`bundle = None`) to reclaim VRAM.
///
/// Dropping the GPU bundle destroys the embedded `WallpaperWindow` swapchain/surface, which causes
/// the live wallpaper to visually disappear and cold-rebuild (1-5s interruption) whenever the user
/// switches from a fullscreen/maximized application or screenshot back to the desktop.
///
/// Therefore, destructive 0-VRAM unloading is ONLY permitted when the Windows session itself is
/// locked (`PauseReason::SessionLocked`, e.g. `Win+L`). For all interactive fullscreen and
/// maximized windows, rendering is already paused at 0.0% GPU / 0.0% CPU with working-set trim
/// while keeping the last presented swapchain frame warm and visible for instant (<16ms) resume.
pub fn should_unload_vram_now(
    free_vram_on_pause: bool,
    pause_states: &HashMap<String, PauseReason>,
    paused_elapsed: Duration,
    fullscreen_delay_sec: u64,
) -> bool {
    if !free_vram_on_pause || !all_monitors_paused(pause_states) {
        return false;
    }
    let session_locked = pause_states
        .values()
        .any(|r| matches!(r, PauseReason::SessionLocked));
    if !session_locked {
        return false;
    }
    paused_elapsed >= effective_vram_unload_delay(pause_states, fullscreen_delay_sec)
}

/// Immutable window/monitor snapshot published by the dedicated Win32 pump thread.
#[derive(Debug, Clone)]
pub struct HostWindowSnapshot {
    pub windows: Vec<MonitorWindowHandle>,
    pub monitors: Vec<MonitorInfo>,
    pub ignored_hwnds: HashSet<isize>,
    pub generation: u64,
}

struct PumpShared {
    snapshot: Mutex<Arc<HostWindowSnapshot>>,
    snapshot_generation: AtomicU64,
    pause_states: Mutex<Arc<HashMap<String, PauseReason>>>,
    pause_generation: AtomicU64,
    pause_eval_mu: Mutex<u64>,
    pause_eval_cv: Condvar,
    pause_eval_dirty: AtomicBool,
    wake_mu: Mutex<u64>,
    wake_cv: Condvar,
    wake_event: isize,
    shutdown: AtomicBool,
    quit_requested: AtomicBool,
    session_locked: AtomicBool,
    pause_dirty: AtomicBool,
    req_reveal: AtomicBool,
    req_enable_raw_mouse: AtomicBool,
    req_ensure_behind_icons: AtomicBool,
    raw_lbutton_downs: AtomicU32,
    raw_lbutton_ups: AtomicU32,
}

impl PumpShared {
    fn notify_pause_monitor(&self) {
        self.pause_eval_dirty.store(true, Ordering::Release);
        if let Ok(mut seq) = self.pause_eval_mu.lock() {
            *seq = seq.wrapping_add(1);
            self.pause_eval_cv.notify_all();
        }
    }

    fn notify_render_thread(&self) {
        if let Ok(mut seq) = self.wake_mu.lock() {
            *seq = seq.wrapping_add(1);
            self.wake_cv.notify_all();
        }
        if self.wake_event != 0 {
            #[link(name = "kernel32")]
            unsafe extern "system" {
                fn SetEvent(event: HANDLE) -> i32;
            }
            unsafe {
                let _ = SetEvent(self.wake_event as HANDLE);
            }
        }
    }
}

impl Drop for PumpShared {
    fn drop(&mut self) {
        if self.wake_event != 0 {
            unsafe {
                CloseHandle(self.wake_event as HANDLE);
            }
            self.wake_event = 0;
        }
    }
}

/// Dedicated Win32 message-pump owner for [`DesktopHost`].
///
/// Because embedded wallpaper windows are cross-process `SetParent` children of `explorer.exe`'s
/// `WorkerW` / `Progman`, Windows synchronously attaches their thread input queue to `explorer.exe`.
/// Running `DesktopHost` on its own strictly non-blocking message-pump thread guarantees that GPU
/// initialization, shader compilation, `.pkg`/video/image loading, 0-VRAM rebuilds, and DWM pause
/// queries on the render thread NEVER stall `explorer.exe` or freeze desktop input.
pub struct ThreadedDesktopHost {
    shared: Arc<PumpShared>,
    observer_hwnd: isize,
    pause_policy: PausePolicy,
    pause_thread: Option<JoinHandle<()>>,
    pump_thread: Option<JoinHandle<()>>,
}

impl ThreadedDesktopHost {
    pub fn spawn(host_cfg: DesktopHostConfig) -> Result<Self, String> {
        let pause_policy = host_cfg.pause_policy.clone();
        let synthetic_host = host_cfg.synthetic_host;
        let (init_tx, init_rx) = mpsc::sync_channel::<Result<(isize, Arc<PumpShared>), String>>(1);

        let pump_thread = thread::Builder::new()
            .name("dp-wp-win32-pump".to_string())
            .spawn(move || {
                // Keep the cross-process message-pump thread responsive even if the render worker
                // lowers the process priority class to BELOW_NORMAL_PRIORITY_CLASS.
                unsafe {
                    let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
                }

                let mut host = match DesktopHost::new(host_cfg) {
                    Ok(h) => h,
                    Err(e) => {
                        let _ = init_tx.send(Err(e.to_string()));
                        return;
                    }
                };

                let windows = host.window_handles();
                let monitors: Vec<MonitorInfo> =
                    windows.iter().map(|w| w.monitor().clone()).collect();
                let initial_snap = Arc::new(HostWindowSnapshot {
                    windows,
                    monitors,
                    ignored_hwnds: host.ignored_pause_hwnds(),
                    generation: 1,
                });
                let wake_event = {
                    #[link(name = "kernel32")]
                    unsafe extern "system" {
                        fn CreateEventW(
                            attrs: *const core::ffi::c_void,
                            manual_reset: i32,
                            initial_state: i32,
                            name: *const u16,
                        ) -> HANDLE;
                    }
                    unsafe {
                        CreateEventW(core::ptr::null(), 0, 0, core::ptr::null()) as isize
                    }
                };
                let shared = Arc::new(PumpShared {
                    snapshot: Mutex::new(initial_snap),
                    snapshot_generation: AtomicU64::new(1),
                    pause_states: Mutex::new(Arc::new(HashMap::new())),
                    pause_generation: AtomicU64::new(0),
                    pause_eval_mu: Mutex::new(0),
                    pause_eval_cv: Condvar::new(),
                    pause_eval_dirty: AtomicBool::new(false),
                    wake_mu: Mutex::new(0),
                    wake_cv: Condvar::new(),
                    wake_event,
                    shutdown: AtomicBool::new(false),
                    quit_requested: AtomicBool::new(false),
                    session_locked: AtomicBool::new(host.is_session_locked()),
                    pause_dirty: AtomicBool::new(true),
                    req_reveal: AtomicBool::new(false),
                    req_enable_raw_mouse: AtomicBool::new(false),
                    req_ensure_behind_icons: AtomicBool::new(false),
                    raw_lbutton_downs: AtomicU32::new(0),
                    raw_lbutton_ups: AtomicU32::new(0),
                });
                let observer_hwnd = host.observer_hwnd_isize();

                if init_tx.send(Ok((observer_hwnd, Arc::clone(&shared)))).is_err() {
                    return;
                }

                let mut generation = 1u64;
                while !shared.shutdown.load(Ordering::Acquire) {
                    match host.poll_window_events_only() {
                        Ok(ev) => {
                            shared
                                .session_locked
                                .store(host.is_session_locked(), Ordering::Release);
                            let (downs, ups) = host.take_raw_left_button_events();
                            if downs > 0 {
                                shared.raw_lbutton_downs.fetch_add(downs, Ordering::AcqRel);
                            }
                            if ups > 0 {
                                shared.raw_lbutton_ups.fetch_add(ups, Ordering::AcqRel);
                            }

                            let mut should_wake = false;
                            if ev.quit_requested {
                                shared.quit_requested.store(true, Ordering::Release);
                                shared.notify_render_thread();
                                break;
                            }
                            if ev.topology_changed || ev.explorer_reattached {
                                generation = generation.wrapping_add(1);
                                let new_wins = host.window_handles();
                                let new_mons: Vec<MonitorInfo> =
                                    new_wins.iter().map(|w| w.monitor().clone()).collect();
                                let new_snap = Arc::new(HostWindowSnapshot {
                                    windows: new_wins,
                                    monitors: new_mons,
                                    ignored_hwnds: host.ignored_pause_hwnds(),
                                    generation,
                                });
                                if let Ok(mut guard) = shared.snapshot.lock() {
                                    *guard = new_snap;
                                }
                                shared.snapshot_generation.store(generation, Ordering::Release);
                                shared.pause_dirty.store(true, Ordering::Release);
                                shared.notify_pause_monitor();
                                should_wake = true;
                            }
                            if ev.pause_signals_dirty {
                                shared.pause_dirty.store(true, Ordering::Release);
                                shared.notify_pause_monitor();
                            }
                            if should_wake {
                                shared.notify_render_thread();
                            }
                        }
                        Err(_) => {
                            shared.quit_requested.store(true, Ordering::Release);
                            shared.notify_render_thread();
                            break;
                        }
                    }

                    if shared.req_reveal.swap(false, Ordering::AcqRel) {
                        host.reveal_windows();
                    }
                    if shared.req_enable_raw_mouse.swap(false, Ordering::AcqRel) {
                        let _ = host.enable_raw_mouse_input_now();
                    }
                    if shared.req_ensure_behind_icons.swap(false, Ordering::AcqRel) {
                        host.ensure_behind_icons();
                    }
                    if shared.shutdown.load(Ordering::Acquire) {
                        break;
                    }

                    // Pure kernel wait — wakes in <0.1ms on any Explorer/Win32/WinEvent/WM_PUMP_WAKE.
                    host.wait_for_events(250);
                }

                // `host` drops here on the exact thread that created all HWNDs (`DestroyWindow`).
                drop(host);
            })
            .map_err(|e| format!("failed to spawn Win32 wallpaper pump thread: {e}"))?;

        let (observer_hwnd, shared) = init_rx
            .recv()
            .map_err(|_| "Win32 wallpaper pump thread exited before initialization".to_string())??;

        // Populate initial pause snapshot once before the render loop starts.
        {
            let init_snap = shared
                .snapshot
                .lock()
                .map(|g| Arc::clone(&g))
                .unwrap_or_else(|e| Arc::clone(&e.into_inner()));
            let locked = shared.session_locked.load(Ordering::Acquire);
            let query_fg_exe = !pause_policy.app_rules.is_empty();
            let signals =
                sample_live_pause_signals(locked, &init_snap.ignored_hwnds, query_fg_exe);
            let initial_states: HashMap<String, PauseReason> =
                evaluate_pause_states(&init_snap.monitors, &signals, &pause_policy)
                    .into_iter()
                    .collect();
            if let Ok(mut guard) = shared.pause_states.lock() {
                *guard = Arc::new(initial_states);
            }
            shared.pause_generation.store(1, Ordering::Release);
        }

        // Dedicated background pause monitor thread: runs SHQueryUserNotificationState,
        // EnumWindows, and DwmGetWindowAttribute OFF both the Win32 pump thread and the
        // frame-paced render thread (woken in <1ms by WinEvent or every 500ms).
        let shared_bg = Arc::clone(&shared);
        let policy_bg = pause_policy.clone();
        let pause_thread = thread::Builder::new()
            .name("dp-wp-pause-mon".to_string())
            .spawn(move || {
                const PAUSE_POLL_INTERVAL: Duration = Duration::from_millis(500);
                while !shared_bg.shutdown.load(Ordering::Acquire) {
                    if let Ok(guard) = shared_bg.pause_eval_mu.lock() {
                        if !shared_bg.shutdown.load(Ordering::Acquire)
                            && !shared_bg.pause_eval_dirty.load(Ordering::Acquire)
                        {
                            let _ = shared_bg
                                .pause_eval_cv
                                .wait_timeout(guard, PAUSE_POLL_INTERVAL);
                        }
                    }
                    if shared_bg.shutdown.load(Ordering::Acquire) {
                        break;
                    }
                    shared_bg.pause_eval_dirty.store(false, Ordering::Release);

                    let snap = shared_bg
                        .snapshot
                        .lock()
                        .map(|g| Arc::clone(&g))
                        .unwrap_or_else(|e| Arc::clone(&e.into_inner()));
                    let locked = shared_bg.session_locked.load(Ordering::Acquire);
                    let query_fg_exe = !policy_bg.app_rules.is_empty();
                    let signals =
                        sample_live_pause_signals(locked, &snap.ignored_hwnds, query_fg_exe);
                    let new_states: HashMap<String, PauseReason> =
                        evaluate_pause_states(&snap.monitors, &signals, &policy_bg)
                            .into_iter()
                            .collect();

                    let mut changed = false;
                    if let Ok(mut guard) = shared_bg.pause_states.lock() {
                        if **guard != new_states {
                            *guard = Arc::new(new_states);
                            changed = true;
                        }
                    }
                    if changed {
                        shared_bg.pause_generation.fetch_add(1, Ordering::AcqRel);
                        shared_bg.pause_dirty.store(true, Ordering::Release);
                        shared_bg.notify_render_thread();
                    }

                    if !synthetic_host && observer_hwnd != 0 {
                        shared_bg
                            .req_ensure_behind_icons
                            .store(true, Ordering::Release);
                        unsafe {
                            let _ = PostMessageW(observer_hwnd as HWND, WM_PUMP_WAKE, 0, 0);
                        }
                    }
                }
            })
            .map_err(|e| format!("failed to spawn wallpaper pause monitor thread: {e}"))?;

        Ok(Self {
            shared,
            observer_hwnd,
            pause_policy,
            pause_thread: Some(pause_thread),
            pump_thread: Some(pump_thread),
        })
    }

    fn wake_pump_thread(&self) {
        if self.observer_hwnd != 0 {
            unsafe {
                let _ = PostMessageW(self.observer_hwnd as HWND, WM_PUMP_WAKE, 0, 0);
            }
        }
    }

    pub fn snapshot(&self) -> Arc<HostWindowSnapshot> {
        self.shared
            .snapshot
            .lock()
            .map(|g| Arc::clone(&g))
            .unwrap_or_else(|e| Arc::clone(&e.into_inner()))
    }

    pub fn is_quit_requested(&self) -> bool {
        self.shared.quit_requested.load(Ordering::Acquire)
    }

    pub fn take_pause_dirty(&self) -> bool {
        self.shared.pause_dirty.swap(false, Ordering::AcqRel)
    }

    pub fn reveal_windows(&self) {
        self.shared.req_reveal.store(true, Ordering::Release);
        self.wake_pump_thread();
    }

    pub fn enable_raw_mouse_input_now(&self) {
        self.shared.req_enable_raw_mouse.store(true, Ordering::Release);
        self.wake_pump_thread();
    }

    pub fn ensure_behind_icons(&self) {
        self.shared
            .req_ensure_behind_icons
            .store(true, Ordering::Release);
        self.wake_pump_thread();
    }

    pub fn take_raw_left_button_events(&self) -> (u32, u32) {
        let downs = self.shared.raw_lbutton_downs.swap(0, Ordering::AcqRel);
        let ups = self.shared.raw_lbutton_ups.swap(0, Ordering::AcqRel);
        (downs, ups)
    }

    /// Returns the latest background-evaluated per-monitor pause states and its generation counter
    /// without invoking any DWM / `EnumWindows` / `SHQueryUserNotificationState` calls on the
    /// render thread.
    pub fn cached_pause_states(&self) -> (u64, Arc<HashMap<String, PauseReason>>) {
        let pause_gen = self.shared.pause_generation.load(Ordering::Acquire);
        let states = self
            .shared
            .pause_states
            .lock()
            .map(|g| Arc::clone(&g))
            .unwrap_or_else(|e| Arc::clone(&e.into_inner()));
        (pause_gen, states)
    }

    /// Lock-free check for updated background pause states; only acquires the mutex when the
    /// background pause monitor thread has published a new generation.
    pub fn poll_pause_states_if_changed(
        &self,
        last_gen: &mut u64,
    ) -> Option<Arc<HashMap<String, PauseReason>>> {
        let pause_gen = self.shared.pause_generation.load(Ordering::Acquire);
        if pause_gen == *last_gen {
            return None;
        }
        *last_gen = pause_gen;
        Some(
            self.shared
                .pause_states
                .lock()
                .map(|g| Arc::clone(&g))
                .unwrap_or_else(|e| Arc::clone(&e.into_inner())),
        )
    }

    /// Returns `true` if a new pause-state generation, monitor-topology snapshot, or quit signal
    /// has arrived since `(seen_pause_gen, seen_snap_gen)`.
    pub fn has_pending_wake_since(&self, seen_pause_gen: u64, seen_snap_gen: u64) -> bool {
        self.shared.pause_generation.load(Ordering::Acquire) != seen_pause_gen
            || self.shared.snapshot_generation.load(Ordering::Acquire) != seen_snap_gen
            || self.shared.quit_requested.load(Ordering::Acquire)
    }

    /// Sleeps the render thread until either `timeout` elapses OR the background pause monitor /
    /// Win32 pump thread publishes a newer `(pause_gen, snap_gen)` or quit signal.
    pub fn wait_for_wake_since(
        &self,
        timeout: Duration,
        seen_pause_gen: u64,
        seen_snap_gen: u64,
    ) {
        if self.has_pending_wake_since(seen_pause_gen, seen_snap_gen) {
            return;
        }
        if let Ok(guard) = self.shared.wake_mu.lock() {
            if self.has_pending_wake_since(seen_pause_gen, seen_snap_gen) {
                return;
            }
            let _ = self.shared.wake_cv.wait_timeout(guard, timeout);
        }
    }

    /// Evaluates per-monitor pause states on the caller's render thread (off the Win32 pump thread).
    #[allow(dead_code)]
    pub fn evaluate_pause_states(
        &self,
        snap: &HostWindowSnapshot,
    ) -> HashMap<String, PauseReason> {
        let locked = self.shared.session_locked.load(Ordering::Acquire);
        let query_fg_exe = !self.pause_policy.app_rules.is_empty();
        let signals = sample_live_pause_signals(locked, &snap.ignored_hwnds, query_fg_exe);
        evaluate_pause_states(&snap.monitors, &signals, &self.pause_policy)
            .into_iter()
            .collect()
    }

    pub fn sample_cursor_now(&self, snap: &HostWindowSnapshot) -> Option<CursorSnapshot> {
        sample_cursor_snapshot(&snap.monitors)
    }

    pub fn has_pending_wake(&self) -> bool {
        self.shared.pause_dirty.load(Ordering::Acquire)
            || self.shared.quit_requested.load(Ordering::Acquire)
    }

    pub fn wake_event_handle(&self) -> Option<HANDLE> {
        (self.shared.wake_event != 0).then_some(self.shared.wake_event as HANDLE)
    }

    /// Sleeps the render thread until either `timeout` elapses OR the Win32 pump thread delivers a
    /// foreground/minimize/power/topology/quit wakeup (<1ms latency on desktop switch).
    pub fn wait_for_wake(&self, timeout: Duration) {
        if self.shared.pause_dirty.load(Ordering::Acquire)
            || self.shared.quit_requested.load(Ordering::Acquire)
        {
            return;
        }
        if let Ok(guard) = self.shared.wake_mu.lock() {
            if self.shared.pause_dirty.load(Ordering::Acquire)
                || self.shared.quit_requested.load(Ordering::Acquire)
            {
                return;
            }
            let _ = self.shared.wake_cv.wait_timeout(guard, timeout);
        }
    }
}

impl Drop for ThreadedDesktopHost {
    fn drop(&mut self) {
        self.shared.shutdown.store(true, Ordering::Release);
        self.shared.notify_pause_monitor();
        if let Some(handle) = self.pause_thread.take() {
            let _ = handle.join();
        }
        self.wake_pump_thread();
        if let Some(handle) = self.pump_thread.take() {
            let _ = handle.join();
        }
    }
}

pub fn all_monitors_paused(pause_states: &HashMap<String, PauseReason>) -> bool {
    !pause_states.is_empty() && pause_states.values().all(|r| r.is_paused())
}

#[derive(Debug, Clone, Copy, Default)]
pub struct ProcessMemoryMb {
    pub working_set_mb: f64,
    pub private_mb: f64,
}

pub fn query_current_process_memory_mb() -> ProcessMemoryMb {
    // SAFETY: `K32GetProcessMemoryInfo` writes into our valid `PROCESS_MEMORY_COUNTERS_EX` struct.
    unsafe {
        let mut pmc: PROCESS_MEMORY_COUNTERS_EX = core::mem::zeroed();
        pmc.cb = core::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        let ok = K32GetProcessMemoryInfo(
            GetCurrentProcess(),
            (&mut pmc as *mut PROCESS_MEMORY_COUNTERS_EX).cast(),
            pmc.cb,
        );
        if ok != 0 {
            ProcessMemoryMb {
                working_set_mb: pmc.WorkingSetSize as f64 / (1024.0 * 1024.0),
                private_mb: pmc.PrivateUsage as f64 / (1024.0 * 1024.0),
            }
        } else {
            ProcessMemoryMb::default()
        }
    }
}

pub fn to_wide_z(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

pub struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Valid Win32 handle opened by `OpenProcess` or `OpenEventW`.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

pub struct WatchdogHandles {
    parent: Option<OwnedHandle>,
    parent_already_dead: bool,
    stop: Option<OwnedHandle>,
    start: Instant,
    max_duration: Option<Duration>,
}

impl WatchdogHandles {
    pub fn open(parent_pid: u32, stop_event: Option<&str>, max_seconds: Option<u64>) -> Self {
        let mut parent_already_dead = false;
        let parent = if parent_pid != 0 {
            // SAFETY: Opening parent PID with `PROCESS_SYNCHRONIZE` to detect parent exit.
            let h = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, parent_pid) };
            if h.is_null() {
                // If OpenProcess failed for any reason other than access denied (e.g. ERROR_INVALID_PARAMETER),
                // the parent PID has already exited before we finished starting up — never stay alive as an orphan!
                let err = unsafe { GetLastError() };
                if err != ERROR_ACCESS_DENIED {
                    parent_already_dead = true;
                }
                None
            } else {
                Some(OwnedHandle(h))
            }
        } else {
            None
        };
        let stop = stop_event.and_then(|name| {
            #[link(name = "kernel32")]
            unsafe extern "system" {
                fn CreateEventW(
                    event_attributes: *const core::ffi::c_void,
                    manual_reset: i32,
                    initial_state: i32,
                    name: *const u16,
                ) -> HANDLE;
            }
            let w = to_wide_z(name);
            // SAFETY: Create or open the named manual-reset Win32 stop event so it stays
            // alive as long as any wallpaper process runs and can always be signaled via `SetEvent`.
            let h = unsafe { CreateEventW(core::ptr::null(), 1, 0, w.as_ptr()) };
            if h.is_null() { None } else { Some(OwnedHandle(h)) }
        });
        Self {
            parent,
            parent_already_dead,
            stop,
            start: Instant::now(),
            max_duration: max_seconds.map(Duration::from_secs),
        }
    }

    pub fn should_stop(&self) -> bool {
        if self.parent_already_dead
            || is_signaled(self.parent.as_ref())
            || is_signaled(self.stop.as_ref())
        {
            return true;
        }
        self.max_duration
            .is_some_and(|limit| self.start.elapsed() >= limit)
    }

    pub fn elapsed_secs(&self) -> f64 {
        self.start.elapsed().as_secs_f64()
    }

    pub fn stop_handle(&self) -> Option<HANDLE> {
        self.stop.as_ref().map(|h| h.0).filter(|h| !h.is_null())
    }

    pub fn parent_handle(&self) -> Option<HANDLE> {
        self.parent.as_ref().map(|h| h.0).filter(|h| !h.is_null())
    }
}

fn is_signaled(h: Option<&OwnedHandle>) -> bool {
    let Some(handle) = h else {
        return false;
    };
    if handle.0.is_null() {
        return false;
    }
    // SAFETY: Valid Win32 wait handle queried non-blockingly with timeout 0.
    unsafe { WaitForSingleObject(handle.0, 0) == WAIT_OBJECT_0 }
}

pub fn resolve_graphics_backend(flag: Option<&str>) -> Result<GraphicsBackendPreference, String> {
    match flag.map(str::to_ascii_lowercase).as_deref() {
        None | Some("auto") => Ok(GraphicsBackendPreference::Dx12WithVulkanFallback),
        Some("dx12") => Ok(GraphicsBackendPreference::Dx12),
        Some("vulkan" | "vk") => Ok(GraphicsBackendPreference::Vulkan),
        Some(other) => Err(format!("unsupported --backend `{other}` (use auto|dx12|vulkan)")),
    }
}

pub fn resolve_dx12_presentation(flag: Option<&str>) -> Result<Dx12PresentationMode, String> {
    match flag.map(str::to_ascii_lowercase).as_deref() {
        None | Some("auto" | "dcomp" | "directcomp") => {
            Ok(Dx12PresentationMode::DirectCompositionVisual)
        }
        Some("hwnd") => Ok(Dx12PresentationMode::HwndSwapchain),
        Some("blt") => Ok(Dx12PresentationMode::BltSwapchain),
        Some(other) => Err(format!(
            "unsupported --presentation `{other}` (use auto|dcomp|hwnd|blt)"
        )),
    }
}

pub fn make_gpu_config(
    backend_flag: Option<&str>,
    presentation_flag: Option<&str>,
    high_perf_gpu: bool,
) -> Result<(GpuContextConfig, SurfaceCompositionHint), String> {
    let backend = resolve_graphics_backend(backend_flag)?;
    let dx12_presentation = resolve_dx12_presentation(presentation_flag)?;
    let explicit_hwnd_or_vulkan = matches!(
        presentation_flag.map(str::to_ascii_lowercase).as_deref(),
        Some("hwnd" | "blt")
    ) || backend == GraphicsBackendPreference::Vulkan;
    let composition_hint = if explicit_hwnd_or_vulkan {
        SurfaceCompositionHint::LayeredChild
    } else {
        SurfaceCompositionHint::DirectCompositionChild
    };
    let gpu_cfg = GpuContextConfig {
        backend,
        dx12_presentation,
        power_profile: if high_perf_gpu {
            GpuPowerProfile::HighPerformance
        } else {
            GpuPowerProfile::LowPower
        },
        allow_software_fallback: true,
    };
    Ok((gpu_cfg, composition_hint))
}

pub fn make_pause_policy(pause_occluded: bool, synthetic_host: bool) -> PausePolicy {
    if !pause_occluded || synthetic_host {
        PausePolicy::disabled()
    } else {
        let mut p = PausePolicy::default();
        p.fullscreen_scope = FullscreenPauseScope::PerMonitor;
        p
    }
}

/// Creates an offscreen [`GpuContext`] using strict sequential DX12 -> Vulkan fallback.
///
/// Never passes `Backends::DX12 | Backends::VULKAN` simultaneously to `wgpu::Instance::new`:
/// probing Vulkan eagerly loads NVIDIA's `nvoglv64.dll` + `nvgpucomp64.dll` ICDs, which stay
/// pinned in-process (~120-180 MB Commit + ~40-50 MB VRAM) even after the GPU context is dropped.
pub fn build_offscreen_gpu(gpu_cfg: GpuContextConfig) -> Result<GpuContext, String> {
    if gpu_cfg.backend == GraphicsBackendPreference::Dx12WithVulkanFallback {
        let dx12_cfg = GpuContextConfig {
            backend: GraphicsBackendPreference::Dx12,
            ..gpu_cfg
        };
        let instance = GpuContext::create_instance(dx12_cfg);
        match GpuContext::new(instance, None, dx12_cfg) {
            Ok(gpu) => return Ok(gpu),
            Err(dx12_err) => {
                let vk_cfg = GpuContextConfig {
                    backend: GraphicsBackendPreference::Vulkan,
                    ..gpu_cfg
                };
                let vk_instance = GpuContext::create_instance(vk_cfg);
                return GpuContext::new(vk_instance, None, vk_cfg)
                    .map_err(|vk_err| format!("DX12 failed ({dx12_err}); Vulkan fallback failed ({vk_err})"));
            }
        }
    }
    let instance = GpuContext::create_instance(gpu_cfg);
    GpuContext::new(instance, None, gpu_cfg).map_err(|e| e.to_string())
}

pub fn build_gpu_and_surfaces(
    windows: &[MonitorWindowHandle],
    gpu_cfg: GpuContextConfig,
) -> Result<(GpuContext, HashMap<String, SceneMonitorSurface>, wgpu::TextureFormat, u32, u32), String> {
    if gpu_cfg.backend == GraphicsBackendPreference::Dx12WithVulkanFallback {
        let dx12_cfg = GpuContextConfig {
            backend: GraphicsBackendPreference::Dx12,
            ..gpu_cfg
        };
        match build_gpu_and_surfaces_single_backend(windows, dx12_cfg) {
            Ok(res) => return Ok(res),
            Err(dx12_err) => {
                let vk_cfg = GpuContextConfig {
                    backend: GraphicsBackendPreference::Vulkan,
                    ..gpu_cfg
                };
                return build_gpu_and_surfaces_single_backend(windows, vk_cfg).map_err(|vk_err| {
                    format!("DX12 failed ({dx12_err}); Vulkan fallback failed ({vk_err})")
                });
            }
        }
    }
    build_gpu_and_surfaces_single_backend(windows, gpu_cfg)
}

fn build_gpu_and_surfaces_single_backend(
    windows: &[MonitorWindowHandle],
    gpu_cfg: GpuContextConfig,
) -> Result<(GpuContext, HashMap<String, SceneMonitorSurface>, wgpu::TextureFormat, u32, u32), String> {
    let first_win = windows
        .first()
        .ok_or_else(|| "no wallpaper monitor windows created".to_string())?;
    let first_dev = first_win.monitor().device_name.clone();
    let first_w = first_win.monitor().bounds.width().max(1);
    let first_h = first_win.monitor().bounds.height().max(1);

    let instance = GpuContext::create_instance(gpu_cfg);
    let use_blt = gpu_cfg.dx12_presentation == Dx12PresentationMode::BltSwapchain;
    let mut surfaces = HashMap::new();

    let (gpu, first_ms) = if use_blt {
        let gpu = GpuContext::new(instance, None, gpu_cfg).map_err(|e| e.to_string())?;
        let ms = SceneMonitorSurface::new_d3d11_blt(&gpu, first_win.hwnd_isize(), first_w, first_h)
            .map_err(|e| e.to_string())?;
        (gpu, ms)
    } else {
        // SAFETY: Caller drops all `surfaces` BEFORE dropping `ThreadedDesktopHost`.
        let surf = unsafe { GpuContext::create_surface_for_window(&instance, first_win) }
            .map_err(|e| e.to_string())?;
        let gpu = GpuContext::new(instance, Some(&surf), gpu_cfg).map_err(|e| e.to_string())?;
        let ms = SceneMonitorSurface::new(&gpu, surf, first_w, first_h)
            .map_err(|e| e.to_string())?;
        (gpu, ms)
    };
    let target_format = first_ms.format();
    surfaces.insert(first_dev, first_ms);

    let mut max_w = first_w;
    let mut max_h = first_h;
    for win in windows.iter().skip(1) {
        let dev = win.monitor().device_name.clone();
        let mw = win.monitor().bounds.width().max(1);
        let mh = win.monitor().bounds.height().max(1);
        max_w = max_w.max(mw);
        max_h = max_h.max(mh);
        let ms = if use_blt {
            SceneMonitorSurface::new_d3d11_blt(&gpu, win.hwnd_isize(), mw, mh)
                .map_err(|e| e.to_string())?
        } else {
            // SAFETY: Caller drops all `surfaces` BEFORE dropping `ThreadedDesktopHost`.
            let surf = unsafe { GpuContext::create_surface_for_window(gpu.instance(), win) }
                .map_err(|e| e.to_string())?;
            SceneMonitorSurface::new(&gpu, surf, mw, mh).map_err(|e| e.to_string())?
        };
        surfaces.insert(dev, ms);
    }

    Ok((gpu, surfaces, target_format, max_w, max_h))
}

pub fn sync_monitor_surfaces(
    gpu: &GpuContext,
    surfaces: &mut HashMap<String, SceneMonitorSurface>,
    windows: &[MonitorWindowHandle],
) -> Result<(), String> {
    let active: HashMap<&str, (u32, u32)> = windows
        .iter()
        .map(|w| {
            (
                w.monitor().device_name.as_str(),
                (w.monitor().bounds.width(), w.monitor().bounds.height()),
            )
        })
        .collect();
    surfaces.retain(|name, _| active.contains_key(name.as_str()));

    let use_blt = gpu.summary().dx12_presentation == Dx12PresentationMode::BltSwapchain;
    for win in windows {
        let name = win.monitor().device_name.as_str();
        let w = win.monitor().bounds.width().max(1);
        let h = win.monitor().bounds.height().max(1);
        if let Some(ms) = surfaces.get_mut(name) {
            ms.resize(gpu, w, h);
        } else {
            let ms = if use_blt {
                SceneMonitorSurface::new_d3d11_blt(gpu, win.hwnd_isize(), w, h)
                    .map_err(|e| e.to_string())?
            } else {
                // SAFETY: Caller drops all `surfaces` BEFORE dropping `ThreadedDesktopHost`.
                let surf = unsafe { GpuContext::create_surface_for_window(gpu.instance(), win) }
                    .map_err(|e| e.to_string())?;
                SceneMonitorSurface::new(gpu, surf, w, h).map_err(|e| e.to_string())?
            };
            surfaces.insert(name.to_string(), ms);
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Cross-Process Live Wallpaper -> Liquid Glass SHM Bridge (Zero-WGC, Seqlock)
// ---------------------------------------------------------------------------

pub const LIVE_WP_SHM_NAME: &str = "Local\\DeskPilot_LiveWallpaperFrame_V2";
pub const LIVE_WP_SHM_MAGIC: u32 = 0x4450_5746; // "DPWF"
pub const LIVE_WP_SHM_VERSION: u32 = 1;
pub const LIVE_WP_SHM_DEFAULT_MAX_W: u32 = 1280;
pub const LIVE_WP_SHM_DEFAULT_MAX_H: u32 = 720;
pub const LIVE_WP_SHM_MIN_W: u32 = 320;
pub const LIVE_WP_SHM_MAX_W: u32 = 1920;
pub const LIVE_WP_SHM_MIN_H: u32 = 180;
pub const LIVE_WP_SHM_MAX_H: u32 = 1080;
pub const LIVE_WP_SHM_HEADER_BYTES: usize = 64;

/// Clamps `--glass-max-size` dimensions into the shared contract bounds (`320..=1920` x `180..=1080`).
pub fn clamp_glass_max_size(w: u32, h: u32) -> (u32, u32) {
    (
        w.clamp(LIVE_WP_SHM_MIN_W, LIVE_WP_SHM_MAX_W),
        h.clamp(LIVE_WP_SHM_MIN_H, LIVE_WP_SHM_MAX_H),
    )
}

/// Parses `--glass-max-size <W>x<H>` and clamps into `320..=1920` x `180..=1080`.
pub fn parse_glass_max_size_arg(s: &str) -> Option<(u32, u32)> {
    let (w, h) = s.split_once('x').or_else(|| s.split_once('X'))?;
    let w = w.trim().parse::<u32>().ok()?;
    let h = h.trim().parse::<u32>().ok()?;
    if w == 0 || h == 0 {
        return None;
    }
    Some(clamp_glass_max_size(w, h))
}

/// Shrinks `(w, h)` proportionally when needed so `64 + w * h * 4 <= total_bytes` strictly holds.
fn fit_dims_to_shm_bytes(w: u32, h: u32, total_bytes: usize) -> (u32, u32) {
    let max_px_bytes = total_bytes.saturating_sub(LIVE_WP_SHM_HEADER_BYTES);
    let mut dst_w = w.max(64);
    let mut dst_h = h.max(64);
    let cur_bytes = (dst_w as usize).saturating_mul(dst_h as usize).saturating_mul(4);
    if cur_bytes > max_px_bytes && cur_bytes > 0 {
        let shrink = (max_px_bytes as f64 / cur_bytes as f64).sqrt();
        dst_w = ((dst_w as f64 * shrink).floor() as u32).clamp(64, dst_w);
        dst_h = ((dst_h as f64 * shrink).floor() as u32).clamp(64, dst_h);
        while (dst_w as usize).saturating_mul(dst_h as usize).saturating_mul(4) > max_px_bytes
            && (dst_w > 64 || dst_h > 64)
        {
            if dst_w >= dst_h && dst_w > 64 {
                dst_w -= 1;
            } else if dst_h > 64 {
                dst_h -= 1;
            } else {
                break;
            }
        }
    }
    (dst_w, dst_h)
}

#[repr(C)]
struct LiveWpShmHeader {
    magic: u32,
    version: u32,
    seq: std::sync::atomic::AtomicU64,
    width: i32,
    height: i32,
    origin_x: i32,
    origin_y: i32,
    coverage_w: i32,
    coverage_h: i32,
    pid: u32,
    reserved: [u32; 5],
}

/// Lock-free seqlock publisher writing downsampled BGRA wallpaper frames to named shared memory
/// (`Local\DeskPilot_LiveWallpaperFrame_V2`) so `deskpilot-host` Liquid Glass refracts live
/// Scene / Image / Video wallpapers directly without WGC `WS_CHILD` failures.
pub struct LiveWallpaperShmPublisher {
    mapping: HANDLE,
    view: *mut u8,
    max_w: u32,
    max_h: u32,
    total_bytes: usize,
    last_publish: Option<Instant>,
    interval: Duration,
    scratch_bgra: Vec<u8>,
}

unsafe impl Send for LiveWallpaperShmPublisher {}

impl LiveWallpaperShmPublisher {
    #[allow(dead_code)]
    pub fn open_or_create(interval: Duration) -> Option<Self> {
        Self::create_with_max_dims(interval, LIVE_WP_SHM_DEFAULT_MAX_W, LIVE_WP_SHM_DEFAULT_MAX_H)
    }

    pub fn create_with_max_dims(interval: Duration, max_w: u32, max_h: u32) -> Option<Self> {
        #[repr(C)]
        struct MemoryBasicInformation {
            base_address: *mut core::ffi::c_void,
            allocation_base: *mut core::ffi::c_void,
            allocation_protect: u32,
            #[cfg(target_pointer_width = "64")]
            partition_id: u16,
            #[cfg(target_pointer_width = "64")]
            _pad0: u16,
            region_size: usize,
            state: u32,
            protect: u32,
            ty: u32,
            #[cfg(target_pointer_width = "64")]
            _pad1: u32,
        }
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn CreateFileMappingW(
                hfile: HANDLE,
                attrs: *const core::ffi::c_void,
                protect: u32,
                max_hi: u32,
                max_lo: u32,
                name: *const u16,
            ) -> HANDLE;
            fn MapViewOfFile(
                hmap: HANDLE,
                access: u32,
                off_hi: u32,
                off_lo: u32,
                bytes: usize,
            ) -> *mut core::ffi::c_void;
            fn UnmapViewOfFile(base: *const core::ffi::c_void) -> i32;
            fn VirtualQuery(
                address: *const core::ffi::c_void,
                buffer: *mut MemoryBasicInformation,
                length: usize,
            ) -> usize;
        }
        const INVALID_HANDLE_VALUE: HANDLE = (-1isize) as HANDLE;
        const PAGE_READWRITE: u32 = 0x04;
        const FILE_MAP_WRITE: u32 = 0x0002;
        let (max_w, max_h) = clamp_glass_max_size(max_w, max_h);
        let requested_bytes =
            LIVE_WP_SHM_HEADER_BYTES + (max_w as usize) * (max_h as usize) * 4;
        let wide: Vec<u16> = LIVE_WP_SHM_NAME.encode_utf16().chain(Some(0)).collect();
        unsafe {
            let mapping = CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                core::ptr::null(),
                PAGE_READWRITE,
                (requested_bytes as u64 >> 32) as u32,
                requested_bytes as u32,
                wide.as_ptr(),
            );
            if mapping.is_null() {
                return None;
            }
            let view = MapViewOfFile(mapping, FILE_MAP_WRITE, 0, 0, 0) as *mut u8;
            if view.is_null() {
                CloseHandle(mapping);
                return None;
            }
            let mut mbi: MemoryBasicInformation = core::mem::zeroed();
            let q = VirtualQuery(
                view as *const core::ffi::c_void,
                &mut mbi,
                core::mem::size_of::<MemoryBasicInformation>(),
            );
            let mapped_bytes = if q > 0
                && mbi.region_size >= LIVE_WP_SHM_HEADER_BYTES + 64 * 64 * 4
            {
                requested_bytes.min(mbi.region_size)
            } else {
                let _ = UnmapViewOfFile(view as *const core::ffi::c_void);
                CloseHandle(mapping);
                return None;
            };
            let (max_w, max_h) = if mapped_bytes < requested_bytes {
                fit_dims_to_shm_bytes(max_w, max_h, mapped_bytes)
            } else {
                (max_w, max_h)
            };
            Some(Self {
                mapping,
                view,
                max_w,
                max_h,
                total_bytes: mapped_bytes,
                last_publish: None,
                interval,
                scratch_bgra: Vec::new(),
            })
        }
    }

    #[allow(dead_code)]
    pub fn max_dims(&self) -> (u32, u32) {
        (self.max_w, self.max_h)
    }

    pub fn is_due(&self) -> bool {
        match self.last_publish {
            None => true,
            Some(t) => t.elapsed() >= self.interval,
        }
    }

    /// Postpones the next SHM publish by one full `interval` (used when a GPU readback
    /// starts asynchronously or fails transiently so the render loop never retries every frame).
    pub fn defer_next(&mut self) {
        self.last_publish = Some(Instant::now());
    }

    /// Computes aspect-preserving target dimensions within `64..=self.max_w` x `64..=self.max_h`
    /// that strictly fit inside the actual mapped SHM region (`self.total_bytes`).
    pub fn target_dims_for(&self, src_w: u32, src_h: u32) -> (u32, u32) {
        let src_w = src_w.max(1);
        let src_h = src_h.max(1);
        let max_w = self.max_w;
        let max_h = self.max_h;
        let scale = (max_w as f32 / src_w as f32)
            .min(max_h as f32 / src_h as f32)
            .min(1.0);
        let dst_w = ((src_w as f32 * scale).round() as u32).clamp(64, max_w);
        let dst_h = ((src_h as f32 * scale).round() as u32).clamp(64, max_h);
        fit_dims_to_shm_bytes(dst_w, dst_h, self.total_bytes)
    }

    pub fn publish_bgra(
        &mut self,
        bgra: &[u8],
        w: u32,
        h: u32,
        origin_x: i32,
        origin_y: i32,
        coverage_w: i32,
        coverage_h: i32,
    ) {
        // Always advance `last_publish` even on early-return size/buffer mismatches so `is_due()`
        // can NEVER remain permanently true and trigger every-frame GPU readback stalls.
        self.last_publish = Some(Instant::now());
        if self.view.is_null() || w < 64 || h < 64 || w > self.max_w || h > self.max_h {
            return;
        }
        let byte_len = (w as usize) * (h as usize) * 4;
        if bgra.len() < byte_len || LIVE_WP_SHM_HEADER_BYTES + byte_len > self.total_bytes {
            return;
        }
        unsafe {
            let hdr = &mut *(self.view as *mut LiveWpShmHeader);
            let prev = hdr.seq.load(Ordering::Relaxed);
            let odd = if (prev & 1) == 0 {
                prev.wrapping_add(1)
            } else {
                prev.wrapping_add(2)
            };
            let odd = if odd == 0 { 1 } else { odd };
            hdr.seq.store(odd, Ordering::Release);
            std::sync::atomic::fence(Ordering::Release);

            hdr.magic = LIVE_WP_SHM_MAGIC;
            hdr.version = LIVE_WP_SHM_VERSION;
            hdr.width = w as i32;
            hdr.height = h as i32;
            hdr.origin_x = origin_x;
            hdr.origin_y = origin_y;
            hdr.coverage_w = coverage_w;
            hdr.coverage_h = coverage_h;
            hdr.pid = std::process::id();

            let dst = core::slice::from_raw_parts_mut(
                self.view.add(LIVE_WP_SHM_HEADER_BYTES),
                byte_len,
            );
            dst.copy_from_slice(&bgra[..byte_len]);

            std::sync::atomic::fence(Ordering::Release);
            hdr.seq.store(odd.wrapping_add(1), Ordering::Release);
        }
    }

    /// Copies a GPU-mapped readback buffer (with optional row padding and optional RGBA->BGRA
    /// channel swap) directly into the seqlock SHM view with ZERO intermediate heap allocation
    /// and a single memory copy.
    #[allow(clippy::too_many_arguments)]
    pub fn publish_mapped_pixels(
        &mut self,
        mapped: &[u8],
        w: u32,
        h: u32,
        padded_bpr: usize,
        is_rgba: bool,
        origin_x: i32,
        origin_y: i32,
        coverage_w: i32,
        coverage_h: i32,
    ) {
        self.last_publish = Some(Instant::now());
        if self.view.is_null() || w < 64 || h < 64 || w > self.max_w || h > self.max_h {
            return;
        }
        let unpadded_bpr = (w as usize) * 4;
        let height = h as usize;
        let byte_len = unpadded_bpr * height;
        let min_mapped_len = (height - 1)
            .saturating_mul(padded_bpr)
            .saturating_add(unpadded_bpr);
        if padded_bpr < unpadded_bpr
            || mapped.len() < min_mapped_len
            || LIVE_WP_SHM_HEADER_BYTES + byte_len > self.total_bytes
        {
            return;
        }
        unsafe {
            let hdr = &mut *(self.view as *mut LiveWpShmHeader);
            let prev = hdr.seq.load(Ordering::Relaxed);
            let odd = if (prev & 1) == 0 {
                prev.wrapping_add(1)
            } else {
                prev.wrapping_add(2)
            };
            let odd = if odd == 0 { 1 } else { odd };
            hdr.seq.store(odd, Ordering::Release);
            std::sync::atomic::fence(Ordering::Release);

            hdr.magic = LIVE_WP_SHM_MAGIC;
            hdr.version = LIVE_WP_SHM_VERSION;
            hdr.width = w as i32;
            hdr.height = h as i32;
            hdr.origin_x = origin_x;
            hdr.origin_y = origin_y;
            hdr.coverage_w = coverage_w;
            hdr.coverage_h = coverage_h;
            hdr.pid = std::process::id();

            let dst = core::slice::from_raw_parts_mut(
                self.view.add(LIVE_WP_SHM_HEADER_BYTES),
                byte_len,
            );
            if !is_rgba {
                if padded_bpr == unpadded_bpr {
                    dst.copy_from_slice(&mapped[..byte_len]);
                } else {
                    for row in 0..height {
                        let s_off = row * padded_bpr;
                        let d_off = row * unpadded_bpr;
                        dst[d_off..d_off + unpadded_bpr]
                            .copy_from_slice(&mapped[s_off..s_off + unpadded_bpr]);
                    }
                }
            } else {
                for row in 0..height {
                    let src_row = &mapped[row * padded_bpr..row * padded_bpr + unpadded_bpr];
                    let dst_row = &mut dst[row * unpadded_bpr..(row + 1) * unpadded_bpr];
                    for (spx, dpx) in src_row.chunks_exact(4).zip(dst_row.chunks_exact_mut(4)) {
                        dpx[0] = spx[2];
                        dpx[1] = spx[1];
                        dpx[2] = spx[0];
                        dpx[3] = spx[3];
                    }
                }
            }

            std::sync::atomic::fence(Ordering::Release);
            hdr.seq.store(odd.wrapping_add(1), Ordering::Release);
        }
    }

    /// Downsamples RGBA8 source to `<= self.max_w x self.max_h` BGRA8 and publishes it into SHM.
    pub fn publish_rgba_downsampled(
        &mut self,
        rgba: &[u8],
        src_w: u32,
        src_h: u32,
        origin_x: i32,
        origin_y: i32,
        coverage_w: i32,
        coverage_h: i32,
    ) {
        if src_w < 64 || src_h < 64 || rgba.len() < (src_w as usize) * (src_h as usize) * 4 {
            self.last_publish = Some(Instant::now());
            return;
        }
        let (dst_w, dst_h) = self.target_dims_for(src_w, src_h);
        let needed = (dst_w as usize) * (dst_h as usize) * 4;
        let mut bgra = std::mem::take(&mut self.scratch_bgra);
        bgra.resize(needed, 0);
        if bgra.capacity() > needed.saturating_add(needed / 2) {
            bgra.shrink_to_fit();
        }
        if dst_w == src_w && dst_h == src_h {
            for (spx, dpx) in rgba.chunks_exact(4).zip(bgra.chunks_exact_mut(4)) {
                dpx[0] = spx[2];
                dpx[1] = spx[1];
                dpx[2] = spx[0];
                dpx[3] = 255;
            }
        } else {
            let sx_step = src_w as f32 / dst_w as f32;
            let sy_step = src_h as f32 / dst_h as f32;
            let max_sx = (src_w - 1) as f32;
            let max_sy = (src_h - 1) as f32;
            for y in 0..dst_h {
                let fy = ((y as f32 + 0.5) * sy_step - 0.5).clamp(0.0, max_sy);
                let y0 = fy as usize;
                let y1 = (y0 + 1).min(src_h as usize - 1);
                let ty = fy - y0 as f32;
                let ity = 1.0 - ty;
                for x in 0..dst_w {
                    let fx = ((x as f32 + 0.5) * sx_step - 0.5).clamp(0.0, max_sx);
                    let x0 = fx as usize;
                    let x1 = (x0 + 1).min(src_w as usize - 1);
                    let tx = fx - x0 as f32;
                    let itx = 1.0 - tx;
                    let i00 = (y0 * src_w as usize + x0) * 4;
                    let i10 = (y0 * src_w as usize + x1) * 4;
                    let i01 = (y1 * src_w as usize + x0) * 4;
                    let i11 = (y1 * src_w as usize + x1) * 4;
                    let di = (y as usize * dst_w as usize + x as usize) * 4;
                    let b = (rgba[i00 + 2] as f32 * itx + rgba[i10 + 2] as f32 * tx) * ity
                        + (rgba[i01 + 2] as f32 * itx + rgba[i11 + 2] as f32 * tx) * ty;
                    let g = (rgba[i00 + 1] as f32 * itx + rgba[i10 + 1] as f32 * tx) * ity
                        + (rgba[i01 + 1] as f32 * itx + rgba[i11 + 1] as f32 * tx) * ty;
                    let r = (rgba[i00] as f32 * itx + rgba[i10] as f32 * tx) * ity
                        + (rgba[i01] as f32 * itx + rgba[i11] as f32 * tx) * ty;
                    bgra[di] = (b + 0.5).clamp(0.0, 255.0) as u8;
                    bgra[di + 1] = (g + 0.5).clamp(0.0, 255.0) as u8;
                    bgra[di + 2] = (r + 0.5).clamp(0.0, 255.0) as u8;
                    bgra[di + 3] = 255;
                }
            }
        }
        self.publish_bgra(&bgra, dst_w, dst_h, origin_x, origin_y, coverage_w, coverage_h);
        self.scratch_bgra = bgra;
    }

    /// Releases the temporary CPU downsample scratch buffer (e.g. after a static image
    /// publishes its sole SHM frame). Future publishes lazily reallocate if needed.
    pub fn clear_scratch(&mut self) {
        self.scratch_bgra = Vec::new();
    }
}

impl Drop for LiveWallpaperShmPublisher {
    fn drop(&mut self) {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn UnmapViewOfFile(base: *const core::ffi::c_void) -> i32;
        }
        if !self.view.is_null() {
            unsafe {
                let hdr = &mut *(self.view as *mut LiveWpShmHeader);
                if hdr.pid == std::process::id() {
                    hdr.magic = 0;
                    hdr.seq.store(0, Ordering::Release);
                }
                let _ = UnmapViewOfFile(self.view as *const core::ffi::c_void);
            }
            self.view = core::ptr::null_mut();
        }
        if !self.mapping.is_null() {
            unsafe {
                CloseHandle(self.mapping);
            }
            self.mapping = core::ptr::null_mut();
        }
    }
}

/// Downsamples an NV12 (`Y` plane + interleaved `UV` 4:2:0 plane) video frame into opaque BGRA8
/// (`alpha = 255`) using BT.709 limited-range (studio swing) fixed-point conversion.
///
/// Reuses `out_bgra` in place (zero per-frame heap allocations once sized) and validates all
/// dimensions, strides, and slice bounds before indexing so padded or odd-sized buffers never panic.
#[allow(dead_code, clippy::too_many_arguments)]
pub fn downsample_nv12_to_bgra(
    nv12_y: &[u8],
    nv12_uv: &[u8],
    src_w: u32,
    src_h: u32,
    y_stride: usize,
    uv_stride: usize,
    dst_w: u32,
    dst_h: u32,
    out_bgra: &mut Vec<u8>,
) -> bool {
    if src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 {
        return false;
    }
    let sw = src_w as usize;
    let sh = src_h as usize;
    let dw = dst_w as usize;
    let dh = dst_h as usize;
    let uv_w_bytes = sw.div_ceil(2).saturating_mul(2);
    let uv_h = sh.div_ceil(2);
    if y_stride < sw || uv_stride < uv_w_bytes {
        return false;
    }
    let Some(y_required) = (sh - 1).checked_mul(y_stride).and_then(|o| o.checked_add(sw)) else {
        return false;
    };
    let Some(uv_required) = (uv_h - 1)
        .checked_mul(uv_stride)
        .and_then(|o| o.checked_add(uv_w_bytes))
    else {
        return false;
    };
    if nv12_y.len() < y_required || nv12_uv.len() < uv_required {
        return false;
    }
    let Some(out_len) = dw.checked_mul(dh).and_then(|px| px.checked_mul(4)) else {
        return false;
    };
    out_bgra.resize(out_len, 0);

    // BT.709 limited-range (studio YCbCr: Y in [16..235], Cb/Cr in [16..240]) in Q16 fixed point:
    //   R = 1.16438356*(Y-16) + 1.79274107*(V-128)
    //   G = 1.16438356*(Y-16) - 0.21324861*(U-128) - 0.53290933*(V-128)
    //   B = 1.16438356*(Y-16) + 2.11240179*(U-128)
    const C_Y: i32 = 76_309;
    const C_RV: i32 = 117_489;
    const C_GU: i32 = 13_975;
    const C_GV: i32 = 34_925;
    const C_BU: i32 = 138_438;
    const HALF: i32 = 32_768;

    let sw64 = u64::from(src_w);
    let sh64 = u64::from(src_h);
    let dw2 = u64::from(dst_w) * 2;
    let dh2 = u64::from(dst_h) * 2;
    let max_sx = sw64 - 1;
    let max_sy = sh64 - 1;

    for dy in 0..dh {
        let sy = ((((dy as u64) * 2 + 1) * sh64) / dh2).min(max_sy) as usize;
        let y_row = &nv12_y[sy * y_stride..sy * y_stride + sw];
        let uv_row_off = (sy >> 1) * uv_stride;
        let uv_row = &nv12_uv[uv_row_off..uv_row_off + uv_w_bytes];
        let dst_row = &mut out_bgra[dy * dw * 4..(dy + 1) * dw * 4];

        for dx in 0..dw {
            let sx = ((((dx as u64) * 2 + 1) * sw64) / dw2).min(max_sx) as usize;
            let y_val = i32::from(y_row[sx]).saturating_sub(16).max(0);
            let uv_col = (sx >> 1) * 2;
            let u_val = i32::from(uv_row[uv_col]) - 128;
            let v_val = i32::from(uv_row[uv_col + 1]) - 128;

            let y_q16 = y_val * C_Y + HALF;
            let r = ((y_q16 + C_RV * v_val) >> 16).clamp(0, 255) as u8;
            let g = ((y_q16 - C_GU * u_val - C_GV * v_val) >> 16).clamp(0, 255) as u8;
            let b = ((y_q16 + C_BU * u_val) >> 16).clamp(0, 255) as u8;

            let di = dx * 4;
            dst_row[di] = b;
            dst_row[di + 1] = g;
            dst_row[di + 2] = r;
            dst_row[di + 3] = 255;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::UI::WindowsAndMessaging::{SendMessageW, WM_NULL};

    #[test]
    fn resolve_graphics_backend_distinguishes_strict_dx12_auto_and_vulkan() {
        assert_eq!(
            resolve_graphics_backend(None).unwrap(),
            GraphicsBackendPreference::Dx12WithVulkanFallback
        );
        assert_eq!(
            resolve_graphics_backend(Some("auto")).unwrap(),
            GraphicsBackendPreference::Dx12WithVulkanFallback
        );
        assert_eq!(
            resolve_graphics_backend(Some("dx12")).unwrap(),
            GraphicsBackendPreference::Dx12
        );
        assert_eq!(
            resolve_graphics_backend(Some("vulkan")).unwrap(),
            GraphicsBackendPreference::Vulkan
        );
        assert!(resolve_graphics_backend(Some("opengl")).is_err());
    }

    #[test]
    fn vram_unload_delay_fast_for_fullscreen_and_warm_for_maximized() {
        let mut full = HashMap::new();
        full.insert("DISPLAY1".to_string(), PauseReason::ExclusiveFullscreen);
        assert_eq!(effective_vram_unload_delay(&full, 2), Duration::from_secs(2));

        let mut borderless = HashMap::new();
        borderless.insert("DISPLAY1".to_string(), PauseReason::BorderlessFullscreen);
        assert_eq!(
            effective_vram_unload_delay(&borderless, 2),
            Duration::from_secs(BORDERLESS_VRAM_UNLOAD_DELAY_SECS)
        );

        let mut locked = HashMap::new();
        locked.insert("DISPLAY1".to_string(), PauseReason::SessionLocked);
        assert_eq!(effective_vram_unload_delay(&locked, 2), Duration::from_secs(2));

        let mut maximized = HashMap::new();
        maximized.insert("DISPLAY1".to_string(), PauseReason::MaximizedWindow);
        assert_eq!(
            effective_vram_unload_delay(&maximized, 2),
            Duration::from_secs(MAXIMIZED_VRAM_UNLOAD_DELAY_SECS)
        );

        assert!(!should_unload_vram_now(false, &locked, Duration::from_secs(120), 2));
        // Interactive fullscreen & maximized windows keep the swapchain warm (0% GPU) so returning
        // to the desktop from ANY fullscreen app or screenshot NEVER causes wallpaper disappearance.
        assert!(!should_unload_vram_now(true, &full, Duration::from_secs(120), 2));
        assert!(!should_unload_vram_now(true, &borderless, Duration::from_secs(120), 2));
        assert!(!should_unload_vram_now(true, &maximized, Duration::from_secs(120), 2));
        // Locked Windows session (Win+L) still reclaims VRAM when `--free-vram-pause` is enabled.
        assert!(!should_unload_vram_now(true, &locked, Duration::from_secs(1), 2));
        assert!(should_unload_vram_now(true, &locked, Duration::from_secs(2), 2));
    }

    #[test]
    fn threaded_desktop_host_answers_win32_messages_during_render_thread_gpu_rebuild() {
        let host = ThreadedDesktopHost::spawn(DesktopHostConfig {
            synthetic_host: true,
            pause_policy: PausePolicy::disabled(),
            enable_raw_mouse_input: false,
            ..DesktopHostConfig::default()
        })
        .expect("ThreadedDesktopHost should spawn synthetic host");

        let snap = host.snapshot();
        assert_eq!(snap.windows.len(), 1);
        let target_hwnd = snap.windows[0].hwnd_isize();
        assert_ne!(target_hwnd, 0);

        // Build GPU + DComp surface on THIS (render) thread, drop it (0-VRAM), and rebuild it
        // while a probe thread sends synchronous WM_NULL messages to the wallpaper HWND.
        let (gpu_cfg, _) = make_gpu_config(None, None, false).unwrap();
        let probe_done = Arc::new(AtomicBool::new(false));
        let probe_done_bg = Arc::clone(&probe_done);
        let probe_thread = thread::spawn(move || {
            let mut max_ms = 0u128;
            while !probe_done_bg.load(Ordering::Acquire) {
                let t0 = Instant::now();
                unsafe {
                    let _ = SendMessageW(target_hwnd as HWND, WM_NULL, 0, 0);
                }
                let dt = t0.elapsed().as_millis();
                if dt > max_ms {
                    max_ms = dt;
                }
                thread::sleep(Duration::from_millis(10));
            }
            max_ms
        });

        // Cycle 1: cold create on render thread
        let res1 = build_gpu_and_surfaces(&snap.windows, gpu_cfg).expect("cycle 1 build");
        drop(res1);
        // Simulate a heavy blocking scene load on the render thread
        thread::sleep(Duration::from_millis(120));
        // Cycle 2: rebuild from 0-VRAM onto the same HWND on render thread
        let res2 = build_gpu_and_surfaces(&snap.windows, gpu_cfg).expect("cycle 2 rebuild");
        drop(res2);

        probe_done.store(true, Ordering::Release);
        let max_latency_ms = probe_thread.join().expect("probe thread join");
        assert!(
            max_latency_ms < 50,
            "Win32 wallpaper HWND must stay responsive (<50ms) during render/GPU rebuild, got {max_latency_ms}ms"
        );
        drop(host);
    }

    #[test]
    fn watchdog_stops_immediately_for_dead_parent_pid() {
        // Non-existent PID (u32::MAX - 4 is never a live Windows PID) must trigger immediate stop.
        let dead = WatchdogHandles::open(u32::MAX - 4, None, None);
        assert!(
            dead.should_stop(),
            "dead/non-existent parent_pid must make WatchdogHandles::should_stop() return true immediately"
        );

        // Current live process PID must keep running.
        let alive = WatchdogHandles::open(std::process::id(), None, None);
        assert!(
            !alive.should_stop(),
            "live parent_pid must not trigger premature stop"
        );
    }

    #[test]
    fn glass_max_size_clamping_and_shm_total_bytes_match_contract() {
        assert_eq!(clamp_glass_max_size(1280, 720), (1280, 720));
        assert_eq!(clamp_glass_max_size(160, 90), (320, 180));
        assert_eq!(clamp_glass_max_size(3840, 2160), (1920, 1080));
        assert_eq!(parse_glass_max_size_arg("640x360"), Some((640, 360)));
        assert_eq!(parse_glass_max_size_arg("0x720"), None);
        assert_eq!(parse_glass_max_size_arg("bad"), None);
        assert_eq!(core::mem::size_of::<LiveWpShmHeader>(), LIVE_WP_SHM_HEADER_BYTES);
    }

    #[test]
    fn shm_publish_overflow_advances_throttle_and_target_dims_fit_total_bytes() {
        // Simulate an existing smaller 640x360 SHM section when publisher requested 1280x720.
        let small_bytes = LIVE_WP_SHM_HEADER_BYTES + 640 * 360 * 4;
        let (fitted_w, fitted_h) = fit_dims_to_shm_bytes(1280, 720, small_bytes);
        assert!(
            LIVE_WP_SHM_HEADER_BYTES + (fitted_w as usize) * (fitted_h as usize) * 4
                <= small_bytes,
            "fitted dims ({fitted_w}x{fitted_h}) must strictly fit inside {small_bytes} bytes"
        );
        assert_eq!((fitted_w, fitted_h), (640, 360));

        let mut pub_mock = LiveWallpaperShmPublisher {
            mapping: core::ptr::null_mut(),
            view: core::ptr::null_mut(),
            max_w: 1280,
            max_h: 720,
            total_bytes: small_bytes,
            last_publish: None,
            interval: Duration::from_secs(3),
            scratch_bgra: Vec::new(),
        };
        let (sw, sh) = pub_mock.target_dims_for(2560, 1440);
        assert!(
            LIVE_WP_SHM_HEADER_BYTES + (sw as usize) * (sh as usize) * 4 <= pub_mock.total_bytes,
            "target_dims_for ({sw}x{sh}) must fit total_bytes ({})",
            pub_mock.total_bytes
        );

        // Even when publish_bgra rejects an oversized/invalid buffer, `is_due()` must flip false!
        assert!(pub_mock.is_due());
        pub_mock.publish_bgra(&[], 1280, 720, 0, 0, 2560, 1440);
        assert!(
            !pub_mock.is_due(),
            "publish_bgra early return must still advance last_publish to prevent every-frame stalls"
        );
    }

    #[test]
    fn high_res_wait_timer_creates_and_wakes_within_sub_10ms_budget() {
        let timer = HighResWaitTimer::create().expect("HighResWaitTimer should create on Windows");
        let t0 = Instant::now();
        timer.wait_for(Duration::from_millis(3), None, None);
        let elapsed = t0.elapsed();
        assert!(
            elapsed >= Duration::from_millis(2),
            "timer woke too early: {elapsed:?}"
        );
        assert!(
            elapsed < Duration::from_millis(12),
            "HighResWaitTimer should wake sub-12ms without coarse 15.6ms quantization (got {elapsed:?}, high_res={})",
            timer.is_high_resolution()
        );
    }

    #[test]
    fn downsample_nv12_to_bgra_converts_bt709_solid_colors_accurately() {
        // BT.709 limited-range reference (Y, U, V) -> expected (B, G, R)
        let cases: &[(&str, u8, u8, u8, [u8; 3])] = &[
            ("black", 16, 128, 128, [0, 0, 0]),
            ("white", 235, 128, 128, [255, 255, 255]),
            ("red", 63, 102, 240, [0, 0, 255]),
            ("blue", 32, 240, 118, [255, 0, 0]),
        ];
        let mut scratch = Vec::new();
        for &(name, y, u, v, expected_bgr) in cases {
            let y_plane = vec![y; 8 * 4];
            let mut uv_plane = Vec::with_capacity(8 * 2);
            for _ in 0..(4 * 2) {
                uv_plane.push(u);
                uv_plane.push(v);
            }
            assert!(
                downsample_nv12_to_bgra(&y_plane, &uv_plane, 8, 4, 8, 8, 4, 2, &mut scratch),
                "{name} downsample should succeed"
            );
            assert_eq!(scratch.len(), 4 * 2 * 4);
            for px in scratch.chunks_exact(4) {
                assert!(
                    (i16::from(px[0]) - i16::from(expected_bgr[0])).abs() <= 2,
                    "{name} B mismatch: got {}, expected {}",
                    px[0],
                    expected_bgr[0]
                );
                assert!(
                    (i16::from(px[1]) - i16::from(expected_bgr[1])).abs() <= 2,
                    "{name} G mismatch: got {}, expected {}",
                    px[1],
                    expected_bgr[1]
                );
                assert!(
                    (i16::from(px[2]) - i16::from(expected_bgr[2])).abs() <= 2,
                    "{name} R mismatch: got {}, expected {}",
                    px[2],
                    expected_bgr[2]
                );
                assert_eq!(px[3], 255, "{name} alpha must be opaque 255");
            }
        }
    }

    #[test]
    fn downsample_nv12_to_bgra_handles_padded_strides_odd_sizes_and_invalid_bounds() {
        // Odd dimensions 7x5 with heavily padded strides (y_stride=16, uv_stride=16).
        let src_w = 7u32;
        let src_h = 5u32;
        let y_stride = 16usize;
        let uv_stride = 16usize;
        // Fill padding bytes with garbage (0xAA) to verify padding is never sampled.
        let mut y_plane = vec![0xAAu8; y_stride * (src_h as usize)];
        for row in 0..(src_h as usize) {
            for col in 0..(src_w as usize) {
                // Left half white (Y=235), right half black (Y=16)
                y_plane[row * y_stride + col] = if col < 3 { 235 } else { 16 };
            }
        }
        let uv_h = (src_h as usize).div_ceil(2);
        let uv_w_bytes = (src_w as usize).div_ceil(2) * 2;
        let mut uv_plane = vec![0xAAu8; uv_stride * uv_h];
        for row in 0..uv_h {
            for col in 0..uv_w_bytes {
                uv_plane[row * uv_stride + col] = 128;
            }
        }

        let mut scratch = Vec::with_capacity(64);
        let cap_before = scratch.capacity();
        assert!(downsample_nv12_to_bgra(
            &y_plane, &uv_plane, src_w, src_h, y_stride, uv_stride, 3, 2, &mut scratch
        ));
        assert_eq!(scratch.len(), 3 * 2 * 4);
        assert_eq!(scratch.capacity(), cap_before, "scratch buffer should be reused without reallocation");
        // Leftmost sampled pixel (dx=0 -> sx=1) is white; rightmost (dx=2 -> sx=5) is black.
        assert_eq!(&scratch[0..4], &[255, 255, 255, 255]);
        assert_eq!(&scratch[8..12], &[0, 0, 0, 255]);

        // Unaligned trailing slice (last row omits trailing stride padding) must also succeed.
        let exact_y_len = (src_h as usize - 1) * y_stride + src_w as usize;
        let exact_uv_len = (uv_h - 1) * uv_stride + uv_w_bytes;
        assert!(downsample_nv12_to_bgra(
            &y_plane[..exact_y_len],
            &uv_plane[..exact_uv_len],
            src_w,
            src_h,
            y_stride,
            uv_stride,
            3,
            2,
            &mut scratch
        ));

        // Invalid dimensions, insufficient stride, and truncated buffers must return false cleanly.
        assert!(!downsample_nv12_to_bgra(&y_plane, &uv_plane, 0, 5, 16, 16, 3, 2, &mut scratch));
        assert!(!downsample_nv12_to_bgra(&y_plane, &uv_plane, 7, 5, 16, 16, 0, 2, &mut scratch));
        assert!(!downsample_nv12_to_bgra(&y_plane, &uv_plane, 7, 5, 6, 16, 3, 2, &mut scratch));
        assert!(!downsample_nv12_to_bgra(&y_plane, &uv_plane, 7, 5, 16, 6, 3, 2, &mut scratch));
        assert!(!downsample_nv12_to_bgra(
            &y_plane[..exact_y_len - 1],
            &uv_plane,
            src_w,
            src_h,
            y_stride,
            uv_stride,
            3,
            2,
            &mut scratch
        ));
        assert!(!downsample_nv12_to_bgra(
            &y_plane,
            &uv_plane[..exact_uv_len - 1],
            src_w,
            src_h,
            y_stride,
            uv_stride,
            3,
            2,
            &mut scratch
        ));
    }
}
