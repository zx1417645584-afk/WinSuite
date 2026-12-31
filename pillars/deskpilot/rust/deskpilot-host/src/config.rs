//! Zero-dependency `%AppData%\DeskPilot\config.json` reader and exact Windows Explorer
//! desktop grid geometry calculator matching `DesktopEngine.ComputeSingleZonePixelRect`.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{HWND, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    ClientToScreen, GetDC, GetDeviceCaps, LOGPIXELSX, LOGPIXELSY, ReleaseDC,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, FindWindowW, GetSystemMetrics, GetWindowRect, IsWindowVisible, SM_CXSCREEN,
    SM_CYSCREEN, SPI_GETWORKAREA, SendMessageW, SystemParametersInfoW,
};

use crate::desktop::{find_desktop_defview, to_wide_z};
use crate::smtc::DesktopIconPos;

const LVM_GETITEMSPACING: u32 = 0x1033;

#[derive(Debug, Clone, PartialEq)]
pub struct PinnedSingleTileConfig {
    pub id: String,
    pub path: String,
    pub wing: String,
    pub col: i32,
    pub row: i32,
    pub custom_label: String,
    pub custom_icon_path: String,
    pub accent: String,
    pub icon_size: i32,
    #[allow(dead_code)]
    pub free_x: Option<f64>,
    #[allow(dead_code)]
    pub free_y: Option<f64>,
}

impl Default for PinnedSingleTileConfig {
    fn default() -> Self {
        Self {
            id: String::new(),
            path: String::new(),
            wing: "left".to_string(),
            col: 0,
            row: 0,
            custom_label: String::new(),
            custom_icon_path: String::new(),
            accent: String::new(),
            icon_size: 0,
            free_x: None,
            free_y: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WidgetSizeConfig {
    pub width: i32,
    pub height: i32,
}

#[derive(Debug, Clone)]
pub struct ZoneConfig {
    pub id: String,
    pub name: String,
    pub accent_hex: String,
    pub start_col: i32,
    pub start_row: i32,
    pub cols: i32,
    pub rows: i32,
    pub auto_size: bool,
    #[allow(dead_code)]
    pub custom_position: bool,
    pub keywords: Vec<String>,
    pub extensions: Vec<String>,
    #[allow(dead_code)]
    pub bento_wing: String,
    #[allow(dead_code)]
    pub bento_col: i32,
    #[allow(dead_code)]
    pub bento_row: i32,
    #[allow(dead_code)]
    pub bento_cols: i32,
    #[allow(dead_code)]
    pub bento_rows: i32,
    #[allow(dead_code)]
    pub bento_view_mode: String,
    #[allow(dead_code)]
    pub bento_group_kind: String,
    #[allow(dead_code)]
    pub bento_icon_size: i32,
    #[allow(dead_code)]
    pub bento_header_mode: String,
    #[allow(dead_code)]
    pub free_x: Option<f64>,
    #[allow(dead_code)]
    pub free_y: Option<f64>,
    #[allow(dead_code)]
    pub free_w: Option<f64>,
    #[allow(dead_code)]
    pub free_h: Option<f64>,
}

impl Default for ZoneConfig {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            accent_hex: "#38BDF8".to_string(),
            start_col: 0,
            start_row: 0,
            cols: 2,
            rows: 2,
            auto_size: true,
            custom_position: false,
            keywords: Vec::new(),
            extensions: Vec::new(),
            bento_wing: String::new(),
            bento_col: -1,
            bento_row: -1,
            bento_cols: 0,
            bento_rows: 0,
            bento_view_mode: "auto".to_string(),
            bento_group_kind: "auto_rule".to_string(),
            bento_icon_size: 0,
            bento_header_mode: "inherit".to_string(),
            free_x: None,
            free_y: None,
            free_w: None,
            free_h: None,
        }
    }
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct DockItemConfig {
    pub id: String,
    pub label: String,
    pub kind: String,
    pub target: String,
    pub arguments: String,
}

#[derive(Debug, Clone)]
pub struct DockBarConfig {
    pub enabled: bool,
    pub style: String,
    pub orientation: String,
    pub layer_mode: String,
    pub hover_effect: String,
    pub icon_size: i32,
    pub icon_spacing: i32,
    pub bottom_margin_px: i32,
    pub horizontal_offset_px: i32,
    pub dock_opacity: f64,
    pub backdrop_opacity: f64,
    pub backdrop_radius: i32,
    pub show_reflection: bool,
    pub reflection_opacity: f64,
    pub reflection_height_ratio: f64,
    pub reflection_gap_px: i32,
    pub hover_scale: f64,
    pub hover_radius: f64,
    pub hover_lift_px: i32,
    pub animation_speed: f64,
    pub show_tooltip: bool,
    pub tooltip_font_size: i32,
    pub activate_running_window: bool,
    pub show_running_indicator: bool,
    pub show_launchpad_button: bool,
    pub show_control_center_button: bool,
    pub summon_hotkey_enabled: bool,
    pub summon_hotkey: String,
    #[allow(dead_code)]
    pub tilt_angle_deg: f64,
    pub items: Vec<DockItemConfig>,
}

impl Default for DockBarConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            style: "liquid".to_string(),
            orientation: "horizontal".to_string(),
            layer_mode: "desktop".to_string(),
            hover_effect: "magnify".to_string(),
            icon_size: 46,
            icon_spacing: 12,
            bottom_margin_px: 8,
            horizontal_offset_px: 0,
            dock_opacity: 1.0,
            backdrop_opacity: 0.24,
            backdrop_radius: 24,
            show_reflection: false,
            reflection_opacity: 0.68,
            reflection_height_ratio: 0.68,
            reflection_gap_px: 0,
            hover_scale: 1.38,
            hover_radius: 2.4,
            hover_lift_px: 6,
            animation_speed: 0.26,
            show_tooltip: true,
            tooltip_font_size: 12,
            activate_running_window: true,
            show_running_indicator: true,
            show_launchpad_button: true,
            show_control_center_button: true,
            summon_hotkey_enabled: false,
            summon_hotkey: "Alt+D".to_string(),
            tilt_angle_deg: 0.0,
            items: Vec::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct AiConfig {
    pub enabled: bool,
    pub base_url: String,
    pub api_key: String,
    pub model: String,
}

impl Default for AiConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            base_url: "https://api.deepseek.com/v1".to_string(),
            api_key: String::new(),
            model: "deepseek-chat".to_string(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct TranslateHotkeyConfig {
    pub global_hotkey_enabled: bool,
    pub screenshot_hotkey: String,
    pub source_lang: String,
    pub target_lang: String,
    pub scene: String,
    pub model_tier: String,
}

impl Default for TranslateHotkeyConfig {
    fn default() -> Self {
        Self {
            global_hotkey_enabled: true,
            screenshot_hotkey: "Alt+Q".to_string(),
            source_lang: "auto".to_string(),
            target_lang: "zh".to_string(),
            scene: "general".to_string(),
            model_tier: "standard".to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(dead_code)]
pub struct RadialMenuActionConfig {
    pub id: String,
    pub label: String,
    pub glyph: String,
    pub target: String,
}

#[derive(Debug, Clone)]
pub struct RadialMenuConfig {
    pub enabled: bool,
    pub hotkey: String,
    pub material_style: String,
    pub diameter_px: i32,
    #[allow(dead_code)]
    pub actions: Vec<RadialMenuActionConfig>,
}

impl Default for RadialMenuConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            hotkey: "Alt+W".to_string(),
            material_style: "liquid".to_string(),
            diameter_px: 304,
            actions: Vec::new(),
        }
    }
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct TaskbarBeautyConfig {
    pub enabled: bool,
    pub style: String,
    pub background_alpha: i32,
    pub center_icons: bool,
    pub smooth_animation: bool,
    pub animation_speed: f64,
    pub opaque_on_maximize: bool,
    pub horizontal_offset_px: i32,
    pub auto_hide_taskbar: bool,
    pub reveal_on_fullscreen_edge: bool,
    pub skip_edge_reveal_in_games: bool,
    pub edge_reveal_delay_ms: i32,
    pub highlight_taskbar_icons: bool,
    pub taskbar_contrast_mode: String,
    pub hide_taskbar_search: bool,
    pub hide_taskbar_task_view: bool,
    pub hide_desktop_icons: bool,
    pub original_auto_hide_state: i32,
    pub original_search_mode: i32,
    pub original_task_view_state: i32,
    pub original_system_uses_light_theme: i32,
    pub original_desktop_icons_visible: i32,
}

impl Default for TaskbarBeautyConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            style: "transparent".to_string(),
            background_alpha: 45,
            center_icons: true,
            smooth_animation: true,
            animation_speed: 0.34,
            opaque_on_maximize: false,
            horizontal_offset_px: 0,
            auto_hide_taskbar: false,
            reveal_on_fullscreen_edge: true,
            skip_edge_reveal_in_games: true,
            edge_reveal_delay_ms: 140,
            highlight_taskbar_icons: true,
            taskbar_contrast_mode: "auto".to_string(),
            hide_taskbar_search: false,
            hide_taskbar_task_view: false,
            hide_desktop_icons: false,
            original_auto_hide_state: -1,
            original_search_mode: -1,
            original_task_view_state: -1,
            original_system_uses_light_theme: -1,
            original_desktop_icons_visible: -1,
        }
    }
}

#[derive(Debug, Clone)]
pub struct TopSystemBarConfig {
    pub enabled: bool,
    pub hide_native_icons: bool,
    pub skin: String,
    #[allow(dead_code)]
    pub orientation: String,
    pub layer_mode: String,
    pub icon_size: i32,
    pub icon_spacing: i32,
    pub top_margin_px: i32,
    pub horizontal_offset_px: i32,
    #[allow(dead_code)]
    pub free_x: Option<f64>,
    #[allow(dead_code)]
    pub free_y: Option<f64>,
    pub backdrop_radius: i32,
    pub show_reflection: bool,
    pub reflection_opacity: f64,
    pub reflection_height_ratio: f64,
    pub reflection_gap_px: i32,
    pub hover_scale: f64,
    pub hover_radius: f64,
    pub hover_lift_px: i32,
    pub animation_speed: f64,
    pub show_tooltip: bool,
    pub tooltip_font_size: i32,
    #[allow(dead_code)]
    pub tilt_angle_deg: f64,
}

impl Default for TopSystemBarConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            hide_native_icons: true,
            skin: "liquid".to_string(),
            orientation: "horizontal".to_string(),
            layer_mode: "desktop".to_string(),
            icon_size: 28,
            icon_spacing: 12,
            top_margin_px: 14,
            horizontal_offset_px: 0,
            free_x: None,
            free_y: None,
            backdrop_radius: 16,
            show_reflection: false,
            reflection_opacity: 0.60,
            reflection_height_ratio: 0.55,
            reflection_gap_px: 0,
            hover_scale: 1.32,
            hover_radius: 2.2,
            hover_lift_px: 6,
            animation_speed: 0.26,
            show_tooltip: true,
            tooltip_font_size: 12,
            tilt_angle_deg: 0.0,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct LaunchpadConfig {
    pub pinned_paths: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct AutoWatchConfig {
    pub enabled: bool,
    pub auto_position_new_icons: bool,
    pub auto_folder_loose_files: bool,
    pub cooldown_seconds: i32,
}

impl Default for AutoWatchConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            auto_position_new_icons: true,
            auto_folder_loose_files: true,
            cooldown_seconds: 30,
        }
    }
}

#[derive(Debug, Clone)]
pub struct DynamicIslandConfig {
    pub enabled: bool,
    pub expanded: bool,
    pub shelf_enabled: bool,
    pub skin: String,
    pub top_margin_px: i32,
    pub horizontal_offset_px: i32,
}

impl Default for DynamicIslandConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            expanded: false,
            shelf_enabled: true,
            skin: "liquid".to_string(),
            top_margin_px: 10,
            horizontal_offset_px: 0,
        }
    }
}

#[derive(Debug, Clone)]
pub struct DesktopOrganizerConfig {
    pub enabled: bool,
    pub expanded: bool,
    pub active_tab: String,
    pub active_zone_id: String,
    pub pos_x: f64,
    pub pos_y: f64,
    pub expanded_width: f64,
    pub expanded_height: f64,
}

impl Default for DesktopOrganizerConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            expanded: false,
            active_tab: "desktop".to_string(),
            active_zone_id: "all".to_string(),
            pos_x: -1.0,
            pos_y: -1.0,
            expanded_width: 344.0,
            expanded_height: 450.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TodoItemConfig {
    pub id: String,
    pub title: String,
    pub time_hint: String,
    pub done: bool,
}

#[derive(Debug, Clone)]
pub struct DesktopWidgetsConfig {
    pub material_style: String,
    pub enable_wallpaper_refraction: bool,
    pub widget_opacity: f64,
    // 1. Clock
    pub clock_enabled: bool,
    pub clock_x: f64,
    pub clock_y: f64,
    pub clock_style: String,
    // 2. Pomodoro
    pub pomodoro_enabled: bool,
    pub pomodoro_x: f64,
    pub pomodoro_y: f64,
    pub focus_minutes: i32,
    pub short_break_minutes: i32,
    pub long_break_minutes: i32,
    // 3. Countdown
    pub countdown_enabled: bool,
    pub countdown_x: f64,
    pub countdown_y: f64,
    pub countdown_title: String,
    pub countdown_target_date: String,
    // 4. Quick Note
    pub note_enabled: bool,
    pub note_x: f64,
    pub note_y: f64,
    pub note_width: f64,
    pub note_height: f64,
    pub note_title: String,
    pub note_text: String,
    // 5. Audio Spectrum
    pub spectrum_enabled: bool,
    pub spectrum_x: f64,
    pub spectrum_y: f64,
    pub spectrum_width: f64,
    pub spectrum_height: f64,
    pub spectrum_bar_count: i32,
    pub spectrum_palette: String,
    // 6. Media
    pub media_enabled: bool,
    pub media_x: f64,
    pub media_y: f64,
    // 7. Calendar
    pub calendar_enabled: bool,
    pub calendar_x: f64,
    pub calendar_y: f64,
    // 8. Weather
    pub weather_enabled: bool,
    pub weather_x: f64,
    pub weather_y: f64,
    pub weather_city: String,
    // 9. Todo
    pub todo_enabled: bool,
    pub todo_x: f64,
    pub todo_y: f64,
    pub todo_items: Vec<TodoItemConfig>,
    // 10. Almanac
    pub almanac_enabled: bool,
    pub almanac_x: f64,
    pub almanac_y: f64,
    // 11. Perf
    pub perf_enabled: bool,
    pub perf_x: f64,
    pub perf_y: f64,
    // 12. Photo
    pub photo_enabled: bool,
    pub photo_x: f64,
    pub photo_y: f64,
    pub photo_folder: String,
    pub photo_interval_seconds: i32,
    // Custom per-widget sizes
    #[allow(dead_code)]
    pub custom_sizes: HashMap<String, WidgetSizeConfig>,
}

impl Default for DesktopWidgetsConfig {
    fn default() -> Self {
        Self {
            material_style: "liquid".to_string(),
            enable_wallpaper_refraction: true,
            widget_opacity: 0.96,
            clock_enabled: false,
            clock_x: -1.0,
            clock_y: -1.0,
            clock_style: "card".to_string(),
            pomodoro_enabled: false,
            pomodoro_x: -1.0,
            pomodoro_y: -1.0,
            focus_minutes: 25,
            short_break_minutes: 5,
            long_break_minutes: 15,
            countdown_enabled: false,
            countdown_x: -1.0,
            countdown_y: -1.0,
            countdown_title: "目标倒计时".to_string(),
            countdown_target_date: String::new(),
            note_enabled: false,
            note_x: -1.0,
            note_y: -1.0,
            note_width: 264.0,
            note_height: 210.0,
            note_title: "桌面轻便签".to_string(),
            note_text: "• 双击桌面空白处可一键显隐图标\n• 按 Alt+W 呼出液态玻璃轮盘\n• 点击此处即可直接编辑便签".to_string(),
            spectrum_enabled: false,
            spectrum_x: -1.0,
            spectrum_y: -1.0,
            spectrum_width: 340.0,
            spectrum_height: 84.0,
            spectrum_bar_count: 28,
            spectrum_palette: "aurora".to_string(),
            media_enabled: false,
            media_x: -1.0,
            media_y: -1.0,
            calendar_enabled: false,
            calendar_x: -1.0,
            calendar_y: -1.0,
            weather_enabled: false,
            weather_x: -1.0,
            weather_y: -1.0,
            weather_city: String::new(),
            todo_enabled: false,
            todo_x: -1.0,
            todo_y: -1.0,
            todo_items: Vec::new(),
            almanac_enabled: false,
            almanac_x: -1.0,
            almanac_y: -1.0,
            perf_enabled: false,
            perf_x: -1.0,
            perf_y: -1.0,
            photo_enabled: false,
            photo_x: -1.0,
            photo_y: -1.0,
            photo_folder: String::new(),
            photo_interval_seconds: 12,
            custom_sizes: HashMap::new(),
        }
    }
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct ClipboardHistoryConfig {
    pub enabled: bool,
    pub hotkey: String,
    pub max_items: usize,
    pub filter_sensitive: bool,
    pub persist_history: bool,
    pub paste_back_automatically: bool,
    pub material_style: String,
}

impl Default for ClipboardHistoryConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            hotkey: "Alt+V".to_string(),
            max_items: 60,
            filter_sensitive: true,
            persist_history: true,
            paste_back_automatically: true,
            material_style: "liquid".to_string(),
        }
    }
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct QuickSearchConfig {
    pub enabled: bool,
    pub hotkey: String,
    pub use_everything_ipc: bool,
    pub fallback_local_search: bool,
    pub max_results: usize,
    pub material_style: String,
}

impl Default for QuickSearchConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            hotkey: "Alt+D".to_string(),
            use_everything_ipc: true,
            fallback_local_search: true,
            max_results: 50,
            material_style: "liquid".to_string(),
        }
    }
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct QuickHideConfig {
    pub enabled: bool,
    pub double_click_desktop_to_toggle: bool,
    pub auto_hide_idle_enabled: bool,
    pub auto_hide_delay_seconds: i32,
    pub hide_zone_frames_too: bool,
    pub show_on_desktop_input: bool,
}

impl Default for QuickHideConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            double_click_desktop_to_toggle: true,
            auto_hide_idle_enabled: false,
            auto_hide_delay_seconds: 12,
            hide_zone_frames_too: true,
            show_on_desktop_input: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopPagesConfig {
    pub enabled: bool,
    pub page_count: u8,
    pub active_page: u8,
    pub page_names: Vec<String>,
    pub zone_pages: HashMap<String, u8>,
    pub tile_pages: HashMap<String, u8>,
    pub widget_pages: HashMap<String, u8>,
    pub pinned_widgets: Vec<String>,
    pub show_indicator: bool,
}

impl Default for DesktopPagesConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            page_count: 3,
            active_page: 0,
            page_names: vec![
                "主桌面".to_string(),
                "纯净画布".to_string(),
                "扩展区".to_string(),
            ],
            zone_pages: HashMap::new(),
            tile_pages: HashMap::new(),
            widget_pages: HashMap::new(),
            pinned_widgets: Vec::new(),
            show_indicator: true,
        }
    }
}

impl DesktopPagesConfig {
    #[inline]
    pub fn clamped_page_count(&self) -> u8 {
        self.page_count.clamp(1, 5)
    }

    #[inline]
    pub fn clamped_active_page(&self) -> u8 {
        let max_idx = self.clamped_page_count().saturating_sub(1);
        self.active_page.min(max_idx)
    }

    pub fn page_name(&self, page: u8) -> String {
        if let Some(name) = self.page_names.get(page as usize) {
            let trimmed = name.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
        match page {
            0 => "主桌面".to_string(),
            1 => "纯净画布".to_string(),
            2 => "扩展区".to_string(),
            n => format!("第 {} 页", n + 1),
        }
    }

    pub fn zone_page(&self, zone_id: &str) -> u8 {
        let key = zone_id.trim().to_ascii_lowercase();
        let max_idx = self.clamped_page_count().saturating_sub(1);
        self.zone_pages.get(&key).copied().unwrap_or(0).min(max_idx)
    }

    pub fn tile_page(&self, tile_id: &str) -> u8 {
        let key = tile_id.trim().to_ascii_lowercase();
        let max_idx = self.clamped_page_count().saturating_sub(1);
        self.tile_pages.get(&key).copied().unwrap_or(0).min(max_idx)
    }

    pub fn widget_page(&self, widget_key: &str) -> u8 {
        let key = widget_key.trim().to_ascii_lowercase();
        let max_idx = self.clamped_page_count().saturating_sub(1);
        self.widget_pages.get(&key).copied().unwrap_or(0).min(max_idx)
    }

    pub fn is_widget_pinned(&self, widget_key: &str) -> bool {
        let key = widget_key.trim();
        !key.is_empty()
            && self
                .pinned_widgets
                .iter()
                .any(|w| w.trim().eq_ignore_ascii_case(key))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BookmarkDrawerConfig {
    pub enabled: bool,
    pub edge_reveal_enabled: bool,
    pub edge_reveal_delay_ms: u32,
    pub hotkey: String,
    pub drawer_width_dip: i32,
    pub pinned_urls: Vec<String>,
    pub source_chrome: bool,
    pub source_edge: bool,
    pub suppress_in_fullscreen: bool,
}

impl Default for BookmarkDrawerConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            edge_reveal_enabled: true,
            edge_reveal_delay_ms: 200,
            hotkey: "Alt+B".to_string(),
            drawer_width_dip: 340,
            pinned_urls: Vec::new(),
            source_chrome: true,
            source_edge: true,
            suppress_in_fullscreen: true,
        }
    }
}

#[derive(Debug, Clone)]
pub struct HostConfig {
    pub show_zone_frames: bool,
    pub auto_adapt_layout: bool,
    pub zone_frame_style: String,
    #[allow(dead_code)]
    pub global_skin: String,
    pub glass_backdrop_quality: String,
    pub spatial_fold_enabled: bool,
    pub spatial_fold_mode: String,
    pub spatial_fold_max_angle: f64,
    pub spatial_fold_hover_flatten: bool,
    #[allow(dead_code)]
    pub spatial_fold_flat_center_ratio: f64,
    #[allow(dead_code)]
    pub spatial_fold_hover_flatten_ratio: f64,
    pub prismatic_rim_intensity: f64,
    #[allow(dead_code)]
    pub bento_icon_size: i32,
    #[allow(dead_code)]
    pub bento_label_font_size: f64,
    #[allow(dead_code)]
    pub bento_card_corner_radius: i32,
    #[allow(dead_code)]
    pub bento_card_opacity: f64,
    #[allow(dead_code)]
    pub bento_magnetic_gap_px: i32,
    #[allow(dead_code)]
    pub bento_show_magnetic_seams: bool,
    #[allow(dead_code)]
    pub bento_show_card_headers: bool,
    pub top_system_bar_enabled: bool,
    pub top_system_bar_hide_native_icons: bool,
    pub top_system_bar_skin: String,
    pub top_system_bar: TopSystemBarConfig,
    pub taskbar_auto_hide: bool,
    pub taskbar_beauty: TaskbarBeautyConfig,
    pub ai: AiConfig,
    pub dock: DockBarConfig,
    pub auto_watch: AutoWatchConfig,
    pub dynamic_island: DynamicIslandConfig,
    pub widgets: DesktopWidgetsConfig,
    pub organizer: DesktopOrganizerConfig,
    pub manual_zone_overrides: HashMap<String, String>,
    #[allow(dead_code)]
    pub desktop_organizer_enabled: bool,
    #[allow(dead_code)]
    pub any_desktop_widget_enabled: bool,
    pub clipboard_history: ClipboardHistoryConfig,
    pub quick_search: QuickSearchConfig,
    pub translate: TranslateHotkeyConfig,
    pub radial_menu: RadialMenuConfig,
    pub launchpad: LaunchpadConfig,
    pub quick_hide: QuickHideConfig,
    pub desktop_pages: DesktopPagesConfig,
    pub bookmark_drawer: BookmarkDrawerConfig,
    pub zones: Vec<ZoneConfig>,
    pub pinned_single_tiles: Vec<PinnedSingleTileConfig>,
}

impl Default for HostConfig {
    fn default() -> Self {
        Self {
            show_zone_frames: true,
            auto_adapt_layout: true,
            zone_frame_style: "liquid".to_string(),
            global_skin: "liquid".to_string(),
            glass_backdrop_quality: "balanced".to_string(),
            spatial_fold_enabled: true,
            spatial_fold_mode: "adaptive".to_string(),
            spatial_fold_max_angle: 10.0,
            spatial_fold_hover_flatten: true,
            spatial_fold_flat_center_ratio: 0.30,
            spatial_fold_hover_flatten_ratio: 0.32,
            prismatic_rim_intensity: 0.78,
            bento_icon_size: 34,
            bento_label_font_size: 10.0,
            bento_card_corner_radius: 18,
            bento_card_opacity: 0.96,
            bento_magnetic_gap_px: 10,
            bento_show_magnetic_seams: true,
            bento_show_card_headers: true,
            top_system_bar_enabled: true,
            top_system_bar_hide_native_icons: true,
            top_system_bar_skin: "liquid".to_string(),
            top_system_bar: TopSystemBarConfig::default(),
            taskbar_auto_hide: false,
            taskbar_beauty: TaskbarBeautyConfig::default(),
            ai: AiConfig::default(),
            dock: DockBarConfig::default(),
            auto_watch: AutoWatchConfig::default(),
            dynamic_island: DynamicIslandConfig::default(),
            widgets: DesktopWidgetsConfig::default(),
            organizer: DesktopOrganizerConfig::default(),
            manual_zone_overrides: HashMap::new(),
            desktop_organizer_enabled: false,
            any_desktop_widget_enabled: false,
            clipboard_history: ClipboardHistoryConfig::default(),
            quick_search: QuickSearchConfig::default(),
            translate: TranslateHotkeyConfig::default(),
            radial_menu: RadialMenuConfig::default(),
            launchpad: LaunchpadConfig::default(),
            quick_hide: QuickHideConfig::default(),
            desktop_pages: DesktopPagesConfig::default(),
            bookmark_drawer: BookmarkDrawerConfig::default(),
            zones: Vec::new(),
            pinned_single_tiles: Vec::new(),
        }
    }
}

pub fn normalize_desktop_item_path(path: &str) -> String {
    path.trim().replace('/', "\\").to_lowercase()
}

pub fn normalize_bento_wing(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "left" => "left",
        "right" => "right",
        "free" => "free",
        _ => "",
    }
}

pub fn normalize_bento_tile_wing(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "right" => "right",
        "free" => "free",
        _ => "left",
    }
}

pub fn normalize_bento_view_mode(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "icons" => "icons",
        "grid" => "grid",
        "list" => "list",
        _ => "auto",
    }
}

pub fn normalize_bento_group_kind(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "manual_group" => "manual_group",
        "single_tile" => "single_tile",
        _ => "auto_rule",
    }
}

pub fn normalize_bento_header_mode(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "show" => "show",
        "hide" => "hide",
        _ => "inherit",
    }
}

pub fn normalize_glass_backdrop_quality(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "performance" => "performance",
        "ultra" => "ultra",
        _ => "balanced",
    }
}

pub fn normalize_global_skin(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "liquid" => "liquid",
        "aurora" => "aurora",
        "crystal" => "crystal",
        "obsidian" | "matte" => "obsidian",
        "frosted" | "frost" => "frosted",
        "hairline" => "hairline",
        "hud" => "hud",
        "minimal" => "minimal",
        _ => "liquid",
    }
}

pub fn normalize_topbar_orientation(raw: &str) -> &'static str {
    if raw.trim().eq_ignore_ascii_case("vertical") {
        "vertical"
    } else {
        "horizontal"
    }
}

pub fn glass_backdrop_dims_for_quality(quality: &str) -> (u32, u32) {
    match normalize_glass_backdrop_quality(quality) {
        "performance" => (640, 360),
        "ultra" => (1920, 1080),
        _ => (1280, 720),
    }
}

impl HostConfig {
    /// Maps `GlassBackdropQuality` (`"performance"` / `"balanced"` / `"ultra"`) to
    /// exact max glass refraction backdrop dimensions `(max_w, max_h)`.
    pub fn glass_backdrop_max_dims(&self) -> (u32, u32) {
        glass_backdrop_dims_for_quality(&self.glass_backdrop_quality)
    }

    /// Returns true if `path` (disk path or `shell::` URI) matches any pinned single tile.
    pub fn is_pinned_single_tile(&self, path: &str) -> bool {
        let needle = normalize_desktop_item_path(path);
        if needle.is_empty() {
            return false;
        }
        self.pinned_single_tiles
            .iter()
            .any(|t| normalize_desktop_item_path(&t.path) == needle)
    }

    /// Converts spatial fold & optical prismatic rim settings into `deskpilot_glass::SpatialFoldConfig`.
    pub fn spatial_fold_config(&self) -> deskpilot_glass::SpatialFoldConfig {
        let mode = deskpilot_glass::SpatialFoldMode::from_str_lossy(&self.spatial_fold_mode);
        let max_angle_deg = if self.spatial_fold_max_angle.is_finite() {
            (self.spatial_fold_max_angle as f32).clamp(0.0, 22.0)
        } else {
            10.0
        };
        let prismatic_rim_intensity = if self.prismatic_rim_intensity.is_finite() {
            (self.prismatic_rim_intensity as f32).clamp(0.0, 1.0)
        } else {
            0.78
        };
        deskpilot_glass::SpatialFoldConfig {
            enabled: self.spatial_fold_enabled,
            mode,
            max_angle_deg,
            hover_flatten: self.spatial_fold_hover_flatten,
            prismatic_rim_intensity,
        }
    }

    /// Returns true only when Tier-3 WPF-exclusive surfaces are enabled (6-column Dynamic Island,
    /// Desktop Organizer capsule, or Desktop Widgets). All Tier-1 and Tier-2 surfaces (Dock,
    /// Tier-1, Tier-2, and Tier-3 resident surfaces (6-Column Dynamic Island, Desktop Organizer Capsule,
    /// 12 Built-In Optical Liquid Glass Desktop Widgets, Custom QuickJS Widgets, Dock, Launchpad,
    /// Control Center, Liquid Glass Zones, TopSystemBar, Taskbar Beauty, Radial Menu, Screenshot Translate,
    /// QuickSearch, Clipboard) all run 100% natively in pure-Rust `deskpilot-host`.
    /// Never delegates resident mode back to `.NET 8 WPF` (which is only launched on demand as `--console-host`).
    #[allow(dead_code)]
    pub fn requires_flagship_wpf_host(&self) -> bool {
        false
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct DesktopGridMetrics {
    pub screen_w: i32,
    pub screen_h: i32,
    pub work_left: i32,
    pub work_top: i32,
    pub work_w: i32,
    pub work_h: i32,
    pub dpi_scale_x: f32,
    pub dpi_scale_y: f32,
    pub cell_w: i32,
    pub cell_h: i32,
    pub grid_origin_x: i32,
    pub grid_origin_y: i32,
    pub icon_bounds_offset_x: i32,
    pub icon_bounds_offset_y: i32,
    pub icon_bounds_w: i32,
    pub icon_bounds_h: i32,
    pub listview_screen_origin_x: i32,
    pub listview_screen_origin_y: i32,
    pub top_external_bar_bottom: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ZonePixelRect {
    pub frame_left: i32,
    pub frame_top: i32,
    pub frame_width: i32,
    pub frame_height: i32,
    pub header_height: i32,
    pub header_at_bottom: bool,
}

/// Zero-allocation deterministic configuration signature hasher for incremental overlay sync.
/// Avoids destroying & recreating DirectComposition windows when config/metrics are unchanged.
pub fn hash_debug_sig<T: core::fmt::Debug>(val: &T) -> u64 {
    use core::fmt::Write as _;
    use std::hash::Hasher as _;

    struct HashWriter(std::collections::hash_map::DefaultHasher);
    impl core::fmt::Write for HashWriter {
        fn write_str(&mut self, s: &str) -> core::fmt::Result {
            self.0.write(s.as_bytes());
            Ok(())
        }
    }

    let mut w = HashWriter(std::collections::hash_map::DefaultHasher::new());
    let _ = write!(&mut w, "{:?}", val);
    w.0.finish()
}

pub fn default_config_path() -> Option<PathBuf> {
    let appdata = std::env::var("APPDATA").ok()?;
    if appdata.trim().is_empty() {
        return None;
    }
    Some(PathBuf::from(appdata).join("DeskPilot").join("config.json"))
}

pub fn try_load_host_config(path: Option<&Path>) -> Option<HostConfig> {
    let owned_default = default_config_path();
    let target = path.or(owned_default.as_deref())?;
    for attempt in 0..4 {
        if let Ok(text) = fs::read_to_string(target) {
            if text.contains('{') {
                return Some(parse_host_config_json(&text));
            }
        }
        if attempt + 1 < 4 {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
    let backup = PathBuf::from(format!("{}.bak", target.display()));
    if let Ok(text) = fs::read_to_string(&backup) {
        if text.contains('{') {
            return Some(parse_host_config_json(&text));
        }
    }
    None
}

pub fn load_host_config(path: Option<&Path>) -> HostConfig {
    try_load_host_config(path).unwrap_or_default()
}

pub fn parse_host_config_json(json: &str) -> HostConfig {
    let mut cfg = HostConfig::default();
    let mut zone_frame_style_explicit: Option<String> = None;
    let mut widgets_material_style_explicit: Option<String> = None;
    if let Some(b) = find_json_bool(json, "ShowDesktopZoneFrames") {
        cfg.show_zone_frames = b;
    }
    if let Some(b) = find_json_bool(json, "AutoAdaptLayout") {
        cfg.auto_adapt_layout = b;
    }
    if let Some(s) = find_json_string(json, "ZoneFrameStyle") {
        if !s.is_empty() {
            zone_frame_style_explicit = Some(s.clone());
            cfg.zone_frame_style = s;
        }
    }
    if let Some(s) = find_json_string(json, "GlassBackdropQuality") {
        cfg.glass_backdrop_quality = normalize_glass_backdrop_quality(&s).to_string();
    }
    if let Some(b) = find_json_bool(json, "SpatialFoldEnabled") {
        cfg.spatial_fold_enabled = b;
    }
    if let Some(s) = find_json_string(json, "SpatialFoldMode") {
        cfg.spatial_fold_mode = match deskpilot_glass::SpatialFoldMode::from_str_lossy(&s) {
            deskpilot_glass::SpatialFoldMode::Trifold => "trifold".to_string(),
            deskpilot_glass::SpatialFoldMode::Adaptive => "adaptive".to_string(),
        };
    }
    if let Some(v) = find_json_f64(json, "SpatialFoldMaxAngle") {
        if v.is_finite() {
            cfg.spatial_fold_max_angle = v.clamp(0.0, 22.0);
        }
    }
    if let Some(b) = find_json_bool(json, "SpatialFoldHoverFlatten") {
        cfg.spatial_fold_hover_flatten = b;
    }
    if let Some(v) = find_json_f64(json, "SpatialFoldFlatCenterRatio") {
        if v.is_finite() {
            cfg.spatial_fold_flat_center_ratio = v.clamp(0.10, 0.50);
        }
    }
    if let Some(v) = find_json_f64(json, "SpatialFoldHoverFlattenRatio") {
        if v.is_finite() {
            cfg.spatial_fold_hover_flatten_ratio = v.clamp(0.0, 0.60);
        }
    }
    if let Some(v) = find_json_f64(json, "PrismaticRimIntensity") {
        if v.is_finite() {
            cfg.prismatic_rim_intensity = v.clamp(0.0, 1.0);
        }
    }
    if let Some(v) = find_json_i32(json, "BentoIconSize") {
        cfg.bento_icon_size = if v <= 0 { 34 } else { v.clamp(22, 52) };
    }
    if let Some(v) = find_json_f64(json, "BentoLabelFontSize") {
        if v.is_finite() {
            cfg.bento_label_font_size = if v <= 0.1 { 10.0 } else { v.clamp(8.0, 14.0) };
        }
    }
    if let Some(v) = find_json_i32(json, "BentoCardCornerRadius") {
        cfg.bento_card_corner_radius = if v < 0 { 18 } else { v.clamp(0, 28) };
    }
    if let Some(v) = find_json_f64(json, "BentoCardOpacity") {
        if v.is_finite() {
            cfg.bento_card_opacity = if v <= 0.01 { 0.96 } else { v.clamp(0.50, 1.0) };
        }
    }
    if let Some(v) = find_json_i32(json, "BentoMagneticGapPx") {
        cfg.bento_magnetic_gap_px = if v <= 0 { 10 } else { v.clamp(4, 24) };
    }
    if let Some(b) = find_json_bool(json, "BentoShowMagneticSeams") {
        cfg.bento_show_magnetic_seams = b;
    }
    if let Some(b) = find_json_bool(json, "BentoShowCardHeaders") {
        cfg.bento_show_card_headers = b;
    }
    if let Some(top_obj) = extract_json_object_block(json, "TopSystemBar") {
        if let Some(b) = find_json_bool(top_obj, "Enabled") {
            cfg.top_system_bar_enabled = b;
            cfg.top_system_bar.enabled = b;
        }
        if let Some(b) = find_json_bool(top_obj, "HideNativeSystemIcons") {
            cfg.top_system_bar_hide_native_icons = b;
            cfg.top_system_bar.hide_native_icons = b;
        }
        if let Some(s) = find_json_string(top_obj, "Style").or_else(|| find_json_string(top_obj, "Skin")) {
            if !s.is_empty() {
                cfg.top_system_bar_skin = s.clone();
                cfg.top_system_bar.skin = s;
            }
        }
        if let Some(s) = find_json_string(top_obj, "Orientation") {
            cfg.top_system_bar.orientation = normalize_topbar_orientation(&s).to_string();
        }
        if let Some(s) = find_json_string(top_obj, "LayerMode") { if !s.is_empty() { cfg.top_system_bar.layer_mode = s; } }
        if let Some(v) = find_json_i32(top_obj, "IconSize") { cfg.top_system_bar.icon_size = v.clamp(16, 64); }
        if let Some(v) = find_json_i32(top_obj, "IconSpacing") { cfg.top_system_bar.icon_spacing = v.clamp(2, 36); }
        if let Some(v) = find_json_i32(top_obj, "TopMarginPx") { cfg.top_system_bar.top_margin_px = v.clamp(0, 4000); }
        if let Some(v) = find_json_i32(top_obj, "HorizontalOffsetPx") { cfg.top_system_bar.horizontal_offset_px = v; }
        if let Some(v) = find_json_f64(top_obj, "FreeX").filter(|v| v.is_finite()) {
            cfg.top_system_bar.free_x = Some(v);
        }
        if let Some(v) = find_json_f64(top_obj, "FreeY").filter(|v| v.is_finite()) {
            cfg.top_system_bar.free_y = Some(v);
        }
        if let Some(v) = find_json_i32(top_obj, "BackdropRadius") { cfg.top_system_bar.backdrop_radius = v.clamp(0, 32); }
        if let Some(b) = find_json_bool(top_obj, "ShowReflection") { cfg.top_system_bar.show_reflection = b; }
        if let Some(v) = find_json_f64(top_obj, "ReflectionOpacity") { cfg.top_system_bar.reflection_opacity = v.clamp(0.10, 1.0); }
        if let Some(v) = find_json_f64(top_obj, "ReflectionHeightRatio") { cfg.top_system_bar.reflection_height_ratio = v.clamp(0.15, 1.0); }
        if let Some(v) = find_json_i32(top_obj, "ReflectionGapPx") { cfg.top_system_bar.reflection_gap_px = v.clamp(-4, 14); }
        if let Some(v) = find_json_f64(top_obj, "HoverScale") { cfg.top_system_bar.hover_scale = v.clamp(1.0, 1.80); }
        if let Some(v) = find_json_f64(top_obj, "HoverRadius") { cfg.top_system_bar.hover_radius = v.clamp(1.0, 4.5); }
        if let Some(v) = find_json_i32(top_obj, "HoverLiftPx") { cfg.top_system_bar.hover_lift_px = v.clamp(0, 26); }
        if let Some(v) = find_json_f64(top_obj, "AnimationSpeed") { cfg.top_system_bar.animation_speed = v.clamp(0.08, 0.55); }
        if let Some(b) = find_json_bool(top_obj, "ShowTooltip") { cfg.top_system_bar.show_tooltip = b; }
        if let Some(v) = find_json_i32(top_obj, "TooltipFontSize") { cfg.top_system_bar.tooltip_font_size = v.clamp(10, 16); }
        if let Some(v) = find_json_f64(top_obj, "TiltAngleDeg") {
            if v.is_finite() {
                cfg.top_system_bar.tilt_angle_deg = v.clamp(-45.0, 45.0);
            }
        }
    }
    if let Some(tb_obj) = extract_json_object_block(json, "TaskbarBeauty") {
        let tb_en = find_json_bool(tb_obj, "Enabled").unwrap_or(false);
        let tb_ah = find_json_bool(tb_obj, "AutoHideTaskbar").unwrap_or(false);
        cfg.taskbar_auto_hide = tb_en && tb_ah;
        cfg.taskbar_beauty.enabled = tb_en;
        cfg.taskbar_beauty.auto_hide_taskbar = tb_ah;
        if let Some(s) = find_json_string(tb_obj, "Style") { if !s.is_empty() { cfg.taskbar_beauty.style = s; } }
        if let Some(v) = find_json_i32(tb_obj, "BackgroundAlpha") { cfg.taskbar_beauty.background_alpha = v.clamp(0, 100); }
        if let Some(b) = find_json_bool(tb_obj, "CenterIcons") { cfg.taskbar_beauty.center_icons = b; }
        if let Some(b) = find_json_bool(tb_obj, "SmoothAnimation") { cfg.taskbar_beauty.smooth_animation = b; }
        if let Some(v) = find_json_f64(tb_obj, "AnimationSpeed") { cfg.taskbar_beauty.animation_speed = v.clamp(0.10, 0.60); }
        if let Some(b) = find_json_bool(tb_obj, "OpaqueOnMaximize") { cfg.taskbar_beauty.opaque_on_maximize = b; }
        if let Some(v) = find_json_i32(tb_obj, "HorizontalOffsetPx") { cfg.taskbar_beauty.horizontal_offset_px = v; }
        if let Some(b) = find_json_bool(tb_obj, "RevealOnFullscreenEdge") { cfg.taskbar_beauty.reveal_on_fullscreen_edge = b; }
        if let Some(b) = find_json_bool(tb_obj, "SkipEdgeRevealInGames") { cfg.taskbar_beauty.skip_edge_reveal_in_games = b; }
        if let Some(v) = find_json_i32(tb_obj, "EdgeRevealDelayMs") { cfg.taskbar_beauty.edge_reveal_delay_ms = v.clamp(0, 500); }
        if let Some(b) = find_json_bool(tb_obj, "HighlightTaskbarIcons") { cfg.taskbar_beauty.highlight_taskbar_icons = b; }
        if let Some(s) = find_json_string(tb_obj, "TaskbarContrastMode") { if !s.is_empty() { cfg.taskbar_beauty.taskbar_contrast_mode = s; } }
        if let Some(b) = find_json_bool(tb_obj, "HideTaskbarSearch") { cfg.taskbar_beauty.hide_taskbar_search = b; }
        if let Some(b) = find_json_bool(tb_obj, "HideTaskbarTaskView") { cfg.taskbar_beauty.hide_taskbar_task_view = b; }
        if let Some(b) = find_json_bool(tb_obj, "HideDesktopIcons") { cfg.taskbar_beauty.hide_desktop_icons = b; }
        if let Some(v) = find_json_i32(tb_obj, "OriginalAutoHideState") { cfg.taskbar_beauty.original_auto_hide_state = v; }
        if let Some(v) = find_json_i32(tb_obj, "OriginalSearchMode") { cfg.taskbar_beauty.original_search_mode = v; }
        if let Some(v) = find_json_i32(tb_obj, "OriginalTaskViewState") { cfg.taskbar_beauty.original_task_view_state = v; }
        if let Some(v) = find_json_i32(tb_obj, "OriginalSystemUsesLightTheme") { cfg.taskbar_beauty.original_system_uses_light_theme = v; }
        if let Some(v) = find_json_i32(tb_obj, "OriginalDesktopIconsVisible") { cfg.taskbar_beauty.original_desktop_icons_visible = v; }
    }
    if let Some(ai_obj) = extract_json_object_block(json, "Ai") {
        if let Some(b) = find_json_bool(ai_obj, "Enabled") { cfg.ai.enabled = b; }
        if let Some(s) = find_json_string(ai_obj, "BaseUrl") { if !s.is_empty() { cfg.ai.base_url = s; } }
        if let Some(s) = find_json_string(ai_obj, "ApiKey") { cfg.ai.api_key = s; }
        if let Some(s) = find_json_string(ai_obj, "Model") { if !s.is_empty() { cfg.ai.model = s; } }
    }
    if let Some(dock_obj) = extract_json_object_block(json, "Dock") {
        if let Some(b) = find_json_bool(dock_obj, "Enabled") { cfg.dock.enabled = b; }
        if let Some(s) = find_json_string(dock_obj, "Style") { if !s.is_empty() { cfg.dock.style = s; } }
        if let Some(s) = find_json_string(dock_obj, "Orientation") { if !s.is_empty() { cfg.dock.orientation = s; } }
        if let Some(s) = find_json_string(dock_obj, "LayerMode") { if !s.is_empty() { cfg.dock.layer_mode = s; } }
        if let Some(s) = find_json_string(dock_obj, "HoverEffect") { if !s.is_empty() { cfg.dock.hover_effect = s; } }
        if let Some(v) = find_json_i32(dock_obj, "IconSize") { cfg.dock.icon_size = v.clamp(28, 80); }
        if let Some(v) = find_json_i32(dock_obj, "IconSpacing") { cfg.dock.icon_spacing = v.clamp(2, 36); }
        if let Some(v) = find_json_i32(dock_obj, "BottomMarginPx") { cfg.dock.bottom_margin_px = v.max(0); }
        if let Some(v) = find_json_i32(dock_obj, "HorizontalOffsetPx") { cfg.dock.horizontal_offset_px = v; }
        if let Some(v) = find_json_f64(dock_obj, "DockOpacity") { cfg.dock.dock_opacity = v.clamp(0.30, 1.0); }
        if let Some(v) = find_json_f64(dock_obj, "BackdropOpacity") { cfg.dock.backdrop_opacity = v.clamp(0.0, 0.95); }
        if let Some(v) = find_json_i32(dock_obj, "BackdropRadius") { cfg.dock.backdrop_radius = v.clamp(0, 32); }
        if let Some(b) = find_json_bool(dock_obj, "ShowReflection") { cfg.dock.show_reflection = b; }
        if let Some(v) = find_json_f64(dock_obj, "ReflectionOpacity") { cfg.dock.reflection_opacity = v.clamp(0.10, 1.0); }
        if let Some(v) = find_json_f64(dock_obj, "ReflectionHeightRatio") { cfg.dock.reflection_height_ratio = v.clamp(0.15, 0.85); }
        if let Some(v) = find_json_i32(dock_obj, "ReflectionGapPx") { cfg.dock.reflection_gap_px = v.clamp(-4, 14); }
        if let Some(v) = find_json_f64(dock_obj, "HoverScale") { cfg.dock.hover_scale = v.clamp(1.0, 1.80); }
        if let Some(v) = find_json_f64(dock_obj, "HoverRadius") { cfg.dock.hover_radius = v.clamp(1.0, 4.5); }
        if let Some(v) = find_json_i32(dock_obj, "HoverLiftPx") { cfg.dock.hover_lift_px = v.clamp(0, 26); }
        if let Some(v) = find_json_f64(dock_obj, "AnimationSpeed") { cfg.dock.animation_speed = v.clamp(0.08, 0.55); }
        if let Some(b) = find_json_bool(dock_obj, "ShowTooltip") { cfg.dock.show_tooltip = b; }
        if let Some(v) = find_json_i32(dock_obj, "TooltipFontSize") { cfg.dock.tooltip_font_size = v.clamp(10, 16); }
        if let Some(b) = find_json_bool(dock_obj, "ActivateRunningWindow") { cfg.dock.activate_running_window = b; }
        if let Some(b) = find_json_bool(dock_obj, "ShowRunningIndicator") { cfg.dock.show_running_indicator = b; }
        if let Some(b) = find_json_bool(dock_obj, "ShowLaunchpadButton") { cfg.dock.show_launchpad_button = b; }
        if let Some(b) = find_json_bool(dock_obj, "ShowControlCenterButton") { cfg.dock.show_control_center_button = b; }
        if let Some(b) = find_json_bool(dock_obj, "SummonHotkeyEnabled") { cfg.dock.summon_hotkey_enabled = b; }
        if let Some(s) = find_json_string(dock_obj, "SummonHotkey") { if !s.is_empty() { cfg.dock.summon_hotkey = s; } }
        if let Some(v) = find_json_f64(dock_obj, "TiltAngleDeg") {
            if v.is_finite() {
                cfg.dock.tilt_angle_deg = v.clamp(-45.0, 45.0);
            }
        }
        if let Some(items_arr) = extract_json_array_block(dock_obj, "Items") {
            for obj in split_top_level_objects(items_arr) {
                let kind = find_json_string(obj, "Kind").unwrap_or_else(|| "app".to_string());
                let target = find_json_string(obj, "Target").unwrap_or_default();
                let label = find_json_string(obj, "Label").unwrap_or_default();
                let id = find_json_string(obj, "Id").unwrap_or_else(|| format!("dock_{}", cfg.dock.items.len()));
                let arguments = find_json_string(obj, "Arguments").unwrap_or_default();
                if kind == "separator" || !target.is_empty() {
                    cfg.dock.items.push(DockItemConfig {
                        id,
                        label,
                        kind,
                        target,
                        arguments,
                    });
                }
            }
        }
    }
    if let Some(aw_obj) = extract_json_object_block(json, "AutoWatch") {
        if let Some(b) = find_json_bool(aw_obj, "Enabled") { cfg.auto_watch.enabled = b; }
        if let Some(b) = find_json_bool(aw_obj, "AutoPositionNewIcons") { cfg.auto_watch.auto_position_new_icons = b; }
        if let Some(b) = find_json_bool(aw_obj, "AutoFolderLooseFiles") { cfg.auto_watch.auto_folder_loose_files = b; }
        if let Some(v) = find_json_i32(aw_obj, "CooldownSeconds") { cfg.auto_watch.cooldown_seconds = v.clamp(3, 3600); }
    }
    if let Some(di_obj) = extract_json_object_block(json, "DynamicIsland") {
        if let Some(b) = find_json_bool(di_obj, "Enabled") { cfg.dynamic_island.enabled = b; }
        if let Some(b) = find_json_bool(di_obj, "Expanded") { cfg.dynamic_island.expanded = b; }
        if let Some(b) = find_json_bool(di_obj, "ShelfEnabled")
            .or_else(|| find_json_bool(di_obj, "shelf_enabled"))
        {
            cfg.dynamic_island.shelf_enabled = b;
        }
        if let Some(s) = find_json_string(di_obj, "Skin") { if !s.is_empty() { cfg.dynamic_island.skin = s; } }
        if let Some(v) = find_json_i32(di_obj, "TopMarginPx") { cfg.dynamic_island.top_margin_px = v.clamp(0, 200); }
        if let Some(v) = find_json_i32(di_obj, "HorizontalOffsetPx") { cfg.dynamic_island.horizontal_offset_px = v; }
    }
    if let Some(org_obj) = extract_json_object_block(json, "Organizer")
        .or_else(|| extract_json_object_block(json, "DesktopOrganizer"))
    {
        if let Some(b) = find_json_bool(org_obj, "Enabled") {
            cfg.organizer.enabled = b;
            cfg.desktop_organizer_enabled = b;
        }
        if let Some(b) = find_json_bool(org_obj, "Expanded") {
            cfg.organizer.expanded = b;
        }
        if let Some(s) = find_json_string(org_obj, "ActiveTab") {
            if !s.is_empty() {
                cfg.organizer.active_tab = s;
            }
        }
        if let Some(s) = find_json_string(org_obj, "ActiveZoneId") {
            if !s.is_empty() {
                cfg.organizer.active_zone_id = s;
            }
        }
        if let Some(v) = find_json_f64(org_obj, "PosX") {
            cfg.organizer.pos_x = v;
        }
        if let Some(v) = find_json_f64(org_obj, "PosY") {
            cfg.organizer.pos_y = v;
        }
        if let Some(v) = find_json_f64(org_obj, "ExpandedWidth") {
            cfg.organizer.expanded_width = v.clamp(320.0, 760.0);
        }
        if let Some(v) = find_json_f64(org_obj, "ExpandedHeight") {
            cfg.organizer.expanded_height = v.clamp(320.0, 820.0);
        }
    }
    if let Some(ov_obj) = extract_json_object_block(json, "ManualZoneOverrides") {
        let trimmed = ov_obj.trim();
        if let Some(inner) = trimmed.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
            let mut cursor = inner;
            while let Some(q1) = cursor.find('"') {
                let Some((raw_key, after_key)) = parse_json_string_literal(&cursor[q1..]) else {
                    break;
                };
                let rest = after_key.trim_start();
                if let Some(after_col) = rest.strip_prefix(':') {
                    let val_s = after_col.trim_start();
                    if let Some((raw_val, after_val)) = parse_json_string_literal(val_s) {
                        let key = raw_key.trim().replace('/', "\\").to_lowercase();
                        let val = raw_val.trim().to_string();
                        if !key.is_empty() && !val.is_empty() {
                            cfg.manual_zone_overrides.insert(key, val);
                        }
                        cursor = after_val;
                        continue;
                    }
                }
                cursor = after_key;
            }
        }
    }
    if let Some(w_obj) = extract_json_object_block(json, "Widgets")
        .or_else(|| extract_json_object_block(json, "DesktopWidgets"))
    {
        if let Some(s) = find_json_string(w_obj, "MaterialStyle") {
            if !s.is_empty() {
                widgets_material_style_explicit = Some(s.clone());
                cfg.widgets.material_style = s;
            }
        }
        if let Some(b) = find_json_bool(w_obj, "EnableWallpaperRefraction") {
            cfg.widgets.enable_wallpaper_refraction = b;
        }
        if let Some(v) = find_json_f64(w_obj, "WidgetOpacity") {
            cfg.widgets.widget_opacity = v.clamp(0.30, 1.0);
        }
        if let Some(s) = find_json_string(w_obj, "WeatherCity") {
            cfg.widgets.weather_city = s;
        }
        if let Some(arr) = extract_json_array_block(w_obj, "TodoItems") {
            for obj in split_top_level_objects(arr) {
                let title = find_json_string(obj, "Title").unwrap_or_default();
                if title.trim().is_empty() {
                    continue;
                }
                let id = find_json_string(obj, "Id")
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| format!("td_{}", cfg.widgets.todo_items.len() + 1));
                let time_hint = find_json_string(obj, "TimeHint").unwrap_or_default();
                let done = find_json_bool(obj, "Done").unwrap_or(false);
                cfg.widgets.todo_items.push(TodoItemConfig {
                    id,
                    title,
                    time_hint,
                    done,
                });
            }
        }
        if let Some(b) = find_json_bool(w_obj, "ClockEnabled") { cfg.widgets.clock_enabled = b; }
        if let Some(v) = find_json_f64(w_obj, "ClockX") { cfg.widgets.clock_x = v; }
        if let Some(v) = find_json_f64(w_obj, "ClockY") { cfg.widgets.clock_y = v; }
        if let Some(s) = find_json_string(w_obj, "ClockStyle") { if !s.is_empty() { cfg.widgets.clock_style = s; } }

        if let Some(b) = find_json_bool(w_obj, "PomodoroEnabled") { cfg.widgets.pomodoro_enabled = b; }
        if let Some(v) = find_json_f64(w_obj, "PomodoroX") { cfg.widgets.pomodoro_x = v; }
        if let Some(v) = find_json_f64(w_obj, "PomodoroY") { cfg.widgets.pomodoro_y = v; }
        if let Some(v) = find_json_i32(w_obj, "FocusMinutes") { cfg.widgets.focus_minutes = v.clamp(1, 180); }
        if let Some(v) = find_json_i32(w_obj, "ShortBreakMinutes") { cfg.widgets.short_break_minutes = v.clamp(1, 60); }
        if let Some(v) = find_json_i32(w_obj, "LongBreakMinutes") { cfg.widgets.long_break_minutes = v.clamp(1, 90); }

        if let Some(b) = find_json_bool(w_obj, "CountdownEnabled") { cfg.widgets.countdown_enabled = b; }
        if let Some(v) = find_json_f64(w_obj, "CountdownX") { cfg.widgets.countdown_x = v; }
        if let Some(v) = find_json_f64(w_obj, "CountdownY") { cfg.widgets.countdown_y = v; }
        if let Some(s) = find_json_string(w_obj, "CountdownTitle") { if !s.is_empty() { cfg.widgets.countdown_title = s; } }
        if let Some(s) = find_json_string(w_obj, "CountdownTargetDate") { cfg.widgets.countdown_target_date = s; }

        if let Some(b) = find_json_bool(w_obj, "NoteEnabled") { cfg.widgets.note_enabled = b; }
        if let Some(v) = find_json_f64(w_obj, "NoteX") { cfg.widgets.note_x = v; }
        if let Some(v) = find_json_f64(w_obj, "NoteY") { cfg.widgets.note_y = v; }
        if let Some(v) = find_json_f64(w_obj, "NoteWidth") { cfg.widgets.note_width = v.clamp(200.0, 640.0); }
        if let Some(v) = find_json_f64(w_obj, "NoteHeight") { cfg.widgets.note_height = v.clamp(150.0, 560.0); }
        if let Some(s) = find_json_string(w_obj, "NoteTitle") { if !s.is_empty() { cfg.widgets.note_title = s; } }
        if let Some(s) = find_json_string(w_obj, "NoteText") { cfg.widgets.note_text = s; }

        if let Some(b) = find_json_bool(w_obj, "SpectrumEnabled") { cfg.widgets.spectrum_enabled = b; }
        if let Some(v) = find_json_f64(w_obj, "SpectrumX") { cfg.widgets.spectrum_x = v; }
        if let Some(v) = find_json_f64(w_obj, "SpectrumY") { cfg.widgets.spectrum_y = v; }
        if let Some(v) = find_json_f64(w_obj, "SpectrumWidth") { cfg.widgets.spectrum_width = v.clamp(220.0, 720.0); }
        if let Some(v) = find_json_f64(w_obj, "SpectrumHeight") { cfg.widgets.spectrum_height = v.clamp(64.0, 220.0); }
        if let Some(v) = find_json_i32(w_obj, "SpectrumBarCount") { cfg.widgets.spectrum_bar_count = v.clamp(12, 48); }
        if let Some(s) = find_json_string(w_obj, "SpectrumPalette") { if !s.is_empty() { cfg.widgets.spectrum_palette = s; } }

        if let Some(b) = find_json_bool(w_obj, "MediaEnabled") { cfg.widgets.media_enabled = b; }
        if let Some(v) = find_json_f64(w_obj, "MediaX") { cfg.widgets.media_x = v; }
        if let Some(v) = find_json_f64(w_obj, "MediaY") { cfg.widgets.media_y = v; }

        if let Some(b) = find_json_bool(w_obj, "CalendarEnabled") { cfg.widgets.calendar_enabled = b; }
        if let Some(v) = find_json_f64(w_obj, "CalendarX") { cfg.widgets.calendar_x = v; }
        if let Some(v) = find_json_f64(w_obj, "CalendarY") { cfg.widgets.calendar_y = v; }

        if let Some(b) = find_json_bool(w_obj, "WeatherEnabled") { cfg.widgets.weather_enabled = b; }
        if let Some(v) = find_json_f64(w_obj, "WeatherX") { cfg.widgets.weather_x = v; }
        if let Some(v) = find_json_f64(w_obj, "WeatherY") { cfg.widgets.weather_y = v; }

        if let Some(b) = find_json_bool(w_obj, "TodoEnabled") { cfg.widgets.todo_enabled = b; }
        if let Some(v) = find_json_f64(w_obj, "TodoX") { cfg.widgets.todo_x = v; }
        if let Some(v) = find_json_f64(w_obj, "TodoY") { cfg.widgets.todo_y = v; }

        if let Some(b) = find_json_bool(w_obj, "AlmanacEnabled") { cfg.widgets.almanac_enabled = b; }
        if let Some(v) = find_json_f64(w_obj, "AlmanacX") { cfg.widgets.almanac_x = v; }
        if let Some(v) = find_json_f64(w_obj, "AlmanacY") { cfg.widgets.almanac_y = v; }

        if let Some(b) = find_json_bool(w_obj, "PerfEnabled") { cfg.widgets.perf_enabled = b; }
        if let Some(v) = find_json_f64(w_obj, "PerfX") { cfg.widgets.perf_x = v; }
        if let Some(v) = find_json_f64(w_obj, "PerfY") { cfg.widgets.perf_y = v; }

        if let Some(b) = find_json_bool(w_obj, "PhotoEnabled") { cfg.widgets.photo_enabled = b; }
        if let Some(v) = find_json_f64(w_obj, "PhotoX") { cfg.widgets.photo_x = v; }
        if let Some(v) = find_json_f64(w_obj, "PhotoY") { cfg.widgets.photo_y = v; }
        if let Some(s) = find_json_string(w_obj, "PhotoFolder") { cfg.widgets.photo_folder = s; }
        if let Some(v) = find_json_i32(w_obj, "PhotoIntervalSeconds") { cfg.widgets.photo_interval_seconds = v.clamp(4, 3600); }
        if let Some(cs_obj) = extract_json_object_block(w_obj, "CustomSizes") {
            for (k, sz) in parse_widget_custom_sizes_object(cs_obj) {
                cfg.widgets.custom_sizes.insert(k, sz);
            }
        }

        for key in [
            "ClockEnabled",
            "PomodoroEnabled",
            "CountdownEnabled",
            "NoteEnabled",
            "SpectrumEnabled",
            "MediaEnabled",
            "CalendarEnabled",
            "WeatherEnabled",
            "TodoEnabled",
            "AlmanacEnabled",
            "PerfEnabled",
            "PhotoEnabled",
        ] {
            if find_json_bool(w_obj, key).unwrap_or(false) {
                cfg.any_desktop_widget_enabled = true;
            }
        }
    }
    if let Some(cw_arr) = extract_json_array_block(json, "CustomWidgets") {
        for obj in split_top_level_objects(cw_arr) {
            if find_json_bool(obj, "Enabled").unwrap_or(false) {
                cfg.any_desktop_widget_enabled = true;
            }
        }
    }
    if let Some(cb_obj) = extract_json_object_block(json, "ClipboardHistory") {
        if let Some(b) = find_json_bool(cb_obj, "Enabled") { cfg.clipboard_history.enabled = b; }
        if let Some(s) = find_json_string(cb_obj, "Hotkey") { if !s.is_empty() { cfg.clipboard_history.hotkey = s; } }
        if let Some(v) = find_json_i32(cb_obj, "MaxItems") { cfg.clipboard_history.max_items = v.clamp(10, 300) as usize; }
        if let Some(b) = find_json_bool(cb_obj, "FilterSensitive") { cfg.clipboard_history.filter_sensitive = b; }
        if let Some(b) = find_json_bool(cb_obj, "PersistHistory") { cfg.clipboard_history.persist_history = b; }
        if let Some(b) = find_json_bool(cb_obj, "PasteBackAutomatically") { cfg.clipboard_history.paste_back_automatically = b; }
        if let Some(s) = find_json_string(cb_obj, "MaterialStyle").or_else(|| find_json_string(cb_obj, "Skin")) {
            if !s.is_empty() { cfg.clipboard_history.material_style = s; }
        }
    }
    if let Some(qs_obj) = extract_json_object_block(json, "QuickSearch") {
        if let Some(b) = find_json_bool(qs_obj, "Enabled") { cfg.quick_search.enabled = b; }
        if let Some(s) = find_json_string(qs_obj, "Hotkey") { if !s.is_empty() { cfg.quick_search.hotkey = s; } }
        if let Some(b) = find_json_bool(qs_obj, "UseEverythingIpc") { cfg.quick_search.use_everything_ipc = b; }
        if let Some(b) = find_json_bool(qs_obj, "FallbackLocalSearch") { cfg.quick_search.fallback_local_search = b; }
        if let Some(v) = find_json_i32(qs_obj, "MaxResults") { cfg.quick_search.max_results = v.clamp(10, 200) as usize; }
        if let Some(s) = find_json_string(qs_obj, "MaterialStyle").or_else(|| find_json_string(qs_obj, "Skin")) {
            if !s.is_empty() { cfg.quick_search.material_style = s; }
        }
    }
    if let Some(tr_obj) = extract_json_object_block(json, "Translate") {
        if let Some(b) = find_json_bool(tr_obj, "GlobalHotkeyEnabled") { cfg.translate.global_hotkey_enabled = b; }
        if let Some(s) = find_json_string(tr_obj, "ScreenshotHotkey") { if !s.is_empty() { cfg.translate.screenshot_hotkey = s; } }
        if let Some(s) = find_json_string(tr_obj, "SourceLang") { if !s.is_empty() { cfg.translate.source_lang = s; } }
        if let Some(s) = find_json_string(tr_obj, "TargetLang") { if !s.is_empty() { cfg.translate.target_lang = s; } }
        if let Some(s) = find_json_string(tr_obj, "Scene") { if !s.is_empty() { cfg.translate.scene = s; } }
        if let Some(s) = find_json_string(tr_obj, "ModelTier") { if !s.is_empty() { cfg.translate.model_tier = s; } }
    }
    if let Some(rm_obj) = extract_json_object_block(json, "RadialMenu") {
        if let Some(b) = find_json_bool(rm_obj, "Enabled") { cfg.radial_menu.enabled = b; }
        if let Some(s) = find_json_string(rm_obj, "Hotkey") { if !s.is_empty() { cfg.radial_menu.hotkey = s; } }
        if let Some(s) = find_json_string(rm_obj, "MaterialStyle") { if !s.is_empty() { cfg.radial_menu.material_style = s; } }
        if let Some(v) = find_json_i32(rm_obj, "DiameterPx") { cfg.radial_menu.diameter_px = v.clamp(240, 380); }
        if let Some(actions_arr) = extract_json_array_block(rm_obj, "Actions") {
            cfg.radial_menu.actions.clear();
            for obj in split_top_level_objects(actions_arr) {
                let id = find_json_string(obj, "Id").unwrap_or_default();
                let label = find_json_string(obj, "Label").unwrap_or_default();
                let glyph = find_json_string(obj, "Glyph").unwrap_or_default();
                let target = find_json_string(obj, "Target").unwrap_or_default();
                if id.trim().is_empty() && label.trim().is_empty() && target.trim().is_empty() {
                    continue;
                }
                cfg.radial_menu.actions.push(RadialMenuActionConfig {
                    id,
                    label,
                    glyph,
                    target,
                });
            }
        }
    }
    if let Some(lp_obj) = extract_json_object_block(json, "Launchpad") {
        if let Some(arr) = extract_json_array_block(lp_obj, "PinnedPaths") {
            cfg.launchpad.pinned_paths = parse_json_string_array(arr);
        }
    }
    if let Some(qh_obj) = extract_json_object_block(json, "QuickHide") {
        if let Some(b) = find_json_bool(qh_obj, "Enabled") { cfg.quick_hide.enabled = b; }
        if let Some(b) = find_json_bool(qh_obj, "DoubleClickDesktopToToggle") { cfg.quick_hide.double_click_desktop_to_toggle = b; }
        if let Some(b) = find_json_bool(qh_obj, "AutoHideIdleEnabled") { cfg.quick_hide.auto_hide_idle_enabled = b; }
        if let Some(v) = find_json_i32(qh_obj, "AutoHideDelaySeconds") { cfg.quick_hide.auto_hide_delay_seconds = v.clamp(2, 600); }
        if let Some(b) = find_json_bool(qh_obj, "HideZoneFramesToo") { cfg.quick_hide.hide_zone_frames_too = b; }
        if let Some(b) = find_json_bool(qh_obj, "ShowOnDesktopInput") { cfg.quick_hide.show_on_desktop_input = b; }
    }
    if let Some(dp_obj) = extract_json_object_block(json, "DesktopPages") {
        if let Some(b) = find_json_bool(dp_obj, "Enabled") {
            cfg.desktop_pages.enabled = b;
        }
        if let Some(v) = find_json_i32(dp_obj, "PageCount") {
            cfg.desktop_pages.page_count = v.clamp(1, 5) as u8;
        }
        let max_page = cfg.desktop_pages.clamped_page_count().saturating_sub(1);
        if let Some(v) = find_json_i32(dp_obj, "ActivePage") {
            cfg.desktop_pages.active_page = v.clamp(0, max_page as i32) as u8;
        } else {
            cfg.desktop_pages.active_page = cfg.desktop_pages.active_page.min(max_page);
        }
        if let Some(arr) = extract_json_array_block(dp_obj, "PageNames") {
            let parsed = parse_json_string_array(arr);
            if !parsed.is_empty() {
                cfg.desktop_pages.page_names = parsed;
            }
        }
        if let Some(m_obj) = extract_json_object_block(dp_obj, "ZonePages") {
            cfg.desktop_pages.zone_pages = parse_json_u8_page_map(m_obj, max_page);
        }
        if let Some(m_obj) = extract_json_object_block(dp_obj, "TilePages") {
            cfg.desktop_pages.tile_pages = parse_json_u8_page_map(m_obj, max_page);
        }
        if let Some(m_obj) = extract_json_object_block(dp_obj, "WidgetPages") {
            cfg.desktop_pages.widget_pages = parse_json_u8_page_map(m_obj, max_page);
        }
        if let Some(arr) = extract_json_array_block(dp_obj, "PinnedWidgets") {
            let mut pinned = Vec::new();
            for raw_k in parse_json_string_array(arr) {
                let k = raw_k.trim().to_ascii_lowercase();
                if !k.is_empty() && !pinned.iter().any(|p| p == &k) {
                    pinned.push(k);
                }
            }
            cfg.desktop_pages.pinned_widgets = pinned;
        }
        if let Some(b) = find_json_bool(dp_obj, "ShowIndicator") {
            cfg.desktop_pages.show_indicator = b;
        }
    }
    if let Some(bd_obj) = extract_json_object_block(json, "BookmarkDrawer") {
        if let Some(b) = find_json_bool(bd_obj, "Enabled") {
            cfg.bookmark_drawer.enabled = b;
        }
        if let Some(b) = find_json_bool(bd_obj, "EdgeRevealEnabled") {
            cfg.bookmark_drawer.edge_reveal_enabled = b;
        }
        if let Some(v) = find_json_i32(bd_obj, "EdgeRevealDelayMs") {
            cfg.bookmark_drawer.edge_reveal_delay_ms = v.clamp(0, 2000) as u32;
        }
        if let Some(s) = find_json_string(bd_obj, "Hotkey") {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                cfg.bookmark_drawer.hotkey = trimmed.to_string();
            }
        }
        if let Some(v) = find_json_i32(bd_obj, "DrawerWidthDip") {
            cfg.bookmark_drawer.drawer_width_dip = v.clamp(260, 560);
        }
        if let Some(arr) = extract_json_array_block(bd_obj, "PinnedUrls") {
            let mut pinned = Vec::new();
            for raw_u in parse_json_string_array(arr) {
                let u = raw_u.trim().to_string();
                if !u.is_empty() && !pinned.iter().any(|p: &String| p.eq_ignore_ascii_case(&u)) {
                    pinned.push(u);
                }
            }
            cfg.bookmark_drawer.pinned_urls = pinned;
        }
        if let Some(b) = find_json_bool(bd_obj, "SourceChrome") {
            cfg.bookmark_drawer.source_chrome = b;
        }
        if let Some(b) = find_json_bool(bd_obj, "SourceEdge") {
            cfg.bookmark_drawer.source_edge = b;
        }
        if let Some(b) = find_json_bool(bd_obj, "SuppressInFullscreen") {
            cfg.bookmark_drawer.suppress_in_fullscreen = b;
        }
    }
    if let Some(zones_arr) = extract_json_array_block(json, "Zones") {
        for obj in split_top_level_objects(zones_arr) {
            let id = find_json_string(obj, "Id").unwrap_or_default();
            if id.is_empty() {
                continue;
            }
            let name = find_json_string(obj, "Name").unwrap_or_else(|| id.clone());
            let accent = find_json_string(obj, "Accent")
                .filter(|s| !s.trim().is_empty())
                .or_else(|| find_json_string(obj, "AccentHex").filter(|s| !s.trim().is_empty()))
                .unwrap_or_else(|| "#38BDF8".to_string());
            let start_col = find_json_i32(obj, "StartCol").unwrap_or(0);
            let start_row = find_json_i32(obj, "StartRow").unwrap_or(0);
            let cols = find_json_i32(obj, "Cols").unwrap_or(2).max(1);
            let rows = find_json_i32(obj, "Rows").unwrap_or(2).max(1);
            let auto_size = find_json_bool(obj, "AutoSize").unwrap_or(true);
            let custom_position = find_json_bool(obj, "CustomPosition").unwrap_or(false);
            let keywords = extract_json_array_block(obj, "Keywords")
                .map(parse_json_string_array)
                .unwrap_or_default();
            let extensions = extract_json_array_block(obj, "Extensions")
                .map(parse_json_string_array)
                .unwrap_or_default();
            let bento_wing = find_json_string(obj, "BentoWing")
                .map(|s| normalize_bento_wing(&s).to_string())
                .unwrap_or_default();
            let bento_col = find_json_i32(obj, "BentoCol")
                .map(|v| v.clamp(-1, 47))
                .unwrap_or(-1);
            let bento_row = find_json_i32(obj, "BentoRow")
                .map(|v| v.clamp(-1, 15))
                .unwrap_or(-1);
            let bento_cols = find_json_i32(obj, "BentoCols")
                .map(|v| v.clamp(0, 24))
                .unwrap_or(0);
            let bento_rows = find_json_i32(obj, "BentoRows")
                .map(|v| v.clamp(0, 16))
                .unwrap_or(0);
            let bento_view_mode = find_json_string(obj, "BentoViewMode")
                .map(|s| normalize_bento_view_mode(&s).to_string())
                .unwrap_or_else(|| "auto".to_string());
            let bento_group_kind = find_json_string(obj, "BentoGroupKind")
                .map(|s| normalize_bento_group_kind(&s).to_string())
                .unwrap_or_else(|| "auto_rule".to_string());
            let bento_icon_size = find_json_i32(obj, "BentoIconSize")
                .map(|v| if v <= 0 { 0 } else { v.clamp(22, 52) })
                .unwrap_or(0);
            let bento_header_mode = find_json_string(obj, "BentoHeaderMode")
                .map(|s| normalize_bento_header_mode(&s).to_string())
                .unwrap_or_else(|| "inherit".to_string());
            let free_x = find_json_f64(obj, "FreeX").filter(|v| v.is_finite());
            let free_y = find_json_f64(obj, "FreeY").filter(|v| v.is_finite());
            let free_w = find_json_f64(obj, "FreeW").filter(|v| v.is_finite() && *v > 1.0);
            let free_h = find_json_f64(obj, "FreeH").filter(|v| v.is_finite() && *v > 1.0);
            cfg.zones.push(ZoneConfig {
                id,
                name,
                accent_hex: accent,
                start_col,
                start_row,
                cols,
                rows,
                auto_size,
                custom_position,
                keywords,
                extensions,
                bento_wing,
                bento_col,
                bento_row,
                bento_cols,
                bento_rows,
                bento_view_mode,
                bento_group_kind,
                bento_icon_size,
                bento_header_mode,
                free_x,
                free_y,
                free_w,
                free_h,
            });
        }
    }
    if let Some(tiles_arr) = extract_json_array_block(json, "PinnedSingleTiles") {
        for obj in split_top_level_objects(tiles_arr) {
            let path = find_json_string(obj, "Path")
                .map(|s| s.trim().to_string())
                .unwrap_or_default();
            if path.is_empty() {
                continue;
            }
            let id = find_json_string(obj, "Id")
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| format!("tile_{}", cfg.pinned_single_tiles.len() + 1));
            let wing = find_json_string(obj, "Wing")
                .map(|s| normalize_bento_tile_wing(&s).to_string())
                .unwrap_or_else(|| "left".to_string());
            let col = find_json_i32(obj, "Col").unwrap_or(0).clamp(0, 47);
            let row = find_json_i32(obj, "Row").unwrap_or(0).clamp(0, 15);
            let custom_label = find_json_string(obj, "CustomLabel").unwrap_or_default();
            let custom_icon_path = find_json_string(obj, "CustomIconPath").unwrap_or_default();
            let accent = find_json_string(obj, "Accent").unwrap_or_default();
            let icon_size = find_json_i32(obj, "IconSize")
                .map(|v| if v <= 0 { 0 } else { v.clamp(22, 52) })
                .unwrap_or(0);
            let free_x = find_json_f64(obj, "FreeX").filter(|v| v.is_finite());
            let free_y = find_json_f64(obj, "FreeY").filter(|v| v.is_finite());
            cfg.pinned_single_tiles.push(PinnedSingleTileConfig {
                id,
                path,
                wing,
                col,
                row,
                custom_label,
                custom_icon_path,
                accent,
                icon_size,
                free_x,
                free_y,
            });
        }
    }
    if let Some(s) = find_json_string(json, "GlobalSkin").filter(|s| !s.trim().is_empty()) {
        cfg.global_skin = normalize_global_skin(&s).to_string();
    } else if let Some(s) = widgets_material_style_explicit {
        cfg.global_skin = normalize_global_skin(&s).to_string();
    } else if let Some(s) = zone_frame_style_explicit {
        cfg.global_skin = normalize_global_skin(&s).to_string();
    }
    cfg
}

/// Exact Rust port of `DesktopEngine.ComputeSingleZonePixelRect` for 1:1 grid parity.
pub fn compute_single_zone_pixel_rect(z: &ZoneConfig, m: &DesktopGridMetrics) -> ZonePixelRect {
    let dpi_x = if m.dpi_scale_x > 0.1 { m.dpi_scale_x } else { 1.0 };
    let dpi_y = if m.dpi_scale_y > 0.1 { m.dpi_scale_y } else { 1.0 };
    let header_h = (24.0 * dpi_y).round() as i32;
    let pad_x = (4.0 * dpi_x).round() as i32;
    let pad_top = (9.0 * dpi_y).round() as i32;
    let pad_bottom = (9.0 * dpi_y).round() as i32;
    let mut safe_icon_h = m.icon_bounds_h.max(((m.cell_h as f32) * 0.88).round() as i32);
    if safe_icon_h > m.cell_h + 2 {
        safe_icon_h = m.cell_h + 2;
    }

    let cols = z.cols.max(1);
    let rows = z.rows.max(1);
    let first_pos_x = m.grid_origin_x + z.start_col * m.cell_w;
    let first_pos_y = m.grid_origin_y + z.start_row * m.cell_h;

    let bounds_left = first_pos_x + m.icon_bounds_offset_x + m.listview_screen_origin_x;
    let bounds_top = first_pos_y + m.icon_bounds_offset_y + m.listview_screen_origin_y;
    let bounds_right = bounds_left + (cols - 1) * m.cell_w + m.icon_bounds_w;
    let bounds_bottom = bounds_top + (rows - 1) * m.cell_h + safe_icon_h;

    let header_at_bottom = (bounds_top - header_h - pad_top) < (m.work_top + 4);
    let work_right = m.work_left + m.work_w;
    let work_bottom = m.work_top + m.work_h;
    let mut frame_left = (m.work_left + 1).max(bounds_left - pad_x);
    let mut frame_right = (work_right - 1).min(bounds_right + pad_x);

    let min_side_gap = (2.0 * dpi_x).round() as i32;
    let actual_left_pad = bounds_left - frame_left;
    let actual_right_pad = frame_right - bounds_right;
    if actual_left_pad < pad_x && actual_right_pad > actual_left_pad + min_side_gap {
        let balanced_right = bounds_right + (actual_left_pad + min_side_gap).max(min_side_gap);
        if balanced_right < frame_right {
            frame_right = balanced_right;
        }
    } else if actual_right_pad < pad_x && actual_left_pad > actual_right_pad + min_side_gap {
        let balanced_left = bounds_left - (actual_right_pad + min_side_gap).max(min_side_gap);
        if balanced_left > frame_left {
            frame_left = balanced_left;
        }
    }

    let frame_top = if header_at_bottom {
        (m.work_top + 2).max(bounds_top - pad_top)
    } else {
        bounds_top - header_h - pad_top
    };
    let frame_bottom = if header_at_bottom {
        (work_bottom - 2).min(bounds_bottom + header_h + pad_bottom)
    } else {
        (work_bottom - 2).min(bounds_bottom + pad_bottom)
    };

    ZonePixelRect {
        frame_left,
        frame_top,
        frame_width: m.cell_w.max(frame_right - frame_left),
        frame_height: m.cell_h.max(frame_bottom - frame_top),
        header_height: header_h,
        header_at_bottom,
    }
}

pub fn find_desktop_listview() -> HWND {
    let defview = find_desktop_defview();
    if defview.is_null() {
        return null_mut();
    }
    unsafe {
        let lv = FindWindowExW(
            defview,
            null_mut(),
            to_wide_z("SysListView32").as_ptr(),
            to_wide_z("FolderView").as_ptr(),
        );
        if !lv.is_null() {
            return lv;
        }
        FindWindowExW(
            defview,
            null_mut(),
            to_wide_z("SysListView32").as_ptr(),
            null(),
        )
    }
}

/// Counts live `SysListView32` icons whose snapped grid cell lies inside `z`.
pub fn count_icons_in_zone(
    z: &ZoneConfig,
    m: &DesktopGridMetrics,
    live_icons: &[DesktopIconPos],
) -> i32 {
    if live_icons.is_empty() || m.cell_w <= 0 || m.cell_h <= 0 {
        return 0;
    }
    let min_c = z.start_col;
    let max_c = z.start_col + z.cols.max(1) - 1;
    let min_r = z.start_row;
    let max_r = z.start_row + z.rows.max(1) - 1;
    let mut cnt = 0i32;
    for ic in live_icons {
        let col = (((ic.x - m.grid_origin_x) as f32) / (m.cell_w as f32)).round() as i32;
        let row = (((ic.y - m.grid_origin_y) as f32) / (m.cell_h as f32)).round() as i32;
        if col >= min_c && col <= max_c && row >= min_r && row <= max_r {
            cnt += 1;
        }
    }
    cnt
}

/// Probes live Windows primary monitor, DPI, WinRust topbar inset, and `SysListView32` icon spacing.
pub fn probe_desktop_metrics() -> DesktopGridMetrics {
    probe_desktop_metrics_with_icons(&[])
}

/// Probes live metrics + calibrates `grid_origin_x/y` against real `SysListView32` icon coordinates
/// (exact 1:1 port of `Win32Desktop.GetRealDesktopMetrics`).
pub fn probe_desktop_metrics_with_icons(live_icons: &[DesktopIconPos]) -> DesktopGridMetrics {
    unsafe {
        let screen_w = GetSystemMetrics(SM_CXSCREEN).max(640);
        let screen_h = GetSystemMetrics(SM_CYSCREEN).max(480);

        let mut wa: RECT = core::mem::zeroed();
        if SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut wa as *mut RECT as *mut _, 0) == 0 {
            wa = RECT {
                left: 0,
                top: 0,
                right: screen_w,
                bottom: screen_h,
            };
        }

        // WinRust topbar top-edge avoidance
        let mut top_bar_bottom = wa.top;
        let topbar_hwnd = FindWindowW(to_wide_z("topbar").as_ptr(), null());
        if !topbar_hwnd.is_null() && IsWindowVisible(topbar_hwnd) != 0 {
            let mut trc: RECT = core::mem::zeroed();
            if GetWindowRect(topbar_hwnd, &mut trc) != 0 {
                let h = trc.bottom - trc.top;
                let w = trc.right - trc.left;
                if w > h && h > 4 && h <= (screen_h / 4).max(160) && trc.top <= 32 {
                    wa.top = wa.top.max(trc.bottom);
                    top_bar_bottom = trc.bottom;
                }
            }
        }

        let hdc = GetDC(null_mut());
        let (dpi_x, dpi_y) = if !hdc.is_null() {
            let dx = GetDeviceCaps(hdc, LOGPIXELSX as i32) as f32 / 96.0;
            let dy = GetDeviceCaps(hdc, LOGPIXELSY as i32) as f32 / 96.0;
            ReleaseDC(null_mut(), hdc);
            (dx.max(1.0), dy.max(1.0))
        } else {
            (1.0, 1.0)
        };

        let mut cell_w = (76.0 * dpi_x).round() as i32;
        let mut cell_h = (98.0 * dpi_y).round() as i32;
        let mut lv_origin_x = 0i32;
        let mut lv_origin_y = 0i32;

        let lv = find_desktop_listview();
        if !lv.is_null() {
            let mut pt = POINT { x: 0, y: 0 };
            if ClientToScreen(lv, &mut pt) != 0 {
                lv_origin_x = pt.x;
                lv_origin_y = pt.y;
            }
            let sp = SendMessageW(lv, LVM_GETITEMSPACING, 0, 0) as u32;
            let sw = (sp & 0xFFFF) as i32;
            let sh = ((sp >> 16) & 0xFFFF) as i32;
            if (40..=480).contains(&sw) {
                cell_w = sw;
            }
            if (40..=480).contains(&sh) {
                cell_h = sh;
            }
        }

        let work_w = (wa.right - wa.left).max(320);
        let work_h = (wa.bottom - wa.top).max(200);
        let lv_wl = wa.left - lv_origin_x;
        let lv_wt = wa.top - lv_origin_y;

        // Exact Windows Explorer defaults matching Win32Desktop.Icons.cs
        let mut origin_x = lv_wl + (14.0 * dpi_x).round() as i32;
        let mut origin_y = lv_wt + (2.0 * dpi_y).round() as i32;
        let off_x = -(14.0 * dpi_x).round() as i32;
        let off_y = (3.0 * dpi_y).round() as i32;
        let icon_bounds_w = cell_w;
        let icon_bounds_h = (cell_h - (9.0 * dpi_y).round() as i32).max(48);

        // Mode consensus from real live SysListView32 icons -> locks onto exact 1px Explorer snap grid
        if !live_icons.is_empty() && cell_w > 0 && cell_h > 0 {
            let mut mod_x: HashMap<i32, i32> = HashMap::new();
            let mut mod_y: HashMap<i32, i32> = HashMap::new();
            for ic in live_icons {
                if ic.x >= lv_wl && ic.x < lv_wl + work_w && ic.y >= lv_wt && ic.y < lv_wt + work_h {
                    let mx = (ic.x - lv_wl).rem_euclid(cell_w);
                    let my = (ic.y - lv_wt).rem_euclid(cell_h);
                    *mod_x.entry(mx).or_insert(0) += 1;
                    *mod_y.entry(my).or_insert(0) += 1;
                }
            }
            if let Some((&best_mx, &cnt)) = mod_x.iter().max_by_key(|&(_, c)| c) {
                if cnt >= 2 {
                    origin_x = lv_wl + best_mx;
                }
            }
            if let Some((&best_my, &cnt)) = mod_y.iter().max_by_key(|&(_, c)| c) {
                if cnt >= 2 {
                    origin_y = lv_wt + best_my;
                }
            }
        }

        DesktopGridMetrics {
            screen_w,
            screen_h,
            work_left: wa.left,
            work_top: wa.top,
            work_w,
            work_h,
            dpi_scale_x: dpi_x,
            dpi_scale_y: dpi_y,
            cell_w,
            cell_h,
            grid_origin_x: origin_x,
            grid_origin_y: origin_y,
            icon_bounds_offset_x: off_x,
            icon_bounds_offset_y: off_y,
            icon_bounds_w,
            icon_bounds_h,
            listview_screen_origin_x: lv_origin_x,
            listview_screen_origin_y: lv_origin_y,
            top_external_bar_bottom: top_bar_bottom,
        }
    }
}

pub fn resolve_current_wallpaper_path() -> Option<String> {
    let appdata = std::env::var("APPDATA").ok()?;
    let transcoded = PathBuf::from(&appdata)
        .join("Microsoft")
        .join("Windows")
        .join("Themes")
        .join("TranscodedWallpaper");
    if transcoded.is_file() {
        return Some(transcoded.to_string_lossy().into_owned());
    }
    None
}

// --- Zero-dependency JSON helpers ---

fn find_json_key_value_start<'a>(json: &'a str, key: &str) -> Option<&'a str> {
    let bytes = json.as_bytes();
    let mut i = if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) { 3 } else { 0 };
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if i >= bytes.len() || bytes[i] != b'{' {
        return None;
    }
    let mut depth = 0i32;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'"' {
            let str_start = i + 1;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    i += 2;
                    continue;
                }
                if bytes[i] == b'"' {
                    break;
                }
                i += 1;
            }
            if i >= bytes.len() {
                return None;
            }
            let str_end = i;
            i += 1;
            if depth == 1 && &json[str_start..str_end] == key {
                let mut j = i;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b':' {
                    return Some(json[j + 1..].trim_start());
                }
            }
            continue;
        }
        match b {
            b'{' | b'[' => depth += 1,
            b'}' | b']' => {
                depth -= 1;
                if depth <= 0 {
                    break;
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn find_json_bool(json: &str, key: &str) -> Option<bool> {
    let v = find_json_key_value_start(json, key)?;
    if v.starts_with("true") {
        Some(true)
    } else if v.starts_with("false") {
        Some(false)
    } else {
        None
    }
}

fn find_json_i32(json: &str, key: &str) -> Option<i32> {
    let v = find_json_key_value_start(json, key)?;
    let end = v.find(|c: char| !c.is_ascii_digit() && c != '-').unwrap_or(v.len());
    v[..end].parse::<i32>().ok()
}

fn find_json_f64(json: &str, key: &str) -> Option<f64> {
    let v = find_json_key_value_start(json, key)?;
    let end = v
        .find(|c: char| !c.is_ascii_digit() && c != '-' && c != '.' && c != 'e' && c != 'E' && c != '+')
        .unwrap_or(v.len());
    v[..end].parse::<f64>().ok()
}

fn read_4_hex_u16(iter: &mut std::iter::Peekable<std::str::CharIndices<'_>>) -> Option<u16> {
    let mut val = 0u16;
    for _ in 0..4 {
        let (_, c) = iter.next()?;
        let d = c.to_digit(16)? as u16;
        val = (val << 4) | d;
    }
    Some(val)
}

/// Parses a JSON string literal starting at `s` (which must begin with `"`),
/// fully decoding escapes (`\"`, `\\`, `\/`, `\b`, `\f`, `\n`, `\r`, `\t`, and `\uXXXX`
/// including UTF-16 surrogate pairs) and returning `(decoded, remaining_slice_after_closing_quote)`.
fn parse_json_string_literal(s: &str) -> Option<(String, &str)> {
    if !s.starts_with('"') {
        return None;
    }
    let body = &s[1..];
    let mut out = String::new();
    let mut iter = body.char_indices().peekable();
    while let Some((idx, ch)) = iter.next() {
        if ch == '\\' {
            let (_, esc) = iter.next()?;
            match esc {
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                '/' => out.push('/'),
                'b' => out.push('\u{0008}'),
                'f' => out.push('\u{000C}'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                'u' => {
                    if let Some(code) = read_4_hex_u16(&mut iter) {
                        if (0xD800..=0xDBFF).contains(&code) {
                            let mut look = iter.clone();
                            if matches!(look.next(), Some((_, '\\')))
                                && matches!(look.next(), Some((_, 'u')))
                            {
                                if let Some(low) = read_4_hex_u16(&mut look) {
                                    if (0xDC00..=0xDFFF).contains(&low) {
                                        iter = look;
                                        let cp = 0x10000u32
                                            + (((code - 0xD800) as u32) << 10)
                                            + ((low - 0xDC00) as u32);
                                        if let Some(c) = char::from_u32(cp) {
                                            out.push(c);
                                        }
                                        continue;
                                    }
                                }
                            }
                        }
                        if let Some(c) = char::from_u32(code as u32) {
                            out.push(c);
                        }
                    }
                }
                other => out.push(other),
            }
            continue;
        }
        if ch == '"' {
            return Some((out, &body[idx + 1..]));
        }
        out.push(ch);
    }
    None
}

fn find_json_string(json: &str, key: &str) -> Option<String> {
    let v = find_json_key_value_start(json, key)?;
    parse_json_string_literal(v).map(|(decoded, _)| decoded)
}

fn extract_balanced_block<'a>(s: &'a str, open: char, close: char) -> Option<&'a str> {
    if !s.starts_with(open) {
        return None;
    }
    let mut depth = 0i32;
    let mut in_str = false;
    let mut esc = false;
    for (idx, ch) in s.char_indices() {
        if in_str {
            if esc {
                esc = false;
            } else if ch == '\\' {
                esc = true;
            } else if ch == '"' {
                in_str = false;
            }
            continue;
        }
        if ch == '"' {
            in_str = true;
        } else if ch == open {
            depth += 1;
        } else if ch == close {
            depth -= 1;
            if depth == 0 {
                return Some(&s[..=idx]);
            }
        }
    }
    None
}

fn extract_json_object_block<'a>(json: &'a str, key: &str) -> Option<&'a str> {
    let v = find_json_key_value_start(json, key)?;
    extract_balanced_block(v, '{', '}')
}

fn extract_json_array_block<'a>(json: &'a str, key: &str) -> Option<&'a str> {
    let v = find_json_key_value_start(json, key)?;
    extract_balanced_block(v, '[', ']')
}

fn split_top_level_objects(arr: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let inner = arr.trim();
    if inner.len() < 2 {
        return out;
    }
    let bytes = &inner[1..inner.len() - 1];
    let mut depth = 0i32;
    let mut start: Option<usize> = None;
    let mut in_str = false;
    let mut esc = false;
    for (idx, ch) in bytes.char_indices() {
        if in_str {
            if esc {
                esc = false;
            } else if ch == '\\' {
                esc = true;
            } else if ch == '"' {
                in_str = false;
            }
            continue;
        }
        if ch == '"' {
            in_str = true;
        } else if ch == '{' {
            if depth == 0 {
                start = Some(idx);
            }
            depth += 1;
        } else if ch == '}' {
            depth -= 1;
            if depth == 0 {
                if let Some(s) = start.take() {
                    out.push(&bytes[s..=idx]);
                }
            }
        }
    }
    out
}

fn parse_json_string_array(arr: &str) -> Vec<String> {
    let mut out = Vec::new();
    let trimmed = arr.trim();
    if !trimmed.starts_with('[') || !trimmed.ends_with(']') {
        return out;
    }
    let mut cursor = &trimmed[1..trimmed.len() - 1];
    while let Some(q1) = cursor.find('"') {
        let Some((s, rest)) = parse_json_string_literal(&cursor[q1..]) else {
            break;
        };
        if !s.trim().is_empty() {
            out.push(s);
        }
        cursor = rest;
    }
    out
}

fn parse_json_u8_page_map(obj: &str, max_page: u8) -> HashMap<String, u8> {
    let mut out = HashMap::new();
    let trimmed = obj.trim();
    let Some(inner) = trimmed.strip_prefix('{').and_then(|s| s.strip_suffix('}')) else {
        return out;
    };
    let mut cursor = inner.trim_start();
    while !cursor.is_empty() {
        cursor = cursor.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == ',');
        if cursor.is_empty() {
            break;
        }
        let Some((raw_key, after_key)) = parse_json_string_literal(cursor) else {
            break;
        };
        let rest = after_key.trim_start();
        let Some(after_col) = rest.strip_prefix(':') else {
            break;
        };
        let val_s = after_col.trim_start();
        let end = val_s
            .find(|c: char| !c.is_ascii_digit() && c != '-')
            .unwrap_or(val_s.len());
        if end > 0 {
            if let Ok(parsed) = val_s[..end].parse::<i32>() {
                let key = raw_key.trim().to_ascii_lowercase();
                if !key.is_empty() {
                    out.insert(key, parsed.clamp(0, max_page as i32) as u8);
                }
            }
            cursor = &val_s[end..];
        } else if val_s.starts_with('{') {
            let Some(block) = extract_balanced_block(val_s, '{', '}') else {
                break;
            };
            cursor = &val_s[block.len()..];
        } else if val_s.starts_with('[') {
            let Some(block) = extract_balanced_block(val_s, '[', ']') else {
                break;
            };
            cursor = &val_s[block.len()..];
        } else if val_s.starts_with('"') {
            let Some((_, after_val)) = parse_json_string_literal(val_s) else {
                break;
            };
            cursor = after_val;
        } else {
            let skip = val_s.find([',', '}']).unwrap_or(val_s.len());
            cursor = &val_s[skip..];
        }
    }
    out
}

fn parse_widget_custom_sizes_object(obj: &str) -> Vec<(String, WidgetSizeConfig)> {
    let mut out: Vec<(String, WidgetSizeConfig)> = Vec::new();
    let trimmed = obj.trim();
    let Some(inner) = trimmed.strip_prefix('{').and_then(|s| s.strip_suffix('}')) else {
        return out;
    };
    let mut cursor = inner.trim_start();
    while !cursor.is_empty() {
        cursor = cursor.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == ',');
        if cursor.is_empty() {
            break;
        }
        let Some((raw_key, after_key)) = parse_json_string_literal(cursor) else {
            break;
        };
        let rest = after_key.trim_start();
        let Some(after_col) = rest.strip_prefix(':') else {
            break;
        };
        let val_s = after_col.trim_start();
        if val_s.starts_with('{') {
            let Some(block) = extract_balanced_block(val_s, '{', '}') else {
                break;
            };
            let w = find_json_i32(block, "Width")
                .or_else(|| find_json_f64(block, "Width").map(|v| v.round() as i32))
                .unwrap_or(0);
            let h = find_json_i32(block, "Height")
                .or_else(|| find_json_f64(block, "Height").map(|v| v.round() as i32))
                .unwrap_or(0);
            let key = raw_key.trim().to_ascii_lowercase();
            if !key.is_empty() && w > 0 && h > 0 {
                if let Some(existing) = out.iter_mut().find(|(k, _)| k == &key) {
                    existing.1 = WidgetSizeConfig {
                        width: w,
                        height: h,
                    };
                } else {
                    out.push((
                        key,
                        WidgetSizeConfig {
                            width: w,
                            height: h,
                        },
                    ));
                }
            }
            cursor = &val_s[block.len()..];
        } else if val_s.starts_with('[') {
            let Some(block) = extract_balanced_block(val_s, '[', ']') else {
                break;
            };
            cursor = &val_s[block.len()..];
        } else if val_s.starts_with('"') {
            let Some((_, after_val)) = parse_json_string_literal(val_s) else {
                break;
            };
            cursor = after_val;
        } else {
            let end = val_s.find([',', '}']).unwrap_or(val_s.len());
            cursor = &val_s[end..];
        }
    }
    out
}

mod writer;

#[allow(unused_imports)]
pub use writer::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_zone_accent_and_ignore_string_literal_false_keys() {
        let json = r##"{
          "ShowDesktopZoneFrames": true,
          "Widgets": {
            "NoteText": "fake \"ShowDesktopZoneFrames\": false and \"Enabled\": false inside note",
            "NoteEnabled": true
          },
          "QuickHide": {
            "Enabled": true,
            "DoubleClickDesktopToToggle": false,
            "AutoHideIdleEnabled": true,
            "AutoHideDelaySeconds": 18,
            "HideZoneFramesToo": false,
            "ShowOnDesktopInput": true
          },
          "Zones": [
            { "Id": "work", "Name": "Work", "Accent": "#10B981", "StartCol": 1, "StartRow": 2, "Cols": 4, "Rows": 3 }
          ]
        }"##;
        let cfg = parse_host_config_json(json);
        assert!(cfg.show_zone_frames);
        assert!(cfg.quick_hide.enabled);
        assert!(!cfg.quick_hide.double_click_desktop_to_toggle);
        assert!(cfg.quick_hide.auto_hide_idle_enabled);
        assert_eq!(cfg.quick_hide.auto_hide_delay_seconds, 18);
        assert!(!cfg.quick_hide.hide_zone_frames_too);
        assert_eq!(cfg.zones.len(), 1);
        assert_eq!(cfg.zones[0].accent_hex, "#10B981");
    }

    #[test]
    fn update_zone_grid_sets_custom_position_true() {
        let json = r#"{"Zones":[{"Id":"work","StartCol":0,"StartRow":0,"CustomPosition":false}]}"#;
        let out = update_zone_grid_in_config_json(json, "work", 3, 2).expect("updated");
        assert!(out.contains("\"StartCol\":3") || out.contains("\"StartCol\": 3"));
        assert!(out.contains("\"StartRow\":2") || out.contains("\"StartRow\": 2"));
        assert!(out.contains("\"CustomPosition\":true") || out.contains("\"CustomPosition\": true"));
    }

    #[test]
    fn try_load_host_config_reads_primary_falls_back_to_bak_and_returns_none_when_missing() {
        let unique = format!(
            "deskpilot_cfg_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let dir = std::env::temp_dir().join(unique);
        fs::create_dir_all(&dir).expect("create temp dir");
        let primary = dir.join("config.json");
        let backup = PathBuf::from(format!("{}.bak", primary.display()));

        // 1. Neither exists -> None
        assert!(try_load_host_config(Some(&primary)).is_none());

        // 2. Primary exists -> Some with parsed AI key
        fs::write(
            &primary,
            r#"{"Ai":{"Enabled":true,"BaseUrl":"https://api.deepseek.com/v1","ApiKey":"sk-primary","Model":"deepseek-chat"}}"#,
        )
        .expect("write primary");
        let loaded = try_load_host_config(Some(&primary)).expect("primary should load");
        assert!(loaded.ai.enabled);
        assert_eq!(loaded.ai.api_key, "sk-primary");

        // 3. Primary empty/unparseable, .bak valid -> falls back to .bak
        fs::write(&primary, "   ").expect("truncate primary");
        fs::write(
            &backup,
            r#"{"Ai":{"Enabled":true,"ApiKey":"sk-backup","Model":"deepseek-reasoner"}}"#,
        )
        .expect("write backup");
        let from_bak = try_load_host_config(Some(&primary)).expect("backup should load when primary empty");
        assert_eq!(from_bak.ai.api_key, "sk-backup");
        assert_eq!(from_bak.ai.model, "deepseek-reasoner");

        // 4. Primary missing, .bak valid -> falls back to .bak
        fs::remove_file(&primary).expect("remove primary");
        let from_bak_missing =
            try_load_host_config(Some(&primary)).expect("backup should load when primary missing");
        assert_eq!(from_bak_missing.ai.api_key, "sk-backup");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn glass_backdrop_quality_parses_normalizes_maps_dims_and_updates_losslessly() {
        // Default when missing
        let def_cfg = parse_host_config_json(r#"{ "ShowDesktopZoneFrames": true }"#);
        assert_eq!(def_cfg.glass_backdrop_quality, "balanced");
        assert_eq!(def_cfg.glass_backdrop_max_dims(), (1280, 720));

        // Unknown falls back to balanced
        let unk_cfg = parse_host_config_json(r#"{ "GlassBackdropQuality": "extreme" }"#);
        assert_eq!(unk_cfg.glass_backdrop_quality, "balanced");
        assert_eq!(unk_cfg.glass_backdrop_max_dims(), (1280, 720));

        // Case-insensitive performance & ultra
        let perf_cfg = parse_host_config_json(r#"{ "GlassBackdropQuality": "  Performance " }"#);
        assert_eq!(perf_cfg.glass_backdrop_quality, "performance");
        assert_eq!(perf_cfg.glass_backdrop_max_dims(), (640, 360));

        let ultra_cfg = parse_host_config_json(r#"{ "GlassBackdropQuality": "ULTRA" }"#);
        assert_eq!(ultra_cfg.glass_backdrop_quality, "ultra");
        assert_eq!(ultra_cfg.glass_backdrop_max_dims(), (1920, 1080));

        // Writer inserts when missing and updates in-place when present
        let base = "{\n  \"ShowDesktopZoneFrames\": true\n}";
        let inserted = update_glass_backdrop_quality_in_config_json(base, "Performance")
            .expect("insert quality");
        assert_eq!(parse_host_config_json(&inserted).glass_backdrop_quality, "performance");
        assert!(parse_host_config_json(&inserted).show_zone_frames);

        let updated = update_glass_backdrop_quality_in_config_json(&inserted, "ULTRA")
            .expect("update quality");
        assert_eq!(parse_host_config_json(&updated).glass_backdrop_quality, "ultra");
        assert_eq!(updated.matches("\"GlassBackdropQuality\"").count(), 1);
    }

    #[test]
    fn parse_radial_menu_actions_custom_and_default_backward_compatible() {
        // Legacy config.json without "Actions" keeps empty Vec
        let legacy_json = r#"{
          "RadialMenu": {
            "Enabled": true,
            "Hotkey": "Alt+Space",
            "MaterialStyle": "frost",
            "DiameterPx": 320
          }
        }"#;
        let legacy_cfg = parse_host_config_json(legacy_json);
        assert!(legacy_cfg.radial_menu.enabled);
        assert_eq!(legacy_cfg.radial_menu.hotkey, "Alt+Space");
        assert_eq!(legacy_cfg.radial_menu.material_style, "frost");
        assert_eq!(legacy_cfg.radial_menu.diameter_px, 320);
        assert!(legacy_cfg.radial_menu.actions.is_empty());

        // Custom Actions array with partial/full fields and empty object filtering
        let custom_json = r#"{
          "RadialMenu": {
            "Enabled": true,
            "Hotkey": "Alt+W",
            "MaterialStyle": "liquid",
            "DiameterPx": 304,
            "Actions": [
              { "Id": "translate", "Label": "截屏翻译", "Glyph": "译", "Target": "builtin:translate" },
              { "Id": "notepad", "Label": "记事本", "Target": "notepad.exe" },
              { "Id": "", "Label": "", "Glyph": "x", "Target": "" }
            ]
          }
        }"#;
        let custom_cfg = parse_host_config_json(custom_json);
        assert!(custom_cfg.radial_menu.enabled);
        assert_eq!(custom_cfg.radial_menu.actions.len(), 2);
        assert_eq!(
            custom_cfg.radial_menu.actions[0],
            RadialMenuActionConfig {
                id: "translate".to_string(),
                label: "截屏翻译".to_string(),
                glyph: "译".to_string(),
                target: "builtin:translate".to_string(),
            }
        );
        assert_eq!(
            custom_cfg.radial_menu.actions[1],
            RadialMenuActionConfig {
                id: "notepad".to_string(),
                label: "记事本".to_string(),
                glyph: String::new(),
                target: "notepad.exe".to_string(),
            }
        );
    }

    #[test]
    fn parse_zone_keywords_extensions_and_unicode_escaped_manual_overrides() {
        let json = r##"{
          "ManualZoneOverrides": {
            "D:\\Users\\Admin\\Desktop\\\u7d2b\u9e1f.lnk": "ecommerce",
            "C:\\Apps\\R\u0026D Tool.lnk": "dev",
            "shell::virtual\\\u56de\u6536\u7ad9": "system",
            "C:\\Emoji\\\uD83D\uDE80App.lnk": "tools"
          },
          "Zones": [
            {
              "Id": "ecommerce",
              "Name": "跨境电商",
              "Accent": "#F59E0B",
              "StartCol": 0,
              "StartRow": 1,
              "Cols": 3,
              "Rows": 4,
              "AutoSize": false,
              "CustomPosition": true,
              "Keywords": ["\u7d2b\u9e1f", "superbrowser", "amazon"],
              "Extensions": [".xlsx", ".csv"]
            },
            {
              "Id": "dev",
              "Name": "开发 & AI",
              "Accent": "#38BDF8",
              "StartCol": 3,
              "StartRow": 1,
              "Cols": 3,
              "Rows": 4,
              "Keywords": ["git", "vs code", "antigravity"],
              "Extensions": [".rs", ".json"]
            }
          ]
        }"##;
        let cfg = parse_host_config_json(json);
        assert_eq!(cfg.zones.len(), 2);
        assert!(!cfg.zones[0].auto_size);
        assert!(cfg.zones[0].custom_position);
        assert!(cfg.zones[1].auto_size);
        assert!(!cfg.zones[1].custom_position);
        assert_eq!(cfg.zones[0].keywords, vec!["紫鸟", "superbrowser", "amazon"]);
        assert_eq!(cfg.zones[0].extensions, vec![".xlsx", ".csv"]);
        assert_eq!(cfg.zones[1].keywords, vec!["git", "vs code", "antigravity"]);
        assert_eq!(cfg.zones[1].extensions, vec![".rs", ".json"]);

        assert_eq!(
            cfg.manual_zone_overrides.get(r"d:\users\admin\desktop\紫鸟.lnk").map(String::as_str),
            Some("ecommerce")
        );
        assert_eq!(
            cfg.manual_zone_overrides.get(r"c:\apps\r&d tool.lnk").map(String::as_str),
            Some("dev")
        );
        assert_eq!(
            cfg.manual_zone_overrides.get(r"shell::virtual\回收站").map(String::as_str),
            Some("system")
        );
        assert_eq!(
            cfg.manual_zone_overrides.get(r"c:\emoji\🚀app.lnk").map(String::as_str),
            Some("tools")
        );
    }

    #[test]
    fn parse_bento_fields_backward_compatible_and_full() {
        // 1. Legacy JSON without any Bento / PinnedSingleTiles / CustomSizes fields
        let legacy = r##"{
          "Widgets": { "ClockEnabled": true, "NoteWidth": 280, "NoteHeight": 220 },
          "Zones": [
            { "Id": "dev", "Name": "开发", "Accent": "#38BDF8", "StartCol": 0, "StartRow": 1, "Cols": 2, "Rows": 2 }
          ]
        }"##;
        let legacy_cfg = parse_host_config_json(legacy);
        assert!(legacy_cfg.pinned_single_tiles.is_empty());
        assert!(legacy_cfg.widgets.custom_sizes.is_empty());
        assert_eq!(legacy_cfg.zones.len(), 1);
        let lz = &legacy_cfg.zones[0];
        assert_eq!(lz.bento_wing, "");
        assert_eq!(lz.bento_col, -1);
        assert_eq!(lz.bento_row, -1);
        assert_eq!(lz.bento_cols, 0);
        assert_eq!(lz.bento_rows, 0);
        assert_eq!(lz.bento_view_mode, "auto");
        assert_eq!(lz.bento_group_kind, "auto_rule");

        // 2. Full Bento JSON with clamping, normalization, PinnedSingleTiles & Widgets.CustomSizes
        let full = r##"{
          "Widgets": {
            "ClockEnabled": true,
            "CustomSizes": {
              "Clock": { "Width": 320, "Height": 190 },
              "note": { "Width": 360.4, "Height": 260.0 },
              "invalid": { "Width": 0, "Height": 100 }
            }
          },
          "Zones": [
            {
              "Id": "manual_1",
              "Name": "常用工作台",
              "Accent": "#F59E0B",
              "StartCol": 0,
              "StartRow": 1,
              "Cols": 2,
              "Rows": 2,
              "BentoWing": "RIGHT",
              "BentoCol": 2,
              "BentoRow": 4,
              "BentoCols": 3,
              "BentoRows": 2,
              "BentoViewMode": "Grid",
              "BentoGroupKind": "manual_group"
            }
          ],
          "PinnedSingleTiles": [
            {
              "Id": "t1",
              "Path": "C:\\Apps\\VSCode.lnk",
              "Wing": "right",
              "Col": 3,
              "Row": 2,
              "CustomLabel": "Code",
              "CustomIconPath": "C:\\Icons\\code.ico",
              "Accent": "#38BDF8"
            },
            {
              "Path": "shell::virtual\\回收站",
              "Wing": "unknown_defaults_left",
              "Col": 99,
              "Row": -5
            },
            {
              "Id": "empty_path_ignored",
              "Path": "   "
            }
          ]
        }"##;
        let cfg = parse_host_config_json(full);
        assert_eq!(cfg.widgets.custom_sizes.len(), 2);
        assert_eq!(
            cfg.widgets.custom_sizes.get("clock"),
            Some(&WidgetSizeConfig { width: 320, height: 190 })
        );
        assert_eq!(
            cfg.widgets.custom_sizes.get("note"),
            Some(&WidgetSizeConfig { width: 360, height: 260 })
        );

        let z = &cfg.zones[0];
        assert_eq!(z.bento_wing, "right");
        assert_eq!(z.bento_col, 2);
        assert_eq!(z.bento_row, 4);
        assert_eq!(z.bento_cols, 3);
        assert_eq!(z.bento_rows, 2);
        assert_eq!(z.bento_view_mode, "grid");
        assert_eq!(z.bento_group_kind, "manual_group");

        assert_eq!(cfg.pinned_single_tiles.len(), 2);
        assert_eq!(cfg.pinned_single_tiles[0].id, "t1");
        assert_eq!(cfg.pinned_single_tiles[0].wing, "right");
        assert_eq!(cfg.pinned_single_tiles[0].col, 3);
        assert_eq!(cfg.pinned_single_tiles[0].row, 2);
        assert_eq!(cfg.pinned_single_tiles[0].custom_label, "Code");
        assert_eq!(cfg.pinned_single_tiles[0].custom_icon_path, r"C:\Icons\code.ico");
        assert_eq!(cfg.pinned_single_tiles[0].accent, "#38BDF8");

        assert_eq!(cfg.pinned_single_tiles[1].id, "tile_2");
        assert_eq!(cfg.pinned_single_tiles[1].wing, "left");
        assert_eq!(cfg.pinned_single_tiles[1].col, 47);
        assert_eq!(cfg.pinned_single_tiles[1].row, 0);

        assert!(cfg.is_pinned_single_tile("  c:/apps/vscode.lnk "));
        assert!(cfg.is_pinned_single_tile(r"SHELL::VIRTUAL\回收站"));
        assert!(!cfg.is_pinned_single_tile(r"C:\Apps\Other.lnk"));
        assert!(!cfg.is_pinned_single_tile(""));
    }

    #[test]
    fn parse_bento_free_wing_and_full_desktop_columns() {
        let json = r##"{
          "Zones": [
            {
              "Id": "center_hub",
              "Name": "中心区",
              "BentoWing": "FREE",
              "BentoCol": 14,
              "BentoRow": 2
            },
            {
              "Id": "auto_zone",
              "Name": "自动区",
              "BentoWing": "",
              "BentoCol": -5
            },
            {
              "Id": "clamped_zone",
              "Name": "越界区",
              "BentoWing": "free",
              "BentoCol": 88
            }
          ],
          "PinnedSingleTiles": [
            {
              "Id": "free_tile",
              "Path": "C:\\Apps\\Terminal.lnk",
              "Wing": "Free",
              "Col": 22,
              "Row": 3
            }
          ]
        }"##;
        let cfg = parse_host_config_json(json);
        assert_eq!(cfg.zones[0].bento_wing, "free");
        assert_eq!(cfg.zones[0].bento_col, 14);
        assert_eq!(cfg.zones[1].bento_wing, "");
        assert_eq!(cfg.zones[1].bento_col, -1);
        assert_eq!(cfg.zones[2].bento_wing, "free");
        assert_eq!(cfg.zones[2].bento_col, 47);
        assert_eq!(cfg.pinned_single_tiles[0].wing, "free");
        assert_eq!(cfg.pinned_single_tiles[0].col, 22);
    }

    #[test]
    fn parse_spatial_visual_bento_and_tilt_fields_with_fallbacks_and_clamps() {
        let empty = parse_host_config_json("{}");
        assert_eq!(empty.spatial_fold_max_angle, 10.0);
        assert_eq!(empty.spatial_fold_flat_center_ratio, 0.30);
        assert_eq!(empty.spatial_fold_hover_flatten_ratio, 0.32);
        assert_eq!(empty.bento_icon_size, 34);
        assert_eq!(empty.bento_label_font_size, 10.0);
        assert_eq!(empty.bento_card_corner_radius, 18);
        assert_eq!(empty.bento_card_opacity, 0.96);
        assert_eq!(empty.bento_magnetic_gap_px, 10);
        assert!(empty.bento_show_magnetic_seams);
        assert_eq!(empty.dock.tilt_angle_deg, 0.0);
        assert_eq!(empty.top_system_bar.tilt_angle_deg, 0.0);

        let fallback_json = r#"{
          "SpatialFoldMaxAngle": 21.5,
          "SpatialFoldFlatCenterRatio": 0.01,
          "SpatialFoldHoverFlattenRatio": 0.95,
          "BentoIconSize": 0,
          "BentoLabelFontSize": 0.05,
          "BentoCardCornerRadius": -4,
          "BentoCardOpacity": 0.01,
          "BentoMagneticGapPx": 0,
          "BentoShowMagneticSeams": false,
          "Dock": { "TiltAngleDeg": -60.0 },
          "TopSystemBar": { "TiltAngleDeg": 55.0 },
          "Zones": [
            { "Id": "z_inherit", "Name": "A", "BentoIconSize": 0 },
            { "Id": "z_custom", "Name": "B", "BentoIconSize": 80 }
          ],
          "PinnedSingleTiles": [
            { "Id": "t_inherit", "Path": "C:\\A.lnk", "IconSize": 0 },
            { "Id": "t_small", "Path": "C:\\B.lnk", "IconSize": 12 }
          ]
        }"#;
        let fb = parse_host_config_json(fallback_json);
        assert_eq!(fb.spatial_fold_max_angle, 21.5);
        assert_eq!(fb.spatial_fold_config().max_angle_deg, 21.5);
        assert_eq!(fb.spatial_fold_flat_center_ratio, 0.10);
        assert_eq!(fb.spatial_fold_hover_flatten_ratio, 0.60);
        assert_eq!(fb.bento_icon_size, 34);
        assert_eq!(fb.bento_label_font_size, 10.0);
        assert_eq!(fb.bento_card_corner_radius, 18);
        assert_eq!(fb.bento_card_opacity, 0.96);
        assert_eq!(fb.bento_magnetic_gap_px, 10);
        assert!(!fb.bento_show_magnetic_seams);
        assert_eq!(fb.dock.tilt_angle_deg, -45.0);
        assert_eq!(fb.top_system_bar.tilt_angle_deg, 45.0);
        assert_eq!(fb.zones[0].bento_icon_size, 0);
        assert_eq!(fb.zones[1].bento_icon_size, 52);
        assert_eq!(fb.pinned_single_tiles[0].icon_size, 0);
        assert_eq!(fb.pinned_single_tiles[1].icon_size, 22);

        let normal_json = r#"{
          "SpatialFoldMaxAngle": 25.0,
          "SpatialFoldFlatCenterRatio": 0.42,
          "SpatialFoldHoverFlattenRatio": 0.18,
          "BentoIconSize": 42,
          "BentoLabelFontSize": 12.5,
          "BentoCardCornerRadius": 22,
          "BentoCardOpacity": 0.85,
          "BentoMagneticGapPx": 14,
          "Dock": { "TiltAngleDeg": -12.5 },
          "TopSystemBar": { "TiltAngleDeg": 8.25 }
        }"#;
        let nm = parse_host_config_json(normal_json);
        assert_eq!(nm.spatial_fold_max_angle, 22.0);
        assert_eq!(nm.spatial_fold_flat_center_ratio, 0.42);
        assert_eq!(nm.spatial_fold_hover_flatten_ratio, 0.18);
        assert_eq!(nm.bento_icon_size, 42);
        assert_eq!(nm.bento_label_font_size, 12.5);
        assert_eq!(nm.bento_card_corner_radius, 22);
        assert_eq!(nm.bento_card_opacity, 0.85);
        assert_eq!(nm.bento_magnetic_gap_px, 14);
        assert_eq!(nm.dock.tilt_angle_deg, -12.5);
        assert_eq!(nm.top_system_bar.tilt_angle_deg, 8.25);

        // Unlocked BentoCols (0..=24), BentoRows (0..=16), BentoShowCardHeaders, BentoHeaderMode & 0px Sharp Corner
        assert!(empty.bento_show_card_headers);
        let hdr_json = r#"{
          "BentoShowCardHeaders": false,
          "BentoCardCornerRadius": 0,
          "Zones": [
            { "Id": "wide", "Name": "宽卡片", "BentoCols": 12, "BentoRows": 8, "BentoHeaderMode": "HIDE" },
            { "Id": "maxed", "Name": "超大", "BentoCols": 99, "BentoRows": 40, "BentoHeaderMode": "Show" },
            { "Id": "def", "Name": "默认", "BentoHeaderMode": "unknown_val" }
          ]
        }"#;
        let hc = parse_host_config_json(hdr_json);
        assert!(!hc.bento_show_card_headers);
        assert_eq!(hc.bento_card_corner_radius, 0);
        assert_eq!(hc.zones[0].bento_cols, 12);
        assert_eq!(hc.zones[0].bento_rows, 8);
        assert_eq!(hc.zones[0].bento_header_mode, "hide");
        assert_eq!(hc.zones[1].bento_cols, 24);
        assert_eq!(hc.zones[1].bento_rows, 16);
        assert_eq!(hc.zones[1].bento_header_mode, "show");
        assert_eq!(hc.zones[2].bento_header_mode, "inherit");
    }

    #[test]
    fn parse_free_canvas_coords_topbar_unclamped_orientation_and_global_skin() {
        // 1. Default / legacy config without GlobalSkin / Free* / Orientation
        let empty = parse_host_config_json("{}");
        assert_eq!(empty.global_skin, "liquid");
        assert_eq!(empty.top_system_bar.orientation, "horizontal");
        assert_eq!(empty.top_system_bar.free_x, None);
        assert_eq!(empty.top_system_bar.free_y, None);

        // 2. Fallback to ZoneFrameStyle when GlobalSkin & Widgets.MaterialStyle are absent
        let fallback_zone = parse_host_config_json(r#"{ "ZoneFrameStyle": "frosted" }"#);
        assert_eq!(fallback_zone.global_skin, "frosted");

        // 3. Fallback to Widgets.MaterialStyle over ZoneFrameStyle when GlobalSkin is absent
        let fallback_widgets = parse_host_config_json(
            r#"{ "ZoneFrameStyle": "hud", "Widgets": { "MaterialStyle": "frost" } }"#,
        );
        assert_eq!(fallback_widgets.global_skin, "frosted");

        // 4. Explicit GlobalSkin overrides both; FreeX/Y/W/H + TopMarginPx > 120 + Orientation
        let full = r##"{
          "GlobalSkin": "AURORA",
          "ZoneFrameStyle": "hud",
          "Widgets": { "MaterialStyle": "minimal" },
          "TopSystemBar": {
            "Orientation": "Vertical",
            "TopMarginPx": 640,
            "FreeX": 128.5,
            "FreeY": 42.0
          },
          "Zones": [
            {
              "Id": "z_free",
              "Name": "自由区",
              "FreeX": 240.5,
              "FreeY": 120.2,
              "FreeW": 380.0,
              "FreeH": 260.8
            },
            {
              "Id": "z_invalid_wh",
              "Name": "无效宽高区",
              "FreeX": 10.0,
              "FreeY": null,
              "FreeW": 1.0,
              "FreeH": -50.0
            }
          ],
          "PinnedSingleTiles": [
            {
              "Id": "t_free",
              "Path": "C:\\Apps\\Note.lnk",
              "FreeX": 512.4,
              "FreeY": 300.0
            },
            {
              "Id": "t_legacy",
              "Path": "C:\\Apps\\Old.lnk"
            }
          ]
        }"##;
        let cfg = parse_host_config_json(full);
        assert_eq!(cfg.global_skin, "aurora");
        assert_eq!(cfg.top_system_bar.orientation, "vertical");
        assert_eq!(cfg.top_system_bar.top_margin_px, 640);
        assert_eq!(cfg.top_system_bar.free_x, Some(128.5));
        assert_eq!(cfg.top_system_bar.free_y, Some(42.0));

        assert_eq!(cfg.zones[0].free_x, Some(240.5));
        assert_eq!(cfg.zones[0].free_y, Some(120.2));
        assert_eq!(cfg.zones[0].free_w, Some(380.0));
        assert_eq!(cfg.zones[0].free_h, Some(260.8));

        assert_eq!(cfg.zones[1].free_x, Some(10.0));
        assert_eq!(cfg.zones[1].free_y, None);
        assert_eq!(cfg.zones[1].free_w, None);
        assert_eq!(cfg.zones[1].free_h, None);

        assert_eq!(cfg.pinned_single_tiles[0].free_x, Some(512.4));
        assert_eq!(cfg.pinned_single_tiles[0].free_y, Some(300.0));
        assert_eq!(cfg.pinned_single_tiles[1].free_x, None);
        assert_eq!(cfg.pinned_single_tiles[1].free_y, None);

        // 5. TopMarginPx upper clamp at 4000 & unknown orientation falls back to horizontal
        let extreme = parse_host_config_json(
            r#"{ "TopSystemBar": { "TopMarginPx": 9999, "Orientation": "diagonal" } }"#,
        );
        assert_eq!(extreme.top_system_bar.top_margin_px, 4000);
        assert_eq!(extreme.top_system_bar.orientation, "horizontal");
    }

    #[test]
    fn parses_auto_adapt_layout_flag_with_true_default() {
        let def = HostConfig::default();
        assert!(def.auto_adapt_layout);

        let empty = parse_host_config_json("{}");
        assert!(empty.auto_adapt_layout);

        let off = parse_host_config_json(r#"{ "AutoAdaptLayout": false }"#);
        assert!(!off.auto_adapt_layout);

        let on = parse_host_config_json(r#"{ "AutoAdaptLayout": true }"#);
        assert!(on.auto_adapt_layout);
    }
}
