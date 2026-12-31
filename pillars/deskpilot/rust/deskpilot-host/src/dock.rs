//! Pure-Rust Next-Gen Floating Bottom Dock backed directly by pure-Rust `deskpilot-glass`:
//! - Zero C++ DLL / zero Loader Lock: static DirectComposition optical Liquid Glass
//! - Exact symmetric shadow + bevel padding (fixes 6px right/bottom clipping) + 3D Fresnel fallback
//! - Reusable zero-allocation scratch + cached glass plate during wave animation
//! - Automatic icon silhouette visual balancing + vibrant icon reflection glow on glass lip
//! - Analytic damped spring press bounce + divider drag resize (32..=76px, dbl-click reset 48px)
//! - 6-second UndoPin recovery + native running-window toggle & launch bounce
//! - True 0.00% idle CPU/GPU when mouse leaves and icons settle (`KillTimer`)

use std::cell::RefCell;
use std::f64::consts::PI;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::time::{Duration, Instant};

use deskpilot_glass::{
    BlurScratch, OverlayBitmapLayer, OverlayPrimitive, OverlayRichText, OverlayTextAlign,
    SpringTransition, balance_icon_pbgra, measure_text_size,
};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    MONITOR_DEFAULTTOPRIMARY, MonitorFromWindow, MONITORINFO, GetMonitorInfoW,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Shutdown::LockWorkStation;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, ReleaseCapture,
    SendInput, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_LWIN, VK_SHIFT, VK_TAB,
};
use windows_sys::Win32::UI::Shell::{
    DragAcceptFiles, DragFinish, DragQueryFileW, DragQueryPoint, HDROP,
    QUNS_RUNNING_D3D_FULL_SCREEN, SHQueryUserNotificationState,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    FindWindowW, GetClassNameW, GetCursorPos, GetForegroundWindow, GetWindowRect, HTCLIENT,
    HTTRANSPARENT, HWND_TOPMOST, IsIconic, IsWindow, IsWindowVisible, IsZoomed, KillTimer, MA_NOACTIVATE,
    MF_GRAYED, MF_SEPARATOR, MF_STRING, PostMessageW, RegisterClassExW, SW_HIDE, SW_SHOWNOACTIVATE,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SetForegroundWindow,
    SetTimer, SetWindowPos, ShowWindow, TPM_BOTTOMALIGN, TPM_NONOTIFY, TPM_RETURNCMD,
    TPM_RIGHTBUTTON, TrackPopupMenu, WM_CAPTURECHANGED, WM_DESTROY, WM_DROPFILES, WM_LBUTTONDBLCLK,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_NCHITTEST,
    WM_RBUTTONUP, WM_TIMER, WM_WINDOWPOSCHANGING, WNDCLASSEXW, WS_EX_NOACTIVATE,
    WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_POPUP,
};

const WM_MOUSELEAVE: u32 = 0x02A3;

use crate::app_linker::{self, DockActivateResult};
use crate::config::{DesktopGridMetrics, DockBarConfig, DockItemConfig};
use crate::control_center::ControlCenterManager;
use crate::desktop::{self, to_wide_z};
use crate::glass::{DpGlassRenderParams, NativeGlassLib, encode_zone_skin_code};
use crate::icons;
use crate::ipc;
use crate::launcher;
use crate::launchpad::LaunchpadManager;
use crate::smtc::NativeCoreSmtc;
use crate::topbar_capsule;

const TIMER_WAVE_ID: usize = 1;
const TIMER_RUNNING_REFRESH_ID: usize = 2;
const TIMER_SMART_LAYER_ID: usize = 3;

const WM_HOST_TOGGLE_OVERLAYS: u32 = 0x8000 + 0x204;
const WM_HOST_TRIGGER_TRANSLATE: u32 = 0x8000 + 0x209;
const WM_HOST_TRIGGER_RADIAL: u32 = 0x8000 + 0x20A;

const VK_D: u16 = 0x44;
const VK_R: u16 = 0x52;
const VK_S: u16 = 0x53;
const VK_V: u16 = 0x56;

const UNDO_PIN_WINDOW_SECS: u64 = 6;
const DIVIDER_MIN_ICON_PX: i32 = 32;
const DIVIDER_MAX_ICON_PX: i32 = 76;
const DIVIDER_DEFAULT_ICON_PX: i32 = 48;

mod actions;
mod physics;
mod render;

#[allow(unused_imports)]
pub use actions::{
    compute_dock_shadow_margins, execute_dock_item, execute_dock_item_returning_cold_launch,
};
use actions::{SpritePbgra, blend_premul_over, blit_sprite_scaled, extract_shell_icon_sprite_sized, show_power_popup_menu};
#[allow(unused_imports)]
pub use physics::{
    DockSlotState, DockWaveEngine, UndoPinBuffer, UndoPinEntry, allocated_tilt_tier_deg,
    apply_dock_builtin_buttons, build_z_tilt_matrix, compute_divider_drag_icon_size,
    compute_dock_corridor_max_width, compute_dock_window_rect, compute_launch_bounce_offset_px,
    compute_tilt_padding, dock_style_shows_reflection, dock_style_uses_pill,
    filter_available_dock_items, is_dock_app_target_available, resolve_dock_item_tooltip,
    should_pause_hover_for_bottom_taskbar, unproject_client_to_bar,
};

#[derive(Default)]
struct DockGlassCache {
    wp_sig: u64,
    pill_x: i32,
    pill_y: i32,
    pill_w: i32,
    pill_h: i32,
    s_l: i32,
    s_t: i32,
    out_w: i32,
    out_h: i32,
    skin_code: i32,
    has_wp: bool,
    // Full window-width horizontal backdrop strip cache so wave hover width changes
    // never lock PIPELINE or re-blur (sliced row-by-row via copy_from_slice).
    strip_valid: bool,
    strip_key: (u64, i32, i32, i32, i32, i32, i32), // (wp_sig, win_left, win_top, win_w, pill_y, pill_h, skin_code)
    strip_w: i32,
    strip_h: i32,
    strip_raw: Vec<u8>,
    strip_blur: Vec<u8>,
    raw_patch: Vec<u8>,
    blur_patch: Vec<u8>,
    blur_scratch: BlurScratch,
    plate_pbgra: Vec<u8>,
    valid: bool,
}

impl DockGlassCache {
    fn invalidate_all(&mut self) {
        self.valid = false;
        self.strip_valid = false;
    }
}

#[derive(Default, Clone, Copy)]
struct TooltipPlateKey {
    valid: bool,
    wp_sig: u64,
    screen_x: i32,
    screen_y: i32,
    tip_w: i32,
    tip_h: i32,
    skin_code: i32,
}

struct LiveDockInner {
    hwnd: HWND,
    glass: Arc<NativeGlassLib>,
    smtc: Option<Arc<NativeCoreSmtc>>,
    host_hwnd: usize,
    dcomp_host: *mut core::ffi::c_void,
    engine: DockWaveEngine,
    metrics: DesktopGridMetrics,
    sprites: Vec<Option<SpritePbgra>>,
    win_left: i32,
    win_top: i32,
    screen_w: i32,
    screen_h: i32,
    taskbar_auto_hide: bool,
    skin_name: String,
    skin_code: i32,
    base_visible: bool,
    smart_hidden: bool,
    summoned_topmost: bool,
    mouse_tracking: bool,
    animating: bool,
    smooth_active: bool,
    last_frame: Instant,
    canvas: Vec<u8>,
    glass_cache: DockGlassCache,
    tooltip_glass: Vec<u8>,
    tooltip_key: TooltipPlateKey,
    tooltip_width_cache: Vec<(String, u32, u32, f32)>, // (label, font_sz_bits, dpi_bits, width)
    cached_tray_hwnd: HWND,
    pressed_slot: Option<usize>,
    dragging_divider: Option<(i32, i32)>, // (start_cursor_y, start_icon_size)
    undo_pins: UndoPinBuffer,
    tilt_deg: f64,
    allocated_tilt_deg: f64,
    tilt_pad_x: i32,
    tilt_pad_y: i32,
    active_tilt_matrix: Option<windows_numerics::Matrix4x4>,
}

pub fn is_exclusive_fullscreen_foreground() -> bool {
    unsafe {
        let mut state: i32 = 0;
        if SHQueryUserNotificationState(&mut state) == 0 && state == QUNS_RUNNING_D3D_FULL_SCREEN {
            return true;
        }
        let fg = GetForegroundWindow();
        if fg.is_null() {
            return false;
        }
        let mut cls_buf = [0u16; 64];
        let n = GetClassNameW(fg, cls_buf.as_mut_ptr(), cls_buf.len() as i32) as usize;
        let cls = String::from_utf16_lossy(&cls_buf[..n]);
        if matches!(
            cls.as_str(),
            "Progman"
                | "WorkerW"
                | "Shell_TrayWnd"
                | "Shell_SecondaryTrayWnd"
                | "DeskPilot.RustHost.FloatingDock"
                | "DeskPilot.RustHost.ControlCenter"
                | "DeskPilot.RustHost.Launchpad"
        ) {
            return false;
        }
        let mut wr: RECT = core::mem::zeroed();
        if GetWindowRect(fg, &mut wr) == 0 {
            return false;
        }
        let hmon = MonitorFromWindow(fg, MONITOR_DEFAULTTOPRIMARY);
        let mut mi: MONITORINFO = core::mem::zeroed();
        mi.cbSize = core::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(hmon, &mut mi) == 0 {
            return false;
        }
        let mon = mi.rcMonitor;
        wr.left <= mon.left + 1
            && wr.top <= mon.top + 1
            && wr.right >= mon.right - 1
            && wr.bottom >= mon.bottom - 1
    }
}

/// Returns `true` when the primary desktop is hidden behind a fullscreen app, a maximized
/// foreground window, or a large normal application covering >= 88% of the primary work area.
/// Used to throttle background live-wallpaper glass repaints to 0% CPU when desktop overlays
/// are occluded by active work windows.
pub fn is_desktop_occluded_by_foreground() -> bool {
    if is_exclusive_fullscreen_foreground() {
        return true;
    }
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_null() || IsWindowVisible(fg) == 0 || IsIconic(fg) != 0 {
            return false;
        }
        let mut cls_buf = [0u16; 64];
        let n = GetClassNameW(fg, cls_buf.as_mut_ptr(), cls_buf.len() as i32) as usize;
        let cls = String::from_utf16_lossy(&cls_buf[..n]);
        if cls.starts_with("DeskPilot.")
            || matches!(
                cls.as_str(),
                "Progman"
                    | "WorkerW"
                    | "Shell_TrayWnd"
                    | "Shell_SecondaryTrayWnd"
                    | "NotifyIconOverflowWindow"
                    | "Windows.UI.Core.CoreWindow"
            )
        {
            return false;
        }
        let mut wr: RECT = core::mem::zeroed();
        if GetWindowRect(fg, &mut wr) == 0 {
            return false;
        }
        let hmon = MonitorFromWindow(fg, MONITOR_DEFAULTTOPRIMARY);
        let mut mi: MONITORINFO = core::mem::zeroed();
        mi.cbSize = core::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(hmon, &mut mi) == 0 {
            return false;
        }
        let wa = mi.rcWork;
        let wa_w = (wa.right - wa.left).max(1) as i64;
        let wa_h = (wa.bottom - wa.top).max(1) as i64;
        let wa_area = wa_w * wa_h;
        let ix0 = wr.left.max(wa.left);
        let iy0 = wr.top.max(wa.top);
        let ix1 = wr.right.min(wa.right);
        let iy1 = wr.bottom.min(wa.bottom);
        let iw = (ix1 - ix0).max(0) as i64;
        let ih = (iy1 - iy0).max(0) as i64;
        let inter_area = iw * ih;
        if IsZoomed(fg) != 0 && inter_area * 100 >= wa_area * 75 {
            return true;
        }
        inter_area * 100 >= wa_area * 88
    }
}

impl LiveDockInner {
    fn is_desktop_locked(&self) -> bool {
        if self.summoned_topmost || self.engine.cfg.layer_mode.eq_ignore_ascii_case("topmost") {
            return false;
        }
        true
    }

    fn apply_layer_zorder(&self) {
        if self.hwnd.is_null() {
            return;
        }
        let z_after = if self.summoned_topmost
            || self.engine.cfg.layer_mode.eq_ignore_ascii_case("topmost")
        {
            HWND_TOPMOST
        } else {
            desktop::resolve_above_desktop_anchor(self.hwnd)
        };
        unsafe {
            SetWindowPos(
                self.hwnd,
                z_after,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }

    fn icon_extract_px(&self) -> i32 {
        let base = self.engine.scaled_base_px();
        let max_scale = self.engine.cfg.hover_scale.clamp(1.0, 1.80);
        (base * max_scale).round().clamp(48.0, 128.0) as i32
    }

    fn persist_items(&self) {
        let items: Vec<DockItemConfig> = self
            .engine
            .slots
            .iter()
            .map(|sl| sl.config.clone())
            .collect();
        let _ = crate::config::save_dock_items_to_config(None, &items);
    }

    #[inline]
    fn surf_w(&self) -> i32 {
        self.engine.win_w + self.tilt_pad_x * 2
    }

    #[inline]
    fn surf_h(&self) -> i32 {
        self.engine.win_h + self.tilt_pad_y * 2
    }

    #[inline]
    fn map_client_to_bar(&self, lx: f64, ly: f64) -> (f64, f64) {
        unproject_client_to_bar(
            self.active_tilt_matrix.as_ref(),
            self.tilt_pad_x,
            self.tilt_pad_y,
            lx,
            ly,
        )
    }

    fn update_tilt_matrix(&mut self) {
        let pivot_x = self.tilt_pad_x as f32 + self.engine.win_w as f32 * 0.5;
        let pivot_y = self.tilt_pad_y as f32 + self.engine.win_h as f32 * 0.5;
        let mat = build_z_tilt_matrix(pivot_x, pivot_y, self.tilt_deg);
        self.active_tilt_matrix = mat;
        if !self.dcomp_host.is_null() {
            let _ = self
                .glass
                .dcomp_set_spatial_fold_3d(self.dcomp_host, self.active_tilt_matrix.as_ref());
        }
    }

    fn apply_live_tilt(&mut self, angle_deg: f64) {
        let clamped = if angle_deg.is_finite() {
            angle_deg.clamp(-45.0, 45.0)
        } else {
            0.0
        };
        let next_tier = allocated_tilt_tier_deg(clamped);
        let prev_tier = self.allocated_tilt_deg;
        self.tilt_deg = clamped;
        self.engine.cfg.tilt_angle_deg = clamped;
        if (next_tier - prev_tier).abs() > 0.01 {
            self.allocated_tilt_deg = next_tier;
            if next_tier < 0.05 {
                self.active_tilt_matrix = None;
                if !self.dcomp_host.is_null() {
                    let _ = self.glass.dcomp_set_spatial_fold_3d(self.dcomp_host, None);
                }
            }
            self.recompute_geometry_and_resize();
            self.render_and_present();
            self.update_tilt_matrix();
        } else {
            self.update_tilt_matrix();
        }
    }

    fn recompute_geometry_and_resize(&mut self) {
        self.engine.recompute_window_metrics();
        let (base_x, base_y, bar_w, bar_h) = compute_dock_window_rect(&self.engine, &self.metrics);
        let max_win_w = self.metrics.screen_w.max(self.metrics.work_w);
        let max_win_h = self.metrics.screen_h.max(self.metrics.work_h);
        let (pad_x, pad_y) =
            compute_tilt_padding(bar_w, bar_h, self.tilt_deg, max_win_w, max_win_h);
        self.tilt_pad_x = pad_x;
        self.tilt_pad_y = pad_y;
        let x = base_x - pad_x;
        let y = base_y - pad_y;
        let w = bar_w + pad_x * 2;
        let h = bar_h + pad_y * 2;
        self.win_left = x;
        self.win_top = y;
        self.glass_cache.invalidate_all();
        self.tooltip_key.valid = false;
        if !self.hwnd.is_null() {
            unsafe {
                SetWindowPos(
                    self.hwnd,
                    null_mut(),
                    x,
                    y,
                    w,
                    h,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            self.apply_layer_zorder();
        }
    }

    fn refresh_recycle_sprite(&mut self) {
        let sz = self.icon_extract_px();
        for (i, sl) in self.engine.slots.iter().enumerate() {
            if sl.config.kind.eq_ignore_ascii_case("sys")
                && sl.config.target.eq_ignore_ascii_case("recycle")
            {
                if let Some(slot_sp) = self.sprites.get_mut(i) {
                    *slot_sp = Some(extract_shell_icon_sprite_sized(&sl.config, sz));
                }
            }
        }
    }

    fn remove_slot_at(&mut self, idx: usize) {
        if idx >= self.engine.slots.len() {
            return;
        }
        let removed = self.engine.slots.remove(idx);
        if idx < self.sprites.len() {
            self.sprites.remove(idx);
        }
        if !removed.is_separator {
            self.undo_pins
                .record_removed(idx, removed.config, Instant::now());
        }
        self.engine.hovered_index = None;
        self.recompute_geometry_and_resize();
        self.persist_items();
        self.render_and_present();
        self.update_tilt_matrix();
    }

    fn move_slot(&mut self, idx: usize, delta: isize) {
        let target = idx as isize + delta;
        if idx >= self.engine.slots.len()
            || target < 0
            || (target as usize) >= self.engine.slots.len()
        {
            return;
        }
        let dst = target as usize;
        self.engine.slots.swap(idx, dst);
        if idx < self.sprites.len() && dst < self.sprites.len() {
            self.sprites.swap(idx, dst);
        }
        self.engine.compute_rest_centers();
        self.engine.layout_slots_frame();
        self.glass_cache.valid = false;
        self.persist_items();
        self.render_and_present();
    }

    fn pin_dropped_paths(&mut self, paths: &[String], drop_x: f64) -> usize {
        let mut added = 0usize;
        let extract_sz = self.icon_extract_px();
        let insert_base = self
            .engine
            .slots
            .iter()
            .position(|sl| sl.live_center > drop_x)
            .unwrap_or(self.engine.slots.len());

        for raw in paths {
            let clean = raw.trim().trim_matches('"');
            if clean.is_empty() || !Path::new(clean).exists() {
                continue;
            }
            if self
                .engine
                .slots
                .iter()
                .any(|sl| !sl.is_separator && sl.config.target.eq_ignore_ascii_case(clean))
            {
                continue;
            }
            let label = Path::new(clean)
                .file_stem()
                .or_else(|| Path::new(clean).file_name())
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| clean.to_string());
            let item = DockItemConfig {
                id: format!("pin_{:x}", crate::config::hash_debug_sig(&clean)),
                label,
                kind: "app".to_string(),
                target: clean.to_string(),
                arguments: String::new(),
            };
            let exe_stem = app_linker::resolve_executable_name(&item.target);
            let sp = Some(extract_shell_icon_sprite_sized(&item, extract_sz));
            let pos = (insert_base + added).min(self.engine.slots.len());
            self.engine.slots.insert(
                pos,
                DockSlotState {
                    config: item,
                    is_separator: false,
                    exe_stem,
                    is_running: false,
                    current_scale: 1.0,
                    target_scale: 1.0,
                    current_lift: 0.0,
                    target_lift: 0.0,
                    rest_center: 0.0,
                    live_center: 0.0,
                    press_spring: SpringTransition::with_tuning(1.0, 22.0, 0.66),
                    launch_bounce_start: None,
                },
            );
            self.sprites.insert(pos, sp);
            added += 1;
        }
        if added > 0 {
            self.refresh_running_dots();
            self.recompute_geometry_and_resize();
            self.persist_items();
            self.render_and_present();
            self.update_tilt_matrix();
        }
        added
    }

    fn sync_smart_layer(&mut self) {
        if !self.base_visible || self.hwnd.is_null() {
            return;
        }
        if !self.engine.cfg.layer_mode.eq_ignore_ascii_case("smart") {
            return;
        }
        let hide = is_exclusive_fullscreen_foreground()
            && !ControlCenterManager::is_open()
            && !LaunchpadManager::is_open();
        if hide != self.smart_hidden {
            self.smart_hidden = hide;
            unsafe {
                ShowWindow(self.hwnd, if hide { SW_HIDE } else { SW_SHOWNOACTIVATE });
                if hide {
                    self.summoned_topmost = false;
                    self.dragging_divider = None;
                    self.stop_animating();
                    self.set_smooth_active(false);
                    KillTimer(self.hwnd, TIMER_RUNNING_REFRESH_ID);
                } else {
                    self.apply_layer_zorder();
                    SetTimer(self.hwnd, TIMER_RUNNING_REFRESH_ID, 2500, None);
                }
            }
        }
    }
    fn refresh_running_dots(&mut self) -> bool {
        let mut changed = false;
        if !self.engine.cfg.show_running_indicator {
            for sl in &mut self.engine.slots {
                if sl.is_running {
                    sl.is_running = false;
                    changed = true;
                }
            }
            return changed;
        }
        let running = app_linker::snapshot_running_app_windows(true);
        for sl in &mut self.engine.slots {
            let next =
                !sl.exe_stem.is_empty() && app_linker::contains_running_exe(&running, &sl.exe_stem);
            if sl.is_running != next {
                sl.is_running = next;
                changed = true;
            }
        }
        changed
    }

    fn resolve_tray_hwnd(&mut self) -> HWND {
        unsafe {
            if !self.cached_tray_hwnd.is_null() && IsWindow(self.cached_tray_hwnd) != 0 {
                return self.cached_tray_hwnd;
            }
            let tray = FindWindowW(to_wide_z("Shell_TrayWnd").as_ptr(), null());
            self.cached_tray_hwnd = tray;
            tray
        }
    }

    fn should_yield_to_taskbar(&mut self, cursor: POINT) -> bool {
        if !self.taskbar_auto_hide || self.engine.cfg.bottom_margin_px >= 16 {
            return false;
        }
        let tray = self.resolve_tray_hwnd();
        let mut tray_top = self.screen_h;
        let mut tray_bottom = self.screen_h;
        let tray_vis = !tray.is_null() && unsafe { IsWindowVisible(tray) != 0 };
        if tray_vis {
            let mut tr: RECT = unsafe { core::mem::zeroed() };
            if unsafe { GetWindowRect(tray, &mut tr) } != 0 {
                tray_top = tr.top;
                tray_bottom = tr.bottom;
            }
        }
        should_pause_hover_for_bottom_taskbar(
            false,
            self.engine.cfg.bottom_margin_px,
            self.taskbar_auto_hide,
            cursor.x,
            cursor.y,
            0,
            self.screen_w,
            self.screen_h,
            tray_top,
            tray_bottom,
            tray_vis,
        )
    }

    fn set_smooth_active(&mut self, active: bool) {
        if self.smooth_active != active {
            self.smooth_active = active;
            if active {
                crate::glass::begin_smooth_interaction();
            } else {
                crate::glass::end_smooth_interaction();
            }
        }
    }

    fn ensure_animating(&mut self) {
        if !self.animating && !self.hwnd.is_null() {
            self.animating = true;
            self.last_frame = Instant::now();
            self.set_smooth_active(true);
            unsafe {
                SetTimer(self.hwnd, TIMER_WAVE_ID, 8, None);
            }
        }
    }

    fn stop_animating(&mut self) {
        if self.animating && !self.hwnd.is_null() {
            unsafe {
                KillTimer(self.hwnd, TIMER_WAVE_ID);
            }
        }
        self.animating = false;
        if self.dragging_divider.is_none() {
            self.set_smooth_active(false);
        }
    }
}

impl Drop for LiveDockInner {
    fn drop(&mut self) {
        self.dragging_divider = None;
        self.stop_animating();
        self.set_smooth_active(false);
        if !self.hwnd.is_null() {
            unsafe {
                KillTimer(self.hwnd, TIMER_RUNNING_REFRESH_ID);
                KillTimer(self.hwnd, TIMER_SMART_LAYER_ID);
            }
        }
        if !self.dcomp_host.is_null() {
            self.glass.destroy_dcomp_host(self.dcomp_host);
            self.dcomp_host = null_mut();
        }
        if !self.hwnd.is_null() {
            unsafe { DestroyWindow(self.hwnd) };
            self.hwnd = null_mut();
        }
    }
}

thread_local! {
    static ACTIVE_DOCK: RefCell<Option<LiveDockInner>> = const { RefCell::new(None) };
    static LAST_DOCK_SYNC_SIG: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

unsafe extern "system" fn dock_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_NCHITTEST => {
            let sx = (lparam & 0xFFFF) as i16 as i32;
            let sy = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let hit = ACTIVE_DOCK.with(|cell| {
                let Ok(guard) = cell.try_borrow() else {
                    return false;
                };
                let Some(dock) = guard.as_ref() else {
                    return false;
                };
                if dock.dragging_divider.is_some() {
                    return true;
                }
                let lx = (sx - dock.win_left) as f64;
                let ly = (sy - dock.win_top) as f64;
                let (bx, by) = dock.map_client_to_bar(lx, ly);
                dock.engine.hit_test_interactive_2d(bx, by)
            });
            return if hit {
                HTCLIENT as LRESULT
            } else {
                HTTRANSPARENT as LRESULT
            };
        }
        WM_MOUSEACTIVATE => {
            return MA_NOACTIVATE as LRESULT;
        }
        WM_WINDOWPOSCHANGING => {
            let lock_desktop = ACTIVE_DOCK.with(|cell| {
                cell.try_borrow()
                    .ok()
                    .and_then(|g| g.as_ref().map(|d| d.is_desktop_locked()))
                    .unwrap_or(false)
            });
            desktop::handle_desktop_overlay_poschanging(hwnd, lparam, lock_desktop);
            return 0;
        }
        WM_CAPTURECHANGED => {
            ACTIVE_DOCK.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(dock) = guard.as_mut() {
                        dock.dragging_divider = None;
                        if !dock.animating {
                            dock.set_smooth_active(false);
                        }
                    }
                }
            });
            return 0;
        }
        WM_DESTROY => {
            ACTIVE_DOCK.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(dock) = guard.as_mut() {
                        dock.dragging_divider = None;
                        dock.stop_animating();
                        dock.set_smooth_active(false);
                    }
                }
            });
            return 0;
        }
        WM_MOUSELEAVE => {
            ACTIVE_DOCK.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(dock) = guard.as_mut() {
                        dock.mouse_tracking = false;
                        dock.engine.mouse_inside = false;
                        dock.ensure_animating();
                        if dock.summoned_topmost {
                            dock.summoned_topmost = false;
                            dock.apply_layer_zorder();
                        }
                    }
                }
            });
            return 0;
        }
        WM_DROPFILES => {
            let hdrop = wparam as HDROP;
            if !hdrop.is_null() {
                let mut drop_pt = POINT { x: 0, y: 0 };
                unsafe {
                    DragQueryPoint(hdrop, &mut drop_pt);
                }
                let count = unsafe { DragQueryFileW(hdrop, 0xFFFF_FFFF, null_mut(), 0) };
                let mut paths = Vec::with_capacity(count as usize);
                let mut buf = vec![0u16; 1024];
                for i in 0..count {
                    let len = unsafe {
                        DragQueryFileW(hdrop, i, buf.as_mut_ptr(), buf.len() as u32)
                    } as usize;
                    if len > 0 && len < buf.len() {
                        paths.push(String::from_utf16_lossy(&buf[..len]));
                    }
                }
                unsafe { DragFinish(hdrop) };

                if !paths.is_empty() {
                    let on_recycle = ACTIVE_DOCK.with(|cell| {
                        let Ok(guard) = cell.try_borrow() else {
                            return false;
                        };
                        let Some(dock) = guard.as_ref() else {
                            return false;
                        };
                        let (bx, by) = dock.map_client_to_bar(drop_pt.x as f64, drop_pt.y as f64);
                        dock.engine
                            .hit_test_slot_2d(bx, by)
                            .and_then(|idx| dock.engine.slots.get(idx))
                            .is_some_and(|sl| {
                                sl.config.kind.eq_ignore_ascii_case("sys")
                                    && sl.config.target.eq_ignore_ascii_case("recycle")
                            })
                    });
                    if on_recycle {
                        if icons::send_files_to_recycle_bin(&paths) {
                            ACTIVE_DOCK.with(|cell| {
                                if let Ok(mut guard) = cell.try_borrow_mut() {
                                    if let Some(dock) = guard.as_mut() {
                                        dock.refresh_recycle_sprite();
                                        dock.render_and_present();
                                    }
                                }
                            });
                        }
                    } else {
                        ACTIVE_DOCK.with(|cell| {
                            if let Ok(mut guard) = cell.try_borrow_mut() {
                                if let Some(dock) = guard.as_mut() {
                                    let (bx, _) = dock.map_client_to_bar(drop_pt.x as f64, drop_pt.y as f64);
                                    let _ = dock.pin_dropped_paths(&paths, bx);
                                }
                            }
                        });
                    }
                }
            }
            return 0;
        }
        WM_MOUSEMOVE => {
            ACTIVE_DOCK.with(|cell| {
                let Ok(mut guard) = cell.try_borrow_mut() else {
                    return;
                };
                if let Some(dock) = guard.as_mut() {
                    if !dock.mouse_tracking {
                        let mut tme = TRACKMOUSEEVENT {
                            cbSize: core::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        };
                        if unsafe { TrackMouseEvent(&mut tme) } != 0 {
                            dock.mouse_tracking = true;
                        }
                    }
                    let mut pt = POINT { x: 0, y: 0 };
                    let got_pt = unsafe { GetCursorPos(&mut pt) } != 0;
                    if let Some((start_y, start_sz)) = dock.dragging_divider {
                        if got_pt {
                            let next_sz = compute_divider_drag_icon_size(start_sz, start_y, pt.y);
                            if next_sz != dock.engine.cfg.icon_size {
                                dock.engine.apply_icon_size(next_sz);
                                dock.recompute_geometry_and_resize();
                                dock.render_and_present();
                                dock.update_tilt_matrix();
                            }
                        }
                        return;
                    }
                    if got_pt && dock.should_yield_to_taskbar(pt) {
                        let was_inside = dock.engine.mouse_inside;
                        dock.engine.mouse_inside = false;
                        if was_inside || dock.animating {
                            dock.ensure_animating();
                        }
                        return;
                    }
                    let lx = (lparam & 0xFFFF) as i16 as f64;
                    let ly = ((lparam >> 16) & 0xFFFF) as i16 as f64;
                    let (bx, by) = dock.map_client_to_bar(lx, ly);
                    if !dock.engine.hit_test_interactive_2d(bx, by) {
                        let was_inside = dock.engine.mouse_inside;
                        dock.engine.mouse_inside = false;
                        if was_inside || dock.animating {
                            dock.ensure_animating();
                        }
                        return;
                    }
                    let was_animating = dock.animating;
                    let was_inside = dock.engine.mouse_inside;
                    dock.engine.mouse_inside = true;
                    if !dock.engine.has_smooth_mouse {
                        dock.engine.smooth_mouse_axis = bx;
                        dock.engine.has_smooth_mouse = true;
                    }
                    dock.ensure_animating();
                    if !was_animating || !was_inside {
                        dock.last_frame = Instant::now();
                        let _ = dock.engine.step_wave_physics(0.008, true, bx);
                        dock.render_and_present();
                    }
                }
            });
            0
        }
        WM_LBUTTONDOWN => {
            let lx = (lparam & 0xFFFF) as i16 as f64;
            let ly = ((lparam >> 16) & 0xFFFF) as i16 as f64;
            ACTIVE_DOCK.with(|cell| {
                let Ok(mut guard) = cell.try_borrow_mut() else {
                    return;
                };
                if let Some(dock) = guard.as_mut() {
                    let (bx, by) = dock.map_client_to_bar(lx, ly);
                    if dock.engine.hit_test_separator_2d(bx, by).is_some() {
                        let mut pt = POINT { x: 0, y: 0 };
                        if unsafe { GetCursorPos(&mut pt) } != 0 {
                            dock.dragging_divider = Some((pt.y, dock.engine.cfg.icon_size));
                            dock.set_smooth_active(true);
                            unsafe { SetCapture(hwnd) };
                        }
                        return;
                    }
                    if let Some(idx) = dock.engine.hit_test_slot_2d(bx, by) {
                        dock.pressed_slot = Some(idx);
                        dock.engine.set_slot_pressed(idx, true, Instant::now());
                        dock.ensure_animating();
                        dock.render_and_present();
                    }
                }
            });
            0
        }
        WM_LBUTTONDBLCLK => {
            let lx = (lparam & 0xFFFF) as i16 as f64;
            let ly = ((lparam >> 16) & 0xFFFF) as i16 as f64;
            let mut reset_size: Option<i32> = None;
            ACTIVE_DOCK.with(|cell| {
                let Ok(mut guard) = cell.try_borrow_mut() else {
                    return;
                };
                if let Some(dock) = guard.as_mut() {
                    let (bx, by) = dock.map_client_to_bar(lx, ly);
                    if dock.engine.hit_test_separator_2d(bx, by).is_some() {
                        dock.engine.apply_icon_size(DIVIDER_DEFAULT_ICON_PX);
                        dock.recompute_geometry_and_resize();
                        dock.render_and_present();
                        dock.update_tilt_matrix();
                        reset_size = Some(DIVIDER_DEFAULT_ICON_PX);
                    }
                }
            });
            if let Some(sz) = reset_size {
                let _ = crate::config::save_dock_icon_size(None, sz);
            }
            0
        }
        WM_RBUTTONUP => {
            let lx = (lparam & 0xFFFF) as i16 as f64;
            let ly = ((lparam >> 16) & 0xFFFF) as i16 as f64;

            struct MenuSnapshot {
                slot_idx: Option<usize>,
                slot_count: usize,
                item: Option<DockItemConfig>,
                activate_running: bool,
                undo_label: Option<String>,
            }
            let snap = ACTIVE_DOCK.with(|cell| {
                let Ok(guard) = cell.try_borrow() else {
                    return None;
                };
                let dock = guard.as_ref()?;
                let (bx, by) = dock.map_client_to_bar(lx, ly);
                let idx = dock.engine.hit_test_slot_2d(bx, by);
                let item = idx.and_then(|i| dock.engine.slots.get(i)).map(|s| s.config.clone());
                Some(MenuSnapshot {
                    slot_idx: idx,
                    slot_count: dock.engine.slots.len(),
                    item,
                    activate_running: dock.engine.cfg.activate_running_window,
                    undo_label: dock.undo_pins.peek_label(Instant::now()),
                })
            });

            if let Some(info) = snap {
                const CMD_OPEN: i32 = 101;
                const CMD_OPEN_NEW: i32 = 102;
                const CMD_OPEN_LOC: i32 = 103;
                const CMD_EMPTY_BIN: i32 = 104;
                const CMD_MOVE_LEFT: i32 = 105;
                const CMD_MOVE_RIGHT: i32 = 106;
                const CMD_REMOVE: i32 = 107;
                const CMD_UNDO_REMOVE: i32 = 108;
                const CMD_RESET_SIZE: i32 = 109;
                const CMD_SETTINGS: i32 = 110;

                let cmd = unsafe {
                    let menu = CreatePopupMenu();
                    if menu.is_null() {
                        0
                    } else {
                        if let (Some(idx), Some(it)) = (info.slot_idx, &info.item) {
                            let is_sys = it.kind.eq_ignore_ascii_case("sys");
                            let is_recycle = is_sys && it.target.eq_ignore_ascii_case("recycle");
                            let is_app = !is_sys && !it.kind.eq_ignore_ascii_case("separator");
                            if is_recycle {
                                let s1 = to_wide_z("打开回收站");
                                let s2 = to_wide_z("清空回收站");
                                AppendMenuW(menu, MF_STRING, CMD_OPEN as usize, s1.as_ptr());
                                AppendMenuW(menu, MF_STRING, CMD_EMPTY_BIN as usize, s2.as_ptr());
                            } else if is_app {
                                let s1 = to_wide_z("打开 / 激活");
                                let s2 = to_wide_z("打开新窗口");
                                AppendMenuW(menu, MF_STRING, CMD_OPEN as usize, s1.as_ptr());
                                AppendMenuW(menu, MF_STRING, CMD_OPEN_NEW as usize, s2.as_ptr());
                                if Path::new(it.target.trim().trim_matches('"')).exists() {
                                    let s3 = to_wide_z("打开文件所在位置");
                                    AppendMenuW(menu, MF_STRING, CMD_OPEN_LOC as usize, s3.as_ptr());
                                }
                            } else {
                                let s1 = to_wide_z("打开");
                                AppendMenuW(menu, MF_STRING, CMD_OPEN as usize, s1.as_ptr());
                            }
                            AppendMenuW(menu, MF_SEPARATOR, 0, null());
                            let s_left = to_wide_z("向左移动");
                            let s_right = to_wide_z("向右移动");
                            AppendMenuW(
                                menu,
                                if idx > 0 { MF_STRING } else { MF_STRING | MF_GRAYED },
                                CMD_MOVE_LEFT as usize,
                                s_left.as_ptr(),
                            );
                            AppendMenuW(
                                menu,
                                if idx + 1 < info.slot_count {
                                    MF_STRING
                                } else {
                                    MF_STRING | MF_GRAYED
                                },
                                CMD_MOVE_RIGHT as usize,
                                s_right.as_ptr(),
                            );
                            let s_rem = to_wide_z("从 Dock 移除");
                            AppendMenuW(menu, MF_STRING, CMD_REMOVE as usize, s_rem.as_ptr());
                            AppendMenuW(menu, MF_SEPARATOR, 0, null());
                        }

                        if let Some(ref lbl) = info.undo_label {
                            let s_undo = to_wide_z(&format!("撤销移除「{}」", lbl));
                            AppendMenuW(menu, MF_STRING, CMD_UNDO_REMOVE as usize, s_undo.as_ptr());
                        }
                        if info.slot_idx.is_none() {
                            let s_rst = to_wide_z("重置图标大小 (48px)");
                            AppendMenuW(menu, MF_STRING, CMD_RESET_SIZE as usize, s_rst.as_ptr());
                        }
                        let s_set = to_wide_z("Dock 栏设置");
                        AppendMenuW(menu, MF_STRING, CMD_SETTINGS as usize, s_set.as_ptr());

                        let mut pt = POINT { x: 0, y: 0 };
                        GetCursorPos(&mut pt);
                        SetForegroundWindow(hwnd);
                        let picked = TrackPopupMenu(
                            menu,
                            TPM_RIGHTBUTTON | TPM_BOTTOMALIGN | TPM_RETURNCMD | TPM_NONOTIFY,
                            pt.x,
                            pt.y,
                            0,
                            hwnd,
                            null(),
                        );
                        DestroyMenu(menu);
                        picked
                    }
                };

                match cmd {
                    CMD_OPEN => {
                        if let Some(it) = info.item {
                            if it.kind.eq_ignore_ascii_case("sys")
                                && it.target.eq_ignore_ascii_case("power")
                            {
                                show_power_popup_menu(hwnd);
                            } else {
                                execute_dock_item(&it, info.activate_running, false);
                            }
                        }
                    }
                    CMD_OPEN_NEW => {
                        if let Some(it) = info.item {
                            execute_dock_item(&it, false, true);
                        }
                    }
                    CMD_OPEN_LOC => {
                        if let Some(it) = info.item {
                            let clean = it.target.trim().trim_matches('"');
                            let arg = format!("/select,\"{}\"", clean);
                            let _ = launcher::launch_detached("explorer.exe", Some(&arg), None);
                        }
                    }
                    CMD_EMPTY_BIN => {
                        if icons::empty_recycle_bin(hwnd) {
                            ACTIVE_DOCK.with(|cell| {
                                if let Ok(mut guard) = cell.try_borrow_mut() {
                                    if let Some(dock) = guard.as_mut() {
                                        dock.refresh_recycle_sprite();
                                        dock.render_and_present();
                                    }
                                }
                            });
                        }
                    }
                    CMD_MOVE_LEFT => {
                        if let Some(idx) = info.slot_idx {
                            ACTIVE_DOCK.with(|cell| {
                                if let Ok(mut guard) = cell.try_borrow_mut() {
                                    if let Some(dock) = guard.as_mut() {
                                        dock.move_slot(idx, -1);
                                    }
                                }
                            });
                        }
                    }
                    CMD_MOVE_RIGHT => {
                        if let Some(idx) = info.slot_idx {
                            ACTIVE_DOCK.with(|cell| {
                                if let Ok(mut guard) = cell.try_borrow_mut() {
                                    if let Some(dock) = guard.as_mut() {
                                        dock.move_slot(idx, 1);
                                    }
                                }
                            });
                        }
                    }
                    CMD_REMOVE => {
                        if let Some(idx) = info.slot_idx {
                            ACTIVE_DOCK.with(|cell| {
                                if let Ok(mut guard) = cell.try_borrow_mut() {
                                    if let Some(dock) = guard.as_mut() {
                                        dock.remove_slot_at(idx);
                                    }
                                }
                            });
                        }
                    }
                    CMD_UNDO_REMOVE => {
                        ACTIVE_DOCK.with(|cell| {
                            if let Ok(mut guard) = cell.try_borrow_mut() {
                                if let Some(dock) = guard.as_mut() {
                                    if let Some(entry) = dock.undo_pins.take_if_valid(Instant::now()) {
                                        let idx = entry.index.min(dock.engine.slots.len());
                                        let sz = dock.icon_extract_px();
                                        let sp = Some(extract_shell_icon_sprite_sized(&entry.item, sz));
                                        let exe_stem = if !entry.item.kind.eq_ignore_ascii_case("sys") {
                                            app_linker::resolve_executable_name(&entry.item.target)
                                        } else {
                                            String::new()
                                        };
                                        dock.engine.slots.insert(
                                            idx,
                                            DockSlotState {
                                                config: entry.item,
                                                is_separator: false,
                                                exe_stem,
                                                is_running: false,
                                                current_scale: 1.0,
                                                target_scale: 1.0,
                                                current_lift: 0.0,
                                                target_lift: 0.0,
                                                rest_center: 0.0,
                                                live_center: 0.0,
                                                press_spring: SpringTransition::with_tuning(1.0, 22.0, 0.66),
                                                launch_bounce_start: None,
                                            },
                                        );
                                        dock.sprites.insert(idx, sp);
                                        dock.recompute_geometry_and_resize();
                                        dock.persist_items();
                                        dock.render_and_present();
                                        dock.update_tilt_matrix();
                                    }
                                }
                            }
                        });
                    }
                    CMD_RESET_SIZE => {
                        ACTIVE_DOCK.with(|cell| {
                            if let Ok(mut guard) = cell.try_borrow_mut() {
                                if let Some(dock) = guard.as_mut() {
                                    dock.engine.apply_icon_size(DIVIDER_DEFAULT_ICON_PX);
                                    dock.recompute_geometry_and_resize();
                                    dock.render_and_present();
                                    dock.update_tilt_matrix();
                                }
                            }
                        });
                        let _ = crate::config::save_dock_icon_size(None, DIVIDER_DEFAULT_ICON_PX);
                    }
                    CMD_SETTINGS => {
                        ipc::open_console_tab_on_demand(2);
                    }
                    _ => {}
                }
            }
            0
        }
        WM_TIMER => {
            if wparam == TIMER_SMART_LAYER_ID {
                ACTIVE_DOCK.with(|cell| {
                    if let Ok(mut guard) = cell.try_borrow_mut() {
                        if let Some(dock) = guard.as_mut() {
                            dock.sync_smart_layer();
                        }
                    }
                });
                return 0;
            }
            if wparam == TIMER_RUNNING_REFRESH_ID {
                ACTIVE_DOCK.with(|cell| {
                    if let Ok(mut guard) = cell.try_borrow_mut() {
                        if let Some(dock) = guard.as_mut() {
                            let changed = dock.refresh_running_dots();
                            if changed && !dock.animating {
                                dock.render_and_present();
                            }
                        }
                    }
                });
                return 0;
            }
            if wparam == TIMER_WAVE_ID {
                ACTIVE_DOCK.with(|cell| {
                    let Ok(mut guard) = cell.try_borrow_mut() else {
                        return;
                    };
                    if let Some(dock) = guard.as_mut() {
                        let now = Instant::now();
                        let dt = now.duration_since(dock.last_frame).as_secs_f64();
                        dock.last_frame = now;

                        let mut pt = POINT { x: 0, y: 0 };
                        let (inside, axis) = if unsafe { GetCursorPos(&mut pt) } != 0
                            && !dock.should_yield_to_taskbar(pt)
                        {
                            let lx = (pt.x - dock.win_left) as f64;
                            let ly = (pt.y - dock.win_top) as f64;
                            let (bx, by) = dock.map_client_to_bar(lx, ly);
                            let in_box = dock.engine.hit_test_interactive_2d(bx, by);
                            (in_box, bx)
                        } else {
                            (false, 0.0)
                        };

                        let (any_moving, _) = dock.engine.step_wave_physics(dt, inside, axis);
                        let spring_active = dock.engine.any_press_spring_running(now);
                        dock.render_and_present();

                        if !inside && !any_moving && !spring_active {
                            dock.stop_animating();
                            if dock.summoned_topmost {
                                dock.summoned_topmost = false;
                                dock.apply_layer_zorder();
                            }
                        }
                    }
                });
                return 0;
            }
            0
        }
        WM_LBUTTONUP | WM_MBUTTONUP => {
            let force_new = msg == WM_MBUTTONUP;
            let lx = (lparam & 0xFFFF) as i16 as f64;
            let ly = ((lparam >> 16) & 0xFFFF) as i16 as f64;
            struct PickedDockClick {
                slot_idx: usize,
                item: DockItemConfig,
                activate_running: bool,
                glass_ref: Arc<NativeGlassLib>,
                smtc_ref: Option<Arc<NativeCoreSmtc>>,
                metrics: DesktopGridMetrics,
                skin_name: String,
                host_hwnd: usize,
                pill_right_x: i32,
                pill_top_y: i32,
            }
            let mut picked: Option<PickedDockClick> = None;
            let mut ended_drag_size: Option<i32> = None;
            ACTIVE_DOCK.with(|cell| {
                let Ok(mut guard) = cell.try_borrow_mut() else {
                    return;
                };
                if let Some(dock) = guard.as_mut() {
                    if dock.dragging_divider.take().is_some() {
                        unsafe { ReleaseCapture() };
                        if !dock.animating {
                            dock.set_smooth_active(false);
                        }
                        dock.recompute_geometry_and_resize();
                        dock.render_and_present();
                        dock.update_tilt_matrix();
                        ended_drag_size = Some(dock.engine.cfg.icon_size);
                        return;
                    }
                    if let Some(prev_idx) = dock.pressed_slot.take() {
                        dock.engine.set_slot_pressed(prev_idx, false, Instant::now());
                        dock.ensure_animating();
                    }
                    let (bx, by) = dock.map_client_to_bar(lx, ly);
                    if let Some(idx) = dock.engine.hit_test_slot_2d(bx, by) {
                        let sl = &dock.engine.slots[idx];
                        let (pill_x, pill_y, pill_w, _) = dock.engine.pill_rect();
                        let (anchor_rx, anchor_ty) = if let Some(mat) = dock.active_tilt_matrix.as_ref() {
                            let (px, py) = deskpilot_glass::project_point_2d(
                                mat,
                                (dock.tilt_pad_x + pill_x + pill_w) as f32,
                                (dock.tilt_pad_y + pill_y) as f32,
                            );
                            (dock.win_left + px.round() as i32, dock.win_top + py.round() as i32)
                        } else {
                            (
                                dock.win_left + dock.tilt_pad_x + pill_x + pill_w,
                                dock.win_top + dock.tilt_pad_y + pill_y,
                            )
                        };
                        picked = Some(PickedDockClick {
                            slot_idx: idx,
                            item: sl.config.clone(),
                            activate_running: dock.engine.cfg.activate_running_window,
                            glass_ref: Arc::clone(&dock.glass),
                            smtc_ref: dock.smtc.clone(),
                            metrics: dock.metrics,
                            skin_name: dock.skin_name.clone(),
                            host_hwnd: dock.host_hwnd,
                            pill_right_x: anchor_rx,
                            pill_top_y: anchor_ty,
                        });
                    }
                }
            });
            if let Some(new_sz) = ended_drag_size {
                let _ = crate::config::save_dock_icon_size(None, new_sz);
                return 0;
            }
            if let Some(click) = picked {
                if click.item.kind.eq_ignore_ascii_case("sys")
                    && click.item.target.eq_ignore_ascii_case("power")
                {
                    show_power_popup_menu(hwnd);
                    return 0;
                }
                if click.item.kind.eq_ignore_ascii_case("sys")
                    && click.item.target.eq_ignore_ascii_case("launchpad")
                {
                    ControlCenterManager::close();
                    LaunchpadManager::toggle(&click.skin_name, &click.metrics, Some(&click.glass_ref));
                    return 0;
                }
                if click.item.kind.eq_ignore_ascii_case("sys")
                    && click.item.target.eq_ignore_ascii_case("control_center")
                {
                    LaunchpadManager::close();
                    let h1 = click.host_hwnd;
                    let h2 = click.host_hwnd;
                    let h3 = click.host_hwnd;
                    ControlCenterManager::toggle_above(
                        click.pill_right_x,
                        click.pill_top_y,
                        &click.skin_name,
                        &click.metrics,
                        Some(&click.glass_ref),
                        click.smtc_ref.as_ref(),
                        Some(Arc::new(move || {
                            if h1 != 0 {
                                unsafe { PostMessageW(h1 as HWND, WM_HOST_TOGGLE_OVERLAYS, 0, 0) };
                            }
                        })),
                        Some(Arc::new(move || {
                            if h2 != 0 {
                                unsafe { PostMessageW(h2 as HWND, WM_HOST_TRIGGER_RADIAL, 0, 0) };
                            }
                        })),
                        Some(Arc::new(move || {
                            if h3 != 0 {
                                unsafe { PostMessageW(h3 as HWND, WM_HOST_TRIGGER_TRANSLATE, 0, 0) };
                            }
                        })),
                    );
                    return 0;
                }
                let cold_launched = execute_dock_item_returning_cold_launch(
                    &click.item,
                    click.activate_running,
                    force_new,
                );
                ACTIVE_DOCK.with(|cell| {
                    if let Ok(mut guard) = cell.try_borrow_mut() {
                        if let Some(dock) = guard.as_mut() {
                            if cold_launched {
                                dock.engine.trigger_slot_launch_bounce(click.slot_idx, Instant::now());
                                dock.ensure_animating();
                            }
                            dock.refresh_running_dots();
                            dock.render_and_present();
                        }
                    }
                });
            }
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn resolve_dock_plate_skin_code(dock_cfg: &DockBarConfig, fallback_skin: &str) -> i32 {
    let s = dock_cfg.style.trim();
    if !s.is_empty()
        && !s.eq_ignore_ascii_case("reflection")
        && !s.eq_ignore_ascii_case("minimal")
    {
        encode_zone_skin_code(s)
    } else {
        encode_zone_skin_code(fallback_skin)
    }
}

pub struct DockBarManager;

impl DockBarManager {
    #[allow(clippy::too_many_arguments)]
    pub fn sync(
        dock_cfg: &DockBarConfig,
        skin_name: &str,
        taskbar_auto_hide: bool,
        metrics: &DesktopGridMetrics,
        glass: Option<&Arc<NativeGlassLib>>,
        smtc: Option<&Arc<NativeCoreSmtc>>,
        host_hwnd: usize,
        visible: bool,
    ) {
        if !dock_cfg.enabled {
            Self::destroy();
            return;
        }
        let Some(glass_arc) = glass else {
            return;
        };

        let dpi_x = if metrics.dpi_scale_x > 0.25 {
            metrics.dpi_scale_x
        } else {
            1.0
        };
        let dpi_y = if metrics.dpi_scale_y > 0.25 {
            metrics.dpi_scale_y
        } else {
            1.0
        };
        let corridor_gap_px = (crate::desktop_layout::current_magnetic_gap_px() as f32)
            .clamp(6.0, 12.0)
            * dpi_x;
        let est_pill_h = (dock_cfg.icon_size.clamp(28, 80) as f32 + 18.0) * dpi_y;
        let dock_pill_bottom = (metrics.work_top + metrics.work_h) as f32
            - (dock_cfg.bottom_margin_px as f32 * dpi_y)
            - 10.0 * dpi_y;
        let dock_pill_top = dock_pill_bottom - est_pill_h;
        let side_obstacles: Vec<crate::desktop_layout::RectF> =
            crate::desktop_layout::snapshot_obstacles(Some("system:floating_dock"))
                .into_iter()
                .filter(|o| o.kind != crate::desktop_layout::SurfaceKind::SystemReserved)
                .map(|o| o.rect)
                .collect();
        let corridor_max_pill_w = compute_dock_corridor_max_width(
            metrics.work_left,
            metrics.work_w,
            dock_pill_top,
            dock_pill_bottom,
            dpi_x,
            corridor_gap_px,
            &side_obstacles,
        );

        let sync_sig = crate::config::hash_debug_sig(&(
            dock_cfg,
            skin_name,
            taskbar_auto_hide,
            metrics,
            visible,
            corridor_max_pill_w,
            glass_arc.wallpaper_signature(),
        ));
        let already_synced = LAST_DOCK_SYNC_SIG.with(|s| s.get() == sync_sig)
            && ACTIVE_DOCK.with(|cell| cell.try_borrow().ok().is_some_and(|g| g.is_some()));
        if already_synced {
            return;
        }

        let tilt_deg = if dock_cfg.tilt_angle_deg.is_finite() {
            dock_cfg.tilt_angle_deg.clamp(-45.0, 45.0)
        } else {
            0.0
        };
        let allocated_tilt_deg = allocated_tilt_tier_deg(tilt_deg);
        let mut norm_cfg = dock_cfg.clone();
        norm_cfg.tilt_angle_deg = tilt_deg;

        let dpi = dpi_x as f64;
        let engine = DockWaveEngine::from_config_with_corridor(
            norm_cfg,
            dpi,
            metrics.work_w,
            corridor_max_pill_w,
        );
        if engine.slots.is_empty() {
            Self::destroy();
            return;
        }
        let (base_x, base_y, bar_w, bar_h) = compute_dock_window_rect(&engine, metrics);
        let max_win_w = metrics.screen_w.max(metrics.work_w);
        let max_win_h = metrics.screen_h.max(metrics.work_h);
        let (pad_x, pad_y) =
            compute_tilt_padding(bar_w, bar_h, tilt_deg, max_win_w, max_win_h);
        let x = base_x - pad_x;
        let y = base_y - pad_y;
        let w = bar_w + pad_x * 2;
        let h = bar_h + pad_y * 2;
        let extract_sz = (engine.scaled_base_px() * engine.cfg.hover_scale.clamp(1.0, 1.80))
            .round()
            .clamp(48.0, 128.0) as i32;
        let new_skin_code = resolve_dock_plate_skin_code(dock_cfg, skin_name);

        // Zero-flicker in-place update when Dock HWND is already alive
        let updated_in_place = ACTIVE_DOCK.with(|cell| {
            let Ok(mut guard) = cell.try_borrow_mut() else {
                return false;
            };
            let Some(dock) = guard.as_mut() else {
                return false;
            };
            if dock.hwnd.is_null() {
                return false;
            }
            let old_extract = (dock.engine.scaled_base_px()
                * dock.engine.cfg.hover_scale.clamp(1.0, 1.80))
            .round()
            .clamp(48.0, 128.0) as i32;
            let slots_changed = old_extract != extract_sz
                || dock.engine.slots.len() != engine.slots.len()
                || dock
                    .engine
                    .slots
                    .iter()
                    .zip(engine.slots.iter())
                    .any(|(a, b)| {
                        a.is_separator != b.is_separator
                            || !a.config.kind.eq_ignore_ascii_case(&b.config.kind)
                            || !a.config.target.eq_ignore_ascii_case(&b.config.target)
                    });
            let rect_changed =
                dock.win_left != x || dock.win_top != y || dock.surf_w() != w || dock.surf_h() != h;
            let layer_changed = !dock
                .engine
                .cfg
                .layer_mode
                .eq_ignore_ascii_case(&dock_cfg.layer_mode);

            if slots_changed {
                dock.sprites = engine
                    .slots
                    .iter()
                    .map(|sl| {
                        if sl.is_separator {
                            None
                        } else {
                            Some(extract_shell_icon_sprite_sized(&sl.config, extract_sz))
                        }
                    })
                    .collect();
            }
            dock.engine = engine.clone();
            dock.metrics = *metrics;
            dock.glass = Arc::clone(glass_arc);
            dock.smtc = smtc.cloned();
            dock.host_hwnd = host_hwnd;
            dock.screen_w = metrics.screen_w;
            dock.screen_h = metrics.screen_h;
            dock.taskbar_auto_hide = taskbar_auto_hide;
            dock.skin_name = skin_name.to_string();
            dock.skin_code = new_skin_code;
            dock.base_visible = visible;
            dock.tilt_deg = tilt_deg;
            dock.allocated_tilt_deg = allocated_tilt_deg;
            dock.tilt_pad_x = pad_x;
            dock.tilt_pad_y = pad_y;
            dock.glass_cache.invalidate_all();
            dock.tooltip_key.valid = false;
            dock.tooltip_width_cache.clear();

            if rect_changed {
                dock.win_left = x;
                dock.win_top = y;
                unsafe {
                    SetWindowPos(
                        dock.hwnd,
                        null_mut(),
                        x,
                        y,
                        w,
                        h,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
            }
            if layer_changed {
                unsafe {
                    KillTimer(dock.hwnd, TIMER_SMART_LAYER_ID);
                    if dock_cfg.layer_mode.eq_ignore_ascii_case("smart") {
                        SetTimer(dock.hwnd, TIMER_SMART_LAYER_ID, 650, None);
                    }
                    let z_after = if dock_cfg.layer_mode.eq_ignore_ascii_case("topmost") {
                        HWND_TOPMOST
                    } else {
                        desktop::resolve_above_desktop_anchor(dock.hwnd)
                    };
                    SetWindowPos(
                        dock.hwnd,
                        z_after,
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                    );
                }
            }
            if slots_changed {
                dock.refresh_running_dots();
            }
            dock.sync_smart_layer();
            let show_now = visible && !dock.smart_hidden;
            if !show_now {
                dock.dragging_divider = None;
                dock.stop_animating();
                dock.set_smooth_active(false);
            }
            if allocated_tilt_deg < 0.05 {
                dock.update_tilt_matrix();
            }
            dock.render_and_present();
            if allocated_tilt_deg >= 0.05 {
                dock.update_tilt_matrix();
            }
            unsafe {
                ShowWindow(
                    dock.hwnd,
                    if show_now { SW_SHOWNOACTIVATE } else { SW_HIDE },
                );
            }
            true
        });
        if updated_in_place {
            LAST_DOCK_SYNC_SIG.with(|s| s.set(sync_sig));
            return;
        }

        let sprites: Vec<Option<SpritePbgra>> = engine
            .slots
            .iter()
            .map(|sl| {
                if sl.is_separator {
                    None
                } else {
                    Some(extract_shell_icon_sprite_sized(&sl.config, extract_sz))
                }
            })
            .collect();

        // Tear down old instance cleanly before recreating for new layout
        Self::destroy();

        unsafe {
            let hinst = GetModuleHandleW(null());
            let cls = to_wide_z("DeskPilot.RustHost.FloatingDock");
            let wc = WNDCLASSEXW {
                cbSize: core::mem::size_of::<WNDCLASSEXW>() as u32,
                style: 0x0008, // CS_DBLCLKS for divider double-click reset to 48px
                lpfnWndProc: Some(dock_wnd_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinst,
                hIcon: null_mut(),
                hCursor: null_mut(),
                hbrBackground: null_mut(),
                lpszMenuName: null(),
                lpszClassName: cls.as_ptr(),
                hIconSm: null_mut(),
            };
            RegisterClassExW(&wc);

            let hwnd = CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                cls.as_ptr(),
                cls.as_ptr(),
                WS_POPUP,
                x,
                y,
                w,
                h,
                null_mut(),
                null_mut(),
                hinst,
                null(),
            );
            if hwnd.is_null() {
                return;
            }
            desktop::apply_desktop_overlay_guards(hwnd);
            DragAcceptFiles(hwnd, 1);

            let dcomp_host = glass_arc.create_dcomp_host(hwnd);
            if dcomp_host.is_null() {
                DestroyWindow(hwnd);
                return;
            }

            // Hard parity fix: "smart" stays at desktop layer (above WorkerW/Progman) instead of
            // naked HWND_TOPMOST covering browser/work windows; only "topmost" stays topmost.
            let z_after = if dock_cfg.layer_mode.eq_ignore_ascii_case("topmost") {
                HWND_TOPMOST
            } else {
                desktop::resolve_above_desktop_anchor(hwnd)
            };
            // Position & Z-order while STILL HIDDEN; show only AFTER first DComp frame commits below.
            SetWindowPos(hwnd, z_after, x, y, w, h, SWP_NOACTIVATE);
            SetTimer(hwnd, TIMER_RUNNING_REFRESH_ID, 2500, None);
            if dock_cfg.layer_mode.eq_ignore_ascii_case("smart") {
                SetTimer(hwnd, TIMER_SMART_LAYER_ID, 650, None);
            }

            let mut inner = LiveDockInner {
                hwnd,
                glass: Arc::clone(glass_arc),
                smtc: smtc.cloned(),
                host_hwnd,
                dcomp_host,
                engine,
                metrics: *metrics,
                sprites,
                win_left: x,
                win_top: y,
                screen_w: metrics.screen_w,
                screen_h: metrics.screen_h,
                taskbar_auto_hide,
                skin_name: skin_name.to_string(),
                skin_code: new_skin_code,
                base_visible: visible,
                smart_hidden: false,
                summoned_topmost: false,
                mouse_tracking: false,
                animating: false,
                smooth_active: false,
                last_frame: Instant::now(),
                canvas: Vec::new(),
                glass_cache: DockGlassCache::default(),
                tooltip_glass: Vec::new(),
                tooltip_key: TooltipPlateKey::default(),
                tooltip_width_cache: Vec::new(),
                cached_tray_hwnd: null_mut(),
                pressed_slot: None,
                dragging_divider: None,
                undo_pins: UndoPinBuffer::default(),
                tilt_deg,
                allocated_tilt_deg,
                tilt_pad_x: pad_x,
                tilt_pad_y: pad_y,
                active_tilt_matrix: None,
            };
            inner.refresh_running_dots();
            inner.render_and_present();
            inner.update_tilt_matrix();
            ShowWindow(hwnd, if visible { SW_SHOWNOACTIVATE } else { SW_HIDE });
            inner.sync_smart_layer();

            let prev = ACTIVE_DOCK.with(|cell| {
                cell.try_borrow_mut().ok().and_then(|mut g| g.replace(inner))
            });
            drop(prev);
            LAST_DOCK_SYNC_SIG.with(|s| s.set(sync_sig));
        }
    }

    /// Returns the live screen rect `(x, y, w, h)` of the active Floating Dock's visible glass pill,
    /// stripping transparent hover headroom and side expansion padding.
    pub fn active_screen_rect() -> Option<(i32, i32, i32, i32)> {
        ACTIVE_DOCK.with(|cell| {
            let guard = cell.try_borrow().ok()?;
            let dock = guard.as_ref()?;
            if dock.hwnd.is_null() {
                return None;
            }
            let mut rc: RECT = unsafe { core::mem::zeroed() };
            let (wx, wy) = if unsafe { GetWindowRect(dock.hwnd, &mut rc) } != 0
                && rc.right > rc.left
                && rc.bottom > rc.top
            {
                (rc.left, rc.top)
            } else {
                (dock.win_left, dock.win_top)
            };
            let (px, py, pw, ph) = dock.engine.pill_rect();
            if pw > 0 && ph > 0 {
                Some((wx + dock.tilt_pad_x + px, wy + dock.tilt_pad_y + py, pw, ph))
            } else {
                None
            }
        })
    }

    /// Updates live Z-axis tilt (`-45°..=+45°`) on the active Dock window:
    /// same padding tier refreshes DirectComposition `Matrix4x4` at 60fps with ZERO surface redraw;
    /// crossing a tier (`0 / 25 / 45`) symmetrically resizes padding while keeping the bar center fixed.
    pub fn apply_live_tilt(angle_deg: f64) {
        let changed = ACTIVE_DOCK.with(|cell| {
            if let Ok(mut guard) = cell.try_borrow_mut() {
                if let Some(dock) = guard.as_mut() {
                    let prev = dock.tilt_deg;
                    dock.apply_live_tilt(angle_deg);
                    return (dock.tilt_deg - prev).abs() > 1e-6;
                }
            }
            false
        });
        if changed {
            LAST_DOCK_SYNC_SIG.with(|s| s.set(0));
        }
    }

    #[allow(dead_code)]
    pub fn set_visible(visible: bool) {
        ACTIVE_DOCK.with(|cell| {
            if let Ok(mut guard) = cell.try_borrow_mut() {
                if let Some(dock) = guard.as_mut() {
                    if !visible {
                        dock.dragging_divider = None;
                        dock.stop_animating();
                        dock.set_smooth_active(false);
                    }
                    if !dock.hwnd.is_null() {
                        unsafe {
                            ShowWindow(
                                dock.hwnd,
                                if visible { SW_SHOWNOACTIVATE } else { SW_HIDE },
                            );
                        }
                    }
                }
            }
        });
    }

    pub fn summon_raise() {
        ACTIVE_DOCK.with(|cell| {
            if let Ok(mut guard) = cell.try_borrow_mut() {
                if let Some(dock) = guard.as_mut() {
                    if !dock.hwnd.is_null() {
                        dock.summoned_topmost = true;
                        dock.smart_hidden = false;
                        unsafe {
                            ShowWindow(dock.hwnd, SW_SHOWNOACTIVATE);
                            SetWindowPos(
                                dock.hwnd,
                                HWND_TOPMOST,
                                0,
                                0,
                                0,
                                0,
                                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                            );
                        }
                    }
                }
            }
        });
    }

    /// Lightweight live-wallpaper glass refresh: repaints the Dock optical surface in-place
    /// when `wp_sig` changed with ZERO `SetWindowPos`, ZERO Z-order changes, and ZERO window teardown.
    pub fn repaint_glass_only() {
        ACTIVE_DOCK.with(|cell| {
            if let Ok(mut guard) = cell.try_borrow_mut() {
                if let Some(dock) = guard.as_mut() {
                    if dock.base_visible && !dock.smart_hidden && !dock.hwnd.is_null() {
                        let sig = dock.current_backdrop_sig();
                        if sig != dock.glass_cache.wp_sig {
                            dock.tooltip_key.valid = false;
                            dock.render_and_present();
                        }
                    }
                }
            }
        });
    }

    pub fn destroy() {
        LAST_DOCK_SYNC_SIG.with(|s| s.set(0));
        let old = ACTIVE_DOCK.with(|cell| {
            cell.try_borrow_mut().ok().and_then(|mut g| g.take())
        });
        drop(old);
    }
}

/// Releases transient blur/patch scratch buffers while the Dock is idle and not dragging.
/// Persistent optical caches (`plate_pbgra`, `canvas`, `strip_raw`, `strip_blur`) are untouched.
pub fn trim_idle_scratch() {
    ACTIVE_DOCK.with(|cell| {
        if let Ok(mut guard) = cell.try_borrow_mut() {
            if let Some(dock) = guard.as_mut() {
                if !dock.animating && dock.dragging_divider.is_none() && dock.pressed_slot.is_none() {
                    dock.glass_cache.raw_patch.clear();
                    dock.glass_cache.raw_patch.shrink_to_fit();
                    dock.glass_cache.blur_patch.clear();
                    dock.glass_cache.blur_patch.shrink_to_fit();
                    dock.glass_cache.blur_scratch = BlurScratch::default();
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_dock_cfg() -> DockBarConfig {
        let mut cfg = DockBarConfig::default();
        cfg.enabled = true;
        cfg.icon_size = 48;
        cfg.icon_spacing = 12;
        cfg.items = vec![
            DockItemConfig {
                id: "s1".into(),
                label: "此电脑".into(),
                kind: "sys".into(),
                target: "thispc".into(),
                arguments: String::new(),
            },
            DockItemConfig {
                id: "sep".into(),
                label: String::new(),
                kind: "separator".into(),
                target: String::new(),
                arguments: String::new(),
            },
            DockItemConfig {
                id: "s2".into(),
                label: "回收站".into(),
                kind: "sys".into(),
                target: "recycle".into(),
                arguments: String::new(),
            },
        ];
        cfg
    }

    #[test]
    fn dock_2d_hit_test_rejects_transparent_headroom_and_side_margins() {
        let eng = DockWaveEngine::from_config_with_dpi(sample_dock_cfg(), 1.0, 1920);
        let first_x = eng.slots[0].live_center;
        // 10px from top of window is empty headroom above icons -> must be click-through!
        assert!(!eng.hit_test_interactive_2d(first_x, 10.0));
        assert!(eng.hit_test_slot_2d(first_x, 10.0).is_none());
        // Far-left margin outside pill -> click-through!
        assert!(!eng.hit_test_interactive_2d(2.0, eng.baseline_y - 20.0));
        // Directly on icon -> interactive & hits slot 0!
        assert!(eng.hit_test_interactive_2d(first_x, eng.baseline_y - 24.0));
        assert_eq!(eng.hit_test_slot_2d(first_x, eng.baseline_y - 24.0), Some(0));
    }

    #[test]
    fn dock_high_dpi_scales_icons_and_negative_monitor_clamps_properly() {
        let eng_1x = DockWaveEngine::from_config_with_dpi(sample_dock_cfg(), 1.0, 1920);
        let eng_2x = DockWaveEngine::from_config_with_dpi(sample_dock_cfg(), 2.0, 3840);
        assert!((eng_2x.scaled_base_px() - eng_1x.scaled_base_px() * 2.0).abs() < 1.0);
        assert!(eng_2x.win_w > eng_1x.win_w);

        let neg_mon = DesktopGridMetrics {
            work_left: -1920,
            work_top: 0,
            work_w: 1920,
            work_h: 1040,
            screen_w: 1920,
            screen_h: 1080,
            dpi_scale_x: 1.0,
            dpi_scale_y: 1.0,
            ..DesktopGridMetrics::default()
        };
        let (x, _, _, _) = compute_dock_window_rect(&eng_1x, &neg_mon);
        assert!(x < 0, "expected negative X on left monitor, got {}", x);
    }

    #[test]
    fn dock_floating_shadow_margins_clamp_safely_within_window_padding() {
        // Normal spacious Dock window at 100% DPI -> generous (16, 10, 16, 24) Gaussian shadow gutter
        let eng = DockWaveEngine::from_config_with_dpi(sample_dock_cfg(), 1.0, 1920);
        let (px, py, pw, ph) = eng.pill_rect();
        let (sl, st, sr, sb) =
            compute_dock_shadow_margins(px, py, pw, ph, eng.win_w, eng.win_h, eng.effective_scale());
        assert_eq!((sl, st, sr, sb), (16, 10, 16, 24));
        assert!(px - sl >= 0 && py - st >= 0);
        assert!(px + pw + sr <= eng.win_w && py + ph + sb <= eng.win_h);

        // Edge-clamped / tiny Dock window -> strictly clamped, zero OOB possible
        let (c_sl, c_st, c_sr, c_sb) = compute_dock_shadow_margins(2, 2, 196, 40, 200, 44, 1.0);
        assert_eq!((c_sl, c_st, c_sr, c_sb), (2, 2, 2, 2));
        let (z_sl, z_st, z_sr, z_sb) = compute_dock_shadow_margins(0, 0, 120, 32, 120, 32, 1.0);
        assert_eq!((z_sl, z_st, z_sr, z_sb), (0, 0, 0, 0));
    }

    #[test]
    fn dock_launch_bounce_hops_smoothly_and_settles_to_zero_cpu() {
        // Peak of hop 1 > peak of hop 2 > peak of hop 3, then settles cleanly to None
        let p0 = compute_launch_bounce_offset_px(0.225, 48.0).expect("hop 1 active");
        let p1 = compute_launch_bounce_offset_px(0.675, 48.0).expect("hop 2 active");
        let p2 = compute_launch_bounce_offset_px(1.125, 48.0).expect("hop 3 active");
        assert!(p0 > p1 && p1 > p2 && p2 > 0.0, "expected damped hops: {p0}, {p1}, {p2}");
        assert!(compute_launch_bounce_offset_px(1.40, 48.0).is_none());

        let mut eng = DockWaveEngine::from_config_with_dpi(sample_dock_cfg(), 1.0, 1920);
        let t0 = Instant::now();
        eng.trigger_slot_launch_bounce(0, t0);
        assert!(eng.any_press_spring_running(t0 + Duration::from_millis(100)));
        assert!(eng.slot_launch_bounce_px(0, t0 + Duration::from_millis(225)) > 10.0);
        // After 1.5s, launch bounce clears itself so timer shuts down to 0% idle CPU
        assert!(!eng.any_press_spring_running(t0 + Duration::from_millis(1500)));
        assert!(eng.slots[0].launch_bounce_start.is_none());
    }

    #[test]
    fn dock_tilt_tiers_padding_and_project_unproject_round_trip() {
        assert_eq!(allocated_tilt_tier_deg(0.0), 0.0);
        assert_eq!(allocated_tilt_tier_deg(0.049), 0.0);
        assert_eq!(allocated_tilt_tier_deg(-0.049), 0.0);
        assert_eq!(allocated_tilt_tier_deg(0.05), 25.0);
        assert_eq!(allocated_tilt_tier_deg(-25.0), 25.0);
        assert_eq!(allocated_tilt_tier_deg(25.01), 45.0);
        assert_eq!(allocated_tilt_tier_deg(-45.0), 45.0);
        assert_eq!(allocated_tilt_tier_deg(f64::NAN), 0.0);

        assert!(build_z_tilt_matrix(100.0, 50.0, 0.0).is_none());
        assert!(build_z_tilt_matrix(100.0, 50.0, 0.04).is_none());
        assert_eq!(compute_tilt_padding(600, 160, 0.04, 1920, 1080), (0, 0));

        let eng = DockWaveEngine::from_config_with_dpi(sample_dock_cfg(), 1.0, 1920);
        let bw = eng.win_w;
        let bh = eng.win_h;
        let slot0_x = eng.slots[0].live_center;
        let slot0_y = eng.baseline_y - 24.0;

        for &deg in &[-30.0f64, 0.0, 30.0] {
            let (pad_x, pad_y) = compute_tilt_padding(bw, bh, deg, 1920, 1080);
            let surf_w = (bw + pad_x * 2) as f32;
            let surf_h = (bh + pad_y * 2) as f32;
            let px = pad_x as f32 + bw as f32 * 0.5;
            let py = pad_y as f32 + bh as f32 * 0.5;
            let mat = build_z_tilt_matrix(px, py, deg);
            if deg.abs() < 0.05 {
                assert!(mat.is_none());
                assert_eq!((pad_x, pad_y), (0, 0));
            } else {
                let m = mat.as_ref().expect("non-zero tilt matrix");
                // All 4 bar corners remain unclipped inside padded surface
                for &(cx, cy) in &[
                    (pad_x as f32, pad_y as f32),
                    (pad_x as f32 + bw as f32, pad_y as f32),
                    (pad_x as f32 + bw as f32, pad_y as f32 + bh as f32),
                    (pad_x as f32, pad_y as f32 + bh as f32),
                ] {
                    let (sx, sy) = deskpilot_glass::project_point_2d(m, cx, cy);
                    assert!(
                        sx >= 0.0 && sx <= surf_w && sy >= 0.0 && sy <= surf_h,
                        "corner ({cx},{cy}) clipped at {deg}deg: ({sx},{sy}) vs ({surf_w},{surf_h})"
                    );
                }
                // Project -> unproject round-trip error < 1e-3
                for &(bx, by) in &[(0.0, 0.0), (slot0_x, slot0_y), (bw as f64, bh as f64)] {
                    let (sx, sy) = deskpilot_glass::project_point_2d(
                        m,
                        pad_x as f32 + bx as f32,
                        pad_y as f32 + by as f32,
                    );
                    let (rx, ry) =
                        unproject_client_to_bar(Some(m), pad_x, pad_y, sx as f64, sy as f64);
                    assert!(
                        (rx - bx).abs() < 1e-3 && (ry - by).abs() < 1e-3,
                        "round-trip drift at {deg}deg: ({bx},{by}) -> ({rx},{ry})"
                    );
                }
                // Slot hit-test matches after project -> unproject
                let (sx, sy) = deskpilot_glass::project_point_2d(
                    m,
                    pad_x as f32 + slot0_x as f32,
                    pad_y as f32 + slot0_y as f32,
                );
                let (ux, uy) =
                    unproject_client_to_bar(Some(m), pad_x, pad_y, sx as f64, sy as f64);
                assert!(eng.hit_test_interactive_2d(ux, uy));
                assert_eq!(eng.hit_test_slot_2d(ux, uy), Some(0));
            }
        }
    }
}
