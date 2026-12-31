//! DeskPilot Settings Workspace 2.0 (Tab 9 · 5 Groups · 13 Sections).
//!
//! Coordinates the 236px left navigation sidebar, global search filtering with non-blank
//! fallback, search result cards, Monochrome Obsidian declarative section pages, 60Hz-throttled
//! live slider IPC drags, DPAPI-backed secret input fields, and top-level combobox overlays.

pub mod ui;
mod sections_bars;
mod sections_space;
mod sections_system;

use std::collections::HashMap;
use std::time::{Duration, Instant};

use crate::config_store::{ConfigStore, normalize_global_skin};
use crate::desktop_scan::DesktopEntry;
use crate::dpapi;
use crate::ime_input::TextInputState;
use crate::ipc_client::HotkeyStatusSnapshot;
use crate::layout::{ConsoleTab, Rect};
use crate::renderer::{FontWeight, FramePainter, TextAlign, TextStyle};
use crate::shell::ShellCursor;
use crate::theme::{Color, ThemeMode, ThemePalette};
use crate::widgets::{ButtonState, ButtonVariant, LumeButton, ScrollView, ToastKind};

use self::ui::{
    ActiveSliderDrag, HeroSpec, HitBox, HitTarget, OpenComboOverlay, SectionPageSpec,
    estimate_btn_width, measure_page_height, paint_combo_overlay, paint_section_page,
};

// ---------------------------------------------------------------------------
// 1. Canonical 5 Groups & 13 Sections Metadata Table
// ---------------------------------------------------------------------------

/// Metadata for one entry in the left settings directory tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettingsNavEntry {
    pub id: &'static str,
    pub group: &'static str,
    pub title: &'static str,
    pub subtitle: &'static str,
    pub keywords: &'static [&'static str],
    pub toggleable: bool,
}

/// Ordered 5 directory groups matching `MainWindow.Settings.cs`.
pub const SETTINGS_GROUPS: [&str; 5] = [
    "全局风格",
    "桌面栏与悬浮岛",
    "桌面空间与交互",
    "组件与视觉",
    "系统与守护",
];

/// Exact 13 settings sections in canonical display order.
pub const SETTINGS_NAV_ENTRIES: [SettingsNavEntry; 13] = [
    SettingsNavEntry {
        id: "global_skin",
        group: "全局风格",
        title: "全局风格与皮肤",
        subtitle: "全站光学玻璃材质、壁纸边缘折射与采样画质",
        keywords: &[
            "全局", "皮肤", "材质", "折射", "玻璃", "skin", "global", "liquid", "aurora",
            "crystal", "obsidian", "frosted", "minimal",
        ],
        toggleable: false,
    },
    SettingsNavEntry {
        id: "taskbar",
        group: "桌面栏与悬浮岛",
        title: "原生任务栏",
        subtitle: "透明/毛玻璃背景、图标居中与自动隐藏接管",
        keywords: &[
            "任务栏", "透明", "居中", "自动隐藏", "taskbar", "beauty", "acrylic", "blur",
            "搜索", "任务视图", "对比度",
        ],
        toggleable: true,
    },
    SettingsNavEntry {
        id: "dock",
        group: "桌面栏与悬浮岛",
        title: "底部悬浮 Dock",
        subtitle: "启动台、摆放姿态、波浪动效、镜面倒影与图标管理",
        keywords: &[
            "dock", "悬浮", "启动台", "倒影", "图标", "倾斜", "波浪", "launchpad", "分隔线",
            "系统指令",
        ],
        toggleable: true,
    },
    SettingsNavEntry {
        id: "topbar",
        group: "桌面栏与悬浮岛",
        title: "顶部系统条",
        subtitle: "系统原生小图标胶囊条、隐藏桌面大图标与动效",
        keywords: &[
            "顶部", "系统条", "topbar", "回收站", "此电脑", "倒影", "原生图标", "胶囊",
        ],
        toggleable: true,
    },
    SettingsNavEntry {
        id: "island",
        group: "桌面栏与悬浮岛",
        title: "顶部灵动岛",
        subtitle: "状态与媒体悬浮胶囊、光学外观皮肤切换",
        keywords: &["灵动岛", "island", "悬浮岛", "媒体", "胶囊"],
        toggleable: true,
    },
    SettingsNavEntry {
        id: "zones",
        group: "桌面空间与交互",
        title: "分区边框与收纳盒",
        subtitle: "桌面分区光学边框皮肤与桌面图标收纳盒",
        keywords: &["分区", "边框", "收纳盒", "zones", "organizer", "quick"],
        toggleable: true,
    },
    SettingsNavEntry {
        id: "quickhide",
        group: "桌面空间与交互",
        title: "桌面图标隐藏",
        subtitle: "双击桌面空白处显隐与桌面空闲自动隐藏图标",
        keywords: &["隐藏", "双击", "空闲", "quickhide", "图标"],
        toggleable: true,
    },
    SettingsNavEntry {
        id: "radial",
        group: "桌面空间与交互",
        title: "液态快捷轮盘",
        subtitle: "光标径向快捷菜单、全局呼出热键与轮盘皮肤",
        keywords: &["轮盘", "径向", "radial", "快捷键", "热键", "alt+w"],
        toggleable: true,
    },
    SettingsNavEntry {
        id: "clipboard",
        group: "桌面空间与交互",
        title: "剪贴板历史",
        subtitle: "全局剪贴板呼出、自动回贴、敏感过滤与内存预算",
        keywords: &["剪贴板", "历史", "clipboard", "回贴", "隐私", "密码", "alt+v"],
        toggleable: true,
    },
    SettingsNavEntry {
        id: "quicksearch",
        group: "桌面空间与交互",
        title: "全局秒搜",
        subtitle: "Everything IPC 毫秒检索、本地降级索引与热键",
        keywords: &["秒搜", "搜索", "everything", "quicksearch", "ipc", "alt+d"],
        toggleable: true,
    },
    SettingsNavEntry {
        id: "widgets",
        group: "组件与视觉",
        title: "桌面组件与材质",
        subtitle: "12 款组件开关、3D 空间折页、积木磁吸、天气与相册",
        keywords: &[
            "组件", "widgets", "折页", "空间", "棱镜", "积木", "磁吸", "天气", "相册",
            "倒数日", "时钟",
        ],
        toggleable: false,
    },
    SettingsNavEntry {
        id: "theme",
        group: "系统与守护",
        title: "界面外观主题",
        subtitle: "控制台深空哑光、液态深玻与浅蓝极简主题切换",
        keywords: &[
            "主题", "外观", "深色", "浅色", "theme", "general", "lume_dark", "lume_glass",
            "lume_light",
        ],
        toggleable: false,
    },
    SettingsNavEntry {
        id: "autowatch",
        group: "系统与守护",
        title: "自动守护与 AI",
        subtitle: "后台桌面变动静默入区守护与 AI 智能分区诊断",
        keywords: &[
            "自动", "守护", "ai", "autowatch", "deepseek", "ollama", "openai", "冷静期", "api",
        ],
        toggleable: true,
    },
];

/// Normalizes a section key or legacy alias into one of the 13 canonical section IDs.
pub fn normalize_section_key(raw: &str) -> &'static str {
    let trimmed = raw.trim().to_ascii_lowercase();
    match trimmed.as_str() {
        "" | "skin" | "global" | "global_skin" => "global_skin",
        "beauty" | "taskbar" => "taskbar",
        "dock" => "dock",
        "topbar" => "topbar",
        "island" => "island",
        "quick" | "zones" => "zones",
        "quickhide" => "quickhide",
        "radial" => "radial",
        "clipboard" => "clipboard",
        "quicksearch" => "quicksearch",
        "widgets" => "widgets",
        "general" | "theme" => "theme",
        "autowatch" => "autowatch",
        _ => "global_skin",
    }
}

/// Returns the localized Chinese material display name for a skin identifier.
pub fn describe_material_name(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "liquid" => "液态玻璃",
        "aurora" => "极光冰晶",
        "crystal" => "清透水晶",
        "obsidian" | "matte" => "黑曜石",
        "frosted" | "frost" => "柔雾磨砂",
        "minimal" => "极简轻框",
        "hairline" => "极细光边",
        "hud" => "战术 HUD",
        _ => "液态玻璃",
    }
}

/// Normalizes a global skin token into one of the exact 6 canonical SSOT skin keys
/// aligned with [`ConfigStore::effective_global_skin`].
pub fn canonical_global_skin(raw: &str) -> &'static str {
    match normalize_global_skin(raw) {
        "aurora" => "aurora",
        "crystal" => "crystal",
        "obsidian" => "obsidian",
        "frosted" => "frosted",
        "minimal" | "hairline" | "hud" => "minimal",
        _ => "liquid",
    }
}

/// Atomically updates visual skin keys across `ConfigStore` without touching any coordinate/size.
///
/// - `sync_all == true`: updates all 9 skin keys and resets `Dock.ShowReflection = false` &
///   `TopSystemBar.ShowReflection = false`.
/// - `sync_all == false`: updates the 7 non-reflection surfaces and preserves `Dock.Style` /
///   `TopSystemBar.Style` whenever either is currently `"reflection"`.
pub fn apply_global_skin(store: &mut ConfigStore, skin: &str, sync_all: bool) {
    let canonical = canonical_global_skin(skin);
    store.set_str("GlobalSkin", canonical);
    store.set_str("ZoneFrameStyle", canonical);
    store.set_str(("Widgets", "MaterialStyle"), canonical);
    store.set_str(("RadialMenu", "MaterialStyle"), canonical);
    store.set_str(("DynamicIsland", "Skin"), canonical);
    store.set_str(("ClipboardHistory", "MaterialStyle"), canonical);
    store.set_str(("QuickSearch", "MaterialStyle"), canonical);

    if sync_all {
        store.set_str(("Dock", "Style"), canonical);
        store.set_bool(("Dock", "ShowReflection"), false);
        store.set_str(("TopSystemBar", "Style"), canonical);
        store.set_bool(("TopSystemBar", "ShowReflection"), false);
    } else {
        let dock_style = store.get_str(("Dock", "Style"), "liquid");
        if !dock_style.trim().eq_ignore_ascii_case("reflection") {
            store.set_str(("Dock", "Style"), canonical);
        }
        let topbar_style = store.get_str(("TopSystemBar", "Style"), "liquid");
        if !topbar_style.trim().eq_ignore_ascii_case("reflection") {
            store.set_str(("TopSystemBar", "Style"), canonical);
        }
    }
}

const WIDGET_ENABLED_KEYS: [&str; 12] = [
    "ClockEnabled",
    "CalendarEnabled",
    "WeatherEnabled",
    "TodoEnabled",
    "AlmanacEnabled",
    "PerfEnabled",
    "MediaEnabled",
    "SpectrumEnabled",
    "PomodoroEnabled",
    "PhotoEnabled",
    "CountdownEnabled",
    "NoteEnabled",
];

/// Counts the number of enabled desktop widgets (12 `Widgets.*Enabled` + `Organizer.Enabled`).
pub fn count_enabled_widgets(store: &ConfigStore) -> usize {
    let mut n = WIDGET_ENABLED_KEYS
        .iter()
        .filter(|&&k| store.get_bool(("Widgets", k), false))
        .count();
    if store.get_bool(("Organizer", "Enabled"), false) {
        n += 1;
    }
    n
}

/// Evaluates whether a toggleable settings section is currently enabled in `store`.
pub fn is_section_enabled(id: &str, store: &ConfigStore) -> bool {
    match id {
        "taskbar" => store.get_bool(("TaskbarBeauty", "Enabled"), false),
        "dock" => store.get_bool(("Dock", "Enabled"), false),
        "topbar" => store.get_bool(("TopSystemBar", "Enabled"), true),
        "island" => store.get_bool(("DynamicIsland", "Enabled"), false),
        "zones" => {
            store.get_bool("ShowDesktopZoneFrames", true)
                || store.get_bool(("Organizer", "Enabled"), false)
        }
        "quickhide" => store.get_bool(("QuickHide", "Enabled"), false),
        "radial" => store.get_bool(("RadialMenu", "Enabled"), false),
        "clipboard" => store.get_bool(("ClipboardHistory", "Enabled"), true),
        "quicksearch" => store.get_bool(("QuickSearch", "Enabled"), true),
        "autowatch" => store.get_bool(("AutoWatch", "Enabled"), false),
        _ => false,
    }
}

/// Counts `(enabled, total)` across the exact 10 toggleable settings sections.
pub fn count_toggleable_modules(store: &ConfigStore) -> (usize, usize) {
    let mut enabled = 0usize;
    let mut total = 0usize;
    for entry in &SETTINGS_NAV_ENTRIES {
        if entry.toggleable {
            total += 1;
            if is_section_enabled(entry.id, store) {
                enabled += 1;
            }
        }
    }
    (enabled, total)
}

/// Returns all nav entries matching `query` (case-insensitive substring over Title/Subtitle/Keywords).
pub fn matched_nav_entries(query: &str) -> Vec<&'static SettingsNavEntry> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return SETTINGS_NAV_ENTRIES.iter().collect();
    }
    SETTINGS_NAV_ENTRIES
        .iter()
        .filter(|e| {
            e.title.to_ascii_lowercase().contains(&q)
                || e.subtitle.to_ascii_lowercase().contains(&q)
                || e.keywords
                    .iter()
                    .any(|kw| kw.to_ascii_lowercase().contains(&q))
        })
        .collect()
}

// ---------------------------------------------------------------------------
// 2. Delegation Events, Actions & Runtime Status
// ---------------------------------------------------------------------------

/// Normalized interaction event dispatched to `sections_{bars,space,system}::handle_event`.
#[derive(Debug, Clone, PartialEq)]
pub enum SectionEvent {
    Toggle { id: &'static str, next: bool },
    Segmented { id: &'static str, key: &'static str },
    ChoiceCard { id: &'static str, key: &'static str },
    SliderLive { id: &'static str, value: f64 },
    SliderCommit { id: &'static str, value: f64 },
    Stepper { id: &'static str, next: i32 },
    ComboSelect { id: &'static str, value: String },
    Action(&'static str),
    SubTab { group: &'static str, id: &'static str },
    Pill { id: &'static str, key: String },
    Reorder(String),
    TextCommit { field_id: &'static str, value: String },
    TextBlur { field_id: &'static str, value: String },
}

/// Side-effect actions emitted by [`SettingsView`] for the shell / host event loop to execute.
#[derive(Debug, Clone, PartialEq)]
pub enum SettingsAction {
    ThemeChanged(ThemeMode),
    NavigateTab(ConsoleTab),
    IpcSyncZones,
    IpcSyncBeauty,
    IpcRefreshGlass,
    IpcRefreshTray,
    IpcTaskbarAction(&'static str),
    IpcDaemonAction(&'static str),
    IpcSyncTranslateHotkey,
    IpcLiveDock(&'static str, f64),
    IpcLiveTopBar(&'static str, f64),
    IpcLiveSpatial(&'static str, String, f64),
    IpcTriggerLaunchpad,
    IpcTriggerRadialMenu,
    IpcOpenClipboard,
    IpcClearClipboard(bool),
    IpcOpenQuickSearch,
    RequestRefreshRuntimeStatus,
    RequestBrowseDockApp,
    RequestBrowsePhotoFolder,
    RequestKillConflictProcess(&'static str),
    RequestAiDiagnose,
    ClearSearchQuery,
    ShowToast(String, ToastKind),
    SetStatus(String),
}

impl SettingsAction {
    #[inline]
    fn is_live_preview_ipc(&self) -> bool {
        matches!(
            self,
            Self::IpcLiveDock(_, _) | Self::IpcLiveTopBar(_, _) | Self::IpcLiveSpatial(_, _, _)
        )
    }
}

/// Live host & system runtime probes surfaced inside settings banners and status rows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SettingsRuntimeStatus {
    pub hotkeys: Option<HotkeyStatusSnapshot>,
    pub daemon_summary: String,
    pub everything_running: bool,
    pub taskbarx_running: bool,
    pub nexus_running: bool,
}

// ---------------------------------------------------------------------------
// 3. SettingsView State Machine
// ---------------------------------------------------------------------------

const LIVE_IPC_THROTTLE: Duration = Duration::from_millis(16);
const SIDEBAR_WIDTH: f32 = 236.0;
const WORKSPACE_MAX_W: f32 = 1320.0;
const DETAIL_MAX_W: f32 = 1040.0;
const COLUMN_GAP: f32 = 18.0;

pub const FIELD_WEATHER_CITY: &str = "weather_city";
pub const FIELD_PHOTO_FOLDER: &str = "photo_folder";
pub const FIELD_COUNTDOWN_TITLE: &str = "countdown_title";
pub const FIELD_COUNTDOWN_DATE: &str = "countdown_date";
pub const FIELD_AUTOWATCH_COOLDOWN: &str = "autowatch_cooldown";
pub const FIELD_AI_BASE_URL: &str = "ai_base_url";
pub const FIELD_AI_MODEL: &str = "ai_model";
pub const FIELD_AI_API_KEY: &str = "ai_api_key";

/// Stateful controller and Direct2D view for the Settings 2.0 workspace.
pub struct SettingsView {
    pub active_section: &'static str,
    pub dock_subtab: &'static str,
    pub topbar_subtab: &'static str,
    pub search_query: String,
    nav_scroll: ScrollView,
    detail_scroll: ScrollView,
    pub runtime: SettingsRuntimeStatus,
    text_inputs: HashMap<&'static str, TextInputState>,
    text_input_rects: HashMap<&'static str, Rect>,
    focused_field: Option<&'static str>,
    pub show_api_key: bool,
    active_slider: Option<ActiveSliderDrag>,
    last_live_ipc_at: Option<Instant>,
    open_combo: Option<OpenComboOverlay>,
    hovered_hit: Option<usize>,
    hits: Vec<HitBox>,
    last_bounds: Rect,
    last_nav_rect: Rect,
    last_nav_list_rect: Rect,
    last_detail_rect: Rect,
}

impl SettingsView {
    /// Creates a new [`SettingsView`] and hydrates all text fields from `store`
    /// (decrypting `Ai.ApiKey` via DPAPI into in-memory state only).
    pub fn new(store: &ConfigStore) -> Self {
        let mut view = Self {
            active_section: "global_skin",
            dock_subtab: "layout",
            topbar_subtab: "layout",
            search_query: String::new(),
            nav_scroll: ScrollView::new(),
            detail_scroll: ScrollView::new(),
            runtime: SettingsRuntimeStatus::default(),
            text_inputs: HashMap::with_capacity(8),
            text_input_rects: HashMap::with_capacity(8),
            focused_field: None,
            show_api_key: false,
            active_slider: None,
            last_live_ipc_at: None,
            open_combo: None,
            hovered_hit: None,
            hits: Vec::with_capacity(96),
            last_bounds: Rect::ZERO,
            last_nav_rect: Rect::ZERO,
            last_nav_list_rect: Rect::ZERO,
            last_detail_rect: Rect::ZERO,
        };
        view.sync_from_store(store);
        view
    }

    /// Re-synchronizes all editable text input buffers from `store`.
    pub fn sync_from_store(&mut self, store: &ConfigStore) {
        self.set_text_field_with_placeholder(
            FIELD_WEATHER_CITY,
            store.get_str(("Widgets", "WeatherCity"), ""),
            "输入城市名，例如：上海 / Beijing",
        );
        self.set_text_field_with_placeholder(
            FIELD_PHOTO_FOLDER,
            store.get_str(("Widgets", "PhotoFolder"), ""),
            "尚未选择本地照片目录",
        );
        self.set_text_field_with_placeholder(
            FIELD_COUNTDOWN_TITLE,
            store.get_str(("Widgets", "CountdownTitle"), "目标倒计时"),
            "事件名称（如：春节）",
        );
        self.set_text_field_with_placeholder(
            FIELD_COUNTDOWN_DATE,
            store.get_str(("Widgets", "CountdownTargetDate"), ""),
            "YYYY-MM-DD",
        );
        let cooldown = store.get_i32(("AutoWatch", "CooldownSeconds"), 30).clamp(3, 3600);
        self.set_text_field_with_placeholder(
            FIELD_AUTOWATCH_COOLDOWN,
            cooldown.to_string(),
            "3..3600 秒",
        );
        self.set_text_field_with_placeholder(
            FIELD_AI_BASE_URL,
            store.get_str(("Ai", "BaseUrl"), "https://api.deepseek.com/v1"),
            "https://api.deepseek.com/v1",
        );
        self.set_text_field_with_placeholder(
            FIELD_AI_MODEL,
            store.get_str(("Ai", "Model"), "deepseek-chat"),
            "deepseek-chat",
        );
        let stored_key = store.get_str(("Ai", "ApiKey"), "");
        let plain_key = dpapi::unprotect_secret(&stored_key).unwrap_or_default();
        self.set_text_field_with_placeholder(
            FIELD_AI_API_KEY,
            plain_key,
            "sk-...（Ollama 本地模型可留空）",
        );
    }

    fn set_text_field_with_placeholder(
        &mut self,
        field_id: &'static str,
        value: String,
        placeholder: &str,
    ) {
        let entry = self
            .text_inputs
            .entry(field_id)
            .or_insert_with(|| TextInputState::new(placeholder));
        entry.placeholder = placeholder.to_string();
        entry.set_text(value);
    }

    /// Reads the current in-memory string value of a text field.
    pub fn text_value(&self, field_id: &'static str) -> &str {
        self.text_inputs
            .get(field_id)
            .map_or("", |s| s.text.as_str())
    }

    /// Updates an in-memory text field buffer directly.
    pub fn set_text_value(&mut self, field_id: &'static str, value: impl Into<String>) {
        let entry = self
            .text_inputs
            .entry(field_id)
            .or_insert_with(|| TextInputState::new(""));
        entry.set_text(value);
    }

    pub fn apply_runtime_status(&mut self, status: SettingsRuntimeStatus) {
        self.runtime = status;
    }

    pub fn set_section(&mut self, key: &str) {
        let normalized = normalize_section_key(key);
        if self.active_section != normalized {
            self.active_section = normalized;
            self.detail_scroll.jump_to(0.0);
            self.open_combo = None;
            self.active_slider = None;
            self.hovered_hit = None;
        }
    }

    pub fn set_search_query(&mut self, query: &str) {
        let next = query.to_string();
        if self.search_query != next {
            self.search_query = next;
            self.nav_scroll.jump_to(0.0);
            self.detail_scroll.jump_to(0.0);
            self.open_combo = None;
        }
    }

    /// Programmatically focuses an editable field at `rect` (used by headless integration tests).
    #[cfg(test)]
    pub(crate) fn focus_field_at(&mut self, field_id: &'static str, rect: Rect) {
        self.text_input_rects.insert(field_id, rect);
        let input = self
            .text_inputs
            .entry(field_id)
            .or_insert_with(|| TextInputState::new(""));
        input.focused = true;
        self.focused_field = Some(field_id);
    }

    /// Returns the currently focused text input and its last painted rect for Win32 IMM32 anchoring.
    pub fn active_ime_input_mut(&mut self) -> Option<(&mut TextInputState, Rect)> {
        let field_id = self.focused_field?;
        let rect = self.text_input_rects.get(field_id).copied()?;
        let state = self.text_inputs.get_mut(field_id)?;
        if state.focused {
            Some((state, rect))
        } else {
            None
        }
    }

    /// Blurs any focused text input and dispatches [`SectionEvent::TextBlur`] for auto-commit fields.
    pub fn blur_inputs(&mut self, store: &mut ConfigStore) -> Vec<SettingsAction> {
        let Some(field_id) = self.focused_field.take() else {
            return Vec::new();
        };
        let value = if let Some(input) = self.text_inputs.get_mut(field_id) {
            input.focused = false;
            input.dragging_select = false;
            input.handle_ime_end();
            input.text.clone()
        } else {
            return Vec::new();
        };
        self.dispatch_section_event(SectionEvent::TextBlur { field_id, value }, store, &[])
    }

    /// Commits the currently focused text input (invoked when the user presses `Enter`).
    pub fn commit_focused_input(&mut self, store: &mut ConfigStore) -> Vec<SettingsAction> {
        let Some(field_id) = self.focused_field else {
            return Vec::new();
        };
        let value = self.text_value(field_id).to_string();
        self.dispatch_section_event(SectionEvent::TextCommit { field_id, value }, store, &[])
    }

    #[inline]
    pub fn has_open_overlay(&self) -> bool {
        self.open_combo.is_some()
    }

    /// Returns `true` when the active search query has matches that exclude the currently
    /// selected section, triggering the right-pane search results card view.
    pub fn shows_search_results(&self) -> bool {
        let q = self.search_query.trim();
        if q.is_empty() {
            return false;
        }
        let matched = matched_nav_entries(q);
        !matched.is_empty() && !matched.iter().any(|e| e.id == self.active_section)
    }

    #[inline]
    pub fn is_dragging(&self) -> bool {
        self.active_slider.is_some()
            || self.nav_scroll.dragging_thumb
            || self.detail_scroll.dragging_thumb
            || self
                .focused_field
                .and_then(|id| self.text_inputs.get(id))
                .is_some_and(|i| i.dragging_select)
    }

    #[inline]
    pub fn has_active_animations(&self) -> bool {
        (self.nav_scroll.target_y - self.nav_scroll.scroll_y).abs() >= ScrollView::STOP_EPSILON_PX
            || (self.detail_scroll.target_y - self.detail_scroll.scroll_y).abs()
                >= ScrollView::STOP_EPSILON_PX
    }

    pub fn step_animations(&mut self, dt_sec: f32) -> bool {
        let a = self.nav_scroll.step_animation(dt_sec);
        let b = self.detail_scroll.step_animation(dt_sec);
        a || b
    }

    #[inline]
    pub fn needs_caret_blink(&self) -> bool {
        self.focused_field
            .and_then(|id| self.text_inputs.get(id))
            .is_some_and(|i| i.focused && !i.ime_composing)
    }

    pub fn step_caret_blink(&mut self, dt_sec: f32) -> bool {
        let Some(id) = self.focused_field else {
            return false;
        };
        self.text_inputs
            .get_mut(id)
            .is_some_and(|i| i.step_caret_blink(dt_sec))
    }

    fn hit_allowed_in_region(&self, target: &HitTarget, px: f32, py: f32) -> bool {
        let has_regions = !self.last_bounds.is_empty()
            || !self.last_detail_rect.is_empty()
            || !self.last_nav_list_rect.is_empty();
        if !has_regions {
            return true;
        }
        match target {
            HitTarget::NavSection(_) => self.last_nav_list_rect.contains(px, py),
            HitTarget::ClearSearch => {
                self.last_nav_rect.contains(px, py) || self.last_detail_rect.contains(px, py)
            }
            _ => self.last_detail_rect.contains(px, py),
        }
    }

    pub fn cursor_at(&self, px: f32, py: f32) -> ShellCursor {
        if let Some(overlay) = &self.open_combo {
            if overlay.popup_rect(self.last_bounds).contains(px, py) {
                return ShellCursor::Hand;
            }
        }
        if self.active_slider.is_some() {
            return ShellCursor::Hand;
        }
        if let Some(hit) = self
            .hits
            .iter()
            .rev()
            .find(|h| self.hit_allowed_in_region(&h.target, px, py) && h.rect.contains(px, py))
        {
            return match hit.target {
                HitTarget::TextInputBox(_) => ShellCursor::IBeam,
                _ => ShellCursor::Hand,
            };
        }
        ShellCursor::Arrow
    }

    pub fn on_pointer_move(
        &mut self,
        px: f32,
        py: f32,
        store: &mut ConfigStore,
    ) -> (bool, Vec<SettingsAction>) {
        if let Some(overlay) = &mut self.open_combo {
            let next_hover = overlay.hit_test_option(self.last_bounds, px, py);
            let changed = next_hover != overlay.hovered_idx;
            overlay.hovered_idx = next_hover;
            return (changed, Vec::new());
        }

        if self.nav_scroll.dragging_thumb {
            let changed = self
                .nav_scroll
                .on_pointer_move(self.last_nav_list_rect, px, py);
            return (changed, Vec::new());
        }
        if self.detail_scroll.dragging_thumb {
            let changed = self
                .detail_scroll
                .on_pointer_move(self.last_detail_rect, px, py);
            return (changed, Vec::new());
        }

        if let Some(mut drag) = self.active_slider.take() {
            let next_val = drag.value_from_x(px);
            let value_changed = (next_val - drag.last_value).abs() > 1e-6;
            if value_changed {
                drag.last_value = next_val;
            }
            let drag_id = drag.id;
            self.active_slider = Some(drag);
            if !value_changed {
                return (false, Vec::new());
            }

            let mut actions = self.dispatch_section_event(
                SectionEvent::SliderLive {
                    id: drag_id,
                    value: next_val,
                },
                store,
                &[],
            );
            let allow_ipc = self
                .last_live_ipc_at
                .is_none_or(|t| t.elapsed() >= LIVE_IPC_THROTTLE);
            if allow_ipc {
                if actions.iter().any(SettingsAction::is_live_preview_ipc) {
                    self.last_live_ipc_at = Some(Instant::now());
                }
            } else {
                actions.retain(|a| !a.is_live_preview_ipc());
            }
            return (true, actions);
        }

        if let Some(field_id) = self.focused_field {
            if let (Some(rect), Some(input)) = (
                self.text_input_rects.get(field_id).copied(),
                self.text_inputs.get_mut(field_id),
            ) {
                if input.dragging_select {
                    let changed = input.on_pointer_move(None, rect, 12.5, px, py);
                    return (changed, Vec::new());
                }
            }
        }

        let sb_nav = self
            .nav_scroll
            .on_pointer_move(self.last_nav_list_rect, px, py);
        let sb_det = self
            .detail_scroll
            .on_pointer_move(self.last_detail_rect, px, py);
        let next_hit = self
            .hits
            .iter()
            .enumerate()
            .rev()
            .find(|(_, h)| self.hit_allowed_in_region(&h.target, px, py) && h.rect.contains(px, py))
            .map(|(idx, _)| idx);
        let hover_changed = next_hit != self.hovered_hit;
        self.hovered_hit = next_hit;
        (sb_nav || sb_det || hover_changed, Vec::new())
    }

    pub fn on_pointer_down(
        &mut self,
        px: f32,
        py: f32,
        store: &mut ConfigStore,
        entries: &[DesktopEntry],
    ) -> (bool, Vec<SettingsAction>) {
        // 1. Top-level open combobox overlay captures clicks first.
        if let Some(overlay) = self.open_combo.take() {
            if let Some(idx) = overlay.hit_test_option(self.last_bounds, px, py) {
                if let Some(chosen) = overlay.options.get(idx).cloned() {
                    let actions = self.dispatch_section_event(
                        SectionEvent::ComboSelect {
                            id: overlay.id,
                            value: chosen,
                        },
                        store,
                        entries,
                    );
                    return (true, actions);
                }
            }
            return (true, Vec::new());
        }

        // 2. Scrollbar thumb / track drag.
        if self
            .nav_scroll
            .on_pointer_down(self.last_nav_list_rect, px, py)
        {
            return (true, Vec::new());
        }
        if self
            .detail_scroll
            .on_pointer_down(self.last_detail_rect, px, py)
        {
            return (true, Vec::new());
        }

        // 3. Hit-test registered controls scoped to their respective regions
        // (left nav list vs right detail pane).
        let hit = self
            .hits
            .iter()
            .rev()
            .find(|h| self.hit_allowed_in_region(&h.target, px, py) && h.rect.contains(px, py))
            .cloned();

        let clicked_field = match hit.as_ref().map(|h| &h.target) {
            Some(HitTarget::TextInputBox(fid)) => Some(*fid),
            _ => None,
        };

        let mut actions = Vec::new();
        if self.focused_field.is_some() && self.focused_field != clicked_field {
            actions.extend(self.blur_inputs(store));
        }

        let Some(hit) = hit else {
            return (!actions.is_empty(), actions);
        };

        match hit.target {
            HitTarget::NavSection(id) | HitTarget::SearchResult(id) => {
                self.set_section(id);
                return (true, actions);
            }
            HitTarget::ClearSearch => {
                self.search_query.clear();
                self.nav_scroll.jump_to(0.0);
                self.detail_scroll.jump_to(0.0);
                actions.push(SettingsAction::ClearSearchQuery);
                return (true, actions);
            }
            HitTarget::Toggle { id, next } => {
                actions.extend(self.dispatch_section_event(
                    SectionEvent::Toggle { id, next },
                    store,
                    entries,
                ));
                return (true, actions);
            }
            HitTarget::Segmented { id, key } => {
                actions.extend(self.dispatch_section_event(
                    SectionEvent::Segmented { id, key },
                    store,
                    entries,
                ));
                return (true, actions);
            }
            HitTarget::ChoiceCard { id, key } => {
                actions.extend(self.dispatch_section_event(
                    SectionEvent::ChoiceCard { id, key },
                    store,
                    entries,
                ));
                self.hovered_hit = None;
                return (true, actions);
            }
            HitTarget::SliderTrack { id, min, max, step } => {
                let mut drag = ActiveSliderDrag {
                    id,
                    track_rect: hit.rect,
                    min,
                    max,
                    step,
                    last_value: min,
                };
                let val = drag.value_from_x(px);
                drag.last_value = val;
                self.active_slider = Some(drag);
                self.last_live_ipc_at = Some(Instant::now());
                actions.extend(self.dispatch_section_event(
                    SectionEvent::SliderLive { id, value: val },
                    store,
                    entries,
                ));
                return (true, actions);
            }
            HitTarget::StepperDelta { id, next } => {
                actions.extend(self.dispatch_section_event(
                    SectionEvent::Stepper { id, next },
                    store,
                    entries,
                ));
                return (true, actions);
            }
            HitTarget::ComboTrigger {
                id,
                options,
                active,
            } => {
                self.open_combo = Some(OpenComboOverlay {
                    id,
                    anchor_rect: hit.rect,
                    options,
                    active,
                    hovered_idx: None,
                });
                return (true, actions);
            }
            HitTarget::TextInputBox(field_id) => {
                let input = self
                    .text_inputs
                    .entry(field_id)
                    .or_insert_with(|| TextInputState::new(""));
                input.on_pointer_down(None, hit.rect, 12.5, px, py, false);
                self.focused_field = Some(field_id);
                return (true, actions);
            }
            HitTarget::PasswordEye(_) => {
                self.show_api_key = !self.show_api_key;
                return (true, actions);
            }
            HitTarget::ActionBtn(id) => {
                actions.extend(self.dispatch_section_event(
                    SectionEvent::Action(id),
                    store,
                    entries,
                ));
                return (true, actions);
            }
            HitTarget::SubTab { group, id } => {
                if group == "dock" {
                    self.dock_subtab = id;
                } else if group == "topbar" {
                    self.topbar_subtab = id;
                }
                self.detail_scroll.jump_to(0.0);
                actions.extend(self.dispatch_section_event(
                    SectionEvent::SubTab { group, id },
                    store,
                    entries,
                ));
                return (true, actions);
            }
            HitTarget::Pill { id, key } => {
                actions.extend(self.dispatch_section_event(
                    SectionEvent::Pill { id, key },
                    store,
                    entries,
                ));
                return (true, actions);
            }
            HitTarget::ReorderAction(action_id) => {
                actions.extend(self.dispatch_section_event(
                    SectionEvent::Reorder(action_id),
                    store,
                    entries,
                ));
                return (true, actions);
            }
        }
    }

    pub fn on_pointer_up(&mut self, store: &mut ConfigStore) -> (bool, Vec<SettingsAction>) {
        let mut dirty = false;
        if self.nav_scroll.dragging_thumb {
            self.nav_scroll.on_pointer_up();
            dirty = true;
        }
        if self.detail_scroll.dragging_thumb {
            self.detail_scroll.on_pointer_up();
            dirty = true;
        }
        if let Some(fid) = self.focused_field {
            if let Some(input) = self.text_inputs.get_mut(fid) {
                if input.dragging_select {
                    input.on_pointer_up();
                    dirty = true;
                }
            }
        }
        if let Some(drag) = self.active_slider.take() {
            self.last_live_ipc_at = None;
            let actions = self.dispatch_section_event(
                SectionEvent::SliderCommit {
                    id: drag.id,
                    value: drag.last_value,
                },
                store,
                &[],
            );
            return (true, actions);
        }
        (dirty, Vec::new())
    }

    pub fn on_mouse_leave(&mut self) -> bool {
        let mut changed = self.hovered_hit.take().is_some();
        if self.nav_scroll.scrollbar_hovered && !self.nav_scroll.dragging_thumb {
            self.nav_scroll.scrollbar_hovered = false;
            changed = true;
        }
        if self.detail_scroll.scrollbar_hovered && !self.detail_scroll.dragging_thumb {
            self.detail_scroll.scrollbar_hovered = false;
            changed = true;
        }
        if let Some(overlay) = &mut self.open_combo {
            if overlay.hovered_idx.take().is_some() {
                changed = true;
            }
        }
        changed
    }

    /// Routes mouse-wheel scrolling to the left 236px directory sidebar when hovered over it,
    /// and to the right detail pane otherwise.
    pub fn on_wheel(&mut self, bounds: Rect, delta_lines: f32, px: f32, py: f32) -> bool {
        if !bounds.contains(px, py) || self.open_combo.is_some() {
            return false;
        }
        let (nav_rect, _) = compute_workspace_columns(bounds);
        if nav_rect.contains(px, py) {
            if self.nav_scroll.is_scrollable() {
                self.nav_scroll.on_wheel(delta_lines);
                return true;
            }
            return false;
        }
        if self.detail_scroll.is_scrollable() {
            self.detail_scroll.on_wheel(delta_lines);
            return true;
        }
        false
    }

    /// Builds the active section's [`SectionPageSpec`] via the 3 section submodules.
    pub fn build_active_page(
        &self,
        store: &ConfigStore,
        entries: &[DesktopEntry],
    ) -> SectionPageSpec {
        let sec = self.active_section;
        sections_bars::build_section(sec, self, store, entries)
            .or_else(|| sections_space::build_section(sec, self, store, entries))
            .or_else(|| sections_system::build_section(sec, self, store, entries))
            .unwrap_or_else(|| fallback_section_spec(sec))
    }

    fn dispatch_section_event(
        &mut self,
        event: SectionEvent,
        store: &mut ConfigStore,
        entries: &[DesktopEntry],
    ) -> Vec<SettingsAction> {
        match self.active_section {
            "global_skin" | "taskbar" | "dock" | "topbar" | "island" => {
                sections_bars::handle_event(self.active_section, event, self, store, entries)
            }
            "zones" | "quickhide" | "radial" | "clipboard" | "quicksearch" | "widgets" => {
                sections_space::handle_event(self.active_section, event, self, store, entries)
            }
            "theme" | "autowatch" => {
                sections_system::handle_event(self.active_section, event, self, store, entries)
            }
            _ => Vec::new(),
        }
    }

    /// Paints the complete 2-column Settings 2.0 workspace (`236px` nav + `18px` gap + detail pane).
    pub fn paint(
        &mut self,
        painter: &mut FramePainter<'_>,
        bounds: Rect,
        palette: &ThemePalette,
        store: &ConfigStore,
        entries: &[DesktopEntry],
    ) {
        if bounds.is_empty() {
            return;
        }
        let hovered_target = self
            .hovered_hit
            .and_then(|idx| self.hits.get(idx))
            .map(|h| h.target.clone());

        self.hits.clear();
        self.text_input_rects.clear();
        self.last_bounds = bounds;

        let (nav_rect, detail_rect) = compute_workspace_columns(bounds);
        self.last_nav_rect = nav_rect;
        self.last_detail_rect = detail_rect;

        let matched = matched_nav_entries(&self.search_query);
        self.paint_nav_sidebar(painter, nav_rect, palette, store, &matched, hovered_target.as_ref());

        let q = self.search_query.trim().to_string();
        let show_search_results = self.shows_search_results();

        if show_search_results {
            self.paint_search_results(
                painter,
                detail_rect,
                palette,
                &q,
                &matched,
                hovered_target.as_ref(),
            );
        } else {
            let page = self.build_active_page(store, entries);
            let content_w = (detail_rect.w - 12.0).max(160.0);
            let total_h = measure_page_height(&page, content_w);
            self.detail_scroll.set_bounds(detail_rect.h, total_h);
            let content_vp = Rect::new(detail_rect.x, detail_rect.y, content_w, detail_rect.h);
            let _ = paint_section_page(
                painter,
                &page,
                content_vp,
                self.detail_scroll.scroll_y,
                palette,
                hovered_target.as_ref(),
                self.active_slider.as_ref(),
                &mut self.text_inputs,
                &mut self.text_input_rects,
                &mut self.hits,
            );
            self.detail_scroll
                .paint_scrollbar(painter, detail_rect, palette);
        }
    }

    /// Paints any open top-level overlay (currently [`OpenComboOverlay`]) unclipped above everything.
    pub fn paint_overlays(&mut self, painter: &mut FramePainter<'_>, palette: &ThemePalette) {
        if let Some(overlay) = &self.open_combo {
            paint_combo_overlay(painter, overlay, self.last_bounds, palette);
        }
    }

    fn paint_nav_sidebar(
        &mut self,
        painter: &mut FramePainter<'_>,
        nav_rect: Rect,
        palette: &ThemePalette,
        store: &ConfigStore,
        matched: &[&'static SettingsNavEntry],
        hovered_target: Option<&HitTarget>,
    ) {
        painter.fill_rounded_rect(nav_rect, 16.0, palette.card_bg);
        painter.stroke_rounded_rect(nav_rect, 16.0, palette.card_rim, 1.0);

        let pad_x = 12.0;
        let mut cursor_y = nav_rect.y + 12.0;

        // Directory header: title + "{enabled}/{total} 开启" monochrome pill
        let (enabled, total) = count_toggleable_modules(store);
        let badge_text = format!("{enabled}/{total} 开启");
        let badge_w = estimate_btn_width(&badge_text, 8.0, 58.0);
        let badge_r = Rect::new(nav_rect.right() - pad_x - badge_w, cursor_y + 1.0, badge_w, 22.0);
        painter.fill_rounded_rect(
            badge_r,
            11.0,
            if palette.is_light() {
                Color::from_rgba(24, 25, 29, 14)
            } else {
                Color::WHITE.with_alpha(0.08)
            },
        );
        painter.draw_text(
            &badge_text,
            badge_r,
            TextStyle::new(10.8)
                .with_weight(FontWeight::Medium)
                .with_align(TextAlign::Center),
            palette.fg_secondary,
        );
        painter.draw_text(
            "功能设置目录",
            Rect::new(
                nav_rect.x + pad_x,
                cursor_y,
                (badge_r.x - nav_rect.x - pad_x - 6.0).max(60.0),
                24.0,
            ),
            TextStyle::new(13.5)
                .with_weight(FontWeight::SemiBold)
                .with_ellipsis(true),
            palette.fg_primary,
        );
        cursor_y += 32.0;

        // Optional search filter banner inside directory sidebar
        let q = self.search_query.trim();
        if !q.is_empty() {
            let banner = Rect::new(nav_rect.x + pad_x, cursor_y, nav_rect.w - pad_x * 2.0, 30.0);
            painter.fill_rounded_rect(banner, 9.0, palette.inner_card_bg);
            painter.stroke_rounded_rect(banner, 9.0, palette.divider, 1.0);

            let clear_r = Rect::new(banner.right() - 44.0, banner.y + 4.0, 40.0, 22.0);
            let clear_t = HitTarget::ClearSearch;
            LumeButton::paint_with_font(
                painter,
                clear_r,
                "清除",
                ButtonVariant::Secondary,
                true,
                ButtonState {
                    hovered: hovered_target == Some(&clear_t),
                    ..Default::default()
                },
                palette,
                10.5,
            );
            let clear_clipped = clear_r.intersect(nav_rect);
            if !clear_clipped.is_empty() {
                self.hits.push(HitBox {
                    rect: clear_clipped,
                    target: clear_t,
                });
            }

            let info_text = if matched.is_empty() {
                format!("未找到「{q}」")
            } else {
                format!("筛选「{q}」：{} 项", matched.len())
            };
            painter.draw_text(
                &info_text,
                Rect::new(
                    banner.x + 8.0,
                    banner.y,
                    (clear_r.x - banner.x - 12.0).max(30.0),
                    banner.h,
                ),
                TextStyle::new(11.0).with_ellipsis(true),
                palette.fg_secondary,
            );
            cursor_y += 38.0;
        }

        // Non-blank fallback: display all 13 entries when search yields 0 matches.
        let visible_entries: Vec<&'static SettingsNavEntry> = if matched.is_empty() {
            SETTINGS_NAV_ENTRIES.iter().collect()
        } else {
            matched.to_vec()
        };

        let list_vp = Rect::new(
            nav_rect.x + 6.0,
            cursor_y,
            (nav_rect.w - 12.0).max(40.0),
            (nav_rect.bottom() - cursor_y - 8.0).max(0.0),
        );
        self.last_nav_list_rect = list_vp;

        let total_nav_h = measure_nav_list_height(&visible_entries);
        self.nav_scroll.set_bounds(list_vp.h, total_nav_h);

        painter.push_clip(list_vp);
        let mut y = list_vp.y + 2.0 - self.nav_scroll.scroll_y;
        let row_w = (list_vp.w - 10.0).max(40.0);

        for (g_idx, &group) in SETTINGS_GROUPS.iter().enumerate() {
            let group_items: Vec<&'static SettingsNavEntry> = visible_entries
                .iter()
                .copied()
                .filter(|e| e.group == group)
                .collect();
            if group_items.is_empty() {
                continue;
            }
            if g_idx > 0 && y > list_vp.y - self.nav_scroll.scroll_y + 2.0 {
                y += 8.0;
            }
            let hdr_r = Rect::new(list_vp.x + 8.0, y, row_w - 8.0, 20.0);
            if hdr_r.overlaps(list_vp) {
                painter.draw_text(
                    group,
                    hdr_r,
                    TextStyle::new(10.8)
                        .with_weight(FontWeight::SemiBold)
                        .with_ellipsis(true),
                    palette.fg_muted,
                );
            }
            y += 22.0;

            for entry in group_items {
                let row_r = Rect::new(list_vp.x + 2.0, y, row_w, 33.0);
                if row_r.overlaps(list_vp) {
                    let active = entry.id == self.active_section;
                    let target = HitTarget::NavSection(entry.id);
                    let hovered = hovered_target == Some(&target);
                    if active {
                        let fill = if palette.is_light() {
                            Color::from_rgb(0x18, 0x19, 0x1D)
                        } else {
                            Color::from_rgb(0xEF, 0xEF, 0xF2)
                        };
                        painter.fill_rounded_rect(row_r, 9.0, fill);
                    } else if hovered {
                        painter.fill_rounded_rect(row_r, 9.0, palette.control_hover_bg);
                    }

                    let title_fg = if active {
                        if palette.is_light() {
                            Color::WHITE
                        } else {
                            Color::from_rgb(0x12, 0x13, 0x16)
                        }
                    } else if hovered {
                        palette.fg_primary
                    } else {
                        palette.fg_secondary
                    };

                    if entry.toggleable {
                        let on = is_section_enabled(entry.id, store);
                        let dot_col = if on {
                            if active && !palette.is_light() {
                                Color::from_rgb(0x15, 0x80, 0x3D)
                            } else {
                                palette.fg_success
                            }
                        } else if active && !palette.is_light() {
                            Color::from_rgba(18, 19, 22, 72)
                        } else {
                            Color::from_rgba(148, 154, 166, 92)
                        };
                        painter.fill_circle(row_r.right() - 12.0, row_r.center_y(), 3.5, dot_col);
                        painter.draw_text(
                            entry.title,
                            Rect::new(row_r.x + 10.0, row_r.y, (row_r.w - 30.0).max(20.0), row_r.h),
                            TextStyle::new(12.5)
                                .with_weight(if active {
                                    FontWeight::SemiBold
                                } else {
                                    FontWeight::Regular
                                })
                                .with_ellipsis(true),
                            title_fg,
                        );
                    } else {
                        let pill_text = section_text_badge(entry.id, store);
                        let pw = estimate_btn_width(&pill_text, 6.0, 36.0).min(74.0);
                        let pr = Rect::new(row_r.right() - pw - 6.0, row_r.center_y() - 9.0, pw, 18.0);
                        let pill_bg = if active {
                            if palette.is_light() {
                                Color::WHITE.with_alpha(0.18)
                            } else {
                                Color::from_rgba(18, 19, 22, 26)
                            }
                        } else if palette.is_light() {
                            Color::from_rgba(24, 25, 29, 14)
                        } else {
                            Color::WHITE.with_alpha(0.08)
                        };
                        painter.fill_rounded_rect(pr, 9.0, pill_bg);
                        painter.draw_text(
                            &pill_text,
                            pr,
                            TextStyle::new(10.0)
                                .with_weight(FontWeight::Medium)
                                .with_align(TextAlign::Center)
                                .with_ellipsis(true),
                            if active { title_fg } else { palette.fg_muted },
                        );
                        painter.draw_text(
                            entry.title,
                            Rect::new(row_r.x + 10.0, row_r.y, (pr.x - row_r.x - 14.0).max(20.0), row_r.h),
                            TextStyle::new(12.5)
                                .with_weight(if active {
                                    FontWeight::SemiBold
                                } else {
                                    FontWeight::Regular
                                })
                                .with_ellipsis(true),
                            title_fg,
                        );
                    }
                    let clipped = row_r.intersect(list_vp);
                    if !clipped.is_empty() {
                        self.hits.push(HitBox {
                            rect: clipped,
                            target,
                        });
                    }
                }
                y += 35.0;
            }
        }
        painter.pop_clip();
        self.nav_scroll.paint_scrollbar(painter, list_vp, palette);
    }

    fn paint_search_results(
        &mut self,
        painter: &mut FramePainter<'_>,
        detail_rect: Rect,
        palette: &ThemePalette,
        query: &str,
        matched: &[&'static SettingsNavEntry],
        hovered_target: Option<&HitTarget>,
    ) {
        let content_w = (detail_rect.w - 12.0).max(160.0);
        let card_h = 70.0;
        let header_h = 62.0;
        let total_h = 4.0 + header_h + 12.0 + (matched.len() as f32) * (card_h + 10.0) + 24.0;
        self.detail_scroll.set_bounds(detail_rect.h, total_h);

        painter.push_clip(detail_rect);
        let mut y = detail_rect.y + 4.0 - self.detail_scroll.scroll_y;

        let hdr = Rect::new(detail_rect.x, y, content_w, header_h);
        if hdr.overlaps(detail_rect) {
            painter.fill_rounded_rect(hdr, 14.0, palette.card_bg);
            painter.stroke_rounded_rect(hdr, 14.0, palette.card_rim, 1.0);
            painter.draw_text(
                &format!("搜索「{query}」的匹配设置（{} 项）", matched.len()),
                Rect::new(hdr.x + 18.0, hdr.y + 12.0, hdr.w - 120.0, 22.0),
                TextStyle::new(15.0)
                    .with_weight(FontWeight::SemiBold)
                    .with_ellipsis(true),
                palette.fg_primary,
            );
            painter.draw_text(
                "点击下方卡片直接进入对应设置页，或清除筛选返回当前目录。",
                Rect::new(hdr.x + 18.0, hdr.y + 36.0, hdr.w - 120.0, 18.0),
                TextStyle::new(11.8).with_ellipsis(true),
                palette.fg_muted,
            );
            let clear_r = Rect::new(hdr.right() - 88.0, hdr.center_y() - 14.0, 70.0, 28.0);
            let clear_t = HitTarget::ClearSearch;
            LumeButton::paint_with_font(
                painter,
                clear_r,
                "清除筛选",
                ButtonVariant::Secondary,
                false,
                ButtonState {
                    hovered: hovered_target == Some(&clear_t),
                    ..Default::default()
                },
                palette,
                11.8,
            );
            let clear_clipped = clear_r.intersect(detail_rect);
            if !clear_clipped.is_empty() {
                self.hits.push(HitBox {
                    rect: clear_clipped,
                    target: clear_t,
                });
            }
        }
        y += header_h + 12.0;

        for entry in matched {
            let cr = Rect::new(detail_rect.x, y, content_w, card_h);
            if cr.overlaps(detail_rect) {
                let target = HitTarget::SearchResult(entry.id);
                let hovered = hovered_target == Some(&target);
                let bg = if hovered {
                    palette.inner_card_bg
                } else {
                    palette.card_bg
                };
                painter.fill_rounded_rect(cr, 14.0, bg);
                painter.stroke_rounded_rect(
                    cr,
                    14.0,
                    if hovered {
                        palette.input_focus_border
                    } else {
                        palette.card_rim
                    },
                    1.0,
                );
                painter.draw_text(
                    entry.title,
                    Rect::new(cr.x + 18.0, cr.y + 13.0, cr.w - 140.0, 22.0),
                    TextStyle::new(14.0)
                        .with_weight(FontWeight::SemiBold)
                        .with_ellipsis(true),
                    palette.fg_primary,
                );
                painter.draw_text(
                    entry.subtitle,
                    Rect::new(cr.x + 18.0, cr.y + 38.0, cr.w - 140.0, 18.0),
                    TextStyle::new(12.0).with_ellipsis(true),
                    palette.fg_muted,
                );
                painter.draw_text(
                    "进入设置 →",
                    Rect::new(cr.right() - 116.0, cr.y, 98.0, cr.h),
                    TextStyle::new(12.5)
                        .with_weight(FontWeight::Medium)
                        .with_align(TextAlign::Trailing),
                    if hovered {
                        palette.fg_primary
                    } else {
                        palette.fg_secondary
                    },
                );
                let cr_clipped = cr.intersect(detail_rect);
                if !cr_clipped.is_empty() {
                    self.hits.push(HitBox {
                        rect: cr_clipped,
                        target,
                    });
                }
            }
            y += card_h + 10.0;
        }

        painter.pop_clip();
        self.detail_scroll
            .paint_scrollbar(painter, detail_rect, palette);
    }
}

// ---------------------------------------------------------------------------
// 4. Internal Helpers
// ---------------------------------------------------------------------------

fn compute_workspace_columns(bounds: Rect) -> (Rect, Rect) {
    let work_w = bounds.w.min(WORKSPACE_MAX_W);
    let work_x = bounds.x + (bounds.w - work_w) * 0.5;
    let nav_w = SIDEBAR_WIDTH.min((work_w * 0.34).max(180.0));
    let nav_rect = Rect::new(work_x, bounds.y, nav_w, bounds.h);
    let right_x = nav_rect.right() + COLUMN_GAP;
    let detail_w = (work_x + work_w - right_x).max(180.0).min(DETAIL_MAX_W);
    let detail_rect = Rect::new(right_x, bounds.y, detail_w, bounds.h);
    (nav_rect, detail_rect)
}

fn measure_nav_list_height(entries: &[&'static SettingsNavEntry]) -> f32 {
    let mut h = 4.0_f32;
    let mut groups_drawn = 0usize;
    for &group in &SETTINGS_GROUPS {
        let count = entries.iter().filter(|e| e.group == group).count();
        if count == 0 {
            continue;
        }
        if groups_drawn > 0 {
            h += 8.0;
        }
        h += 22.0 + (count as f32) * 35.0;
        groups_drawn += 1;
    }
    h + 10.0
}

fn section_text_badge(id: &str, store: &ConfigStore) -> String {
    match id {
        "global_skin" => describe_material_name(store.effective_global_skin()).to_string(),
        "widgets" => {
            let n = count_enabled_widgets(store);
            if n > 0 {
                format!("{n} 开")
            } else {
                "未开".to_string()
            }
        }
        "theme" => match ThemeMode::from_config_str(&store.get_str("PanelGlassMode", "lume_dark")) {
            ThemeMode::LumeLight => "浅色".to_string(),
            ThemeMode::LumeGlass => "深玻".to_string(),
            ThemeMode::LumeDark => "深空".to_string(),
        },
        _ => String::new(),
    }
}

fn fallback_section_spec(section: &str) -> SectionPageSpec {
    let entry = SETTINGS_NAV_ENTRIES
        .iter()
        .find(|e| e.id == section)
        .unwrap_or(&SETTINGS_NAV_ENTRIES[0]);
    SectionPageSpec {
        hero: HeroSpec {
            title: entry.title.to_string(),
            subtitle: entry.subtitle.to_string(),
            master_toggle: None,
            actions: Vec::new(),
        },
        conflict_banner: None,
        subtabs: None,
        cards: Vec::new(),
    }
}

// ---------------------------------------------------------------------------
// 5. Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn empty_store() -> ConfigStore {
        ConfigStore {
            path: PathBuf::from("test_settings_view_config.json"),
            root: serde_json::Map::new(),
        }
    }

    #[test]
    fn normalize_section_key_aliases_and_fallbacks() {
        assert_eq!(normalize_section_key(""), "global_skin");
        assert_eq!(normalize_section_key("skin"), "global_skin");
        assert_eq!(normalize_section_key("GLOBAL"), "global_skin");
        assert_eq!(normalize_section_key("beauty"), "taskbar");
        assert_eq!(normalize_section_key("quick"), "zones");
        assert_eq!(normalize_section_key("general"), "theme");
        assert_eq!(normalize_section_key("dock"), "dock");
        assert_eq!(normalize_section_key("autowatch"), "autowatch");
        assert_eq!(normalize_section_key("unknown_xyz"), "global_skin");
    }

    #[test]
    fn nav_entries_and_toggleable_module_count_exact() {
        assert_eq!(SETTINGS_NAV_ENTRIES.len(), 13);
        let mut store = empty_store();
        // Default enabled toggleables: topbar(true), zones(true), clipboard(true), quicksearch(true) = 4
        let (enabled, total) = count_toggleable_modules(&store);
        assert_eq!(total, 10);
        assert_eq!(enabled, 4);

        store.set_bool(("TaskbarBeauty", "Enabled"), true);
        store.set_bool(("Dock", "Enabled"), true);
        store.set_bool(("AutoWatch", "Enabled"), true);
        let (enabled2, total2) = count_toggleable_modules(&store);
        assert_eq!(total2, 10);
        assert_eq!(enabled2, 7);
    }

    #[test]
    fn search_matching_and_non_blank_fallback() {
        let m1 = matched_nav_entries("everything");
        assert_eq!(m1.len(), 1);
        assert_eq!(m1[0].id, "quicksearch");

        let m2 = matched_nav_entries("倒影");
        assert!(m2.iter().any(|e| e.id == "dock"));
        assert!(m2.iter().any(|e| e.id == "topbar"));

        let none = matched_nav_entries("zzz_no_such_setting_999");
        assert!(none.is_empty());
        // Non-blank fallback rule used by sidebar: when matched is empty, all 13 entries remain visible.
        let fallback_count = if none.is_empty() {
            SETTINGS_NAV_ENTRIES.len()
        } else {
            none.len()
        };
        assert_eq!(fallback_count, 13);
    }

    #[test]
    fn apply_global_skin_sync_all_vs_preserve_reflection() {
        let mut store = empty_store();
        store.set_str(("Dock", "Style"), "reflection");
        store.set_bool(("Dock", "ShowReflection"), true);
        store.set_str(("TopSystemBar", "Style"), "reflection");
        store.set_bool(("TopSystemBar", "ShowReflection"), true);
        store.set_i32(("Dock", "BottomMarginPx"), 22);

        // sync_all = false preserves Dock/TopSystemBar "reflection"
        apply_global_skin(&mut store, "aurora", false);
        assert_eq!(store.get_str("GlobalSkin", ""), "aurora");
        assert_eq!(store.get_str("ZoneFrameStyle", ""), "aurora");
        assert_eq!(store.get_str(("Widgets", "MaterialStyle"), ""), "aurora");
        assert_eq!(store.get_str(("RadialMenu", "MaterialStyle"), ""), "aurora");
        assert_eq!(store.get_str(("DynamicIsland", "Skin"), ""), "aurora");
        assert_eq!(store.get_str(("ClipboardHistory", "MaterialStyle"), ""), "aurora");
        assert_eq!(store.get_str(("QuickSearch", "MaterialStyle"), ""), "aurora");
        assert_eq!(store.get_str(("Dock", "Style"), ""), "reflection");
        assert!(store.get_bool(("Dock", "ShowReflection"), false));
        assert_eq!(store.get_str(("TopSystemBar", "Style"), ""), "reflection");
        assert!(store.get_bool(("TopSystemBar", "ShowReflection"), false));
        assert_eq!(store.get_i32(("Dock", "BottomMarginPx"), 0), 22);

        // sync_all = true updates all 9 keys and turns off ShowReflection
        apply_global_skin(&mut store, "obsidian", true);
        assert_eq!(store.get_str("GlobalSkin", ""), "obsidian");
        assert_eq!(store.get_str(("Dock", "Style"), ""), "obsidian");
        assert!(!store.get_bool(("Dock", "ShowReflection"), true));
        assert_eq!(store.get_str(("TopSystemBar", "Style"), ""), "obsidian");
        assert!(!store.get_bool(("TopSystemBar", "ShowReflection"), true));
        assert_eq!(store.get_i32(("Dock", "BottomMarginPx"), 0), 22);
    }

    #[test]
    fn count_enabled_widgets_and_material_names() {
        let mut store = empty_store();
        assert_eq!(count_enabled_widgets(&store), 0);
        store.set_bool(("Widgets", "ClockEnabled"), true);
        store.set_bool(("Widgets", "WeatherEnabled"), true);
        store.set_bool(("Organizer", "Enabled"), true);
        assert_eq!(count_enabled_widgets(&store), 3);

        assert_eq!(describe_material_name("liquid"), "液态玻璃");
        assert_eq!(describe_material_name("aurora"), "极光冰晶");
        assert_eq!(describe_material_name("crystal"), "清透水晶");
        assert_eq!(describe_material_name("obsidian"), "黑曜石");
        assert_eq!(describe_material_name("frosted"), "柔雾磨砂");
        assert_eq!(describe_material_name("minimal"), "极简轻框");
        assert_eq!(describe_material_name("hairline"), "极细光边");
        assert_eq!(describe_material_name("hud"), "战术 HUD");
    }

    fn temp_store(name: &str) -> ConfigStore {
        let path = std::env::temp_dir().join(format!(
            "deskpilot_console_{name}_{}.json",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        ConfigStore {
            path,
            root: serde_json::Map::new(),
        }
    }

    #[test]
    fn all_13_sections_and_subtabs_build_non_empty_pages() {
        let store = empty_store();
        let mut view = SettingsView::new(&store);
        let section_ids = [
            "global_skin",
            "taskbar",
            "dock",
            "topbar",
            "island",
            "zones",
            "quickhide",
            "radial",
            "clipboard",
            "quicksearch",
            "widgets",
            "theme",
            "autowatch",
        ];
        assert_eq!(section_ids.len(), 13);

        for &id in &section_ids {
            view.set_section(id);
            let page = view.build_active_page(&store, &[]);
            assert!(
                !page.hero.title.trim().is_empty(),
                "section `{id}` missing hero title"
            );
            assert!(
                !page.cards.is_empty(),
                "section `{id}` built empty cards"
            );
            assert!(
                measure_page_height(&page, 760.0) > 120.0,
                "section `{id}` measured degenerate height"
            );
        }

        // Dock subtabs: layout / motion / items
        view.set_section("dock");
        for &sub in &["layout", "motion", "items"] {
            view.dock_subtab = sub;
            let page = view.build_active_page(&store, &[]);
            assert!(
                !page.cards.is_empty(),
                "dock subtab `{sub}` built empty cards"
            );
        }

        // TopBar subtabs: layout / motion
        view.set_section("topbar");
        for &sub in &["layout", "motion"] {
            view.topbar_subtab = sub;
            let page = view.build_active_page(&store, &[]);
            assert!(
                !page.cards.is_empty(),
                "topbar subtab `{sub}` built empty cards"
            );
        }
    }

    #[test]
    fn widgets_live_spatial_slider_and_bento_reset_emit_ipc_and_persist_defaults() {
        let mut store = temp_store("widgets_spatial");
        store.set_f64("SpatialFoldMaxAngle", 18.0);
        store.set_i32("BentoIconSize", 48);
        store.set_i32("BentoCardCornerRadius", 6);
        store.set_bool("SpatialFoldEnabled", false);

        let mut view = SettingsView::new(&store);
        view.set_section("widgets");

        // Live spatial slider drag emits IpcLiveSpatial and updates store
        let live_actions = view.dispatch_section_event(
            SectionEvent::SliderLive {
                id: "spatial_max_angle",
                value: 14.0,
            },
            &mut store,
            &[],
        );
        assert!(live_actions.contains(&SettingsAction::IpcLiveSpatial(
            "max_angle",
            String::new(),
            14.0,
        )));
        assert!((store.get_f64("SpatialFoldMaxAngle", 0.0) - 14.0).abs() < 1e-6);

        // Bento reset default restores all 14 defaults, emits IpcLiveSpatial batch, and persists to disk
        let reset_actions = view.dispatch_section_event(
            SectionEvent::Action("bento_reset_appearance"),
            &mut store,
            &[],
        );
        let spatial_ipc_count = reset_actions
            .iter()
            .filter(|a| matches!(a, SettingsAction::IpcLiveSpatial(_, _, _)))
            .count();
        assert_eq!(spatial_ipc_count, 14);
        assert!(reset_actions.contains(&SettingsAction::IpcLiveSpatial(
            "fold_mode",
            "adaptive".to_string(),
            0.0,
        )));
        assert!(reset_actions.contains(&SettingsAction::IpcSyncBeauty));
        assert!(reset_actions.contains(&SettingsAction::IpcSyncZones));
        assert!(store.get_bool("SpatialFoldEnabled", false));
        assert!((store.get_f64("SpatialFoldMaxAngle", 0.0) - 10.0).abs() < 1e-6);
        assert_eq!(store.get_i32("BentoIconSize", 0), 34);
        assert_eq!(store.get_i32("BentoCardCornerRadius", 0), 18);
        assert!(store.path.exists());
        let _ = std::fs::remove_file(&store.path);
    }

    #[test]
    fn search_filter_shows_results_when_active_section_excluded_and_click_switches() {
        let mut store = empty_store();
        let mut view = SettingsView::new(&store);
        assert_eq!(view.active_section, "global_skin");
        assert!(!view.shows_search_results());

        // Query matches `quicksearch`, NOT `global_skin` -> search results view activates
        view.set_search_query("everything");
        assert!(view.shows_search_results());

        // Simulate a rendered SearchResult hit card and click it
        let card_rect = Rect::new(300.0, 120.0, 520.0, 70.0);
        view.hits.push(HitBox {
            rect: card_rect,
            target: HitTarget::SearchResult("quicksearch"),
        });
        let (dirty, actions) = view.on_pointer_down(
            card_rect.center_x(),
            card_rect.center_y(),
            &mut store,
            &[],
        );
        assert!(dirty);
        assert!(actions.is_empty());
        assert_eq!(view.active_section, "quicksearch");
        // Now active section matches the query -> normal detail page shows instead of search results
        assert!(!view.shows_search_results());
    }

    #[test]
    fn global_skin_choice_card_click_updates_ssot_and_rebuilds_active_selection() {
        let mut store = temp_store("global_skin_click_e2e");
        store.set_str("GlobalSkin", "liquid");
        store.set_str("ZoneFrameStyle", "liquid");
        store.set_str(("Widgets", "MaterialStyle"), "liquid");

        let mut view = SettingsView::new(&store);
        assert_eq!(view.active_section, "global_skin");

        let initial_page = view.build_active_page(&store, &[]);
        let initial_choice = initial_page
            .cards
            .iter()
            .flat_map(|c| c.items.iter())
            .find_map(|item| match item {
                ui::SettingItem::ChoiceGrid {
                    id: "global_skin_choice",
                    cards,
                    active,
                    ..
                } => Some((cards.clone(), active.clone())),
                _ => None,
            })
            .expect("global_skin_choice grid must exist");
        assert_eq!(initial_choice.0.len(), 6);
        assert_eq!(initial_choice.1, "liquid");

        let bounds = Rect::new(0.0, 0.0, 1120.0, 720.0);
        let (nav_rect, detail_rect) = compute_workspace_columns(bounds);
        view.last_bounds = bounds;
        view.last_nav_rect = nav_rect;
        view.last_nav_list_rect = Rect::new(nav_rect.x + 6.0, nav_rect.y + 44.0, nav_rect.w - 12.0, nav_rect.h - 52.0);
        view.last_detail_rect = detail_rect;

        // Register hitboxes for the 6 global skin choice cards inside detail_rect
        // plus one scrolled-off hidden card above detail_rect that must be clipped out.
        let hidden_rect = Rect::new(detail_rect.x + 18.0, detail_rect.y - 80.0, 220.0, 74.0);
        assert!(hidden_rect.intersect(detail_rect).is_empty());

        let aurora_rect = Rect::new(detail_rect.x + 18.0, detail_rect.y + 180.0, 220.0, 74.0);
        let liquid_rect = Rect::new(detail_rect.x + 248.0, detail_rect.y + 180.0, 220.0, 74.0);
        view.hits.push(HitBox {
            rect: aurora_rect.intersect(detail_rect),
            target: HitTarget::ChoiceCard {
                id: "global_skin_choice",
                key: "aurora",
            },
        });
        view.hits.push(HitBox {
            rect: liquid_rect.intersect(detail_rect),
            target: HitTarget::ChoiceCard {
                id: "global_skin_choice",
                key: "liquid",
            },
        });
        view.hovered_hit = Some(0);

        // Clicking outside detail_rect must not trigger detail hits
        let (outside_dirty, outside_actions) =
            view.on_pointer_down(nav_rect.center_x(), nav_rect.center_y(), &mut store, &[]);
        assert!(!outside_dirty);
        assert!(outside_actions.is_empty());
        assert_eq!(store.effective_global_skin(), "liquid");

        // Click the `aurora` ChoiceCard inside detail_rect
        let (dirty, actions) = view.on_pointer_down(
            aurora_rect.center_x(),
            aurora_rect.center_y(),
            &mut store,
            &[],
        );
        assert!(dirty);
        assert!(view.hovered_hit.is_none());
        assert!(actions.contains(&SettingsAction::IpcSyncBeauty));
        assert!(actions.contains(&SettingsAction::IpcSyncZones));
        assert!(actions.contains(&SettingsAction::IpcRefreshGlass));
        assert_eq!(store.effective_global_skin(), "aurora");
        assert_eq!(store.get_str("GlobalSkin", ""), "aurora");
        assert_eq!(store.get_str("ZoneFrameStyle", ""), "aurora");
        assert_eq!(store.get_str(("Widgets", "MaterialStyle"), ""), "aurora");

        // Rebuilding ChoiceGrid immediately reflects active == "aurora"
        let updated_page = view.build_active_page(&store, &[]);
        let updated_active = updated_page
            .cards
            .iter()
            .flat_map(|c| c.items.iter())
            .find_map(|item| match item {
                ui::SettingItem::ChoiceGrid {
                    id: "global_skin_choice",
                    active,
                    ..
                } => Some(active.clone()),
                _ => None,
            })
            .expect("global_skin_choice grid must exist after click");
        assert_eq!(updated_active, "aurora");
        assert_eq!(section_text_badge("global_skin", &store), "极光冰晶");

        let _ = std::fs::remove_file(&store.path);
    }
}
