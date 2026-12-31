//! Pure-Rust Flagship 6-Column Top-Center Dynamic Island (`DynamicIslandWindow.cs` + `IslandNotificationMonitor.cs` 1:1 parity):
//! - Collapsed pill (`328x38`, radius `19`): blue dot + live SMTC Now-Playing / brand + `HH:MM ▾` -> ~0% CPU
//! - Live Notification Alert capsule (`424x54`, radius `22`):
//!   * Channel A: `RegisterShellHookWindow` (`HSHELL_FLASH` 0x8006) for WeChat / QQ / Telegram / DingTalk / Feishu / Discord / WxWork / Slack / Teams
//!   * Channel B: `SetWinEventHook` (`EVENT_OBJECT_SHOW` only) for Windows 10/11 Toast banners & WeChat/QQ tray popups
//!   * Strict fullscreen / borderless game / maximized window suppression (`SWP_NOACTIVATE`, zero focus steal)
//! - Expanded 6-Column Glass Console (`min(1044, max(780, work_w - 64)) x 196`, radius `24`):
//!   0) Quick toolbar (`✦`, `📁`, `⚙`, `▴`) + Live SMTC Media Player (`⏮`, `▶/⏸`, `⏭`)
//!   1) Today + Chinese Lunar + Week of Year + Live Weather (`wttr.in` cached async)
//!   2) Interactive Month Calendar (`‹`/`›` month navigation + Today `#EF4444` badge)
//!   3) Interactive Today Todo list (synced with `Widgets.TodoItems` in `config.json`, toggle + wheel + inline `+` input)
//!   4) Giant Crisp Digital Clock
//!   5) Live `CPU / GPU / MEM` 3-Ring Performance Gauges (auto-pauses & releases PDH when collapsed!)
//! - Pure `deskpilot-glass` real Snell optical refraction + 4-stage Rolled Bevel + 3D Fresnel fallback + DirectComposition

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::time::{Duration, Instant};

use deskpilot_glass::{
    OverlayBitmapLayer, OverlayEllipse, OverlayLine, OverlayPrimitive, OverlayPrismaticRim,
    OverlayRichText, OverlayRoundedRect, OverlayTextAlign, PrismaticRimParams, SpringTransition,
    measure_text_size,
};
use windows_sys::Win32::Foundation::{CloseHandle, HWND, LPARAM, LRESULT, RECT, SYSTEMTIME, WPARAM};
use windows_sys::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows_sys::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow, ScreenToClient,
    ValidateRect,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
use windows_sys::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows_sys::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, SetFocus, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    GWL_EXSTYLE, GetClassNameW, GetClientRect, GetCursorPos, GetForegroundWindow, GetWindowLongW,
    GetWindowRect, GetWindowThreadProcessId, HWND_NOTOPMOST, HWND_TOPMOST, IsIconic, IsWindow,
    IsWindowVisible, KillTimer, LoadCursorW, MF_STRING, PostMessageW, RegisterClassExW,
    RegisterWindowMessageW, SW_HIDE, SW_RESTORE, SW_SHOWNOACTIVATE, SWP_FRAMECHANGED,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SetCursor,
    SetForegroundWindow, SetTimer, SetWindowLongW, SetWindowPos, ShowWindow, TPM_BOTTOMALIGN,
    TPM_RIGHTBUTTON, TrackPopupMenu, WM_ACTIVATE, WM_APP, WM_CHAR, WM_COMMAND, WM_DESTROY,
    WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL,
    WM_PAINT, WM_RBUTTONUP, WM_SETCURSOR, WM_TIMER, WM_WINDOWPOSCHANGING, WNDCLASSEXW,
    WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_POPUP,
};

use crate::clipboard::{
    read_system_clipboard_text, write_system_clipboard_files, write_system_clipboard_text,
};
use crate::config::{
    DesktopGridMetrics, DesktopWidgetsConfig, DynamicIslandConfig, TodoItemConfig,
    save_dynamic_island_flag, save_todo_items_to_config,
};
use crate::control_center::RoundedAlbumArtCache;
use crate::desktop::to_wide_z;
use crate::glass::{
    AdaptiveTextPalette, DESKTOP_TEXT_MUTED, DESKTOP_TEXT_PRIMARY, DESKTOP_TEXT_SECONDARY,
    DESKTOP_TEXT_SHADOW, GlassSkin, LiveScreenBackdropPatch, NativeGlassLib,
    adapt_ring_gauge_texts, encode_zone_skin_code, parse_hex_argb, push_desktop_glass_text,
    resolve_concentric_inner_radius_px, resolve_unified_outer_radius_px,
};
use crate::ime_edit::{
    TextEditAction, TextEditState, WM_IME_COMPOSITION, WM_IME_ENDCOMPOSITION, WM_IME_SETCONTEXT,
    WM_IME_STARTCOMPOSITION, disable_ime_for_window, enable_ime_for_window, is_ctrl_down,
    is_shift_down, strip_ime_composition_window_flag,
};
use crate::ipc;
use crate::launcher;
use crate::providers::{
    TelemetrySnapshot, WeatherData, append_ring_gauge_primitives, cached_weather,
    compute_lunar_info, day_of_week, days_in_gregorian_month, release_perf_resources,
    request_weather_async, sample_telemetry_now,
};
use crate::smtc::{
    NativeCoreSmtc, SMTC_CMD_NEXT, SMTC_CMD_PLAY_PAUSE, SMTC_CMD_PREV, SmtcSnapshot,
};
use crate::widgets::base::{MediaGlyphKind, push_media_transport_glyph};

#[link(name = "user32")]
unsafe extern "system" {
    fn RegisterShellHookWindow(hwnd: HWND) -> i32;
    fn DeregisterShellHookWindow(hwnd: HWND) -> i32;
    fn InternalGetWindowText(hwnd: HWND, lpString: *mut u16, nMaxCount: i32) -> i32;
    fn ShowWindowAsync(hwnd: HWND, nCmdShow: i32) -> i32;
}

const TIMER_CLOCK_ID: usize = 11;
const TIMER_ALERT_DISMISS_ID: usize = 12;
const TIMER_MORPH_ID: usize = 13;
const TIMER_PERF_ID: usize = 14;
const TIMER_CARET_ID: usize = 15;
const TIMER_MEDIA_FEEDBACK_ID: usize = 16;
const TIMER_MEDIA_FEEDBACK_LATE_ID: usize = 17;
const TIMER_EXPANDED_WATCH_ID: usize = 18;
const TIMER_SHELF_FEEDBACK_ID: usize = 19;
const EXPANDED_AUTO_COLLAPSE_DEBOUNCE_MS: u128 = 260;
const WM_MOUSELEAVE_MSG: u32 = 0x02A3;
const WM_CAPTURECHANGED_MSG: u32 = 0x0215;
const MK_LBUTTON_MASK: usize = 0x0001;
const HTCLIENT_VAL: i32 = 1;
const IDC_ARROW: *const u16 = 32512 as *const u16;
const IDC_IBEAM: *const u16 = 32513 as *const u16;
const IDC_HAND: *const u16 = 32649 as *const u16;

const WM_ISLAND_WEATHER_DONE: u32 = WM_APP + 0x431;
const WM_ISLAND_PERF_READY: u32 = WM_APP + 0x432;
const WM_HOST_SYNC_OVERLAYS: u32 = WM_APP + 0x203;

const HSHELL_FLASH: usize = 0x8006;
const EVENT_OBJECT_SHOW: u32 = 0x8002;
const WINEVENT_OUTOFCONTEXT: u32 = 0x0000;
const WINEVENT_SKIPOWNPROCESS: u32 = 0x0002;
const OBJID_WINDOW: i32 = 0;
const WA_INACTIVE: usize = 0;

const CMD_MENU_TOGGLE: usize = 3101;
const CMD_MENU_SETTINGS: usize = 3102;
const CMD_MENU_DISABLE: usize = 3103;

const CN_MONTHS: [&str; 12] = [
    "一月", "二月", "三月", "四月", "五月", "六月", "七月", "八月", "九月", "十月", "十一月",
    "十二月",
];
const WKS_SHORT: [&str; 7] = ["周日", "周一", "周二", "周三", "周四", "周五", "周六"];
const WKS_FULL: [&str; 7] = [
    "星期日", "星期一", "星期二", "星期三", "星期四", "星期五", "星期六",
];

mod layout;
mod notify;
mod render;
mod shelf;

#[allow(unused_imports)]
pub use layout::{
    ExpandedColumnBounds, ExpandedHitTarget, IslandAlertInfo, IslandMode,
    compute_expanded_column_rects, compute_island_rect, hit_test_alert_point,
    hit_test_expanded_action, hit_test_expanded_point, match_app_profile,
};
use layout::format_local_clock_and_date;
pub use notify::should_suppress_for_fullscreen;
use notify::{activate_alert_target, start_notification_monitor, stop_notification_monitor};
#[allow(unused_imports)]
pub use shelf::{ShelfHitTarget, ShelfItem, ShelfState};

// --- Island UI State & DirectComposition Renderer ---

struct IslandInner {
    hwnd: HWND,
    host_hwnd: usize,
    dcomp_host: *mut c_void,
    cfg: DynamicIslandConfig,
    widgets_cfg: DesktopWidgetsConfig,
    metrics: DesktopGridMetrics,
    mode: IslandMode,
    glass: Option<Arc<NativeGlassLib>>,
    smtc: Option<Arc<NativeCoreSmtc>>,
    media: SmtcSnapshot,
    album_art: RoundedAlbumArtCache,
    active_alert: Option<IslandAlertInfo>,
    cal_year: i32,
    cal_month: u32,
    weather: WeatherData,
    perf: TelemetrySnapshot,
    perf_timer_active: bool,
    todo_items: Vec<TodoItemConfig>,
    todo_scroll: usize,
    todo_input: String,
    todo_edit: TextEditState,
    todo_input_focused: bool,
    caret_visible: bool,
    tick_counter: u32,
    last_collapsed_sig: u64,
    morph_w: SpringTransition,
    morph_h: SpringTransition,
    morphing: bool,
    smooth_active: bool,
    last_morph_rect: (i32, i32, i32, i32),
    backdrop_buf: Vec<u8>,
    alert_live_backdrop: Option<LiveScreenBackdropPatch>,
    alert_backdrop_gen: u64,
    alert_captured_fg: usize,
    alert_shown_at: Option<Instant>,
    last_plate_sig: u64,
    last_plate_alert_gen: u64,
    last_plate_w: i32,
    last_plate_h: i32,
    last_plate_sx: i32,
    last_plate_sy: i32,
    last_plate_mode: IslandMode,
    last_plate_skin: i32,
    last_plate_rim_key: i32,
    card_corner_radius: i32,
    prismatic_rim_intensity: f32,
    last_plate_rebuild: Option<Instant>,
    expanded_at: Option<Instant>,
    expanded_baseline_fg: usize,
    expanded_watch_timer_active: bool,
    hover_target: Option<ExpandedHitTarget>,
    pressed_target: Option<ExpandedHitTarget>,
    mouse_tracking: bool,
    shelf: ShelfState,
    shelf_ole: Option<shelf::ShelfOleRegistration>,
    pre_shelf_mode: IslandMode,
    shelf_hover_target: Option<ShelfHitTarget>,
    shelf_pressed_target: Option<ShelfHitTarget>,
}

fn is_desktop_shell_window(hwnd: HWND) -> bool {
    if hwnd.is_null() {
        return true;
    }
    unsafe {
        if IsWindowVisible(hwnd) == 0 || IsIconic(hwnd) != 0 {
            return true;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == GetCurrentProcessId() {
            return true;
        }
        let mut cloaked = 0i32;
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED as u32,
            &mut cloaked as *mut i32 as *mut c_void,
            core::mem::size_of::<i32>() as u32,
        ) == 0
            && cloaked != 0
        {
            return true;
        }
        let mut buf = [0u16; 96];
        let len = GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        if len <= 0 {
            return true;
        }
        let cls = String::from_utf16_lossy(&buf[..len as usize]);
        let lower = cls.to_ascii_lowercase();
        if crate::desktop::is_deskpilot_overlay_class(&lower) {
            return true;
        }
        matches!(
            lower.as_str(),
            "progman"
                | "workerw"
                | "shelldll_defview"
                | "syslistview32"
                | "shell_traywnd"
                | "shell_secondarytraywnd"
                | "notifyiconoverflowwindow"
                | "topleveloverflowwindow"
                | "multitaskingviewframe"
                | "taskswitcherwnd"
                | "taskswitcheroverlaywnd"
                | "xamlexplorerhostislandwindow"
                | "windows.ui.core.corewindow"
                | "shell_lightdismissoverlay"
                | "applicationmanager_desktopshellwindow"
                | "topbar"
                | "topbar_trayfly"
                | "topbar_preview"
                | "#32768"
                | "ime"
                | "msctfime ui"
        )
    }
}

#[inline]
fn should_auto_collapse_for_foreground(
    mode: IslandMode,
    elapsed_since_expand_ms: Option<u128>,
    todo_input_focused: bool,
    self_hwnd: usize,
    fg_hwnd: usize,
    baseline_fg: usize,
    is_desktop_shell_fg: bool,
) -> bool {
    if mode != IslandMode::Expanded || fg_hwnd == 0 || fg_hwnd == self_hwnd {
        return false;
    }
    if todo_input_focused && fg_hwnd == self_hwnd {
        return false;
    }
    if is_desktop_shell_fg {
        return false;
    }
    let Some(elapsed) = elapsed_since_expand_ms else {
        return false;
    };
    if elapsed < EXPANDED_AUTO_COLLAPSE_DEBOUNCE_MS {
        return false;
    }
    baseline_fg == 0 || fg_hwnd != baseline_fg
}

impl IslandInner {
    fn dpi(&self) -> f32 {
        if self.metrics.dpi_scale_x > 0.1 {
            self.metrics.dpi_scale_x
        } else {
            1.0
        }
    }

    fn refresh_media(&mut self) {
        if let Some(s) = self.smtc.as_ref() {
            self.media = s.query_snapshot();
        }
        let _ = self.sync_album_art();
    }

    fn schedule_media_feedback(&self) {
        if !self.hwnd.is_null() {
            unsafe {
                SetTimer(self.hwnd, TIMER_MEDIA_FEEDBACK_ID, 180, None);
                SetTimer(self.hwnd, TIMER_MEDIA_FEEDBACK_LATE_ID, 550, None);
            }
        }
    }

    fn sync_album_art(&mut self) -> bool {
        if self.mode == IslandMode::Expanded {
            let dpi = self.dpi();
            let (_, _, w, h) = compute_island_rect(IslandMode::Expanded, &self.cfg, &self.metrics);
            let outer_r = resolve_unified_outer_radius_px(
                self.card_corner_radius,
                dpi,
                w.max(1) as f32,
                h.max(1) as f32,
            );
            let cov_sz = 44.0 * dpi;
            let cov_rad = resolve_concentric_inner_radius_px(outer_r, 12.0 * dpi, cov_sz, cov_sz);
            let ratio = if cov_sz > 0.0 {
                (cov_rad / cov_sz).clamp(0.0, 0.5)
            } else {
                0.0
            };
            self.album_art.sync(self.media.has_session, ratio)
        } else {
            let had = !self.album_art.is_empty();
            self.album_art.clear();
            had
        }
    }

    fn hit_test_expanded_client(&self, x: f32, y: f32) -> ExpandedHitTarget {
        if self.mode != IslandMode::Expanded || self.hwnd.is_null() {
            return ExpandedHitTarget::None;
        }
        let mut rc: RECT = unsafe { core::mem::zeroed() };
        if unsafe { GetClientRect(self.hwnd, &mut rc) } == 0 {
            return ExpandedHitTarget::None;
        }
        let w = (rc.right - rc.left) as f32;
        let h = (rc.bottom - rc.top) as f32;
        let dpi = self.dpi();
        let add_h = 26.0 * dpi;
        let cols = compute_expanded_column_rects(w, h, dpi);
        let add_top = cols.pad_y + cols.inner_h - add_h;
        let list_top = cols.pad_y + 24.0 * dpi;
        let max_vis = (((add_top - list_top) / (22.0 * dpi)).floor() as usize).clamp(1, 6);
        let vis_cnt = self
            .todo_items
            .len()
            .saturating_sub(self.todo_scroll)
            .min(max_vis);
        hit_test_expanded_point(x, y, w, h, dpi, vis_cnt)
    }

    fn mark_expanded_entered(&mut self) {
        self.expanded_at = Some(Instant::now());
        let fg = unsafe { GetForegroundWindow() };
        self.expanded_baseline_fg = if fg.is_null() || fg == self.hwnd || is_desktop_shell_window(fg) {
            0
        } else {
            fg as usize
        };
    }

    fn is_drag_active(&self) -> bool {
        shelf::should_block_auto_collapse(&self.shelf, shelf::is_global_drag_active())
    }

    fn hit_test_shelf_client(&self, x: f32, y: f32) -> ShelfHitTarget {
        if self.mode != IslandMode::Shelf || self.hwnd.is_null() {
            return ShelfHitTarget::None;
        }
        let mut rc: RECT = unsafe { core::mem::zeroed() };
        if unsafe { GetClientRect(self.hwnd, &mut rc) } == 0 {
            return ShelfHitTarget::None;
        }
        let w = (rc.right - rc.left) as f32;
        let h = (rc.bottom - rc.top) as f32;
        shelf::hit_test_shelf_point(x, y, w, h, self.dpi(), &self.shelf)
    }

    fn sync_shelf_ole_registration(&mut self) {
        if self.cfg.shelf_enabled && !self.hwnd.is_null() {
            if self.shelf_ole.is_none() {
                self.shelf_ole = Some(shelf::ShelfOleRegistration::register(self.hwnd));
            }
        } else if self.shelf_ole.is_some() {
            self.shelf_ole.take();
        }
    }

    fn enter_shelf_mode(&mut self) {
        if !self.cfg.shelf_enabled {
            return;
        }
        if !self.hwnd.is_null() {
            unsafe { KillTimer(self.hwnd, TIMER_ALERT_DISMISS_ID) };
        }
        self.active_alert = None;
        self.alert_shown_at = None;
        if self.mode != IslandMode::Shelf {
            self.pre_shelf_mode = match self.mode {
                IslandMode::Expanded => IslandMode::Expanded,
                IslandMode::Collapsed => IslandMode::Collapsed,
                IslandMode::Alert => {
                    if self.cfg.expanded {
                        IslandMode::Expanded
                    } else {
                        IslandMode::Collapsed
                    }
                }
                IslandMode::Shelf => self.pre_shelf_mode,
            };
            self.capture_topmost_live_backdrop(IslandMode::Shelf);
            self.mode = IslandMode::Shelf;
            self.apply_mode_geometry(true);
        } else {
            self.present_glass();
        }
    }

    fn leave_shelf_mode(&mut self, next_mode: IslandMode) {
        if self.mode != IslandMode::Shelf {
            return;
        }
        self.shelf.inbound_drag_hover = false;
        self.shelf.drag_candidate = None;
        self.shelf_hover_target = None;
        self.shelf_pressed_target = None;
        self.clear_topmost_live_backdrop();
        self.mode = next_mode;
        if next_mode == IslandMode::Collapsed {
            self.cfg.expanded = false;
            let _ = save_dynamic_island_flag(None, "Expanded", false);
            ipc::notify_console_host_refresh("island");
        } else if next_mode == IslandMode::Expanded {
            self.mark_expanded_entered();
        }
        self.last_collapsed_sig = 0;
        self.apply_mode_geometry(true);
    }

    fn sync_expanded_watch_timer(&mut self) {
        if self.hwnd.is_null() {
            return;
        }
        let want = self.mode == IslandMode::Expanded && !self.is_drag_active();
        if want {
            if self.expanded_at.is_none() {
                self.mark_expanded_entered();
            }
            if !self.expanded_watch_timer_active {
                self.expanded_watch_timer_active = true;
                unsafe { SetTimer(self.hwnd, TIMER_EXPANDED_WATCH_ID, 200, None) };
            }
        } else {
            if self.expanded_watch_timer_active {
                self.expanded_watch_timer_active = false;
                unsafe { KillTimer(self.hwnd, TIMER_EXPANDED_WATCH_ID) };
            }
            if self.mode != IslandMode::Expanded {
                self.expanded_at = None;
                self.expanded_baseline_fg = 0;
                self.hover_target = None;
                self.pressed_target = None;
            }
        }
    }

    fn collapse_from_expanded(&mut self) {
        if self.mode != IslandMode::Expanded {
            return;
        }
        self.set_input_focus(false);
        self.hover_target = None;
        self.pressed_target = None;
        self.expanded_at = None;
        self.expanded_baseline_fg = 0;
        self.mode = IslandMode::Collapsed;
        self.cfg.expanded = false;
        let _ = save_dynamic_island_flag(None, "Expanded", false);
        ipc::notify_console_host_refresh("island");
        self.apply_mode_geometry(true);
    }

    fn maybe_auto_collapse_for_external_foreground(&mut self) -> bool {
        if self.mode != IslandMode::Expanded || self.hwnd.is_null() || self.is_drag_active() {
            return false;
        }
        let fg = unsafe { GetForegroundWindow() };
        let fg_raw = fg as usize;
        let is_shell = is_desktop_shell_window(fg);
        if fg == self.hwnd || is_shell {
            self.expanded_baseline_fg = 0;
            return false;
        }
        let elapsed = self.expanded_at.map(|t| t.elapsed().as_millis());
        if should_auto_collapse_for_foreground(
            self.mode,
            elapsed,
            self.todo_input_focused,
            self.hwnd as usize,
            fg_raw,
            self.expanded_baseline_fg,
            is_shell,
        ) {
            self.collapse_from_expanded();
            return true;
        }
        false
    }

    /// Captures the actual live screen pixels (including whatever application window sits at
    /// top-center) directly behind the Alert / topmost Island bounds while excluding our own HWND.
    /// Called ONCE before elevating to `HWND_TOPMOST` (and again only if the foreground window
    /// changes while the Alert is still up) so morph frames refract real app UI at 0 BitBlt/frame.
    fn capture_topmost_live_backdrop(&mut self, target_mode: IslandMode) {
        let Some(glass) = self.glass.as_ref() else {
            return;
        };
        let (ax, ay, aw, ah) = compute_island_rect(target_mode, &self.cfg, &self.metrics);
        let pad = 26;
        let cap_l = ax - pad;
        let cap_t = ay - pad;
        let cap_w = aw + pad * 2;
        let cap_h = ah + pad * 2;
        if let Some(patch) =
            glass.capture_live_screen_backdrop(self.hwnd, cap_l, cap_t, cap_w, cap_h, 5)
        {
            self.alert_live_backdrop = Some(patch);
            self.alert_backdrop_gen = self.alert_backdrop_gen.wrapping_add(1).max(1);
            self.alert_captured_fg = unsafe { GetForegroundWindow() as usize };
            self.last_plate_alert_gen = 0;
        }
    }

    fn clear_topmost_live_backdrop(&mut self) {
        if self.alert_live_backdrop.is_some() {
            self.alert_live_backdrop = None;
            self.alert_captured_fg = 0;
            self.last_plate_alert_gen = 0;
            self.last_plate_sig = 0;
        }
    }

    fn sync_perf_timer(&mut self) {
        if self.hwnd.is_null() {
            return;
        }
        let want = self.mode == IslandMode::Expanded;
        if want && !self.perf_timer_active {
            self.perf_timer_active = true;
            self.perf = sample_telemetry_now();
            unsafe { SetTimer(self.hwnd, TIMER_PERF_ID, 1500, None) };
        } else if !want && self.perf_timer_active {
            self.perf_timer_active = false;
            unsafe { KillTimer(self.hwnd, TIMER_PERF_ID) };
            release_perf_resources();
        }
    }

    fn todo_input_ime_anchor(&self) -> (i32, i32, i32) {
        let dpi = self.dpi();
        let (fw, fh) = if !self.hwnd.is_null() {
            let mut rc: RECT = unsafe { core::mem::zeroed() };
            if unsafe { GetClientRect(self.hwnd, &mut rc) } != 0 {
                (
                    (rc.right - rc.left).max(1) as f32,
                    (rc.bottom - rc.top).max(1) as f32,
                )
            } else {
                let (_, _, w, h) = compute_island_rect(self.mode, &self.cfg, &self.metrics);
                (w.max(1) as f32, h.max(1) as f32)
            }
        } else {
            let (_, _, w, h) = compute_island_rect(self.mode, &self.cfg, &self.metrics);
            (w.max(1) as f32, h.max(1) as f32)
        };
        let cols = compute_expanded_column_rects(fw, fh, dpi);
        let c3_l = cols.col_x[3] + 6.0 * dpi;
        let c3_r = cols.col_x[3] + cols.col_w[3] - 10.0 * dpi;
        let add_h = 26.0 * dpi;
        let add_top = cols.pad_y + cols.inner_h - add_h;
        let plus_sz = 20.0 * dpi;
        let plus_x = c3_r - plus_sz - 4.0 * dpi;
        let text_l = c3_l + 8.0 * dpi;
        let text_r = (plus_x - 4.0 * dpi).max(text_l + 16.0);
        let font_sz = 10.6 * dpi;
        let (full_display, _, _) = self.todo_edit.display_text_with_composition();
        let caret_byte = self.todo_edit.caret_byte_in_display().min(full_display.len());
        let caret_dx = measure_text_size(&full_display[..caret_byte], font_sz, false, 4096.0, false).0;
        let caret_x = (text_l + caret_dx).min(text_r).round() as i32;
        let caret_y = (add_top + 2.0 * dpi).round() as i32;
        let line_h = (add_h - 2.0 * dpi).max(16.0 * dpi).round() as i32;
        (caret_x, caret_y, line_h)
    }

    fn set_input_focus(&mut self, focused: bool) {
        if self.todo_input_focused == focused {
            return;
        }
        self.todo_input_focused = focused;
        self.caret_visible = focused;
        if focused {
            self.expanded_baseline_fg = 0;
            self.todo_edit.sync_external(&self.todo_input);
            ISLAND_INPUT_FOCUSED.with(|c| c.set(true));
            self.capture_topmost_live_backdrop(self.mode);
        } else {
            self.todo_edit.handle_ime_end_composition();
            self.todo_input.clone_from(&self.todo_edit.text);
            if !matches!(self.mode, IslandMode::Alert | IslandMode::Shelf) {
                self.clear_topmost_live_backdrop();
            }
        }
        if self.hwnd.is_null() {
            if !focused {
                ISLAND_INPUT_FOCUSED.with(|c| c.set(false));
            }
            return;
        }
        unsafe {
            let ex = GetWindowLongW(self.hwnd, GWL_EXSTYLE) as u32;
            if focused {
                enable_ime_for_window(self.hwnd);
                ISLAND_ZORDER_UNLOCKED.with(|c| c.set(true));
                SetWindowLongW(self.hwnd, GWL_EXSTYLE, (ex & !WS_EX_NOACTIVATE) as i32);
                SetWindowPos(
                    self.hwnd,
                    HWND_TOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_FRAMECHANGED,
                );
                SetForegroundWindow(self.hwnd);
                SetFocus(self.hwnd);
                ISLAND_ZORDER_UNLOCKED.with(|c| c.set(false));
                let (cx, cy, lh) = self.todo_input_ime_anchor();
                TextEditState::handle_ime_start_composition(self.hwnd, cx, cy, lh);
                SetTimer(self.hwnd, TIMER_CARET_ID, 520, None);
            } else {
                KillTimer(self.hwnd, TIMER_CARET_ID);
                disable_ime_for_window(self.hwnd);
                SetWindowLongW(self.hwnd, GWL_EXSTYLE, (ex | WS_EX_NOACTIVATE) as i32);
                if !matches!(self.mode, IslandMode::Alert | IslandMode::Shelf) {
                    ISLAND_ZORDER_UNLOCKED.with(|c| c.set(true));
                    SetWindowPos(
                        self.hwnd,
                        HWND_NOTOPMOST,
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                    );
                    ISLAND_INPUT_FOCUSED.with(|c| c.set(false));
                    let anchor = crate::desktop::resolve_above_desktop_anchor(self.hwnd);
                    SetWindowPos(
                        self.hwnd,
                        anchor,
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                    );
                    ISLAND_ZORDER_UNLOCKED.with(|c| c.set(false));
                } else {
                    ISLAND_INPUT_FOCUSED.with(|c| c.set(false));
                    SetWindowPos(
                        self.hwnd,
                        null_mut(),
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                    );
                }
            }
        }
    }

    fn add_inline_todo(&mut self) {
        self.todo_edit.handle_ime_end_composition();
        self.todo_input.clone_from(&self.todo_edit.text);
        let txt = self.todo_edit.text.trim().to_string();
        if txt.is_empty() {
            return;
        }
        let (_, hhmm, _, _) = format_local_clock_and_date();
        let id = format!(
            "td_{:x}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(1)
        );
        self.todo_items.push(TodoItemConfig {
            id,
            title: txt,
            time_hint: hhmm,
            done: false,
        });
        self.todo_edit.clear();
        self.todo_input.clear();
        self.todo_scroll = 0;
        let _ = save_todo_items_to_config(None, &self.todo_items);
        crate::widgets::WidgetsManager::refresh_todos_from_config();
    }

    fn cal_month_year_str(&self) -> i32 {
        self.cal_year
    }

    fn set_smooth_active(&mut self, active: bool) {
        if self.smooth_active == active {
            return;
        }
        self.smooth_active = active;
        if active {
            crate::glass::begin_smooth_interaction();
        } else {
            crate::glass::end_smooth_interaction();
        }
    }

    fn stop_morph(&mut self) {
        if self.morphing {
            self.morphing = false;
            if !self.hwnd.is_null() {
                unsafe { KillTimer(self.hwnd, TIMER_MORPH_ID) };
            }
        }
        self.set_smooth_active(false);
    }

    fn calibrate_zorder(&self) {
        if self.hwnd.is_null() {
            return;
        }
        // Transient Alert banners, active File Shelf, or inline text input stay topmost so users
        // can drop files from/to WeChat/Browser/Explorer cleanly; Collapsed & Expanded desktop
        // Island stay pinned cleanly above WorkerW/Progman.
        let want_topmost =
            matches!(self.mode, IslandMode::Alert | IslandMode::Shelf) || self.todo_input_focused;
        unsafe {
            ISLAND_ZORDER_UNLOCKED.with(|c| c.set(true));
            if want_topmost {
                SetWindowPos(
                    self.hwnd,
                    HWND_TOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            } else {
                SetWindowPos(
                    self.hwnd,
                    HWND_NOTOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
                let anchor = crate::desktop::resolve_above_desktop_anchor(self.hwnd);
                SetWindowPos(
                    self.hwnd,
                    anchor,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
            ISLAND_ZORDER_UNLOCKED.with(|c| c.set(false));
        }
    }

    fn apply_mode_geometry(&mut self, visible: bool) {
        if self.hwnd.is_null() {
            return;
        }
        if self.mode != IslandMode::Expanded {
            self.set_input_focus(false);
            self.album_art.clear();
            self.hover_target = None;
            self.pressed_target = None;
        }
        if self.mode != IslandMode::Shelf {
            self.shelf_hover_target = None;
            self.shelf_pressed_target = None;
            self.shelf.drag_candidate = None;
        }
        self.sync_perf_timer();
        self.sync_expanded_watch_timer();
        let (_, _, tw, th) = compute_island_rect(self.mode, &self.cfg, &self.metrics);
        self.last_morph_rect = (0, 0, 0, 0);
        if !visible {
            self.album_art.clear();
            self.stop_morph();
            self.morph_w = SpringTransition::with_tuning(tw as f32, 18.0, 0.74);
            self.morph_h = SpringTransition::with_tuning(th as f32, 18.0, 0.74);
            self.calibrate_zorder();
            self.step_morph_geometry(Instant::now(), false);
            return;
        }
        let now = Instant::now();
        self.morph_w.set_target(tw as f32, now);
        self.morph_h.set_target(th as f32, now);
        let running = self.morph_w.is_running(now) || self.morph_h.is_running(now);
        if running {
            if !self.morphing {
                self.morphing = true;
                unsafe { SetTimer(self.hwnd, TIMER_MORPH_ID, 8, None) };
            }
            self.set_smooth_active(true);
        } else {
            self.stop_morph();
        }
        // Calibrate Z-order once at the start of showing/expanding (never per-frame during morph).
        self.calibrate_zorder();
        self.step_morph_geometry(now, visible);
    }

    fn step_morph_geometry(&mut self, now: Instant, show_window: bool) {
        if self.hwnd.is_null() {
            return;
        }
        let (_, y, _, _) = compute_island_rect(self.mode, &self.cfg, &self.metrics);
        let w = self.morph_w.value_at(now).round().max(120.0) as i32;
        let h = self.morph_h.value_at(now).round().max(28.0) as i32;
        let dpi_x = self.dpi();
        let raw_x = self.metrics.work_left
            + ((self.metrics.work_w - w) / 2)
            + ((self.cfg.horizontal_offset_px as f32) * dpi_x).round() as i32;
        let min_x = self.metrics.work_left;
        let max_x = (self.metrics.work_left + self.metrics.work_w - w).max(min_x);
        let x = raw_x.clamp(min_x, max_x);

        let still_running = self.morph_w.is_running(now) || self.morph_h.is_running(now);
        let just_settled = self.morphing && !still_running;
        let rect = (x, y, w, h);

        if self.morphing && !show_window && !just_settled && rect == self.last_morph_rect {
            return;
        }
        self.last_morph_rect = rect;

        unsafe {
            SetWindowPos(
                self.hwnd,
                null_mut(),
                x,
                y,
                w,
                h,
                SWP_NOZORDER | SWP_NOACTIVATE | if show_window { SWP_SHOWWINDOW } else { 0 },
            );
        }

        if just_settled {
            self.stop_morph();
            // Calibrate Z-order once when the morph animation finishes/settles.
            self.calibrate_zorder();
        }

        self.present_glass();
    }

    fn show_context_menu_for(hwnd: HWND, expanded: bool) {
        if hwnd.is_null() {
            return;
        }
        unsafe {
            let menu = CreatePopupMenu();
            if menu.is_null() {
                return;
            }
            let toggle_lbl = if expanded {
                "▴ 收起顶部灵动岛"
            } else {
                "▾ 展开顶部灵动岛"
            };
            for (id, text) in [
                (CMD_MENU_TOGGLE, toggle_lbl),
                (CMD_MENU_SETTINGS, "⚙ 切换灵动岛皮肤与设置"),
                (CMD_MENU_DISABLE, "✕ 关闭顶部灵动岛"),
            ] {
                let w = to_wide_z(text);
                AppendMenuW(menu, MF_STRING, id, w.as_ptr());
            }
            let mut pt = windows_sys::Win32::Foundation::POINT { x: 0, y: 0 };
            GetCursorPos(&mut pt);
            SetForegroundWindow(hwnd);
            TrackPopupMenu(menu, TPM_RIGHTBUTTON | TPM_BOTTOMALIGN, pt.x, pt.y, 0, hwnd, null());
            DestroyMenu(menu);
        }
    }
}

impl Drop for IslandInner {
    fn drop(&mut self) {
        self.stop_morph();
        self.album_art.clear();
        ISLAND_INPUT_FOCUSED.with(|c| c.set(false));
        ISLAND_ZORDER_UNLOCKED.with(|c| c.set(false));
        if self.perf_timer_active {
            release_perf_resources();
            self.perf_timer_active = false;
        }
        if !self.dcomp_host.is_null() {
            if let Some(g) = self.glass.as_ref() {
                g.destroy_dcomp_host(self.dcomp_host);
            }
            self.dcomp_host = null_mut();
        }
        // Revoke OLE IDropTarget & uninitialize OLE BEFORE DestroyWindow(self.hwnd)!
        self.shelf_ole.take();
        if !self.hwnd.is_null() {
            unsafe {
                KillTimer(self.hwnd, TIMER_CLOCK_ID);
                KillTimer(self.hwnd, TIMER_ALERT_DISMISS_ID);
                KillTimer(self.hwnd, TIMER_MORPH_ID);
                KillTimer(self.hwnd, TIMER_PERF_ID);
                KillTimer(self.hwnd, TIMER_CARET_ID);
                KillTimer(self.hwnd, TIMER_MEDIA_FEEDBACK_ID);
                KillTimer(self.hwnd, TIMER_MEDIA_FEEDBACK_LATE_ID);
                KillTimer(self.hwnd, TIMER_EXPANDED_WATCH_ID);
                KillTimer(self.hwnd, TIMER_SHELF_FEEDBACK_ID);
                DestroyWindow(self.hwnd);
            }
            self.hwnd = null_mut();
        }
    }
}

thread_local! {
    static ACTIVE_ISLAND: RefCell<Option<IslandInner>> = const { RefCell::new(None) };
    static LAST_ISLAND_SYNC_SIG: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static ISLAND_ZORDER_UNLOCKED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static ISLAND_INPUT_FOCUSED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(self) fn handle_shelf_drag_enter() {
    ACTIVE_ISLAND.with(|cell| {
        if let Ok(mut guard) = cell.try_borrow_mut() {
            if let Some(isl) = guard.as_mut() {
                if !isl.cfg.shelf_enabled {
                    return;
                }
                isl.shelf.inbound_drag_hover = true;
                isl.sync_expanded_watch_timer();
                isl.enter_shelf_mode();
            }
        }
    });
}

pub(self) fn handle_shelf_drag_leave() {
    ACTIVE_ISLAND.with(|cell| {
        if let Ok(mut guard) = cell.try_borrow_mut() {
            if let Some(isl) = guard.as_mut() {
                isl.shelf.inbound_drag_hover = false;
                if isl.mode == IslandMode::Shelf && isl.shelf.is_empty() {
                    let restore = isl.pre_shelf_mode;
                    isl.leave_shelf_mode(restore);
                } else {
                    isl.sync_expanded_watch_timer();
                    if isl.mode == IslandMode::Shelf {
                        isl.present_glass();
                    }
                }
            }
        }
    });
}

pub(self) fn handle_shelf_drop(paths: Vec<String>) {
    ACTIVE_ISLAND.with(|cell| {
        if let Ok(mut guard) = cell.try_borrow_mut() {
            if let Some(isl) = guard.as_mut() {
                isl.shelf.inbound_drag_hover = false;
                if !isl.cfg.shelf_enabled {
                    return;
                }
                let added = isl.shelf.add_paths(&paths);
                isl.shelf.mark_drop_feedback(added, Instant::now());
                isl.last_collapsed_sig = 0;
                if !isl.hwnd.is_null() {
                    unsafe { SetTimer(isl.hwnd, TIMER_SHELF_FEEDBACK_ID, 1850, None) };
                }
                isl.enter_shelf_mode();
            }
        }
    });
}

unsafe extern "system" fn island_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_TIMER => {
            if wparam == TIMER_ALERT_DISMISS_ID {
                unsafe { KillTimer(hwnd, TIMER_ALERT_DISMISS_ID) };
                ACTIVE_ISLAND.with(|cell| {
                    if let Ok(mut guard) = cell.try_borrow_mut() {
                        if let Some(isl) = guard.as_mut() {
                            if isl.mode == IslandMode::Alert {
                                isl.active_alert = None;
                                isl.alert_shown_at = None;
                                isl.clear_topmost_live_backdrop();
                                isl.mode = if isl.cfg.expanded {
                                    IslandMode::Expanded
                                } else {
                                    IslandMode::Collapsed
                                };
                                isl.apply_mode_geometry(true);
                            }
                        }
                    }
                });
                return 0;
            }
            if wparam == TIMER_MORPH_ID {
                ACTIVE_ISLAND.with(|cell| {
                    if let Ok(mut guard) = cell.try_borrow_mut() {
                        if let Some(isl) = guard.as_mut() {
                            isl.step_morph_geometry(Instant::now(), false);
                        }
                    }
                });
                return 0;
            }
            if wparam == TIMER_PERF_ID {
                let snap = sample_telemetry_now();
                ACTIVE_ISLAND.with(|cell| {
                    if let Ok(mut guard) = cell.try_borrow_mut() {
                        if let Some(isl) = guard.as_mut() {
                            if isl.mode == IslandMode::Expanded {
                                isl.perf = snap;
                                isl.present_glass();
                            }
                        }
                    }
                });
                return 0;
            }
            if wparam == TIMER_CARET_ID {
                ACTIVE_ISLAND.with(|cell| {
                    if let Ok(mut guard) = cell.try_borrow_mut() {
                        if let Some(isl) = guard.as_mut() {
                            if isl.todo_input_focused {
                                isl.caret_visible = !isl.caret_visible;
                                isl.present_glass();
                            }
                        }
                    }
                });
                return 0;
            }
            if wparam == TIMER_MEDIA_FEEDBACK_ID || wparam == TIMER_MEDIA_FEEDBACK_LATE_ID {
                unsafe { KillTimer(hwnd, wparam) };
                ACTIVE_ISLAND.with(|cell| {
                    if let Ok(mut guard) = cell.try_borrow_mut() {
                        if let Some(isl) = guard.as_mut() {
                            isl.refresh_media();
                            isl.last_collapsed_sig = 0;
                            isl.present_glass();
                        }
                    }
                });
                return 0;
            }
            if wparam == TIMER_EXPANDED_WATCH_ID {
                if crate::desktop::is_host_suspended() || shelf::is_global_drag_active() {
                    return 0;
                }
                ACTIVE_ISLAND.with(|cell| {
                    if let Ok(mut guard) = cell.try_borrow_mut() {
                        if let Some(isl) = guard.as_mut() {
                            let _ = isl.maybe_auto_collapse_for_external_foreground();
                        }
                    }
                });
                return 0;
            }
            if wparam == TIMER_SHELF_FEEDBACK_ID {
                unsafe { KillTimer(hwnd, TIMER_SHELF_FEEDBACK_ID) };
                ACTIVE_ISLAND.with(|cell| {
                    if let Ok(mut guard) = cell.try_borrow_mut() {
                        if let Some(isl) = guard.as_mut() {
                            isl.shelf.clear_feedback();
                            if isl.mode == IslandMode::Shelf {
                                isl.present_glass();
                            }
                        }
                    }
                });
                return 0;
            }
            if wparam == TIMER_CLOCK_ID {
                if crate::desktop::is_host_suspended() {
                    return 0;
                }
                ACTIVE_ISLAND.with(|cell| {
                    if let Ok(mut guard) = cell.try_borrow_mut() {
                        if let Some(isl) = guard.as_mut() {
                            if isl.maybe_auto_collapse_for_external_foreground() {
                                return;
                            }
                            isl.tick_counter = isl.tick_counter.wrapping_add(1);
                            if isl.tick_counter % 2 == 0 {
                                isl.refresh_media();
                            }
                            if isl.mode == IslandMode::Expanded && isl.tick_counter % 120 == 0 {
                                request_weather_async(
                                    &isl.widgets_cfg.weather_city,
                                    false,
                                    isl.hwnd as usize,
                                    WM_ISLAND_WEATHER_DONE,
                                );
                            }
                            if matches!(isl.mode, IslandMode::Alert | IslandMode::Shelf) {
                                let fg_now = unsafe { GetForegroundWindow() as usize };
                                if fg_now != isl.alert_captured_fg {
                                    isl.capture_topmost_live_backdrop(isl.mode);
                                }
                            }
                            // Avoid redundant 1Hz full DComp redraw when collapsed and static
                            if isl.mode == IslandMode::Collapsed && !isl.media.is_playing {
                                let (_, hm, _, _) = format_local_clock_and_date();
                                let sig = crate::config::hash_debug_sig(&(
                                    &hm,
                                    &isl.media.title,
                                    &isl.media.artist,
                                    isl.media.has_session,
                                    isl.media.is_playing,
                                    isl.todo_items.len(),
                                    isl.cfg.shelf_enabled,
                                    isl.shelf.len(),
                                ));
                                if sig == isl.last_collapsed_sig {
                                    return;
                                }
                                isl.last_collapsed_sig = sig;
                            }
                            isl.present_glass();
                        }
                    }
                });
                return 0;
            }
            0
        }
        WM_WINDOWPOSCHANGING => {
            let unlocked = ISLAND_ZORDER_UNLOCKED.with(|c| c.get())
                || ISLAND_INPUT_FOCUSED.with(|c| c.get());
            let lock_desktop = if unlocked {
                false
            } else {
                ACTIVE_ISLAND.with(|cell| {
                    cell.try_borrow()
                        .ok()
                        .and_then(|g| {
                            g.as_ref().map(|isl| {
                                !matches!(isl.mode, IslandMode::Alert | IslandMode::Shelf)
                                    && !isl.todo_input_focused
                            })
                        })
                        .unwrap_or(false)
                })
            };
            crate::desktop::handle_desktop_overlay_poschanging(hwnd, lparam, lock_desktop);
            0
        }
        WM_ISLAND_WEATHER_DONE => {
            ACTIVE_ISLAND.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(isl) = guard.as_mut() {
                        isl.weather = cached_weather(&isl.widgets_cfg.weather_city);
                        isl.present_glass();
                    }
                }
            });
            0
        }
        WM_ISLAND_PERF_READY => {
            let snap = sample_telemetry_now();
            ACTIVE_ISLAND.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(isl) = guard.as_mut() {
                        isl.perf = snap;
                        isl.present_glass();
                    }
                }
            });
            0
        }
        WM_ACTIVATE => {
            if (wparam & 0xFFFF) == WA_INACTIVE {
                ACTIVE_ISLAND.with(|cell| {
                    if let Ok(mut guard) = cell.try_borrow_mut() {
                        if let Some(isl) = guard.as_mut() {
                            let was_focused = isl.todo_input_focused;
                            if was_focused {
                                isl.set_input_focus(false);
                            }
                            if !isl.maybe_auto_collapse_for_external_foreground() && was_focused {
                                isl.present_glass();
                            }
                        }
                    }
                });
            }
            0
        }
        WM_SETCURSOR => {
            if (lparam & 0xFFFF) as i32 == HTCLIENT_VAL {
                let mut pt = windows_sys::Win32::Foundation::POINT { x: 0, y: 0 };
                unsafe {
                    GetCursorPos(&mut pt);
                    ScreenToClient(hwnd, &mut pt);
                }
                let cursor_id = ACTIVE_ISLAND.with(|cell| {
                    cell.try_borrow()
                        .ok()
                        .and_then(|g| {
                            let isl = g.as_ref()?;
                            Some(match isl.mode {
                                IslandMode::Collapsed | IslandMode::Alert => IDC_HAND,
                                IslandMode::Expanded => {
                                    match isl.hit_test_expanded_client(pt.x as f32, pt.y as f32) {
                                        ExpandedHitTarget::None => IDC_ARROW,
                                        ExpandedHitTarget::TodoInput => IDC_IBEAM,
                                        _ => IDC_HAND,
                                    }
                                }
                                IslandMode::Shelf => {
                                    match isl.hit_test_shelf_client(pt.x as f32, pt.y as f32) {
                                        ShelfHitTarget::None => IDC_ARROW,
                                        _ => IDC_HAND,
                                    }
                                }
                            })
                        })
                        .unwrap_or(IDC_ARROW)
                });
                unsafe {
                    let hcur = LoadCursorW(null_mut(), cursor_id);
                    if !hcur.is_null() {
                        SetCursor(hcur);
                    }
                }
                return 1;
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_MOUSEMOVE => {
            let x = (lparam & 0xFFFF) as i16 as f32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as f32;
            let lbtn_down = (wparam & MK_LBUTTON_MASK) != 0;
            let mut outbound_drag_paths: Option<Vec<String>> = None;
            ACTIVE_ISLAND.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(isl) = guard.as_mut() {
                        if !isl.mouse_tracking {
                            let mut tme = TRACKMOUSEEVENT {
                                cbSize: core::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                                dwFlags: TME_LEAVE,
                                hwndTrack: hwnd,
                                dwHoverTime: 0,
                            };
                            if unsafe { TrackMouseEvent(&mut tme) } != 0 {
                                isl.mouse_tracking = true;
                            }
                        }
                        if isl.mode == IslandMode::Expanded {
                            let hit = isl.hit_test_expanded_client(x, y);
                            let next_hover = if hit == ExpandedHitTarget::None {
                                None
                            } else {
                                Some(hit)
                            };
                            if next_hover != isl.hover_target {
                                isl.hover_target = next_hover;
                                isl.present_glass();
                            }
                        } else if isl.mode == IslandMode::Shelf {
                            if let Some(cand) = isl.shelf.drag_candidate {
                                if !lbtn_down {
                                    isl.shelf.drag_candidate = None;
                                } else {
                                    let thresh = shelf::SHELF_DRAG_THRESHOLD_DIP * isl.dpi();
                                    let dx = x - cand.start_x;
                                    let dy = y - cand.start_y;
                                    if dx * dx + dy * dy >= thresh * thresh {
                                        isl.shelf.drag_candidate = None;
                                        let paths = match cand.kind {
                                            shelf::ShelfDragKind::Single(idx) => isl
                                                .shelf
                                                .items
                                                .get(idx)
                                                .map(|it| vec![it.path.clone()])
                                                .unwrap_or_default(),
                                            shelf::ShelfDragKind::All => isl.shelf.all_paths(),
                                        };
                                        if !paths.is_empty() {
                                            isl.shelf.outbound_drag_active = true;
                                            isl.sync_expanded_watch_timer();
                                            isl.present_glass();
                                            outbound_drag_paths = Some(paths);
                                            return;
                                        }
                                    }
                                }
                            }
                            let hit = isl.hit_test_shelf_client(x, y);
                            let next_hover = if hit == ShelfHitTarget::None {
                                None
                            } else {
                                Some(hit)
                            };
                            if next_hover != isl.shelf_hover_target {
                                isl.shelf_hover_target = next_hover;
                                isl.present_glass();
                            }
                        }
                    }
                }
            });
            if let Some(paths) = outbound_drag_paths {
                // Release our capture & RefCell borrow BEFORE DoDragDrop's nested modal loop!
                unsafe { ReleaseCapture() };
                let (dropped, _) = shelf::start_outbound_drag(&paths);
                ACTIVE_ISLAND.with(|cell| {
                    if let Ok(mut guard) = cell.try_borrow_mut() {
                        if let Some(isl) = guard.as_mut() {
                            isl.shelf.outbound_drag_active = false;
                            isl.shelf_pressed_target = None;
                            isl.shelf_hover_target = None;
                            if dropped {
                                isl.shelf.mark_custom_feedback(
                                    format!("已拖出 {} 项文件", paths.len()),
                                    Instant::now(),
                                );
                                if !isl.hwnd.is_null() {
                                    unsafe { SetTimer(isl.hwnd, TIMER_SHELF_FEEDBACK_ID, 1850, None) };
                                }
                            }
                            isl.sync_expanded_watch_timer();
                            isl.present_glass();
                        }
                    }
                });
            }
            0
        }
        WM_CAPTURECHANGED_MSG => {
            ACTIVE_ISLAND.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(isl) = guard.as_mut() {
                        isl.shelf.drag_candidate = None;
                        if isl.shelf_pressed_target.take().is_some() && isl.mode == IslandMode::Shelf
                        {
                            isl.present_glass();
                        }
                    }
                }
            });
            0
        }
        WM_MOUSELEAVE_MSG => {
            ACTIVE_ISLAND.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(isl) = guard.as_mut() {
                        isl.mouse_tracking = false;
                        let exp_changed = isl.hover_target.take().is_some()
                            | isl.pressed_target.take().is_some();
                        let shelf_changed = isl.shelf_hover_target.take().is_some()
                            | (isl.shelf.drag_candidate.is_none()
                                && isl.shelf_pressed_target.take().is_some());
                        if (exp_changed && isl.mode == IslandMode::Expanded)
                            || (shelf_changed && isl.mode == IslandMode::Shelf)
                        {
                            isl.present_glass();
                        }
                    }
                }
            });
            0
        }
        WM_LBUTTONDOWN => {
            let x = (lparam & 0xFFFF) as i16 as f32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as f32;
            let mut capture_hwnd: Option<HWND> = None;
            ACTIVE_ISLAND.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(isl) = guard.as_mut() {
                        if isl.mode == IslandMode::Expanded {
                            let hit = isl.hit_test_expanded_client(x, y);
                            let next_pressed = if hit == ExpandedHitTarget::None {
                                None
                            } else {
                                Some(hit)
                            };
                            if next_pressed != isl.pressed_target || next_pressed != isl.hover_target
                            {
                                isl.hover_target = next_pressed.clone();
                                isl.pressed_target = next_pressed;
                                isl.present_glass();
                            }
                        } else if isl.mode == IslandMode::Shelf {
                            let hit = isl.hit_test_shelf_client(x, y);
                            let next_pressed = if hit == ShelfHitTarget::None {
                                None
                            } else {
                                Some(hit)
                            };
                            isl.shelf.drag_candidate = match hit {
                                ShelfHitTarget::Card(idx) => {
                                    capture_hwnd = Some(hwnd);
                                    Some(shelf::ShelfDragCandidate {
                                        start_x: x,
                                        start_y: y,
                                        kind: shelf::ShelfDragKind::Single(idx),
                                    })
                                }
                                ShelfHitTarget::DragAll if !isl.shelf.is_empty() => {
                                    capture_hwnd = Some(hwnd);
                                    Some(shelf::ShelfDragCandidate {
                                        start_x: x,
                                        start_y: y,
                                        kind: shelf::ShelfDragKind::All,
                                    })
                                }
                                _ => None,
                            };
                            if next_pressed != isl.shelf_pressed_target
                                || next_pressed != isl.shelf_hover_target
                            {
                                isl.shelf_hover_target = next_pressed;
                                isl.shelf_pressed_target = next_pressed;
                                isl.present_glass();
                            }
                        }
                    }
                }
            });
            if let Some(ch) = capture_hwnd {
                unsafe { SetCapture(ch) };
            }
            0
        }
        WM_IME_SETCONTEXT => {
            let focused = ACTIVE_ISLAND.with(|cell| {
                cell.try_borrow()
                    .ok()
                    .and_then(|g| g.as_ref().map(|isl| isl.todo_input_focused))
                    .unwrap_or(false)
            });
            let lp = if focused {
                strip_ime_composition_window_flag(lparam)
            } else {
                lparam
            };
            unsafe { DefWindowProcW(hwnd, msg, wparam, lp) }
        }
        WM_IME_STARTCOMPOSITION => {
            let anchor = ACTIVE_ISLAND.with(|cell| {
                cell.try_borrow().ok().and_then(|g| {
                    g.as_ref()
                        .filter(|isl| isl.todo_input_focused)
                        .map(|isl| isl.todo_input_ime_anchor())
                })
            });
            if let Some((cx, cy, lh)) = anchor {
                TextEditState::handle_ime_start_composition(hwnd, cx, cy, lh);
                return 0;
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_IME_COMPOSITION => {
            let mut suppress_def = false;
            ACTIVE_ISLAND.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(isl) = guard.as_mut() {
                        if isl.todo_input_focused {
                            let (cx, cy, lh) = isl.todo_input_ime_anchor();
                            let outcome =
                                isl.todo_edit.handle_ime_composition(hwnd, lparam, cx, cy, lh);
                            isl.todo_input.clone_from(&isl.todo_edit.text);
                            if outcome.changed {
                                let (ncx, ncy, nlh) = isl.todo_input_ime_anchor();
                                TextEditState::handle_ime_start_composition(hwnd, ncx, ncy, nlh);
                                isl.caret_visible = true;
                                isl.present_glass();
                            }
                            if outcome.handled_result {
                                suppress_def = true;
                            }
                        }
                    }
                }
            });
            if suppress_def {
                return 0;
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_IME_ENDCOMPOSITION => {
            ACTIVE_ISLAND.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(isl) = guard.as_mut() {
                        let had_comp = !isl.todo_edit.composition.is_empty();
                        isl.todo_edit.handle_ime_end_composition();
                        if had_comp {
                            isl.present_glass();
                        }
                    }
                }
            });
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_KEYDOWN => {
            let vk = wparam as u32;
            let ctrl = is_ctrl_down();
            let shift = is_shift_down();
            let mut handled = false;
            ACTIVE_ISLAND.with(|cell| {
                let Ok(mut guard) = cell.try_borrow_mut() else {
                    return;
                };
                if let Some(isl) = guard.as_mut() {
                    if isl.todo_input_focused {
                        let act = isl.todo_edit.handle_keydown(
                            vk,
                            ctrl,
                            shift,
                            read_system_clipboard_text,
                            |s| {
                                let _ = write_system_clipboard_text(s);
                            },
                        );
                        match act {
                            TextEditAction::Cancel => {
                                isl.set_input_focus(false);
                                isl.present_glass();
                                handled = true;
                            }
                            TextEditAction::Submit => {
                                isl.add_inline_todo();
                                isl.present_glass();
                                handled = true;
                            }
                            TextEditAction::TextChanged | TextEditAction::CaretOrSelectionChanged => {
                                isl.todo_input.clone_from(&isl.todo_edit.text);
                                let (cx, cy, lh) = isl.todo_input_ime_anchor();
                                TextEditState::handle_ime_start_composition(hwnd, cx, cy, lh);
                                isl.caret_visible = true;
                                isl.present_glass();
                                handled = true;
                            }
                            TextEditAction::Copied => {
                                handled = true;
                            }
                            TextEditAction::Ignored => {}
                        }
                    }
                }
            });
            if handled {
                return 0;
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_CHAR => {
            let mut handled = false;
            ACTIVE_ISLAND.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(isl) = guard.as_mut() {
                        if isl.todo_input_focused {
                            match isl.todo_edit.handle_char(wparam) {
                                TextEditAction::TextChanged
                                | TextEditAction::CaretOrSelectionChanged => {
                                    isl.todo_input.clone_from(&isl.todo_edit.text);
                                    let (cx, cy, lh) = isl.todo_input_ime_anchor();
                                    TextEditState::handle_ime_start_composition(hwnd, cx, cy, lh);
                                    isl.caret_visible = true;
                                    isl.present_glass();
                                    handled = true;
                                }
                                TextEditAction::Submit => {
                                    isl.add_inline_todo();
                                    isl.present_glass();
                                    handled = true;
                                }
                                TextEditAction::Cancel => {
                                    isl.set_input_focus(false);
                                    isl.present_glass();
                                    handled = true;
                                }
                                TextEditAction::Copied | TextEditAction::Ignored => {
                                    if isl.todo_edit.high_surrogate.is_some() {
                                        handled = true;
                                    }
                                }
                            }
                        }
                    }
                }
            });
            if handled {
                return 0;
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam >> 16) as i16) as i32;
            ACTIVE_ISLAND.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(isl) = guard.as_mut() {
                        if isl.mode == IslandMode::Expanded && isl.todo_items.len() > 4 {
                            if delta < 0 && isl.todo_scroll + 4 < isl.todo_items.len() {
                                isl.todo_scroll += 1;
                                isl.present_glass();
                            } else if delta > 0 && isl.todo_scroll > 0 {
                                isl.todo_scroll -= 1;
                                isl.present_glass();
                            }
                        } else if isl.mode == IslandMode::Shelf && !isl.shelf.is_empty() {
                            let mut rc: RECT = unsafe { core::mem::zeroed() };
                            if unsafe { GetClientRect(hwnd, &mut rc) } != 0 {
                                let w = (rc.right - rc.left) as f32;
                                let h = (rc.bottom - rc.top) as f32;
                                let lay = shelf::compute_shelf_layout(
                                    w,
                                    h,
                                    isl.dpi(),
                                    isl.shelf.len(),
                                    isl.shelf.scroll_offset,
                                );
                                let step = if delta < 0 { 1 } else { -1 };
                                if isl.shelf.scroll_by(step, lay.visible_slots) {
                                    isl.present_glass();
                                }
                            }
                        }
                    }
                }
            });
            0
        }
        WM_LBUTTONUP => {
            let x = (lparam & 0xFFFF) as i16 as f32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as f32;
            let mut rc: RECT = unsafe { core::mem::zeroed() };
            unsafe { GetClientRect(hwnd, &mut rc) };
            let w = (rc.right - rc.left) as f32;
            let h = (rc.bottom - rc.top) as f32;

            let mut open_console_tab: Option<i32> = None;
            let mut open_downloads = false;
            let mut activate_target: Option<IslandAlertInfo> = None;
            let mut release_capture = false;
            let mut copy_shelf_paths: Option<Vec<String>> = None;

            ACTIVE_ISLAND.with(|cell| {
                let Ok(mut guard) = cell.try_borrow_mut() else {
                    return;
                };
                if let Some(isl) = guard.as_mut() {
                    let dpi = isl.dpi();
                    if isl.shelf.drag_candidate.take().is_some() {
                        release_capture = true;
                    }
                    match isl.mode {
                        IslandMode::Collapsed => {
                            if shelf::hit_test_collapsed_shelf_badge(
                                x,
                                y,
                                w,
                                h,
                                dpi,
                                isl.shelf.len(),
                                isl.cfg.shelf_enabled,
                            ) {
                                isl.enter_shelf_mode();
                                return;
                            }
                            unsafe { KillTimer(hwnd, TIMER_ALERT_DISMISS_ID) };
                            isl.mode = IslandMode::Expanded;
                            isl.cfg.expanded = true;
                            isl.mark_expanded_entered();
                            let _ = save_dynamic_island_flag(None, "Expanded", true);
                            ipc::notify_console_host_refresh("island");
                            isl.refresh_media();
                            request_weather_async(
                                &isl.widgets_cfg.weather_city,
                                false,
                                isl.hwnd as usize,
                                WM_ISLAND_WEATHER_DONE,
                            );
                            isl.apply_mode_geometry(true);
                        }
                        IslandMode::Alert => {
                            unsafe { KillTimer(hwnd, TIMER_ALERT_DISMISS_ID) };
                            let act = hit_test_alert_point(x, w, dpi);
                            if act == "activate" {
                                activate_target = isl.active_alert.take();
                            } else {
                                isl.active_alert = None;
                            }
                            isl.alert_shown_at = None;
                            isl.clear_topmost_live_backdrop();
                            isl.mode = if isl.cfg.expanded {
                                IslandMode::Expanded
                            } else {
                                IslandMode::Collapsed
                            };
                            isl.apply_mode_geometry(true);
                        }
                        IslandMode::Expanded => {
                            let had_pressed = isl.pressed_target.take().is_some();
                            let add_h = 26.0 * dpi;
                            let cols = compute_expanded_column_rects(w, h, dpi);
                            let add_top = cols.pad_y + cols.inner_h - add_h;
                            let list_top = cols.pad_y + 24.0 * dpi;
                            let max_vis = (((add_top - list_top) / (22.0 * dpi)).floor() as usize)
                                .clamp(1, 6);
                            let vis_cnt = isl
                                .todo_items
                                .len()
                                .saturating_sub(isl.todo_scroll)
                                .min(max_vis);
                            let target = hit_test_expanded_point(x, y, w, h, dpi, vis_cnt);
                            if target != ExpandedHitTarget::TodoInput {
                                isl.set_input_focus(false);
                            }
                            match target {
                                ExpandedHitTarget::Collapse => {
                                    isl.collapse_from_expanded();
                                }
                                ExpandedHitTarget::OpenConsole => {
                                    open_console_tab = Some(0);
                                    if had_pressed {
                                        isl.present_glass();
                                    }
                                }
                                ExpandedHitTarget::OpenDownloads => {
                                    open_downloads = true;
                                    if had_pressed {
                                        isl.present_glass();
                                    }
                                }
                                ExpandedHitTarget::OpenSettings => {
                                    open_console_tab = Some(9);
                                    if had_pressed {
                                        isl.present_glass();
                                    }
                                }
                                ExpandedHitTarget::OpenShelf => {
                                    if isl.cfg.shelf_enabled {
                                        isl.enter_shelf_mode();
                                    } else if had_pressed {
                                        isl.present_glass();
                                    }
                                }
                                ExpandedHitTarget::MediaPrev => {
                                    if let Some(s) = isl.smtc.as_ref() {
                                        s.send_command(SMTC_CMD_PREV);
                                        isl.refresh_media();
                                        isl.schedule_media_feedback();
                                    }
                                    isl.present_glass();
                                }
                                ExpandedHitTarget::MediaPlayPause => {
                                    if let Some(s) = isl.smtc.as_ref() {
                                        s.send_command(SMTC_CMD_PLAY_PAUSE);
                                        isl.refresh_media();
                                        isl.schedule_media_feedback();
                                    }
                                    isl.present_glass();
                                }
                                ExpandedHitTarget::MediaNext => {
                                    if let Some(s) = isl.smtc.as_ref() {
                                        s.send_command(SMTC_CMD_NEXT);
                                        isl.refresh_media();
                                        isl.schedule_media_feedback();
                                    }
                                    isl.present_glass();
                                }
                                ExpandedHitTarget::RefreshWeather => {
                                    request_weather_async(
                                        &isl.widgets_cfg.weather_city,
                                        true,
                                        isl.hwnd as usize,
                                        WM_ISLAND_WEATHER_DONE,
                                    );
                                    if had_pressed {
                                        isl.present_glass();
                                    }
                                }
                                ExpandedHitTarget::CalendarPrevMonth => {
                                    if isl.cal_month <= 1 {
                                        isl.cal_month = 12;
                                        isl.cal_year -= 1;
                                    } else {
                                        isl.cal_month -= 1;
                                    }
                                    isl.present_glass();
                                }
                                ExpandedHitTarget::CalendarNextMonth => {
                                    if isl.cal_month >= 12 {
                                        isl.cal_month = 1;
                                        isl.cal_year += 1;
                                    } else {
                                        isl.cal_month += 1;
                                    }
                                    isl.present_glass();
                                }
                                ExpandedHitTarget::TodoToggle(vis_idx) => {
                                    let real_idx = isl.todo_scroll + vis_idx;
                                    if let Some(item) = isl.todo_items.get_mut(real_idx) {
                                        item.done = !item.done;
                                        let _ = save_todo_items_to_config(None, &isl.todo_items);
                                        crate::widgets::WidgetsManager::refresh_todos_from_config();
                                    }
                                    isl.present_glass();
                                }
                                ExpandedHitTarget::TodoInput => {
                                    isl.set_input_focus(true);
                                    isl.present_glass();
                                }
                                ExpandedHitTarget::TodoAdd => {
                                    isl.add_inline_todo();
                                    isl.present_glass();
                                }
                                ExpandedHitTarget::None => {
                                    if had_pressed {
                                        isl.present_glass();
                                    }
                                }
                            }
                        }
                        IslandMode::Shelf => {
                            let had_pressed = isl.shelf_pressed_target.take().is_some();
                            let target = shelf::hit_test_shelf_point(x, y, w, h, dpi, &isl.shelf);
                            match target {
                                ShelfHitTarget::Collapse => {
                                    isl.leave_shelf_mode(IslandMode::Collapsed);
                                }
                                ShelfHitTarget::Clear => {
                                    isl.shelf.clear();
                                    isl.last_collapsed_sig = 0;
                                    isl.present_glass();
                                }
                                ShelfHitTarget::DragAll => {
                                    let paths = isl.shelf.all_paths();
                                    if !paths.is_empty() {
                                        copy_shelf_paths = Some(paths);
                                    } else if had_pressed {
                                        isl.present_glass();
                                    }
                                }
                                ShelfHitTarget::CardRemove(idx) => {
                                    if isl.shelf.remove_at(idx).is_some() {
                                        let lay = shelf::compute_shelf_layout(
                                            w,
                                            h,
                                            dpi,
                                            isl.shelf.len(),
                                            isl.shelf.scroll_offset,
                                        );
                                        isl.shelf.clamp_scroll(lay.visible_slots);
                                        isl.last_collapsed_sig = 0;
                                    }
                                    isl.present_glass();
                                }
                                ShelfHitTarget::ScrollLeft => {
                                    let lay = shelf::compute_shelf_layout(
                                        w,
                                        h,
                                        dpi,
                                        isl.shelf.len(),
                                        isl.shelf.scroll_offset,
                                    );
                                    if isl.shelf.scroll_by(-1, lay.visible_slots) || had_pressed {
                                        isl.present_glass();
                                    }
                                }
                                ShelfHitTarget::ScrollRight => {
                                    let lay = shelf::compute_shelf_layout(
                                        w,
                                        h,
                                        dpi,
                                        isl.shelf.len(),
                                        isl.shelf.scroll_offset,
                                    );
                                    if isl.shelf.scroll_by(1, lay.visible_slots) || had_pressed {
                                        isl.present_glass();
                                    }
                                }
                                ShelfHitTarget::Card(_) | ShelfHitTarget::None => {
                                    if had_pressed {
                                        isl.present_glass();
                                    }
                                }
                            }
                        }
                    }
                }
            });

            if release_capture {
                unsafe { ReleaseCapture() };
            }
            if let Some(paths) = copy_shelf_paths {
                let ok = write_system_clipboard_files(&paths);
                ACTIVE_ISLAND.with(|cell| {
                    if let Ok(mut guard) = cell.try_borrow_mut() {
                        if let Some(isl) = guard.as_mut() {
                            if ok {
                                isl.shelf.mark_custom_feedback(
                                    format!("已复制 {} 项 (可按住拖出)", paths.len()),
                                    Instant::now(),
                                );
                                if !isl.hwnd.is_null() {
                                    unsafe { SetTimer(isl.hwnd, TIMER_SHELF_FEEDBACK_ID, 1850, None) };
                                }
                            }
                            isl.present_glass();
                        }
                    }
                });
            }

            if let Some(info) = activate_target {
                activate_alert_target(&info);
            }
            if open_downloads {
                if let Some(dl) = crate::watcher::resolve_downloads_dir() {
                    launcher::launch_detached(&dl.to_string_lossy(), None, None);
                }
            }
            if let Some(tab) = open_console_tab {
                ipc::open_console_tab_on_demand(tab);
            }
            0
        }
        WM_RBUTTONUP => {
            let menu_info = ACTIVE_ISLAND.with(|cell| {
                cell.try_borrow()
                    .ok()
                    .and_then(|g| g.as_ref().map(|isl| (isl.hwnd, isl.mode == IslandMode::Expanded)))
            });
            if let Some((menu_hwnd, expanded)) = menu_info {
                IslandInner::show_context_menu_for(menu_hwnd, expanded);
            }
            0
        }
        WM_COMMAND => {
            let cmd = wparam & 0xFFFF;
            match cmd {
                CMD_MENU_TOGGLE => DynamicIslandManager::toggle_expanded(),
                CMD_MENU_SETTINGS => {
                    let _ = ipc::open_console_tab_on_demand(9);
                }
                CMD_MENU_DISABLE => {
                    let _ = save_dynamic_island_flag(None, "Enabled", false);
                    ipc::notify_console_host_refresh("island");
                    let host_hwnd = ACTIVE_ISLAND.with(|c| {
                        c.try_borrow()
                            .ok()
                            .and_then(|g| g.as_ref().map(|i| i.host_hwnd))
                            .unwrap_or(0)
                    });
                    DynamicIslandManager::destroy();
                    if host_hwnd != 0 {
                        unsafe { PostMessageW(host_hwnd as HWND, WM_HOST_SYNC_OVERLAYS, 0, 0) };
                    }
                }
                _ => {}
            }
            0
        }
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            unsafe { ValidateRect(hwnd, null()) };
            0
        }
        WM_DESTROY => {
            ACTIVE_ISLAND.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(isl) = guard.as_mut() {
                        isl.stop_morph();
                    }
                }
            });
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

pub struct DynamicIslandManager;

impl DynamicIslandManager {
    pub fn sync(
        cfg: &DynamicIslandConfig,
        widgets_cfg: &DesktopWidgetsConfig,
        metrics: &DesktopGridMetrics,
        glass: Option<&Arc<NativeGlassLib>>,
        smtc: Option<&Arc<NativeCoreSmtc>>,
        host_hwnd: usize,
        visible: bool,
    ) {
        if !cfg.enabled {
            Self::destroy();
            return;
        }

        let host_cfg = crate::config::load_host_config(None);
        let card_corner_radius = host_cfg.bento_card_corner_radius;
        let prismatic_rim_intensity = if host_cfg.prismatic_rim_intensity.is_finite() {
            (host_cfg.prismatic_rim_intensity as f32).clamp(0.0, 1.0)
        } else {
            0.78
        };
        let rim_sig_key = (prismatic_rim_intensity * 1000.0).round() as i32;
        let effective_skin = if cfg.skin.trim().is_empty() {
            crate::config::normalize_global_skin(&host_cfg.global_skin).to_string()
        } else {
            cfg.skin.trim().to_string()
        };
        let mut resolved_cfg = cfg.clone();
        resolved_cfg.skin = effective_skin;

        let sync_sig = crate::config::hash_debug_sig(&(
            &resolved_cfg,
            &widgets_cfg.weather_city,
            &widgets_cfg.todo_items,
            card_corner_radius,
            rim_sig_key,
            metrics,
            visible,
            glass.map(|g| g.wallpaper_signature()),
        ));
        let already_synced = LAST_ISLAND_SYNC_SIG.with(|s| s.get() == sync_sig)
            && ACTIVE_ISLAND.with(|cell| cell.try_borrow().ok().is_some_and(|g| g.is_some()));
        if already_synced {
            return;
        }

        // Zero-flicker in-place update when Dynamic Island window is already alive
        let updated_in_place = ACTIVE_ISLAND.with(|cell| {
            let Ok(mut guard) = cell.try_borrow_mut() else {
                return false;
            };
            let Some(isl) = guard.as_mut() else {
                return false;
            };
            if isl.hwnd.is_null() {
                return false;
            }
            let old_city = isl.widgets_cfg.weather_city.clone();
            let old_mode = isl.mode;
            let old_rect = compute_island_rect(old_mode, &isl.cfg, &isl.metrics);
            let next_mode = if isl.mode == IslandMode::Alert {
                IslandMode::Alert
            } else if isl.mode == IslandMode::Shelf && resolved_cfg.shelf_enabled {
                IslandMode::Shelf
            } else if cfg.expanded {
                IslandMode::Expanded
            } else {
                IslandMode::Collapsed
            };
            let new_rect = compute_island_rect(next_mode, &resolved_cfg, metrics);

            isl.cfg = resolved_cfg.clone();
            isl.sync_shelf_ole_registration();
            isl.widgets_cfg = widgets_cfg.clone();
            isl.metrics = *metrics;
            isl.host_hwnd = host_hwnd;
            isl.glass = glass.cloned();
            isl.smtc = smtc.cloned();
            isl.todo_items = widgets_cfg.todo_items.clone();
            isl.mode = next_mode;
            if next_mode == IslandMode::Expanded && old_mode != IslandMode::Expanded {
                isl.mark_expanded_entered();
            }
            isl.last_collapsed_sig = 0;
            if isl.card_corner_radius != card_corner_radius {
                isl.card_corner_radius = card_corner_radius;
                isl.last_plate_w = 0;
            }
            if (isl.prismatic_rim_intensity - prismatic_rim_intensity).abs() > 0.001 {
                isl.prismatic_rim_intensity = prismatic_rim_intensity;
                isl.last_plate_w = 0;
            }

            if old_city != widgets_cfg.weather_city {
                isl.weather = cached_weather(&widgets_cfg.weather_city);
                request_weather_async(
                    &widgets_cfg.weather_city,
                    true,
                    isl.hwnd as usize,
                    WM_ISLAND_WEATHER_DONE,
                );
            }

            if next_mode != old_mode || new_rect != old_rect {
                isl.apply_mode_geometry(visible);
                unsafe { ShowWindow(isl.hwnd, if visible { SW_SHOWNOACTIVATE } else { SW_HIDE }) };
            } else {
                if !visible {
                    isl.stop_morph();
                    isl.album_art.clear();
                }
                isl.present_glass();
                unsafe { ShowWindow(isl.hwnd, if visible { SW_SHOWNOACTIVATE } else { SW_HIDE }) };
            }
            true
        });
        if updated_in_place {
            LAST_ISLAND_SYNC_SIG.with(|s| s.set(sync_sig));
            return;
        }

        Self::destroy();

        unsafe {
            let hinst = GetModuleHandleW(null());
            let cls = to_wide_z("DeskPilot.RustHost.DynamicIsland");
            let wc = WNDCLASSEXW {
                cbSize: core::mem::size_of::<WNDCLASSEXW>() as u32,
                style: 0,
                lpfnWndProc: Some(island_wnd_proc),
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

            let mode = if cfg.expanded {
                IslandMode::Expanded
            } else {
                IslandMode::Collapsed
            };
            let (x, y, w, h) = compute_island_rect(mode, cfg, metrics);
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
            let dcomp_host = glass
                .map(|g| g.create_dcomp_host(hwnd))
                .unwrap_or(null_mut());
            crate::desktop::apply_desktop_overlay_guards(hwnd);
            SetTimer(hwnd, TIMER_CLOCK_ID, 1000, None);

            let (st, _, _, _) = format_local_clock_and_date();
            let weather = cached_weather(&widgets_cfg.weather_city);

            let mut inner = IslandInner {
                hwnd,
                host_hwnd,
                dcomp_host,
                cfg: resolved_cfg.clone(),
                widgets_cfg: widgets_cfg.clone(),
                metrics: *metrics,
                mode,
                glass: glass.cloned(),
                smtc: smtc.cloned(),
                media: SmtcSnapshot::default(),
                album_art: RoundedAlbumArtCache::default(),
                active_alert: None,
                cal_year: st.wYear as i32,
                cal_month: (st.wMonth as u32).clamp(1, 12),
                weather,
                perf: TelemetrySnapshot::default(),
                perf_timer_active: false,
                todo_items: widgets_cfg.todo_items.clone(),
                todo_scroll: 0,
                todo_input: String::new(),
                todo_edit: TextEditState::new().with_max_chars(80),
                todo_input_focused: false,
                caret_visible: false,
                tick_counter: 0,
                last_collapsed_sig: 0,
                morph_w: SpringTransition::with_tuning(w as f32, 18.0, 0.74),
                morph_h: SpringTransition::with_tuning(h as f32, 18.0, 0.74),
                morphing: false,
                smooth_active: false,
                last_morph_rect: (0, 0, 0, 0),
                backdrop_buf: Vec::new(),
                alert_live_backdrop: None,
                alert_backdrop_gen: 0,
                alert_captured_fg: 0,
                alert_shown_at: None,
                last_plate_sig: 0,
                last_plate_alert_gen: 0,
                last_plate_w: 0,
                last_plate_h: 0,
                last_plate_sx: 0,
                last_plate_sy: 0,
                last_plate_mode: mode,
                last_plate_skin: -1,
                last_plate_rim_key: -1,
                card_corner_radius,
                prismatic_rim_intensity,
                last_plate_rebuild: None,
                expanded_at: None,
                expanded_baseline_fg: 0,
                expanded_watch_timer_active: false,
                hover_target: None,
                pressed_target: None,
                mouse_tracking: false,
                shelf: ShelfState::default(),
                shelf_ole: None,
                pre_shelf_mode: mode,
                shelf_hover_target: None,
                shelf_pressed_target: None,
            };
            inner.sync_shelf_ole_registration();
            inner.refresh_media();
            inner.apply_mode_geometry(visible);
            ShowWindow(hwnd, if visible { SW_SHOWNOACTIVATE } else { SW_HIDE });

            request_weather_async(
                &widgets_cfg.weather_city,
                false,
                hwnd as usize,
                WM_ISLAND_WEATHER_DONE,
            );
            if mode == IslandMode::Expanded {
                PostMessageW(hwnd, WM_ISLAND_PERF_READY, 0, 0);
            }

            let prev = ACTIVE_ISLAND.with(|cell| {
                cell.try_borrow_mut().ok().and_then(|mut g| g.replace(inner))
            });
            drop(prev);
            LAST_ISLAND_SYNC_SIG.with(|s| s.set(sync_sig));
            start_notification_monitor();
        }
    }

    pub fn show_alert(title: &str, body: &str, duration_ms: u32) {
        Self::show_alert_info(
            IslandAlertInfo {
                app_key: "system".to_string(),
                app_name: "DeskPilot".to_string(),
                title: title.to_string(),
                subtitle: body.to_string(),
                accent_hex: "#38BDF8".to_string(),
                glyph: "✦".to_string(),
                target_hwnd: 0,
                target_pid: 0,
            },
            duration_ms,
        );
    }

    pub fn show_alert_info(info: IslandAlertInfo, duration_ms: u32) {
        if should_suppress_for_fullscreen() {
            return;
        }
        ACTIVE_ISLAND.with(|cell| {
            if let Ok(mut guard) = cell.try_borrow_mut() {
                if let Some(isl) = guard.as_mut() {
                    if matches!(isl.mode, IslandMode::Expanded | IslandMode::Shelf) {
                        return;
                    }
                    // Never let a generic Windows Toast ("toast") clobber an active specific-app
                    // alert (e.g. WeChat / QQ / Telegram) that just fired for the same message!
                    if isl.mode == IslandMode::Alert && info.app_key == "toast" {
                        let cur_is_specific = isl
                            .active_alert
                            .as_ref()
                            .is_some_and(|a| !matches!(a.app_key.as_str(), "toast" | "system"));
                        let cur_is_fresh = isl
                            .alert_shown_at
                            .is_some_and(|t| t.elapsed() < Duration::from_millis(3500));
                        if cur_is_specific && cur_is_fresh {
                            return;
                        }
                    }
                    // Capture actual live screen behind the Alert rect BEFORE raising HWND_TOPMOST
                    // so floating above any application refracts that app's UI instead of desktop wallpaper!
                    isl.capture_topmost_live_backdrop(IslandMode::Alert);
                    isl.active_alert = Some(info);
                    isl.alert_shown_at = Some(Instant::now());
                    isl.mode = IslandMode::Alert;
                    isl.apply_mode_geometry(true);
                    unsafe {
                        SetTimer(
                            isl.hwnd,
                            TIMER_ALERT_DISMISS_ID,
                            duration_ms.clamp(1200, 12000),
                            None,
                        );
                    }
                }
            }
        });
    }

    pub fn toggle_expanded() {
        ACTIVE_ISLAND.with(|cell| {
            if let Ok(mut guard) = cell.try_borrow_mut() {
                if let Some(isl) = guard.as_mut() {
                    isl.active_alert = None;
                    isl.alert_shown_at = None;
                    isl.clear_topmost_live_backdrop();
                    let next_expanded = isl.mode != IslandMode::Expanded;
                    isl.cfg.expanded = next_expanded;
                    let _ = save_dynamic_island_flag(None, "Expanded", next_expanded);
                    ipc::notify_console_host_refresh("island");
                    isl.mode = if next_expanded {
                        isl.mark_expanded_entered();
                        isl.refresh_media();
                        request_weather_async(
                            &isl.widgets_cfg.weather_city,
                            false,
                            isl.hwnd as usize,
                            WM_ISLAND_WEATHER_DONE,
                        );
                        IslandMode::Expanded
                    } else {
                        IslandMode::Collapsed
                    };
                    isl.apply_mode_geometry(true);
                }
            }
        });
        crate::topbar_capsule::TopCapsuleWindow::reposition_for_island();
    }

    /// Returns the active Dynamic Island's target screen rect `(x, y, w, h)` if enabled and visible,
    /// so `TopSystemBar` can position cleanly without colliding with the Island.
    pub fn active_screen_rect() -> Option<(i32, i32, i32, i32)> {
        ACTIVE_ISLAND.with(|cell| {
            let guard = cell.try_borrow().ok()?;
            let isl = guard.as_ref()?;
            if !isl.cfg.enabled || isl.hwnd.is_null() {
                return None;
            }
            Some(compute_island_rect(isl.mode, &isl.cfg, &isl.metrics))
        })
    }

    #[allow(dead_code)]
    pub fn set_visible(visible: bool) {
        let hwnd = ACTIVE_ISLAND.with(|cell| {
            cell.try_borrow_mut()
                .ok()
                .and_then(|mut g| {
                    let isl = g.as_mut()?;
                    if !visible {
                        isl.stop_morph();
                        isl.album_art.clear();
                    }
                    Some(isl.hwnd)
                })
                .unwrap_or(null_mut())
        });
        if !hwnd.is_null() {
            unsafe {
                ShowWindow(hwnd, if visible { SW_SHOWNOACTIVATE } else { SW_HIDE });
            }
            if visible {
                ACTIVE_ISLAND.with(|cell| {
                    if let Ok(guard) = cell.try_borrow() {
                        if let Some(isl) = guard.as_ref() {
                            isl.calibrate_zorder();
                        }
                    }
                });
            }
        }
    }

    /// Lightweight live-wallpaper glass refresh: repaints Dynamic Island optical plate in-place
    /// when `wp_sig` changed with ZERO `SetWindowPos` and ZERO window teardown.
    pub fn repaint_glass_only() {
        ACTIVE_ISLAND.with(|cell| {
            if let Ok(mut guard) = cell.try_borrow_mut() {
                if let Some(isl) = guard.as_mut() {
                    if !isl.hwnd.is_null() && !isl.morphing {
                        let sig = isl
                            .glass
                            .as_ref()
                            .map(|g| isl.current_backdrop_sig(g))
                            .unwrap_or(0);
                        if sig != isl.last_plate_sig {
                            isl.present_glass();
                        }
                    }
                }
            }
        });
    }

    #[allow(dead_code)]
    pub fn apply_live_spatial_update(update: &crate::ipc::LiveSpatialUpdate) {
        match update {
            crate::ipc::LiveSpatialUpdate::CornerRadius(r) => {
                let next_r = (*r).clamp(0, 28);
                ACTIVE_ISLAND.with(|cell| {
                    if let Ok(mut guard) = cell.try_borrow_mut() {
                        if let Some(isl) = guard.as_mut() {
                            if isl.card_corner_radius != next_r {
                                isl.card_corner_radius = next_r;
                                isl.last_plate_w = 0;
                                isl.last_collapsed_sig = 0;
                                isl.present_glass();
                            }
                        }
                    }
                });
            }
            crate::ipc::LiveSpatialUpdate::RimIntensity(v) => {
                let next_rim = if v.is_finite() {
                    (*v as f32).clamp(0.0, 1.0)
                } else {
                    0.78
                };
                ACTIVE_ISLAND.with(|cell| {
                    if let Ok(mut guard) = cell.try_borrow_mut() {
                        if let Some(isl) = guard.as_mut() {
                            if (isl.prismatic_rim_intensity - next_rim).abs() > 0.001 {
                                isl.prismatic_rim_intensity = next_rim;
                                isl.last_plate_w = 0;
                                isl.last_collapsed_sig = 0;
                                isl.present_glass();
                            }
                        }
                    }
                });
            }
            _ => {}
        }
    }

    pub fn destroy() {
        LAST_ISLAND_SYNC_SIG.with(|s| s.set(0));
        stop_notification_monitor();
        let old = ACTIVE_ISLAND.with(|cell| {
            cell.try_borrow_mut().ok().and_then(|mut g| g.take())
        });
        drop(old);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::glass::estimate_backdrop_luma;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{VK_DELETE, VK_HOME, VK_LEFT};

    #[test]
    fn island_inline_todo_ime_composition_surrogates_and_anchor_work() {
        let mut metrics = DesktopGridMetrics::default();
        metrics.work_w = 1920;
        metrics.work_h = 1040;
        metrics.dpi_scale_x = 1.0;
        metrics.dpi_scale_y = 1.0;
        let cfg = DynamicIslandConfig::default();
        let wcfg = DesktopWidgetsConfig::default();

        let mut isl = IslandInner {
            hwnd: null_mut(),
            host_hwnd: 0,
            dcomp_host: null_mut(),
            cfg: cfg.clone(),
            widgets_cfg: wcfg,
            metrics,
            mode: IslandMode::Expanded,
            glass: None,
            smtc: None,
            media: SmtcSnapshot::default(),
            album_art: RoundedAlbumArtCache::default(),
            active_alert: None,
            cal_year: 2026,
            cal_month: 12,
            weather: WeatherData::fallback("北京"),
            perf: TelemetrySnapshot::default(),
            perf_timer_active: false,
            todo_items: Vec::new(),
            todo_scroll: 0,
            todo_input: String::new(),
            todo_edit: TextEditState::new().with_max_chars(80),
            todo_input_focused: true,
            caret_visible: true,
            tick_counter: 0,
            last_collapsed_sig: 0,
            morph_w: SpringTransition::with_tuning(1044.0, 18.0, 0.74),
            morph_h: SpringTransition::with_tuning(196.0, 18.0, 0.74),
            morphing: false,
            smooth_active: false,
            last_morph_rect: (0, 0, 0, 0),
            backdrop_buf: Vec::new(),
            alert_live_backdrop: None,
            alert_backdrop_gen: 0,
            alert_captured_fg: 0,
            alert_shown_at: None,
            last_plate_sig: 0,
            last_plate_alert_gen: 0,
            last_plate_w: 0,
            last_plate_h: 0,
            last_plate_sx: 0,
            last_plate_sy: 0,
            last_plate_mode: IslandMode::Expanded,
            last_plate_skin: -1,
            last_plate_rim_key: -1,
            card_corner_radius: 18,
            prismatic_rim_intensity: 0.78,
            last_plate_rebuild: None,
            expanded_at: None,
            expanded_baseline_fg: 0,
            expanded_watch_timer_active: false,
            hover_target: None,
            pressed_target: None,
            mouse_tracking: false,
            shelf: ShelfState::default(),
            shelf_ole: None,
            pre_shelf_mode: IslandMode::Expanded,
            shelf_hover_target: None,
            shelf_pressed_target: None,
        };

        // 1. Live Chinese IME pre-edit & commit + caret index
        assert!(isl.todo_edit.set_composition("daiban"));
        let (disp, cs, ce) = isl.todo_edit.display_text_with_composition();
        assert_eq!(disp, "daiban");
        assert_eq!(&disp[cs..ce], "daiban");
        assert_eq!(isl.todo_edit.caret_char_index(), 6);
        assert!(isl.todo_edit.commit_composition("待办事项"));
        isl.todo_input.clone_from(&isl.todo_edit.text);
        assert_eq!(isl.todo_input, "待办事项");
        assert_eq!(isl.todo_edit.caret_char_index(), 4);

        // 2. UTF-16 surrogate pair Emoji 🚀 (0xD83D, 0xDE80)
        assert_eq!(isl.todo_edit.handle_char(0xD83D), TextEditAction::Ignored);
        assert_eq!(
            isl.todo_edit.handle_char(0xDE80),
            TextEditAction::TextChanged
        );
        isl.todo_input.clone_from(&isl.todo_edit.text);
        assert_eq!(isl.todo_input, "待办事项🚀");

        // 3. Arrow/Home/Delete navigation preserves UTF-8 boundaries
        assert_eq!(
            isl.todo_edit
                .handle_keydown(VK_HOME as u32, false, false, || None, |_| {}),
            TextEditAction::CaretOrSelectionChanged
        );
        assert_eq!(
            isl.todo_edit
                .handle_keydown(VK_DELETE as u32, false, false, || None, |_| {}),
            TextEditAction::TextChanged
        );
        assert_eq!(isl.todo_edit.text, "办事项🚀");
        let _ = isl
            .todo_edit
            .handle_keydown(VK_LEFT as u32, false, false, || None, |_| {});

        // 4. IME candidate anchor falls right inside Col 3's inline todo input box
        let (_, _, w, h) = compute_island_rect(IslandMode::Expanded, &cfg, &metrics);
        let cols = compute_expanded_column_rects(w as f32, h as f32, 1.0);
        let (ax, ay, lh) = isl.todo_input_ime_anchor();
        assert!(ax >= cols.col_x[3] as i32 && ax <= (cols.col_x[3] + cols.col_w[3]) as i32);
        assert!(ay >= (cols.pad_y + cols.inner_h - 28.0) as i32 && ay < h);
        assert!(lh >= 16);
    }

    #[test]
    fn island_alert_live_backdrop_refraction_and_target_stems_work() {
        // 1. Live screen backdrop patch refracts app pixels (pure white app bar) without wallpaper
        let g = NativeGlassLib::try_load().unwrap();
        let w = 220i32;
        let h = 54i32;
        let pad = 26i32;
        let pw = w + pad * 2;
        let ph = h + pad * 2;
        let pbytes = (pw as usize) * (ph as usize) * 4;
        let bright_bg = vec![245u8; pbytes]; // Simulated light-mode browser / app window
        let patch = LiveScreenBackdropPatch {
            left: 500 - pad,
            top: 10 - pad,
            width: pw,
            height: ph,
            crisp_bgra: bright_bg.clone(),
            blur_bgra: bright_bg,
        };
        let mut out = vec![0u8; (w as usize) * (h as usize) * 4];
        assert!(g.render_glass_from_backdrop_patch(&patch, 500, 10, w, h, 22.0, 0, true, &mut out));
        let luma_bright = estimate_backdrop_luma(&out, w, h);

        let mut dark_bg = vec![0u8; pbytes];
        for px in dark_bg.chunks_exact_mut(4) {
            px[0] = 28;
            px[1] = 24;
            px[2] = 20;
            px[3] = 255;
        }
        let dark_patch = LiveScreenBackdropPatch {
            left: 500 - pad,
            top: 10 - pad,
            width: pw,
            height: ph,
            crisp_bgra: dark_bg.clone(),
            blur_bgra: dark_bg,
        };
        assert!(g.render_glass_from_backdrop_patch(
            &dark_patch,
            500,
            10,
            w,
            h,
            22.0,
            0,
            true,
            &mut out
        ));
        let luma_dark = estimate_backdrop_luma(&out, w, h);
        assert!(
            luma_bright > luma_dark + 35.0,
            "live app backdrop must refract actual light ({}) vs dark ({}) app pixels",
            luma_bright,
            luma_dark
        );
        // Bright non-scrimmed PBGRA still crosses dark-ink threshold cleanly
        let bright_plate = vec![235u8; (w as usize) * (h as usize) * 4];
        assert!(estimate_backdrop_luma(&bright_plate, w, h) > 168.0);

        // 2. Cross-process app family exe stems resolve WeChat 4.x / QQ NT / Feishu / Teams
        assert!(notify::app_key_exe_stems("wechat").contains(&"weixin"));
        assert!(notify::app_key_exe_stems("wechat").contains(&"wechat"));
        assert!(notify::app_key_exe_stems("qq").contains(&"qqnt"));
        assert!(notify::app_key_exe_stems("feishu").contains(&"lark"));
        assert!(notify::app_key_exe_stems("teams").contains(&"slack"));
        assert!(notify::app_key_exe_stems("toast").is_empty());
    }

    #[test]
    fn island_passthrough_policy_keeps_collapsed_transparent_and_expanded_alert_frosted_opaque() {
        assert!(!render::island_glass_is_popup(IslandMode::Collapsed));
        assert!(render::island_glass_is_popup(IslandMode::Expanded));
        assert!(render::island_glass_is_popup(IslandMode::Alert));

        let g = NativeGlassLib::try_load().unwrap();
        let (w, h, pad) = (180i32, 64i32, 24i32);
        let (pw, ph) = (w + pad * 2, h + pad * 2);
        let bg = vec![110u8; (pw as usize) * (ph as usize) * 4];
        let patch = LiveScreenBackdropPatch {
            left: 400 - pad,
            top: 12 - pad,
            width: pw,
            height: ph,
            crisp_bgra: bg.clone(),
            blur_bgra: bg,
        };
        let mut out = vec![0u8; (w as usize) * (h as usize) * 4];
        let center_off = (((h / 2) * w + (w / 2)) * 4) as usize;

        // Collapsed + Liquid -> true-transparent premultiplied DComp center
        assert!(g.render_glass_from_backdrop_patch(
            &patch,
            400,
            12,
            w,
            h,
            19.0,
            encode_zone_skin_code("liquid"),
            render::island_glass_is_popup(IslandMode::Collapsed),
            &mut out,
        ));
        let ca = out[center_off + 3];
        assert!((30..=75).contains(&ca), "collapsed Liquid center alpha={ca}");
        assert!(out[center_off] <= ca && out[center_off + 1] <= ca && out[center_off + 2] <= ca);

        // Expanded + Liquid -> opaque frosted popup plate for high legibility over bright apps
        out.fill(0);
        assert!(g.render_glass_from_backdrop_patch(
            &patch,
            400,
            12,
            w,
            h,
            24.0,
            encode_zone_skin_code("liquid"),
            render::island_glass_is_popup(IslandMode::Expanded),
            &mut out,
        ));
        assert_eq!(out[center_off + 3], 255);

        // Expanded + Frosted -> stays opaque
        out.fill(0);
        assert!(g.render_glass_from_backdrop_patch(
            &patch,
            400,
            12,
            w,
            h,
            24.0,
            encode_zone_skin_code("frosted"),
            render::island_glass_is_popup(IslandMode::Expanded),
            &mut out,
        ));
        assert_eq!(out[center_off + 3], 255);

        // Alert + Liquid -> stays opaque popup for legibility over app windows
        out.fill(0);
        assert!(g.render_glass_from_backdrop_patch(
            &patch,
            400,
            12,
            w,
            h,
            22.0,
            encode_zone_skin_code("liquid"),
            render::island_glass_is_popup(IslandMode::Alert),
            &mut out,
        ));
        assert_eq!(out[center_off + 3], 255);
    }

    #[test]
    fn island_expanded_auto_collapse_respects_debounce_focus_and_shell_windows() {
        let self_h = 0x100usize;
        let chrome_h = 0x200usize;
        let other_app_h = 0x300usize;
        // Debounce protects immediate post-expand period (<260ms)
        assert!(!should_auto_collapse_for_foreground(
            IslandMode::Expanded,
            Some(120),
            false,
            self_h,
            chrome_h,
            0,
            false,
        ));
        // External app after debounce collapses cleanly
        assert!(should_auto_collapse_for_foreground(
            IslandMode::Expanded,
            Some(300),
            false,
            self_h,
            chrome_h,
            0,
            false,
        ));
        // Same baseline external window before user switches away does not auto-collapse
        assert!(!should_auto_collapse_for_foreground(
            IslandMode::Expanded,
            Some(400),
            false,
            self_h,
            chrome_h,
            chrome_h,
            false,
        ));
        // Switching to a different external app collapses
        assert!(should_auto_collapse_for_foreground(
            IslandMode::Expanded,
            Some(400),
            false,
            self_h,
            other_app_h,
            chrome_h,
            false,
        ));
        // Self focus (todo input) or desktop shell never auto-collapses
        assert!(!should_auto_collapse_for_foreground(
            IslandMode::Expanded,
            Some(500),
            true,
            self_h,
            self_h,
            0,
            false,
        ));
        assert!(!should_auto_collapse_for_foreground(
            IslandMode::Expanded,
            Some(500),
            false,
            self_h,
            chrome_h,
            0,
            true,
        ));
    }
}
