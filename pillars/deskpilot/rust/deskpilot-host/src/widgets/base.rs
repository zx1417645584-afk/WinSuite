//! Shared Optical Liquid Glass host base for all 12 built-in pure-Rust desktop widgets.
//!
//! Provides:
//! - Unified `WidgetKind` metadata (enabled flag, JSON persistence keys, logical sizing, refresh cadence)
//! - `WidgetInstance` state, DComp optical refraction + Rolled Bevel / 3D Fresnel plate cache
//! - Desktop-layer `HWND_BOTTOM` positioning, 12px grid-snapped dragging, work-area clamping
//! - Inline keyboard editing (for QuickNote), hit-test interactive buttons, and Win32 right-click menu

use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Instant;

use deskpilot_glass::{
    OverlayBitmapLayer, OverlayEllipse, OverlayLine, OverlayPrimitive, OverlayPrismaticRim,
    OverlayRichText, OverlayRoundedRect, OverlayTextAlign, OverlayTriangle, PrismaticRimParams,
    SpatialFoldConfig, SpatialPose, SpringTransition, compute_wing_fold_padding,
    decode_image_file_pbgra, measure_text_size, project_point_2d, unproject_point_2d,
};
use windows_numerics::Matrix4x4;
use windows_sys::Win32::Foundation::{HWND, POINT, RECT, SYSTEMTIME};
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DestroyWindow, KillTimer, SWP_NOACTIVATE, SWP_NOZORDER, SetTimer, SetWindowPos, WM_APP,
};

use crate::config::{
    DesktopGridMetrics, DesktopWidgetsConfig, TodoItemConfig, save_widget_bool,
    save_widget_position,
};
use crate::glass::{
    AdaptiveTextPalette, DESKTOP_TEXT_MUTED, DESKTOP_TEXT_PRIMARY, DESKTOP_TEXT_SECONDARY,
    DESKTOP_TEXT_SHADOW, NativeGlassLib, encode_zone_skin_code, push_desktop_glass_text,
    resolve_concentric_inner_radius_px, resolve_unified_outer_radius_px,
};
use crate::providers::{TelemetrySnapshot, WeatherData};
use crate::smtc::{NativeCoreSmtc, SmtcSnapshot};

pub const TIMER_WIDGET_TICK_ID: usize = 0x7301;
pub const TIMER_WIDGET_DRAG_SETTLE_ID: usize = 0x7302;
pub const TIMER_WIDGET_FOLD_ANIM_ID: usize = 0x7303;
pub const TIMER_WIDGET_MEDIA_FEEDBACK_ID: usize = 0x7304;
pub const WIDGET_DRAG_SETTLE_MS: u32 = 80;

static GLOBAL_CARD_OPACITY_BITS: AtomicU32 = AtomicU32::new(0.96_f32.to_bits());

#[inline]
pub(crate) fn normalize_card_opacity(opacity: f64) -> f32 {
    if opacity.is_finite() {
        if opacity <= 0.01 {
            0.96
        } else {
            (opacity as f32).clamp(0.50, 1.0)
        }
    } else {
        0.96
    }
}

#[inline]
pub(crate) fn set_global_card_opacity(opacity: f64) -> bool {
    let next = normalize_card_opacity(opacity);
    let prev = f32::from_bits(GLOBAL_CARD_OPACITY_BITS.swap(next.to_bits(), Ordering::AcqRel));
    (prev - next).abs() > 1e-4
}

#[inline]
pub(crate) fn global_card_opacity() -> f32 {
    f32::from_bits(GLOBAL_CARD_OPACITY_BITS.load(Ordering::Acquire)).clamp(0.50, 1.0)
}
pub const WIDGET_FOLD_ANIM_MS: u32 = 16;
pub const WIDGET_MEDIA_FEEDBACK_MS: u32 = 220;
pub const WM_WIDGET_WEATHER_READY: u32 = WM_APP + 0x341;
pub const WM_HOST_SYNC_OVERLAYS: u32 = WM_APP + 0x203;

pub(crate) static WIDGET_CONFIG_SAVE_LOCK: Mutex<()> = Mutex::new(());
#[cfg(test)]
pub(crate) static EDIT_MODE_TEST_LOCK: Mutex<()> = Mutex::new(());

const FIXED_WIDGET_TEXT_PALETTE: AdaptiveTextPalette = AdaptiveTextPalette {
    primary: DESKTOP_TEXT_PRIMARY,
    secondary: DESKTOP_TEXT_SECONDARY,
    muted: DESKTOP_TEXT_MUTED,
    shadow: DESKTOP_TEXT_SHADOW,
    is_light_bg: false,
};

thread_local! {
    static ACTIVE_WIDGET_PALETTE: std::cell::Cell<AdaptiveTextPalette> =
        const { std::cell::Cell::new(FIXED_WIDGET_TEXT_PALETTE) };
    static ACTIVE_WIDGET_DPI: std::cell::Cell<f32> = const { std::cell::Cell::new(1.0) };
    static ACTIVE_WIDGET_OUTER_RADIUS: std::cell::Cell<f32> = const { std::cell::Cell::new(18.0) };
}

pub fn current_widget_palette() -> AdaptiveTextPalette {
    ACTIVE_WIDGET_PALETTE.with(|c| c.get())
}

pub fn current_widget_dpi() -> f32 {
    ACTIVE_WIDGET_DPI.with(|c| c.get())
}

pub fn set_current_widget_palette(palette: AdaptiveTextPalette, dpi: f32) {
    ACTIVE_WIDGET_PALETTE.with(|c| c.set(palette));
    ACTIVE_WIDGET_DPI.with(|c| c.set(if dpi > 0.1 { dpi } else { 1.0 }));
}

pub fn set_current_widget_outer_radius(r: f32) -> f32 {
    let clamped = if r.is_finite() && r >= 0.0 { r } else { 0.0 };
    ACTIVE_WIDGET_OUTER_RADIUS.with(|c| c.replace(clamped))
}

pub fn widget_inner_radius(inset_px: f32, w: f32, h: f32) -> f32 {
    let outer = ACTIVE_WIDGET_OUTER_RADIUS.with(|c| c.get());
    resolve_concentric_inner_radius_px(outer, inset_px, w, h)
}

pub fn map_widget_text_color(color_argb: u32, p: AdaptiveTextPalette) -> (u32, u32) {
    match color_argb {
        COL_TEXT_PRIMARY | 0xFFFF_FFFF => (p.primary, p.shadow),
        COL_TEXT_SUB => (p.secondary, p.shadow),
        COL_TEXT_MUTED => (p.muted, p.shadow),
        COL_ACCENT_CYAN => (if p.is_light_bg { 0xFF02_84C7 } else { color_argb }, p.shadow),
        COL_ACCENT_MINT => (if p.is_light_bg { 0xFF05_9669 } else { color_argb }, p.shadow),
        COL_ACCENT_AMBER => (if p.is_light_bg { 0xFFD9_7706 } else { color_argb }, p.shadow),
        COL_ACCENT_ROSE | 0xE0FD_A4AF => {
            (if p.is_light_bg { 0xFFE1_1D48 } else { color_argb }, p.shadow)
        }
        COL_ACCENT_VIOLET => (if p.is_light_bg { 0xFF7C_3AED } else { color_argb }, p.shadow),
        other => {
            let r = ((other >> 16) & 0xFF) as f32 / 255.0;
            let g = ((other >> 8) & 0xFF) as f32 / 255.0;
            let b = (other & 0xFF) as f32 / 255.0;
            let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
            if luma < 0.35 {
                // Explicit dark ink (e.g. dark number on bright Today pill) — keep crisp without dark shadow
                (other, 0)
            } else {
                (other, p.shadow)
            }
        }
    }
}

pub const CTX_CMD_PRIMARY: usize = 8101;
pub const CTX_CMD_REFRESH: usize = 8102;
pub const CTX_CMD_TOGGLE_EDIT: usize = 8103;
pub const CTX_CMD_RESET_SIZE: usize = 8104;
pub const CTX_CMD_HIDE: usize = 8109;
pub const CTX_CMD_MOVE_PAGE_BASE: usize = 8120;
pub const CTX_CMD_TOGGLE_PIN_ALL_PAGES: usize = 8130;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WidgetBreakpoint {
    Compact,
    Standard,
    Expanded,
}

impl WidgetBreakpoint {
    pub fn classify(w: f32, h: f32, dpi: f32) -> Self {
        let safe_dpi = if dpi > 0.1 { dpi } else { 1.0 };
        let lw = w / safe_dpi;
        let lh = h / safe_dpi;
        if lh < 96.0 || lw < 175.0 {
            Self::Compact
        } else if lw >= 320.0 || lh >= 220.0 {
            Self::Expanded
        } else {
            Self::Standard
        }
    }
}

pub const COL_TEXT_PRIMARY: u32 = 0xF5F8_FAFC;
pub const COL_TEXT_SUB: u32 = 0xB8CB_D5E1;
pub const COL_TEXT_MUTED: u32 = 0x8C94_A3B8;
pub const COL_ACCENT_CYAN: u32 = 0xFF38_BDF8;
pub const COL_ACCENT_MINT: u32 = 0xFF34_D399;
pub const COL_ACCENT_AMBER: u32 = 0xFFFB_BF24;
pub const COL_ACCENT_ROSE: u32 = 0xFFFB_7185;
pub const COL_ACCENT_VIOLET: u32 = 0xFFA7_8BFA;
pub const COL_CARD_SUB: u32 = 0x22FF_FFFF;
pub const COL_CARD_BORDER: u32 = 0x36FF_FFFF;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WidgetKind {
    Clock,
    Pomodoro,
    Countdown,
    QuickNote,
    AudioSpectrum,
    Media,
    Calendar,
    Weather,
    Todo,
    Almanac,
    Perf,
    Photo,
}

impl WidgetKind {
    pub const ALL: [WidgetKind; 12] = [
        WidgetKind::Clock,
        WidgetKind::Pomodoro,
        WidgetKind::Countdown,
        WidgetKind::QuickNote,
        WidgetKind::AudioSpectrum,
        WidgetKind::Media,
        WidgetKind::Calendar,
        WidgetKind::Weather,
        WidgetKind::Todo,
        WidgetKind::Almanac,
        WidgetKind::Perf,
        WidgetKind::Photo,
    ];

    pub fn is_enabled(self, cfg: &DesktopWidgetsConfig) -> bool {
        match self {
            Self::Clock => cfg.clock_enabled,
            Self::Pomodoro => cfg.pomodoro_enabled,
            Self::Countdown => cfg.countdown_enabled,
            Self::QuickNote => cfg.note_enabled,
            Self::AudioSpectrum => cfg.spectrum_enabled,
            Self::Media => cfg.media_enabled,
            Self::Calendar => cfg.calendar_enabled,
            Self::Weather => cfg.weather_enabled,
            Self::Todo => cfg.todo_enabled,
            Self::Almanac => cfg.almanac_enabled,
            Self::Perf => cfg.perf_enabled,
            Self::Photo => cfg.photo_enabled,
        }
    }

    pub fn config_pos(self, cfg: &DesktopWidgetsConfig) -> (f64, f64) {
        match self {
            Self::Clock => (cfg.clock_x, cfg.clock_y),
            Self::Pomodoro => (cfg.pomodoro_x, cfg.pomodoro_y),
            Self::Countdown => (cfg.countdown_x, cfg.countdown_y),
            Self::QuickNote => (cfg.note_x, cfg.note_y),
            Self::AudioSpectrum => (cfg.spectrum_x, cfg.spectrum_y),
            Self::Media => (cfg.media_x, cfg.media_y),
            Self::Calendar => (cfg.calendar_x, cfg.calendar_y),
            Self::Weather => (cfg.weather_x, cfg.weather_y),
            Self::Todo => (cfg.todo_x, cfg.todo_y),
            Self::Almanac => (cfg.almanac_x, cfg.almanac_y),
            Self::Perf => (cfg.perf_x, cfg.perf_y),
            Self::Photo => (cfg.photo_x, cfg.photo_y),
        }
    }

    pub fn pos_keys(self) -> (&'static str, &'static str) {
        match self {
            Self::Clock => ("ClockX", "ClockY"),
            Self::Pomodoro => ("PomodoroX", "PomodoroY"),
            Self::Countdown => ("CountdownX", "CountdownY"),
            Self::QuickNote => ("NoteX", "NoteY"),
            Self::AudioSpectrum => ("SpectrumX", "SpectrumY"),
            Self::Media => ("MediaX", "MediaY"),
            Self::Calendar => ("CalendarX", "CalendarY"),
            Self::Weather => ("WeatherX", "WeatherY"),
            Self::Todo => ("TodoX", "TodoY"),
            Self::Almanac => ("AlmanacX", "AlmanacY"),
            Self::Perf => ("PerfX", "PerfY"),
            Self::Photo => ("PhotoX", "PhotoY"),
        }
    }

    pub fn enabled_key(self) -> &'static str {
        match self {
            Self::Clock => "ClockEnabled",
            Self::Pomodoro => "PomodoroEnabled",
            Self::Countdown => "CountdownEnabled",
            Self::QuickNote => "NoteEnabled",
            Self::AudioSpectrum => "SpectrumEnabled",
            Self::Media => "MediaEnabled",
            Self::Calendar => "CalendarEnabled",
            Self::Weather => "WeatherEnabled",
            Self::Todo => "TodoEnabled",
            Self::Almanac => "AlmanacEnabled",
            Self::Perf => "PerfEnabled",
            Self::Photo => "PhotoEnabled",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Clock => "桌面时钟",
            Self::Pomodoro => "番茄专注",
            Self::Countdown => "倒数日",
            Self::QuickNote => "桌面轻便签",
            Self::AudioSpectrum => "音频频谱",
            Self::Media => "媒体播控",
            Self::Calendar => "桌面日历",
            Self::Weather => "实时天气",
            Self::Todo => "待办清单",
            Self::Almanac => "今日黄历",
            Self::Perf => "性能仪表",
            Self::Photo => "桌面相框",
        }
    }

    pub fn config_key(self) -> &'static str {
        match self {
            Self::Clock => "clock",
            Self::Pomodoro => "pomodoro",
            Self::Countdown => "countdown",
            Self::QuickNote => "note",
            Self::AudioSpectrum => "spectrum",
            Self::Media => "media",
            Self::Calendar => "calendar",
            Self::Weather => "weather",
            Self::Todo => "todo",
            Self::Almanac => "almanac",
            Self::Perf => "perf",
            Self::Photo => "photo",
        }
    }

    pub fn min_logical_size(self) -> (f32, f32) {
        match self {
            Self::Clock => (120.0, 64.0),
            Self::Pomodoro => (136.0, 104.0),
            Self::Countdown => (128.0, 76.0),
            Self::QuickNote => (136.0, 84.0),
            Self::AudioSpectrum => (120.0, 56.0),
            Self::Media => (148.0, 84.0),
            Self::Calendar => (156.0, 132.0),
            Self::Weather => (132.0, 72.0),
            Self::Todo => (148.0, 96.0),
            Self::Almanac => (148.0, 108.0),
            Self::Perf => (148.0, 72.0),
            Self::Photo => (112.0, 76.0),
        }
    }

    pub fn max_logical_size(self) -> (f32, f32) {
        let _ = self;
        (1920.0, 1200.0)
    }

    pub fn default_logical_size(self, cfg: &DesktopWidgetsConfig) -> (f32, f32) {
        use crate::desktop_layout::{current_magnetic_gap_px, grid_span_logical_size};
        let gap = current_magnetic_gap_px() as f32;
        match self {
            Self::Clock => match cfg.clock_style.to_ascii_lowercase().as_str() {
                "analog" => grid_span_logical_size(2, 2, gap),
                "minimal" => grid_span_logical_size(4, 1, gap),
                _ => grid_span_logical_size(4, 2, gap),
            },
            Self::Pomodoro
            | Self::Countdown
            | Self::Media
            | Self::Weather
            | Self::Perf => grid_span_logical_size(4, 2, gap),
            Self::Calendar | Self::Todo | Self::Almanac | Self::Photo => {
                grid_span_logical_size(4, 3, gap)
            }
            Self::QuickNote => {
                let is_legacy_default = cfg.note_width <= 0.0
                    || cfg.note_height <= 0.0
                    || ((cfg.note_width - 264.0).abs() < 0.5
                        && (cfg.note_height - 210.0).abs() < 0.5);
                if is_legacy_default {
                    grid_span_logical_size(4, 2, gap)
                } else {
                    let (min_w, min_h) = self.min_logical_size();
                    (
                        cfg.note_width.clamp(min_w as f64, 1920.0) as f32,
                        cfg.note_height.clamp(min_h as f64, 1200.0) as f32,
                    )
                }
            }
            Self::AudioSpectrum => {
                let is_legacy_default = cfg.spectrum_width <= 0.0
                    || cfg.spectrum_height <= 0.0
                    || ((cfg.spectrum_width - 340.0).abs() < 0.5
                        && (cfg.spectrum_height - 84.0).abs() < 0.5);
                if is_legacy_default {
                    grid_span_logical_size(4, 1, gap)
                } else {
                    let (min_w, min_h) = self.min_logical_size();
                    (
                        cfg.spectrum_width.clamp(min_w as f64, 1920.0) as f32,
                        cfg.spectrum_height.clamp(min_h as f64, 1200.0) as f32,
                    )
                }
            }
        }
    }

    pub fn logical_size(self, cfg: &DesktopWidgetsConfig) -> (f32, f32) {
        let (min_w, min_h) = self.min_logical_size();
        let (max_w, max_h) = self.max_logical_size();
        if let Some(custom) = cfg.custom_sizes.get(self.config_key()) {
            if custom.width > 0 && custom.height > 0 {
                return (
                    (custom.width as f32).clamp(min_w, max_w),
                    (custom.height as f32).clamp(min_h, max_h),
                );
            }
        }
        let (def_w, def_h) = self.default_logical_size(cfg);
        (def_w.clamp(min_w, max_w), def_h.clamp(min_h, max_h))
    }

    pub fn tick_interval_ms(self) -> u32 {
        match self {
            Self::AudioSpectrum => 65,
            Self::Clock | Self::Pomodoro => 1_000,
            Self::Media | Self::Perf => 1_500,
            Self::Photo => 2_000,
            Self::Countdown | Self::Calendar | Self::Almanac => 30_000,
            Self::Weather => 120_000,
            Self::QuickNote | Self::Todo => 0,
        }
    }

    pub fn context_primary_label(self) -> Option<&'static str> {
        match self {
            Self::Clock => Some("切换时钟样式 (卡片/极简/表盘)"),
            Self::Pomodoro => Some("切换番茄模式 (专注/短休/长休)"),
            Self::AudioSpectrum => Some("切换频谱配色"),
            Self::QuickNote => Some("编辑 / 完成便签"),
            Self::Calendar => Some("回到今天"),
            Self::Weather => Some("立即刷新天气"),
            Self::Photo => Some("切换下一张照片"),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct WidgetHit {
    pub action: &'static str,
    pub index: i32,
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PomodoroPhase {
    Focus,
    ShortBreak,
    LongBreak,
}

pub struct PhotoFrameCache {
    pub files: Vec<PathBuf>,
    pub index: usize,
    pub paused: bool,
    pub elapsed_ms: u32,
    pub decoded_path: Option<PathBuf>,
    pub pbgra: Vec<u8>,
    pub img_w: u32,
    pub img_h: u32,
}

impl Default for PhotoFrameCache {
    fn default() -> Self {
        Self {
            files: Vec::new(),
            index: 0,
            paused: false,
            elapsed_ms: 0,
            decoded_path: None,
            pbgra: Vec::new(),
            img_w: 0,
            img_h: 0,
        }
    }
}

pub struct WidgetRuntimeState {
    // Clock
    pub clock_style: String,
    // Pomodoro
    pub pomo_phase: PomodoroPhase,
    pub pomo_running: bool,
    pub pomo_remaining_sec: i32,
    pub pomo_completed: i32,
    // Countdown
    pub countdown_offset_days: i32,
    // QuickNote
    pub note_text: String,
    pub note_edit: crate::ime_edit::TextEditState,
    pub note_editing: bool,
    // AudioSpectrum
    pub spectrum_palette: String,
    pub spectrum_bars: Vec<f32>,
    #[allow(dead_code)]
    pub spectrum_phase: f32,
    // Media
    pub media_snap: SmtcSnapshot,
    // Calendar
    pub cal_year: i32,
    pub cal_month: u32,
    // Weather
    pub weather: WeatherData,
    // Todo
    pub todo_items: Vec<TodoItemConfig>,
    pub todo_scroll: usize,
    pub todo_input: String,
    pub todo_edit: crate::ime_edit::TextEditState,
    pub todo_input_focused: bool,
    // Perf
    pub telemetry: TelemetrySnapshot,
    // Photo
    pub photo: PhotoFrameCache,
}

impl WidgetRuntimeState {
    pub fn from_config(kind: WidgetKind, cfg: &DesktopWidgetsConfig) -> Self {
        let now = local_system_time();
        let bar_count = cfg.spectrum_bar_count.clamp(12, 48) as usize;
        let mut st = Self {
            clock_style: cfg.clock_style.clone(),
            pomo_phase: PomodoroPhase::Focus,
            pomo_running: false,
            pomo_remaining_sec: cfg.focus_minutes.clamp(1, 180) * 60,
            pomo_completed: 0,
            countdown_offset_days: 0,
            note_text: cfg.note_text.clone(),
            note_edit: crate::ime_edit::TextEditState::with_text(cfg.note_text.clone())
                .with_max_chars(600)
                .with_allow_newlines(true),
            note_editing: false,
            spectrum_palette: cfg.spectrum_palette.clone(),
            spectrum_bars: vec![0.14; bar_count],
            spectrum_phase: 0.0,
            media_snap: SmtcSnapshot::default(),
            cal_year: now.wYear as i32,
            cal_month: now.wMonth as u32,
            weather: crate::providers::cached_weather(&cfg.weather_city),
            todo_items: cfg.todo_items.clone(),
            todo_scroll: 0,
            todo_input: String::new(),
            todo_edit: crate::ime_edit::TextEditState::new()
                .with_max_chars(80)
                .with_allow_newlines(false),
            todo_input_focused: false,
            telemetry: TelemetrySnapshot::default(),
            photo: PhotoFrameCache::default(),
        };
        if kind == WidgetKind::Photo {
            st.reload_photo_folder(&cfg.photo_folder);
        }
        st
    }

    pub fn reload_photo_folder(&mut self, folder: &str) {
        self.photo.files.clear();
        self.photo.index = 0;
        self.photo.decoded_path = None;
        self.photo.pbgra.clear();
        self.photo.img_w = 0;
        self.photo.img_h = 0;
        let trimmed = folder.trim();
        let dir = if trimmed.is_empty() {
            default_pictures_dir()
        } else {
            Some(PathBuf::from(trimmed))
        };
        let Some(root) = dir else {
            return;
        };
        if let Ok(rd) = std::fs::read_dir(&root) {
            for ent in rd.flatten() {
                let p = ent.path();
                if !p.is_file() {
                    continue;
                }
                let ext = p
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|s| s.to_ascii_lowercase())
                    .unwrap_or_default();
                if matches!(ext.as_str(), "jpg" | "jpeg" | "png" | "bmp" | "webp") {
                    self.photo.files.push(p);
                    if self.photo.files.len() >= 64 {
                        break;
                    }
                }
            }
        }
        self.photo.files.sort();
        self.decode_current_photo(520, 360);
    }

    pub fn decode_current_photo(&mut self, max_w: u32, max_h: u32) {
        if self.photo.files.is_empty() {
            return;
        }
        let idx = self.photo.index % self.photo.files.len();
        self.photo.index = idx;
        let target = &self.photo.files[idx];
        if self.photo.decoded_path.as_deref() == Some(target.as_path()) && !self.photo.pbgra.is_empty() {
            return;
        }
        let path_str = target.to_string_lossy();
        if let Some((pixels, w, h)) = decode_image_file_pbgra(&path_str, max_w, max_h) {
            self.photo.pbgra = pixels;
            self.photo.img_w = w;
            self.photo.img_h = h;
            self.photo.decoded_path = Some(target.clone());
        }
    }
}

pub struct WidgetInstance {
    pub kind: WidgetKind,
    pub hwnd: HWND,
    pub host_hwnd: isize,
    pub dcomp_host: *mut c_void,
    pub cfg: DesktopWidgetsConfig,
    pub metrics: DesktopGridMetrics,
    pub glass: Option<Arc<NativeGlassLib>>,
    pub smtc: Option<Arc<NativeCoreSmtc>>,
    pub state: WidgetRuntimeState,
    pub hits: Vec<WidgetHit>,
    pub hovered_hit: Option<(&'static str, i32)>,
    pub mouse_tracked: bool,
    pub dragging: bool,
    pub drag_moved: bool,
    pub drag_start_cursor: POINT,
    pub drag_start_rect: RECT,
    pub drag_start_logical: (i32, i32),
    pub resizing: bool,
    pub resize_start_cursor: (i32, i32),
    pub resize_start_w: f32,
    pub resize_start_h: f32,
    pub resize_hovered: bool,
    pub last_drag_move_at: Option<Instant>,
    pub smooth_active: bool,
    pub canvas_drag_notified: bool,
    pub fold_cfg: SpatialFoldConfig,
    pub fold_pad_x: i32,
    pub fold_pad_y: i32,
    pub logical_x: i32,
    pub logical_y: i32,
    pub logical_w: i32,
    pub logical_h: i32,
    pub hover_spring: SpringTransition,
    pub widget_hovered: bool,
    pub hover_pointer_nx: f32,
    pub hover_pointer_ny: f32,
    pub hover_pointer_active: bool,
    pub last_hover_frame_at: Option<Instant>,
    pub fold_anim_active: bool,
    pub fold_anim_ticks: u32,
    pub active_fold_matrix: Option<Matrix4x4>,
    pub last_fold_interactive: bool,
    pub last_rim: PrismaticRimParams,
    pub backdrop_buf: Vec<u8>,
    pub last_sig: u64,
    pub last_sx: i32,
    pub last_sy: i32,
    pub last_w: i32,
    pub last_h: i32,
    pub card_corner_radius: i32,
    pub sync_sig: u64,
    pub visible: bool,
    pub page_index: u8,
    pub pinned_all_pages: bool,
    pub win_rect: (i32, i32, i32, i32),
}

impl Drop for WidgetInstance {
    fn drop(&mut self) {
        self.dragging = false;
        self.drag_moved = false;
        self.resizing = false;
        self.resize_hovered = false;
        self.fold_anim_active = false;
        self.set_smooth_active(false);
        self.set_canvas_drag_active(false);
        if !self.hwnd.is_null() {
            super::set_widget_edit_focus_hwnd(self.hwnd, false);
            unsafe {
                KillTimer(self.hwnd, TIMER_WIDGET_TICK_ID);
                KillTimer(self.hwnd, TIMER_WIDGET_DRAG_SETTLE_ID);
                KillTimer(self.hwnd, TIMER_WIDGET_FOLD_ANIM_ID);
                KillTimer(self.hwnd, TIMER_WIDGET_MEDIA_FEEDBACK_ID);
            }
        }
        if let Some(g) = self.glass.as_ref() {
            if !self.dcomp_host.is_null() {
                g.destroy_dcomp_host(self.dcomp_host);
                self.dcomp_host = null_mut();
            }
        }
        if !self.hwnd.is_null() {
            unsafe {
                DestroyWindow(self.hwnd);
            }
            self.hwnd = null_mut();
        }
    }
}

impl WidgetInstance {
    pub fn obstacle_id(&self) -> String {
        format!("widget:{}", self.kind.config_key())
    }

    pub fn set_smooth_active(&mut self, active: bool) {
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

    pub fn set_canvas_drag_active(&mut self, active: bool) {
        if self.canvas_drag_notified == active {
            return;
        }
        self.canvas_drag_notified = active;
        if active {
            crate::desktop_layout::begin_canvas_drag();
        } else {
            crate::desktop_layout::end_canvas_drag();
        }
    }

    pub fn disarm_drag_settle_timer(&self) {
        if !self.hwnd.is_null() {
            unsafe {
                KillTimer(self.hwnd, TIMER_WIDGET_DRAG_SETTLE_ID);
            }
        }
    }

    pub fn disarm_fold_anim_timer(&mut self) {
        self.fold_anim_active = false;
        if !self.hwnd.is_null() {
            unsafe {
                KillTimer(self.hwnd, TIMER_WIDGET_FOLD_ANIM_ID);
            }
        }
    }

    pub fn current_hover_t(&self) -> f32 {
        self.hover_spring.value_at(Instant::now()).clamp(0.0, 1.0)
    }

    pub fn compute_current_pose(&self, hover_t: f32) -> SpatialPose {
        let cx = self.logical_x as f32 + self.logical_w as f32 * 0.5;
        let cy = self.logical_y as f32 + self.logical_h as f32 * 0.5;
        compute_widget_spatial_pose(
            self.fold_cfg,
            cx,
            cy,
            self.metrics.work_left as f32,
            self.metrics.work_top as f32,
            self.metrics.work_w as f32,
            self.metrics.work_h as f32,
            hover_t,
        )
    }

    pub fn compute_fold_matrix_with_pose(&self, pose: SpatialPose) -> Option<Matrix4x4> {
        let hover_t = if self.dragging || self.resizing {
            0.0
        } else {
            self.current_hover_t()
        };
        let (hover_yaw, hover_pitch, hover_scale) =
            if !self.dragging && !self.resizing && self.hover_pointer_active && hover_t > 0.01 {
                (
                    self.hover_pointer_nx * 1.8 * hover_t,
                    -self.hover_pointer_ny * 1.8 * hover_t,
                    1.0 + 0.008 * hover_t,
                )
            } else {
                (0.0, 0.0, 1.0)
            };
        let has_transform = self.fold_cfg.enabled
            && (pose.yaw_deg.abs() >= 1e-4
                || hover_yaw.abs() >= 1e-4
                || hover_pitch.abs() >= 1e-4
                || (hover_scale - 1.0).abs() >= 1e-4);
        if has_transform {
            let arr = deskpilot_glass::build_dcomp_wing_fold_matrix_for_card_interactive(
                (self.logical_x - self.fold_pad_x) as f32,
                (self.logical_y - self.fold_pad_y) as f32,
                self.logical_x as f32,
                self.logical_y as f32,
                self.logical_w as f32,
                self.logical_h as f32,
                self.metrics.work_left as f32,
                self.metrics.work_top as f32,
                self.metrics.work_w as f32,
                self.metrics.work_h as f32,
                pose.yaw_deg,
                hover_yaw,
                hover_pitch,
                hover_scale,
            );
            Some(Matrix4x4 {
                M11: arr[0],
                M12: arr[1],
                M13: arr[2],
                M14: arr[3],
                M21: arr[4],
                M22: arr[5],
                M23: arr[6],
                M24: arr[7],
                M31: arr[8],
                M32: arr[9],
                M33: arr[10],
                M34: arr[11],
                M41: arr[12],
                M42: arr[13],
                M43: arr[14],
                M44: arr[15],
            })
        } else {
            None
        }
    }

    #[inline]
    pub fn is_fold_interactive(&self) -> bool {
        crate::spatial_zones::is_spatial_fold_interactive(
            self.dragging,
            self.resizing,
            self.fold_anim_active,
        )
    }

    pub fn apply_spatial_fold_matrix_with_pose(&mut self, glass: &NativeGlassLib, pose: SpatialPose) {
        let mat = self.compute_fold_matrix_with_pose(pose);
        let interactive = self.is_fold_interactive();
        let _ = glass.dcomp_set_spatial_fold_3d_interactive(
            self.dcomp_host,
            mat.as_ref(),
            interactive,
        );
        self.active_fold_matrix = mat;
        self.last_fold_interactive = interactive;
    }

    #[allow(dead_code)]
    pub fn apply_live_spatial_update(&mut self, update: &crate::ipc::LiveSpatialUpdate) {
        if let crate::ipc::LiveSpatialUpdate::CornerRadius(r) = update {
            let next_r = (*r).clamp(0, 28);
            if self.card_corner_radius != next_r {
                self.card_corner_radius = next_r;
                self.backdrop_buf.clear();
                if self.visible && !self.hwnd.is_null() && !self.dcomp_host.is_null() {
                    self.present_glass();
                }
            }
            return;
        }
        if let crate::ipc::LiveSpatialUpdate::CardOpacity(op) = update {
            let next = normalize_card_opacity(*op);
            if set_global_card_opacity(*op) {
                crate::island::DynamicIslandManager::repaint_for_card_opacity();
            }
            self.cfg.widget_opacity = next as f64;
            if self.visible && !self.hwnd.is_null() && !self.dcomp_host.is_null() {
                self.present_glass();
            }
            return;
        }
        let (pose_changed, rim_changed) =
            apply_live_spatial_update_to_fold_cfg(&mut self.fold_cfg, update);
        if !pose_changed && !rim_changed {
            return;
        }
        let mut pad_changed = false;
        if pose_changed {
            let (new_pad_x, new_pad_y) = if self.dragging {
                compute_max_widget_fold_padding(
                    self.logical_w,
                    self.logical_h,
                    &self.metrics,
                    &self.fold_cfg,
                )
            } else {
                compute_widget_fold_padding(
                    self.logical_x,
                    self.logical_y,
                    self.logical_w,
                    self.logical_h,
                    &self.metrics,
                    &self.fold_cfg,
                )
            };
            if new_pad_x != self.fold_pad_x || new_pad_y != self.fold_pad_y {
                self.fold_pad_x = new_pad_x;
                self.fold_pad_y = new_pad_y;
                pad_changed = true;
                if !self.hwnd.is_null() {
                    unsafe {
                        SetWindowPos(
                            self.hwnd,
                            null_mut(),
                            self.logical_x - new_pad_x,
                            self.logical_y - new_pad_y,
                            self.logical_w + new_pad_x * 2,
                            self.logical_h + new_pad_y * 2,
                            SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    }
                }
            }
        }
        if !self.visible || self.hwnd.is_null() || self.dcomp_host.is_null() {
            return;
        }
        if rim_changed || pad_changed {
            self.present_glass();
            return;
        }
        let hover_t = if self.dragging || self.resizing {
            0.0
        } else {
            self.current_hover_t()
        };
        let pose = self.compute_current_pose(hover_t);
        let is_light = self.cfg.material_style.to_ascii_lowercase().contains("light");
        let new_rim = eval_widget_prismatic_rim(self.fold_cfg, pose, is_light);
        if prismatic_rim_changed(&self.last_rim, &new_rim) {
            self.present_glass();
        } else if let Some(glass) = self.glass.clone() {
            self.apply_spatial_fold_matrix_with_pose(&glass, pose);
        }
    }

    /// Updates `(logical_x, logical_y)` and recomputes `fold_pad_x/y` + `active_fold_matrix`
    /// purely in-memory (also used by headless unit tests to verify center <-> wing transitions).
    #[cfg(test)]
    pub fn update_position_for_fold_test(&mut self, logical_x: i32, logical_y: i32) -> SpatialPose {
        self.logical_x = logical_x;
        self.logical_y = logical_y;
        let (px, py) = compute_widget_fold_padding(
            logical_x,
            logical_y,
            self.logical_w,
            self.logical_h,
            &self.metrics,
            &self.fold_cfg,
        );
        self.fold_pad_x = px;
        self.fold_pad_y = py;
        let pose = self.compute_current_pose(0.0);
        self.active_fold_matrix = self.compute_fold_matrix_with_pose(pose);
        pose
    }

    pub fn map_client_to_card(&self, client_x: f32, client_y: f32) -> (f32, f32) {
        let (ux, uy) = if let Some(mat) = self.active_fold_matrix.as_ref() {
            unproject_point_2d(mat, client_x, client_y).unwrap_or((client_x, client_y))
        } else {
            (client_x, client_y)
        };
        (ux - self.fold_pad_x as f32, uy - self.fold_pad_y as f32)
    }

    pub fn is_point_inside_card(&self, card_x: f32, card_y: f32) -> bool {
        card_x >= 0.0
            && card_y >= 0.0
            && card_x <= self.logical_w as f32
            && card_y <= self.logical_h as f32
    }

    pub fn is_point_on_resize_handle(&self, card_x: f32, card_y: f32) -> bool {
        if !crate::spatial_zones::is_edit_mode() {
            return false;
        }
        let dpi = self.dpi();
        let hit_sz = 18.0 * dpi;
        let wf = self.logical_w as f32;
        let hf = self.logical_h as f32;
        card_x >= (wf - hit_sz) && card_x <= wf && card_y >= (hf - hit_sz) && card_y <= hf
    }

    fn push_edit_mode_chrome(
        &self,
        prims: &mut Vec<OverlayPrimitive<'_>>,
        wf: f32,
        hf: f32,
        dpi: f32,
        radius: f32,
    ) {
        let inset = 1.0 * dpi;
        let card_active =
            self.widget_hovered || self.resize_hovered || self.dragging || self.resizing;
        let border_col = if card_active {
            0x68FF_FFFF
        } else {
            0x38FF_FFFF
        };
        let rect_w = (wf - inset * 2.0).max(2.0);
        let rect_h = (hf - inset * 2.0).max(2.0);
        prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
            left: inset,
            top: inset,
            right: (wf - inset).max(inset + 2.0),
            bottom: (hf - inset).max(inset + 2.0),
            radius: resolve_concentric_inner_radius_px(radius, inset, rect_w, rect_h),
            fill_argb: 0,
            border_argb: border_col,
            border_width: (1.0 * dpi).max(1.0),
        }));

        // 2 delicate diagonal frosted-white micro-ticks in bottom-right corner
        let grip_active = self.resize_hovered || self.resizing;
        let tick_col = if grip_active {
            0xE0FF_FFFF
        } else {
            0x72FF_FFFF
        };
        let sw = (1.15 * dpi).max(1.0);
        prims.push(OverlayPrimitive::Line(OverlayLine {
            x1: wf - 13.5 * dpi,
            y1: hf - 5.0 * dpi,
            x2: wf - 5.0 * dpi,
            y2: hf - 13.5 * dpi,
            color_argb: tick_col,
            stroke_width: sw,
        }));
        prims.push(OverlayPrimitive::Line(OverlayLine {
            x1: wf - 9.2 * dpi,
            y1: hf - 5.0 * dpi,
            x2: wf - 5.0 * dpi,
            y2: hf - 9.2 * dpi,
            color_argb: tick_col,
            stroke_width: sw,
        }));

        // Live size pill while actively resizing
        if self.resizing {
            self.push_live_resize_pill(prims, wf, hf, dpi);
        }
    }

    fn push_live_resize_pill(
        &self,
        prims: &mut Vec<OverlayPrimitive<'_>>,
        wf: f32,
        hf: f32,
        dpi: f32,
    ) {
        let dx = if self.metrics.dpi_scale_x > 0.1 {
            self.metrics.dpi_scale_x
        } else {
            1.0
        };
        let dy = if self.metrics.dpi_scale_y > 0.1 {
            self.metrics.dpi_scale_y
        } else {
            1.0
        };
        let uw = (self.logical_w as f32 / dx).round() as i32;
        let uh = (self.logical_h as f32 / dy).round() as i32;
        let pill_w = (72.0 * dpi).min((wf - 12.0 * dpi).max(48.0 * dpi));
        let pill_h = 20.0 * dpi;
        let pl = ((wf - pill_w) * 0.5).max(6.0 * dpi);
        let pt = (hf - pill_h - 8.0 * dpi).max(6.0 * dpi);
        prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
            left: pl,
            top: pt,
            right: pl + pill_w,
            bottom: pt + pill_h,
            radius: pill_h * 0.5,
            fill_argb: 0xB80E_131C,
            border_argb: 0x44FF_FFFF,
            border_width: (1.0 * dpi).max(1.0),
        }));
        push_text(
            prims,
            format!("{}×{}", uw, uh),
            pl + 4.0 * dpi,
            pt,
            pl + pill_w - 4.0 * dpi,
            pt + pill_h,
            (10.0 * dpi).clamp(9.0, 14.0),
            true,
            0xF5FF_FFFF,
            OverlayTextAlign::Center,
        );
    }

    pub fn map_card_to_client(&self, card_x: i32, card_y: i32) -> (i32, i32) {
        let sx = (card_x + self.fold_pad_x) as f32;
        let sy = (card_y + self.fold_pad_y) as f32;
        if let Some(mat) = self.active_fold_matrix.as_ref() {
            let (px, py) = project_point_2d(mat, sx, sy);
            (px.round() as i32, py.round() as i32)
        } else {
            (sx.round() as i32, sy.round() as i32)
        }
    }

    pub fn set_widget_hovered(&mut self, hovered: bool) {
        if self.widget_hovered == hovered {
            return;
        }
        self.widget_hovered = hovered;
        if !self.fold_cfg.enabled && self.fold_cfg.prismatic_rim_intensity <= 0.01 {
            self.present_glass();
            return;
        }
        let now = Instant::now();
        self.hover_spring
            .set_target(if hovered { 1.0 } else { 0.0 }, now);
        self.fold_anim_ticks = 0;
        if !self.hwnd.is_null() {
            unsafe {
                SetTimer(
                    self.hwnd,
                    TIMER_WIDGET_FOLD_ANIM_ID,
                    WIDGET_FOLD_ANIM_MS,
                    None,
                );
            }
            self.fold_anim_active = true;
        }
        self.present_glass();
    }

    pub fn step_fold_animation(&mut self) {
        let now = Instant::now();
        let hover_t = self.hover_spring.value_at(now).clamp(0.0, 1.0);
        let still_running = self.hover_spring.is_running(now);
        self.fold_anim_ticks = self.fold_anim_ticks.wrapping_add(1);
        if !still_running {
            self.disarm_fold_anim_timer();
            self.present_glass();
            return;
        }
        if self.fold_anim_ticks.is_multiple_of(3) {
            self.present_glass();
        } else {
            let pose = self.compute_current_pose(hover_t);
            if let Some(glass) = self.glass.clone() {
                self.apply_spatial_fold_matrix_with_pose(&glass, pose);
            }
        }
    }

    pub fn dpi(&self) -> f32 {
        if self.metrics.dpi_scale_x > 0.1 {
            self.metrics.dpi_scale_x
        } else {
            1.0
        }
    }

    pub fn is_text_input_focused(&self) -> bool {
        (self.kind == WidgetKind::QuickNote && self.state.note_editing)
            || (self.kind == WidgetKind::Todo && self.state.todo_input_focused)
    }

    pub fn hit_test(&self, x: f32, y: f32) -> Option<(&'static str, i32)> {
        for h in self.hits.iter().rev() {
            if x >= h.left && x <= h.right && y >= h.top && y <= h.bottom {
                return Some((h.action, h.index));
            }
        }
        None
    }

    pub fn save_current_position(&self) {
        if self.hwnd.is_null() {
            return;
        }
        let dx = if self.metrics.dpi_scale_x > 0.1 {
            self.metrics.dpi_scale_x as f64
        } else {
            1.0
        };
        let dy = if self.metrics.dpi_scale_y > 0.1 {
            self.metrics.dpi_scale_y as f64
        } else {
            1.0
        };
        let (xk, yk) = self.kind.pos_keys();
        // Always persist logical (x, y) without 3D fold padding so toggling 3D fold never drifts position.
        let lx = (self.logical_x as f64 / dx).round();
        let ly = (self.logical_y as f64 / dy).round();
        crate::desktop_layout::record_authoritative_widget_pos(
            self.kind.config_key(),
            lx as f32,
            ly as f32,
        );
        let host_hwnd = self.host_hwnd;
        thread::spawn(move || {
            {
                let _guard = WIDGET_CONFIG_SAVE_LOCK.lock();
                let _ = save_widget_position(None, xk, yk, lx, ly);
            }
            if host_hwnd != 0 {
                unsafe {
                    windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(
                        host_hwnd as HWND,
                        WM_HOST_SYNC_OVERLAYS,
                        0,
                        0,
                    );
                }
            }
        });
    }

    pub fn hide_and_persist(&mut self) {
        self.dragging = false;
        self.drag_moved = false;
        self.resizing = false;
        self.resize_hovered = false;
        self.last_drag_move_at = None;
        self.widget_hovered = false;
        self.hover_pointer_active = false;
        self.hover_pointer_nx = 0.0;
        self.hover_pointer_ny = 0.0;
        self.last_hover_frame_at = None;
        self.visible = false;
        crate::desktop_layout::remove_obstacle(&self.obstacle_id());
        crate::desktop_layout::hide_magnetic_seams();
        self.disarm_drag_settle_timer();
        self.disarm_fold_anim_timer();
        self.set_smooth_active(false);
        if !self.hwnd.is_null() {
            unsafe {
                KillTimer(self.hwnd, TIMER_WIDGET_TICK_ID);
                windows_sys::Win32::UI::WindowsAndMessaging::ShowWindow(
                    self.hwnd,
                    windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE,
                );
            }
        }
        if self.host_hwnd != 0 {
            unsafe {
                windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(
                    self.host_hwnd as HWND,
                    WM_HOST_SYNC_OVERLAYS,
                    0,
                    0,
                );
            }
        }
        let enabled_key = self.kind.enabled_key();
        thread::spawn(move || {
            let _guard = WIDGET_CONFIG_SAVE_LOCK.lock();
            let _ = save_widget_bool(None, enabled_key, false);
            crate::ipc::notify_console_host_refresh("widget");
        });
    }

    pub fn present_glass(&mut self) {
        if self.hwnd.is_null() || self.dcomp_host.is_null() {
            return;
        }
        let Some(glass) = self.glass.clone() else {
            return;
        };
        let card_w = self.logical_w.max(1);
        let card_h = self.logical_h.max(1);
        let pad_x = self.fold_pad_x.max(0);
        let pad_y = self.fold_pad_y.max(0);
        let surf_w = card_w + pad_x * 2;
        let surf_h = card_h + pad_y * 2;
        let dpi = self.dpi();
        let radius =
            resolve_widget_corner_radius_px(self.card_corner_radius, dpi, card_w, card_h);
        let hover_t = if self.dragging || self.resizing {
            0.0
        } else {
            self.current_hover_t()
        };
        let pose = self.compute_current_pose(hover_t);
        let is_light = self.cfg.material_style.to_ascii_lowercase().contains("light");
        let rim = eval_widget_prismatic_rim(self.fold_cfg, pose, is_light);
        let cpu_rim = rim.with_vector_rim(true);
        let sig = self.current_backdrop_sig(&glass);
        let need_backdrop = self.backdrop_buf.len() != (card_w as usize * card_h as usize * 4)
            || self.last_sig != sig
            || self.last_sx != self.logical_x
            || self.last_sy != self.logical_y
            || self.last_w != card_w
            || self.last_h != card_h
            || cpu_backdrop_rim_changed(&self.last_rim, &cpu_rim);

        if need_backdrop {
            self.backdrop_buf
                .resize((card_w as usize) * (card_h as usize) * 4, 0);
            let skin_code = encode_zone_skin_code(&self.cfg.material_style);
            if self.cfg.enable_wallpaper_refraction {
                glass.render_overlay_glass_plate_with_rim(
                    self.logical_x,
                    self.logical_y,
                    card_w,
                    card_h,
                    radius,
                    skin_code,
                    false,
                    &cpu_rim,
                    &mut self.backdrop_buf,
                );
            } else {
                glass.render_fresnel_fallback_with_rim(
                    &mut self.backdrop_buf,
                    card_w as usize,
                    card_h as usize,
                    0,
                    0,
                    card_w as usize,
                    card_h as usize,
                    radius,
                    skin_code,
                    self.cfg.widget_opacity.clamp(0.45, 0.98) as f32,
                    &cpu_rim,
                );
            }
            self.last_sig = sig;
            self.last_sx = self.logical_x;
            self.last_sy = self.logical_y;
            self.last_w = card_w;
            self.last_h = card_h;
            self.last_rim = cpu_rim;
        }

        // Apply 3D fold matrix BEFORE building & presenting primitives so `deskpilot-glass`'s
        // automatic 2× SSAA (`self.fold_active`) activates immediately on Frame 1.
        self.apply_spatial_fold_matrix_with_pose(&glass, pose);

        self.hits.clear();
        let mut prims: Vec<OverlayPrimitive<'_>> = Vec::with_capacity(48);
        prims.push(OverlayPrimitive::Bitmap(OverlayBitmapLayer {
            pbgra: &self.backdrop_buf,
            src_w: card_w as u32,
            src_h: card_h as u32,
            src_rect: None,
            dst_left: 0.0,
            dst_top: 0.0,
            dst_right: card_w as f32,
            dst_bottom: card_h as f32,
            opacity: global_card_opacity(),
        }));

        // NOTE: `render_overlay_glass_plate_with_rim` / `render_fresnel_fallback_with_rim` already
        // draws the razor-sharp optical specular + prismatic rim directly on the glass plate.

        let wf = card_w as f32;
        let hf = card_h as f32;
        if !self.dragging && !self.resizing && self.hover_pointer_active {
            let glow_cx = ((self.hover_pointer_nx + 1.0) * 0.5 * wf).clamp(0.0, wf);
            let glow_cy = ((self.hover_pointer_ny + 1.0) * 0.5 * hf).clamp(0.0, hf);
            let glow_r = (wf.min(hf) * 0.62).max(72.0 * dpi);
            prims.push(OverlayPrimitive::PushClip {
                left: 0.0,
                top: 0.0,
                right: wf,
                bottom: hf,
            });
            prims.push(OverlayPrimitive::RadialGlow {
                cx: glow_cx,
                cy: glow_cy,
                rx: glow_r,
                ry: glow_r,
                inner_argb: 0x24FF_FFFF,
                mid_argb: 0x0BD7_ECFF,
                outer_argb: 0x00FF_FFFF,
            });
            prims.push(OverlayPrimitive::PopClip);
        }
        set_current_widget_palette(FIXED_WIDGET_TEXT_PALETTE, dpi);
        let prev_outer_radius = set_current_widget_outer_radius(radius);
        match self.kind {
            WidgetKind::Clock
            | WidgetKind::Pomodoro
            | WidgetKind::Countdown
            | WidgetKind::QuickNote
            | WidgetKind::AudioSpectrum
            | WidgetKind::Media => {
                super::core_widgets::build_core_widget_scene(
                    self.kind,
                    &self.cfg,
                    &self.state,
                    wf,
                    hf,
                    dpi,
                    &mut prims,
                    &mut self.hits,
                );
            }
            WidgetKind::Calendar
            | WidgetKind::Weather
            | WidgetKind::Todo
            | WidgetKind::Almanac
            | WidgetKind::Perf
            | WidgetKind::Photo => {
                super::extra_widgets::build_extra_widget_scene(
                    self.kind,
                    &self.cfg,
                    &self.state,
                    wf,
                    hf,
                    dpi,
                    &mut prims,
                    &mut self.hits,
                );
            }
        }

        if let Some((h_act, h_idx)) = self.hovered_hit {
            if let Some(hit) = self
                .hits
                .iter()
                .rev()
                .find(|h| h.action == h_act && h.index == h_idx)
            {
                let r = widget_inner_radius(
                    10.0 * dpi,
                    hit.right - hit.left,
                    hit.bottom - hit.top,
                );
                prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                    left: hit.left,
                    top: hit.top,
                    right: hit.right,
                    bottom: hit.bottom,
                    radius: r,
                    fill_argb: 0x16FF_FFFF,
                    border_argb: 0x56FF_FFFF,
                    border_width: 1.25 * dpi,
                }));
            }
        }

        if crate::spatial_zones::is_edit_mode() {
            self.push_edit_mode_chrome(&mut prims, wf, hf, dpi, radius);
        }
        set_current_widget_outer_radius(prev_outer_radius);
        set_current_widget_palette(FIXED_WIDGET_TEXT_PALETTE, 1.0);

        // Always draw 2× SSAA D2D vector rim: rainbow prism when intensity > 0.01,
        // and adaptive silver/cool-slate hairline when intensity == 0.0 (never loses contour).
        let bg_luma =
            crate::glass::estimate_backdrop_luma_norm(&self.backdrop_buf, card_w, card_h);
        prims.push(OverlayPrimitive::PrismaticRim(OverlayPrismaticRim {
            x: 0.0,
            y: 0.0,
            w: wf,
            h: hf,
            radius,
            stroke_width: (1.55 * dpi).max(1.35),
            halo_width: (3.4 * dpi).max(2.6),
            bg_luma,
            rim: cpu_rim,
        }));

        if pad_x > 0 || pad_y > 0 {
            crate::glass::offset_overlay_primitives(&mut prims, pad_x as f32, pad_y as f32);
        }
        // When spatial fold padding is active, pass corner_radius_px = 0.0 so DComp's outer
        // rectangle clip never trims rotated corners (glass plate already has AA SDF alpha).
        let dcomp_clip_radius = if pad_x > 0 || pad_y > 0 { 0.0 } else { radius };
        let _ = glass.dcomp_present_primitives(
            self.dcomp_host,
            surf_w,
            surf_h,
            dcomp_clip_radius,
            &prims,
        );
    }

    #[inline]
    pub(crate) fn current_backdrop_sig(&self, glass: &crate::glass::NativeGlassLib) -> u64 {
        let skin_code = encode_zone_skin_code(&self.cfg.material_style);
        let bezel_only = crate::glass::use_passthrough_glass(false, skin_code);
        glass.region_backdrop_signature(
            self.logical_x,
            self.logical_y,
            self.logical_w.max(1),
            self.logical_h.max(1),
            bezel_only,
        )
    }
}

pub fn prismatic_rim_changed(a: &PrismaticRimParams, b: &PrismaticRimParams) -> bool {
    let a_on = a.intensity > 0.01;
    let b_on = b.intensity > 0.01;
    if a_on != b_on {
        return true;
    }
    if !a_on {
        return false;
    }
    (a.intensity - b.intensity).abs() > 0.015
        || (a.hover_boost - b.hover_boost).abs() > 0.02
        || (a.yaw_deg - b.yaw_deg).abs() > 0.25
        || (a.pitch_deg - b.pitch_deg).abs() > 0.25
        || (a.norm_x - b.norm_x).abs() > 0.03
        || (a.norm_y - b.norm_y).abs() > 0.03
}

/// Checks whether a `PrismaticRimParams` change actually affects the CPU-rasterized glass plate
/// (`backdrop_buf`). In `vector_rim_mode`, 3D angles (`yaw_deg`, `pitch_deg`, `norm_x/y`,
/// `hover_boost`) are drawn exclusively by GPU D2D `OverlayPrismaticRim`, so dragging 3D tilt or
/// hover-flattening requires zero CPU glass plate recomputation.
pub fn cpu_backdrop_rim_changed(a: &PrismaticRimParams, b: &PrismaticRimParams) -> bool {
    if a.vector_rim_mode != b.vector_rim_mode {
        return true;
    }
    if a.vector_rim_mode {
        let a_on = a.intensity > 0.01;
        let b_on = b.intensity > 0.01;
        if a_on != b_on {
            return true;
        }
        if !a_on {
            return false;
        }
        return (a.intensity - b.intensity).abs() > 0.08;
    }
    prismatic_rim_changed(a, b)
}

/// Unified coplanar 3-plane 3D wing spatial fold pose for built-in widgets, custom widgets,
/// and the floating Desktop Organizer panel.
///
/// Delegates directly to `crate::desktop_layout::compute_unified_coplanar_pose` so every widget
/// docked flush against a Bento Box or sibling widget shares an identical 3D plane & vanishing point.
#[allow(clippy::too_many_arguments)]
pub fn compute_widget_spatial_pose(
    cfg: SpatialFoldConfig,
    card_cx: f32,
    _card_cy: f32,
    work_left: f32,
    _work_top: f32,
    work_w: f32,
    _work_h: f32,
    hover_flatten_t: f32,
) -> SpatialPose {
    if !cfg.enabled
        || !cfg.max_angle_deg.is_finite()
        || cfg.max_angle_deg.abs() < 0.01
        || work_w <= 1.0
    {
        return SpatialPose::default();
    }
    let hover = if hover_flatten_t.is_finite() {
        hover_flatten_t.clamp(0.0, 1.0)
    } else {
        0.0
    };
    crate::desktop_layout::compute_unified_coplanar_pose(cfg, card_cx, work_left, work_w, hover)
}

/// Evaluates 2× Native D2D Prismatic Rainbow Rim parameters for widgets & floating organizer.
///
/// Whenever `cfg.prismatic_rim_intensity > 0.01`, guarantees a crisp baseline rainbow rim even
/// near screen center (`intensity >= cfg.prismatic_rim_intensity * 0.68`, `vector_rim_mode = true`).
pub fn eval_widget_prismatic_rim(
    cfg: SpatialFoldConfig,
    pose: SpatialPose,
    is_light: bool,
) -> PrismaticRimParams {
    let mut rim = PrismaticRimParams::from_pose(pose, &cfg);
    if cfg.prismatic_rim_intensity > 0.01 {
        let base = cfg.prismatic_rim_intensity.clamp(0.0, 1.0);
        let floor = (base * 0.68).clamp(0.0, 1.0);
        rim.intensity = rim.intensity.max(floor);
        if is_light {
            rim.intensity = (rim.intensity * 1.08).clamp(floor, 1.0);
        }
        rim.vector_rim_mode = true;
    } else {
        rim.intensity = 0.0;
        rim.vector_rim_mode = false;
    }
    rim
}

/// Computes the effective widget glass corner radius from global `bento_card_corner_radius`.
/// Delegates directly to `resolve_unified_outer_radius_px` so widgets match Bento cards.
pub fn resolve_widget_corner_radius_px(
    card_corner_radius: i32,
    dpi: f32,
    card_w: i32,
    card_h: i32,
) -> f32 {
    resolve_unified_outer_radius_px(card_corner_radius, dpi, card_w as f32, card_h as f32)
}

/// Applies a `LiveSpatialUpdate` onto a `SpatialFoldConfig` in-place.
/// Returns `(pose_changed, rim_changed)`; returns `(false, false)` for Bento-only variants.
#[allow(dead_code)]
pub fn apply_live_spatial_update_to_fold_cfg(
    fold_cfg: &mut SpatialFoldConfig,
    update: &crate::ipc::LiveSpatialUpdate,
) -> (bool, bool) {
    use crate::ipc::LiveSpatialUpdate;
    match update {
        LiveSpatialUpdate::FoldEnabled(b) => {
            fold_cfg.enabled = *b;
            (true, false)
        }
        LiveSpatialUpdate::FoldMode(mode) => {
            fold_cfg.mode = deskpilot_glass::SpatialFoldMode::from_str_lossy(mode);
            (true, false)
        }
        LiveSpatialUpdate::MaxAngle(deg) => {
            fold_cfg.max_angle_deg = if deg.is_finite() {
                (*deg as f32).clamp(0.0, 22.0)
            } else {
                10.0
            };
            (true, false)
        }
        LiveSpatialUpdate::HoverFlatten(b) => {
            fold_cfg.hover_flatten = *b;
            (true, false)
        }
        LiveSpatialUpdate::FlatCenterRatio(_) | LiveSpatialUpdate::HoverFlattenRatio(_) => {
            // Global curve parameters live in `crate::desktop_layout` and are updated before
            // notifying managers; refresh 3D pose matrices & rim accordingly.
            (true, false)
        }
        LiveSpatialUpdate::RimIntensity(v) => {
            fold_cfg.prismatic_rim_intensity = if v.is_finite() {
                (*v as f32).clamp(0.0, 1.0)
            } else {
                0.78
            };
            (false, true)
        }
        LiveSpatialUpdate::CardOpacity(v) => {
            if set_global_card_opacity(*v) {
                crate::island::DynamicIslandManager::repaint_for_card_opacity();
            }
            (false, false)
        }
        LiveSpatialUpdate::IconSize(_)
        | LiveSpatialUpdate::LabelFontSize(_)
        | LiveSpatialUpdate::CornerRadius(_)
        | LiveSpatialUpdate::MagneticGapPx(_)
        | LiveSpatialUpdate::ShowMagneticSeams(_)
        | LiveSpatialUpdate::ShowCardHeaders(_) => (false, false),
    }
}

pub fn compute_widget_fold_padding(
    logical_x: i32,
    logical_y: i32,
    logical_w: i32,
    logical_h: i32,
    metrics: &DesktopGridMetrics,
    fold_cfg: &SpatialFoldConfig,
) -> (i32, i32) {
    if !fold_cfg.enabled || fold_cfg.max_angle_deg <= 0.05 || logical_w <= 0 || logical_h <= 0 {
        return (0, 0);
    }
    let work_l = metrics.work_left as f32;
    let work_t = metrics.work_top as f32;
    let work_w = metrics.work_w as f32;
    let work_h = metrics.work_h as f32;
    let cx = logical_x as f32 + logical_w as f32 * 0.5;
    let cy = logical_y as f32 + logical_h as f32 * 0.5;
    let pose = compute_widget_spatial_pose(*fold_cfg, cx, cy, work_l, work_t, work_w, work_h, 0.0);
    compute_wing_fold_padding(
        logical_x as f32,
        logical_y as f32,
        logical_w as f32,
        logical_h as f32,
        work_l,
        work_t,
        work_w,
        work_h,
        pose.yaw_deg,
    )
}

pub fn compute_max_widget_fold_padding(
    card_w: i32,
    card_h: i32,
    metrics: &DesktopGridMetrics,
    fold_cfg: &SpatialFoldConfig,
) -> (i32, i32) {
    if !fold_cfg.enabled
        || !fold_cfg.max_angle_deg.is_finite()
        || fold_cfg.max_angle_deg.abs() < 0.05
        || card_w <= 0
        || card_h <= 0
    {
        return (0, 0);
    }
    let work_l = metrics.work_left as f32;
    let work_t = metrics.work_top as f32;
    let work_w = metrics.work_w as f32;
    let work_h = metrics.work_h as f32;
    let cw = card_w as f32;
    let ch = card_h as f32;
    let max_yaw = fold_cfg.max_angle_deg.abs();
    let left_x = work_l;
    let right_x = (work_l + work_w - cw).max(work_l);
    let top_y = work_t;
    let bottom_y = (work_t + work_h - ch).max(work_t);

    let mut max_px = 0i32;
    let mut max_py = 0i32;
    let left_inner_x = (work_l + work_w * 0.35 - cw * 0.5).clamp(left_x, right_x);
    let right_inner_x = (work_l + work_w * 0.65 - cw * 0.5).clamp(left_x, right_x);
    for &(cx, cy, yaw) in &[
        (left_x, top_y, max_yaw),
        (left_x, bottom_y, max_yaw),
        (left_inner_x, top_y, max_yaw),
        (left_inner_x, bottom_y, max_yaw),
        (right_x, top_y, -max_yaw),
        (right_x, bottom_y, -max_yaw),
        (right_inner_x, top_y, -max_yaw),
        (right_inner_x, bottom_y, -max_yaw),
    ] {
        let (px, py) = compute_wing_fold_padding(
            cx, cy, cw, ch, work_l, work_t, work_w, work_h, yaw,
        );
        max_px = max_px.max(px);
        max_py = max_py.max(py);
    }
    (max_px, max_py)
}

pub fn local_system_time() -> SYSTEMTIME {
    let mut st = SYSTEMTIME {
        wYear: 2026,
        wMonth: 1,
        wDayOfWeek: 0,
        wDay: 1,
        wHour: 0,
        wMinute: 0,
        wSecond: 0,
        wMilliseconds: 0,
    };
    unsafe {
        GetLocalTime(&mut st);
    }
    st
}

pub fn weekday_zh(dow: u16) -> &'static str {
    match dow % 7 {
        0 => "周日",
        1 => "周一",
        2 => "周二",
        3 => "周三",
        4 => "周四",
        5 => "周五",
        _ => "周六",
    }
}

#[allow(dead_code)]
pub fn snap_widget_coord(v: i32, min_v: i32, max_v: i32, grid_px: i32) -> i32 {
    let g = grid_px.max(1);
    let snapped = ((v as f32) / (g as f32)).round() as i32 * g;
    snapped.clamp(min_v, max_v.max(min_v))
}

pub(super) fn persist_widget_logical_pos_async(kind: WidgetKind, lx: f32, ly: f32) {
    if !lx.is_finite() || !ly.is_finite() {
        return;
    }
    let (xk, yk) = kind.pos_keys();
    let lx_round = (lx as f64).round();
    let ly_round = (ly as f64).round();
    thread::spawn(move || {
        let _guard = WIDGET_CONFIG_SAVE_LOCK.lock();
        let _ = save_widget_position(None, xk, yk, lx_round, ly_round);
    });
}

pub fn snap_widget_resize_size(
    kind: WidgetKind,
    raw_w: f32,
    raw_h: f32,
    dpi_x: f32,
    dpi_y: f32,
) -> (f32, f32) {
    let dx = if dpi_x > 0.1 { dpi_x } else { 1.0 };
    let dy = if dpi_y > 0.1 { dpi_y } else { 1.0 };
    let (min_lw, min_lh) = kind.min_logical_size();
    let (max_lw, max_lh) = kind.max_logical_size();
    let safe_w = if raw_w.is_finite() { raw_w } else { min_lw * dx };
    let safe_h = if raw_h.is_finite() { raw_h } else { min_lh * dy };
    let lw = (safe_w / dx).round().clamp(min_lw, max_lw);
    let lh = (safe_h / dy).round().clamp(min_lh, max_lh);
    (lw * dx, lh * dy)
}

pub fn compute_default_widget_position_with_obstacles(
    slot_idx: usize,
    w: i32,
    h: i32,
    metrics: &DesktopGridMetrics,
    obstacles: &[crate::desktop_layout::DesktopObstacle],
) -> (i32, i32) {
    let dx = if metrics.dpi_scale_x > 0.1 {
        metrics.dpi_scale_x
    } else {
        1.0
    };
    let dy = if metrics.dpi_scale_y > 0.1 {
        metrics.dpi_scale_y
    } else {
        1.0
    };
    let work_area = crate::desktop_layout::RectF::new(
        metrics.work_left as f32,
        metrics.work_top as f32,
        metrics.work_w as f32,
        metrics.work_h as f32,
    );
    let grid = crate::desktop_layout::DesktopSurfaceGrid::from_work_area(
        work_area,
        dx,
        dy,
        crate::desktop_layout::current_magnetic_gap_px() as f32,
        crate::desktop_layout::current_dock_reserved_bottom_px(),
    );
    let prefer_right = slot_idx % 2 == 0;
    let rect = crate::desktop_layout::allocate_wing_slot_for_widget(
        w as f32,
        h as f32,
        prefer_right,
        obstacles,
        &grid,
    );
    (rect.x.round() as i32, rect.y.round() as i32)
}

#[cfg(test)]
pub fn compute_default_widget_position(
    slot_idx: usize,
    w: i32,
    h: i32,
    metrics: &DesktopGridMetrics,
) -> (i32, i32) {
    compute_default_widget_position_with_obstacles(slot_idx, w, h, metrics, &[])
}

pub fn default_pictures_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .map(|p| p.join("Pictures"))
        .filter(|p| Path::new(p).exists())
}

#[allow(clippy::too_many_arguments)]
pub fn push_rect(
    out: &mut Vec<OverlayPrimitive<'_>>,
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
    radius: f32,
    fill_argb: u32,
    border_argb: u32,
    border_width: f32,
) {
    let p = current_widget_palette();
    let eff_border_col = if p.is_light_bg && border_argb == COL_CARD_BORDER {
        p.subtle_pill_border()
    } else {
        border_argb
    };
    let eff_border = if border_width > 0.01 && (eff_border_col >> 24) > 0 {
        border_width.max(1.25)
    } else {
        border_width
    };
    out.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
        left,
        top,
        right,
        bottom,
        radius,
        fill_argb,
        border_argb: eff_border_col,
        border_width: eff_border,
    }));
}

#[allow(clippy::too_many_arguments)]
pub fn push_text(
    out: &mut Vec<OverlayPrimitive<'_>>,
    text: impl Into<String>,
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
    font_size: f32,
    bold: bool,
    color_argb: u32,
    align: OverlayTextAlign,
) {
    let p = current_widget_palette();
    let dpi = current_widget_dpi();
    let (eff_col, _) = map_widget_text_color(color_argb, p);
    push_desktop_glass_text(
        out,
        OverlayRichText {
            text: text.into(),
            left,
            top,
            right,
            bottom,
            font_size,
            bold,
            color_argb: eff_col,
            align,
            valign_top: false,
            wrap: false,
            ellipsis: true,
        },
        dpi,
    );
}

#[allow(clippy::too_many_arguments)]
pub fn push_text_wrap(
    out: &mut Vec<OverlayPrimitive<'_>>,
    text: impl Into<String>,
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
    font_size: f32,
    bold: bool,
    color_argb: u32,
) {
    let p = current_widget_palette();
    let dpi = current_widget_dpi();
    let (eff_col, _) = map_widget_text_color(color_argb, p);
    push_desktop_glass_text(
        out,
        OverlayRichText {
            text: text.into(),
            left,
            top,
            right,
            bottom,
            font_size,
            bold,
            color_argb: eff_col,
            align: OverlayTextAlign::Leading,
            valign_top: true,
            wrap: true,
            ellipsis: true,
        },
        dpi,
    );
}

#[allow(clippy::too_many_arguments)]
pub fn push_pill_button(
    out: &mut Vec<OverlayPrimitive<'_>>,
    hits: &mut Vec<WidgetHit>,
    action: &'static str,
    index: i32,
    label: &str,
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
    fill_argb: u32,
    text_argb: u32,
    dpi: f32,
) {
    let p = current_widget_palette();
    let r = widget_inner_radius(10.0 * dpi, right - left, bottom - top);
    let is_subtle = fill_argb == COL_CARD_SUB;
    let eff_fill = if is_subtle {
        p.subtle_pill_fill()
    } else if p.is_light_bg && (fill_argb >> 24) < 0xC8 {
        (fill_argb & 0x00FF_FFFF) | 0xD400_0000
    } else {
        fill_argb
    };
    let eff_border = if is_subtle {
        p.subtle_pill_border()
    } else {
        0x34FF_FFFF
    };
    push_rect(
        out,
        left,
        top,
        right,
        bottom,
        r,
        eff_fill,
        eff_border,
        1.25 * dpi,
    );
    if is_subtle {
        push_text(
            out,
            label,
            left + 3.0 * dpi,
            top,
            right - 3.0 * dpi,
            bottom,
            (10.5 * dpi).clamp(9.0, 15.0),
            true,
            text_argb,
            OverlayTextAlign::Center,
        );
    } else {
        // Explicit colored/dark pill surface — keep foreground crisp high-contrast white
        push_desktop_glass_text(
            out,
            OverlayRichText {
                text: label.to_string(),
                left: left + 3.0 * dpi,
                top,
                right: right - 3.0 * dpi,
                bottom,
                font_size: (10.5 * dpi).clamp(9.0, 15.0),
                bold: true,
                color_argb: 0xFCFF_FFFF,
                align: OverlayTextAlign::Center,
                valign_top: false,
                wrap: false,
                ellipsis: true,
            },
            dpi,
        );
    }
    hits.push(WidgetHit {
        action,
        index,
        left,
        top,
        right,
        bottom,
    });
}

pub fn push_line(
    out: &mut Vec<OverlayPrimitive<'_>>,
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
    color_argb: u32,
    stroke_width: f32,
) {
    let eff_stroke = if stroke_width > 0.01 {
        stroke_width.max(1.25)
    } else {
        stroke_width
    };
    out.push(OverlayPrimitive::Line(OverlayLine {
        x1,
        y1,
        x2,
        y2,
        color_argb,
        stroke_width: eff_stroke,
    }));
}

pub fn push_ellipse(
    out: &mut Vec<OverlayPrimitive<'_>>,
    cx: f32,
    cy: f32,
    rx: f32,
    ry: f32,
    fill_argb: u32,
    border_argb: u32,
    border_width: f32,
) {
    out.push(OverlayPrimitive::Ellipse(OverlayEllipse {
        cx,
        cy,
        rx,
        ry,
        fill_argb,
        border_argb,
        border_width,
    }));
}

pub fn compute_multiline_caret_offset(
    text: &str,
    byte_idx: usize,
    font_size: f32,
    max_w: f32,
) -> (f32, f32, f32) {
    let max_w = max_w.max(16.0);
    let line_h = measure_text_size("中Ag", font_size, false, max_w, false)
        .1
        .max(font_size * 1.32);
    let mut clamped = byte_idx.min(text.len());
    while clamped > 0 && !text.is_char_boundary(clamped) {
        clamped -= 1;
    }
    let prefix = &text[..clamped];
    let mut y = 0.0f32;
    let mut paragraphs = prefix.split('\n').peekable();
    let mut last_para = "";
    while let Some(para) = paragraphs.next() {
        if paragraphs.peek().is_some() {
            if para.is_empty() {
                y += line_h;
            } else {
                let (_, ph) = measure_text_size(para, font_size, false, max_w, true);
                y += ph.max(line_h);
            }
        } else {
            last_para = para;
        }
    }
    if last_para.is_empty() {
        return (0.0, y, line_h);
    }
    let (raw_w, _) = measure_text_size(last_para, font_size, false, 4096.0, false);
    if raw_w <= max_w {
        return (raw_w, y, line_h);
    }
    let (_, wrapped_h) = measure_text_size(last_para, font_size, false, max_w, true);
    let extra_rows = ((wrapped_h / line_h).round().max(1.0) - 1.0).max(0.0);
    y += extra_rows * line_h;
    let mut line_start = last_para.len();
    for (idx, _) in last_para.char_indices().rev() {
        let (w, _) = measure_text_size(&last_para[idx..], font_size, false, 4096.0, false);
        if w > max_w {
            break;
        }
        line_start = idx;
    }
    let (dx, _) = measure_text_size(&last_para[line_start..], font_size, false, 4096.0, false);
    (dx.min(max_w), y, line_h)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MediaGlyphKind {
    Prev,
    Play,
    Pause,
    Next,
}

/// Renders crisp minimalist solid-vector media transport glyphs (`Prev / Play / Pause / Next`)
/// via pure Direct2D `Triangle` + `RoundedRect` primitives so Windows never substitutes colored
/// emoji squares (`⏮`/`⏭`/`⏸`).
pub(crate) fn push_media_transport_glyph(
    prims: &mut Vec<OverlayPrimitive<'_>>,
    kind: MediaGlyphKind,
    cx: f32,
    cy: f32,
    size: f32,
    color_argb: u32,
) {
    let s = size.max(6.0);
    match kind {
        MediaGlyphKind::Play => {
            let hh = s * 0.43;
            let w = s * 0.78;
            let shift = s * 0.08;
            let left_x = cx - w * 0.5 + shift;
            let right_x = cx + w * 0.5 + shift;
            prims.push(OverlayPrimitive::Triangle(OverlayTriangle {
                x0: left_x,
                y0: cy - hh,
                x1: right_x,
                y1: cy,
                x2: left_x,
                y2: cy + hh,
                fill_argb: color_argb,
            }));
        }
        MediaGlyphKind::Pause => {
            let hh = s * 0.41;
            let bw = (s * 0.25).max(1.8);
            let gap = (s * 0.22).max(1.6);
            let r = (bw * 0.35).min(1.6);
            let left_bar_r = cx - gap * 0.5;
            let right_bar_l = cx + gap * 0.5;
            prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left: left_bar_r - bw,
                top: cy - hh,
                right: left_bar_r,
                bottom: cy + hh,
                radius: r,
                fill_argb: color_argb,
                border_argb: 0,
                border_width: 0.0,
            }));
            prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left: right_bar_l,
                top: cy - hh,
                right: right_bar_l + bw,
                bottom: cy + hh,
                radius: r,
                fill_argb: color_argb,
                border_argb: 0,
                border_width: 0.0,
            }));
        }
        MediaGlyphKind::Prev => {
            let hh = s * 0.39;
            let bw = (s * 0.17).max(1.6);
            let gap = (s * 0.05).max(0.5);
            let tw = s * 0.62;
            let total = bw + gap + tw;
            let left_edge = cx - total * 0.5;
            let r = (bw * 0.42).min(1.2);
            prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left: left_edge,
                top: cy - hh,
                right: left_edge + bw,
                bottom: cy + hh,
                radius: r,
                fill_argb: color_argb,
                border_argb: 0,
                border_width: 0.0,
            }));
            let tip_x = left_edge + bw + gap;
            let base_x = tip_x + tw;
            prims.push(OverlayPrimitive::Triangle(OverlayTriangle {
                x0: tip_x,
                y0: cy,
                x1: base_x,
                y1: cy - hh,
                x2: base_x,
                y2: cy + hh,
                fill_argb: color_argb,
            }));
        }
        MediaGlyphKind::Next => {
            let hh = s * 0.39;
            let bw = (s * 0.17).max(1.6);
            let gap = (s * 0.05).max(0.5);
            let tw = s * 0.62;
            let total = bw + gap + tw;
            let right_edge = cx + total * 0.5;
            let r = (bw * 0.42).min(1.2);
            let tip_x = right_edge - bw - gap;
            let base_x = tip_x - tw;
            prims.push(OverlayPrimitive::Triangle(OverlayTriangle {
                x0: tip_x,
                y0: cy,
                x1: base_x,
                y1: cy - hh,
                x2: base_x,
                y2: cy + hh,
                fill_argb: color_argb,
            }));
            prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left: right_edge - bw,
                top: cy - hh,
                right: right_edge,
                bottom: cy + hh,
                radius: r,
                fill_argb: color_argb,
                border_argb: 0,
                border_width: 0.0,
            }));
        }
    }
}

pub fn to_wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}
