//! Module 3: Desktop Beauty Center (`ConsoleTab::Beauty`).
//!
//! 1:1 Pure-Rust implementation of the DeskPilot Desktop Beauty Center with:
//! - Strict Monochrome Obsidian aesthetic (zero saturated blue/teal/purple/red slabs).
//! - `Catalog` sub-page: Top Global Optical Skin Strip (5 actions) + 4×2 responsive Beauty Feature Catalog.
//! - `Widgets` sub-page: Back Header + AI Studio Banner + Custom AI Widgets (`manifest.json` + `logic.js` + lossless `meta.json`) + 4×3 Built-in 12 Widgets Matrix.
//! - Live case-insensitive search filtering with inline empty-state clear button.
//! - Deterministic RAII rendering, `ScrollView` inertial damping, and 0% idle CPU.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde_json::{Map, Value, json};
use windows::Win32::Storage::FileSystem::{
    MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
};
use windows::core::PCWSTR;

use crate::config_store::{ConfigStore, normalize_global_skin};
use crate::layout::{ConsoleTab, Rect};
use crate::renderer::{FontWeight, FramePainter, TextAlign, TextStyle, VerticalAlign};
use crate::settings_view::{
    apply_global_skin, count_enabled_widgets, describe_material_name, normalize_section_key,
};
use crate::shell::ShellCursor;
use crate::theme::{Color, ThemePalette};
use crate::widgets::{ButtonState, ButtonVariant, LumeButton, LumeSwitch, ScrollView, ToastKind};

// ---------------------------------------------------------------------------
// 1. Public Types & Canonical Specs
// ---------------------------------------------------------------------------

/// Active sub-page inside the Desktop Beauty Center.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BeautySubPage {
    #[default]
    Catalog,
    Widgets,
}

/// Side-effect actions emitted by [`BeautyView`] back to [`crate::shell::ConsoleShell`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BeautyAction {
    None,
    OpenSettingsSection(&'static str),
    NavigateTab(ConsoleTab),
    IpcSyncBeauty,
    IpcSyncZones,
    IpcRefreshGlass,
    IpcRefreshTray,
    IpcTriggerLaunchpad,
    RequestRefreshRuntimeStatus,
    ClearSearchQuery,
    ShowToast(String, ToastKind),
    SetStatus(String),
}

/// Discovered custom QuickJS widget package from `%APPDATA%\DeskPilot\custom-widgets\`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomWidgetCard {
    pub id: String,
    pub name: String,
    pub description: String,
    pub enabled: bool,
    pub dir: PathBuf,
}

const RETIRED_CUSTOM_WIDGET_IDS: [&str; 5] = [
    "tpl_focus_pulse",
    "tpl_system_radar",
    "tpl_year_milestone",
    "tpl_habit_tracker",
    "tpl_zen_quote",
];

#[derive(Debug, Clone, Copy)]
struct SkinButtonSpec {
    skin: &'static str,
    label: &'static str,
    sync_all: bool,
}

const SKIN_BUTTONS: [SkinButtonSpec; 5] = [
    SkinButtonSpec {
        skin: "liquid",
        label: "真·液态玻璃",
        sync_all: false,
    },
    SkinButtonSpec {
        skin: "aurora",
        label: "极光冰晶",
        sync_all: false,
    },
    SkinButtonSpec {
        skin: "obsidian",
        label: "深空黑曜",
        sync_all: false,
    },
    SkinButtonSpec {
        skin: "crystal",
        label: "纯透水晶",
        sync_all: false,
    },
    SkinButtonSpec {
        skin: "",
        label: "全站含 Dock 同步当前皮肤",
        sync_all: true,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CatalogCardKind {
    Toggle {
        section: &'static str,
        key: &'static str,
        default_val: bool,
        dock_auto_style: bool,
        refresh_runtime: bool,
    },
    LaunchLaunchpad,
    OpenWidgetsSubpage,
}

#[derive(Debug, Clone, Copy)]
struct CatalogCardSpec {
    id: &'static str,
    glyph: &'static str,
    title: &'static str,
    subtitle: &'static str,
    settings_section: Option<&'static str>,
    kind: CatalogCardKind,
}

/// Exact 8 cards of the 4×2 Beauty Feature Catalog in canonical display order.
const CATALOG_CARDS: [CatalogCardSpec; 8] = [
    CatalogCardSpec {
        id: "cat_taskbar",
        glyph: "▬",
        title: "任务栏美化",
        subtitle: "透明/毛玻璃背景、图标居中与自动隐藏接管",
        settings_section: Some("taskbar"),
        kind: CatalogCardKind::Toggle {
            section: "TaskbarBeauty",
            key: "Enabled",
            default_val: false,
            dock_auto_style: false,
            refresh_runtime: false,
        },
    },
    CatalogCardSpec {
        id: "cat_dock",
        glyph: "▭",
        title: "Dock 栏美化",
        subtitle: "底部悬浮 Dock、波浪放大、镜面倒影与快捷固定",
        settings_section: Some("dock"),
        kind: CatalogCardKind::Toggle {
            section: "Dock",
            key: "Enabled",
            default_val: false,
            dock_auto_style: true,
            refresh_runtime: false,
        },
    },
    CatalogCardSpec {
        id: "cat_topbar",
        glyph: "▔",
        title: "顶部系统条",
        subtitle: "系统原生小图标胶囊条、隐藏桌面大图标与动效",
        settings_section: Some("topbar"),
        kind: CatalogCardKind::Toggle {
            section: "TopSystemBar",
            key: "Enabled",
            default_val: true,
            dock_auto_style: false,
            refresh_runtime: false,
        },
    },
    CatalogCardSpec {
        id: "cat_island",
        glyph: "⬭",
        title: "顶部灵动岛",
        subtitle: "状态与媒体悬浮胶囊、实时音频与光学皮肤",
        settings_section: Some("island"),
        kind: CatalogCardKind::Toggle {
            section: "DynamicIsland",
            key: "Enabled",
            default_val: false,
            dock_auto_style: false,
            refresh_runtime: false,
        },
    },
    CatalogCardSpec {
        id: "cat_quickhide",
        glyph: "◌",
        title: "图标隐藏",
        subtitle: "双击桌面空白处显隐与桌面空闲自动隐藏图标",
        settings_section: Some("quickhide"),
        kind: CatalogCardKind::Toggle {
            section: "QuickHide",
            key: "Enabled",
            default_val: false,
            dock_auto_style: false,
            refresh_runtime: false,
        },
    },
    CatalogCardSpec {
        id: "cat_radial",
        glyph: "◎",
        title: "液态轮盘",
        subtitle: "光标径向快捷菜单",
        settings_section: Some("radial"),
        kind: CatalogCardKind::Toggle {
            section: "RadialMenu",
            key: "Enabled",
            default_val: false,
            dock_auto_style: false,
            refresh_runtime: true,
        },
    },
    CatalogCardSpec {
        id: "cat_launchpad",
        glyph: "⊞",
        title: "桌面启动台",
        subtitle: "全屏网格应用启动器，一键呼出与快速启动",
        settings_section: None,
        kind: CatalogCardKind::LaunchLaunchpad,
    },
    CatalogCardSpec {
        id: "cat_widgets",
        glyph: "◫",
        title: "桌面组件",
        subtitle: "内置 12 款桌面组件与 AI 自建小工具",
        settings_section: Some("widgets"),
        kind: CatalogCardKind::OpenWidgetsSubpage,
    },
];

#[derive(Debug, Clone, Copy)]
struct BuiltinWidgetSpec {
    id: &'static str,
    glyph: &'static str,
    title: &'static str,
    subtitle: &'static str,
    config_section: &'static str,
    config_key: &'static str,
    settings_section: &'static str,
}

/// Exact 12 built-in desktop widgets in canonical 4×3 order.
const BUILTIN_WIDGETS: [BuiltinWidgetSpec; 12] = [
    BuiltinWidgetSpec {
        id: "w_clock",
        glyph: "◷",
        title: "时间",
        subtitle: "极简数字时钟与秒针动效",
        config_section: "Widgets",
        config_key: "ClockEnabled",
        settings_section: "widgets",
    },
    BuiltinWidgetSpec {
        id: "w_calendar",
        glyph: "▦",
        title: "日历",
        subtitle: "月历视图与日程日期高亮",
        config_section: "Widgets",
        config_key: "CalendarEnabled",
        settings_section: "widgets",
    },
    BuiltinWidgetSpec {
        id: "w_weather",
        glyph: "☁",
        title: "天气",
        subtitle: "实时城市温度与气象状态",
        config_section: "Widgets",
        config_key: "WeatherEnabled",
        settings_section: "widgets",
    },
    BuiltinWidgetSpec {
        id: "w_todo",
        glyph: "☑",
        title: "待办清单",
        subtitle: "桌面随手记录与勾选完成",
        config_section: "Widgets",
        config_key: "TodoEnabled",
        settings_section: "widgets",
    },
    BuiltinWidgetSpec {
        id: "w_almanac",
        glyph: "◈",
        title: "黄历",
        subtitle: "农历节气与每日宜忌参考",
        config_section: "Widgets",
        config_key: "AlmanacEnabled",
        settings_section: "widgets",
    },
    BuiltinWidgetSpec {
        id: "w_perf",
        glyph: "▤",
        title: "性能",
        subtitle: "CPU 与内存占用实时监测",
        config_section: "Widgets",
        config_key: "PerfEnabled",
        settings_section: "widgets",
    },
    BuiltinWidgetSpec {
        id: "w_media",
        glyph: "♪",
        title: "桌面音乐",
        subtitle: "系统媒体封面与切歌控制",
        config_section: "Widgets",
        config_key: "MediaEnabled",
        settings_section: "widgets",
    },
    BuiltinWidgetSpec {
        id: "w_spectrum",
        glyph: "ılı",
        title: "音频频谱",
        subtitle: "系统音频实时律动柱状频谱",
        config_section: "Widgets",
        config_key: "SpectrumEnabled",
        settings_section: "widgets",
    },
    BuiltinWidgetSpec {
        id: "w_pomodoro",
        glyph: "◔",
        title: "番茄钟",
        subtitle: "专注计时与定时休息提醒",
        config_section: "Widgets",
        config_key: "PomodoroEnabled",
        settings_section: "widgets",
    },
    BuiltinWidgetSpec {
        id: "w_photo",
        glyph: "◧",
        title: "时光",
        subtitle: "本地精选照片轮播画框",
        config_section: "Widgets",
        config_key: "PhotoEnabled",
        settings_section: "widgets",
    },
    BuiltinWidgetSpec {
        id: "w_countdown",
        glyph: "⧖",
        title: "倒数日",
        subtitle: "重要纪念与目标日期倒计",
        config_section: "Widgets",
        config_key: "CountdownEnabled",
        settings_section: "widgets",
    },
    BuiltinWidgetSpec {
        id: "w_organizer",
        glyph: "❐",
        title: "图标收纳",
        subtitle: "桌面快捷收纳盒与分区折叠",
        config_section: "Organizer",
        config_key: "Enabled",
        settings_section: "zones",
    },
];

// ---------------------------------------------------------------------------
// 2. Custom AI Widgets Scanner & Lossless Atomic `meta.json` Writer
// ---------------------------------------------------------------------------

/// Resolves the default custom widgets root directory:
/// `%APPDATA%\DeskPilot\custom-widgets\` with fallback to `<exe_dir>\data\custom-widgets\`.
fn default_custom_widgets_dir() -> PathBuf {
    if let Ok(appdata) = std::env::var("APPDATA") {
        let trimmed = appdata.trim();
        if !trimmed.is_empty() {
            let candidate = PathBuf::from(trimmed)
                .join("DeskPilot")
                .join("custom-widgets");
            if candidate.is_dir() {
                return candidate;
            }
            if let Ok(exe) = std::env::current_exe() {
                if let Some(exe_dir) = exe.parent() {
                    let fallback = exe_dir.join("data").join("custom-widgets");
                    if fallback.is_dir() {
                        return fallback;
                    }
                }
            }
            return candidate;
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            return exe_dir.join("data").join("custom-widgets");
        }
    }
    PathBuf::from("data").join("custom-widgets")
}

#[inline]
fn is_retired_custom_widget_id(id: &str) -> bool {
    let trimmed = id.trim();
    RETIRED_CUSTOM_WIDGET_IDS
        .iter()
        .any(|retired| trimmed.eq_ignore_ascii_case(retired))
}

fn read_json_object(path: &Path) -> Option<Map<String, Value>> {
    let raw = fs::read_to_string(path).ok()?;
    let trimmed = raw.trim_start_matches('\u{FEFF}').trim();
    if trimmed.is_empty() {
        return None;
    }
    match serde_json::from_str::<Value>(trimmed).ok()? {
        Value::Object(map) => Some(map),
        _ => None,
    }
}

fn json_str_any<'a>(map: &'a Map<String, Value>, keys: &[&str]) -> Option<&'a str> {
    for &key in keys {
        if let Some(s) = map.get(key).and_then(Value::as_str) {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                return Some(trimmed);
            }
        }
    }
    None
}

fn json_bool_any(map: &Map<String, Value>, keys: &[&str]) -> Option<bool> {
    for &key in keys {
        if let Some(v) = map.get(key) {
            match v {
                Value::Bool(b) => return Some(*b),
                Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
                    "true" | "1" | "yes" => return Some(true),
                    "false" | "0" | "no" => return Some(false),
                    _ => {}
                },
                _ => {}
            }
        }
    }
    None
}

/// Scans the default custom AI widgets directory (`%APPDATA%\DeskPilot\custom-widgets\`,
/// fallback `<exe_dir>\data\custom-widgets\`).
pub fn scan_custom_widgets() -> Vec<CustomWidgetCard> {
    let root = default_custom_widgets_dir();
    scan_custom_widgets_in(&root)
}

/// Scans `root` for valid custom QuickJS widget directories (`manifest.json` + `logic.js`),
/// ignoring retired template IDs and sorting by `manifest.json` modified timestamp descending.
pub fn scan_custom_widgets_in(root: &Path) -> Vec<CustomWidgetCard> {
    let Ok(read_dir) = fs::read_dir(root) else {
        return Vec::new();
    };

    let mut discovered: Vec<(SystemTime, CustomWidgetCard)> = Vec::new();

    for entry in read_dir.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let folder_name = dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .trim()
            .to_string();
        if is_retired_custom_widget_id(&folder_name) {
            continue;
        }

        let manifest_path = dir.join("manifest.json");
        let logic_path = dir.join("logic.js");
        if !manifest_path.is_file() || !logic_path.is_file() {
            continue;
        }

        let Some(manifest) = read_json_object(&manifest_path) else {
            continue;
        };

        let id = json_str_any(&manifest, &["id", "Id"])
            .map(ToString::to_string)
            .unwrap_or_else(|| folder_name.clone());
        if id.is_empty() || is_retired_custom_widget_id(&id) {
            continue;
        }

        let name = json_str_any(&manifest, &["name", "Name"])
            .map(ToString::to_string)
            .unwrap_or_else(|| id.clone());
        let description = json_str_any(&manifest, &["description", "Description"])
            .map(ToString::to_string)
            .unwrap_or_default();

        let meta_path = dir.join("meta.json");
        let enabled = read_json_object(&meta_path)
            .and_then(|meta| json_bool_any(&meta, &["Enabled", "enabled"]))
            .unwrap_or(false);

        let modified = fs::metadata(&manifest_path)
            .and_then(|m| m.modified())
            .unwrap_or(SystemTime::UNIX_EPOCH);

        discovered.push((
            modified,
            CustomWidgetCard {
                id,
                name,
                description,
                enabled,
                dir,
            },
        ));
    }

    discovered.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.id.cmp(&b.1.id)));
    discovered.into_iter().map(|(_, card)| card).collect()
}

/// Losslessly updates `"Enabled"` inside `<dir>\meta.json` and writes atomically (`.tmp` + replace).
pub fn set_custom_widget_enabled(dir: &Path, enabled: bool) -> Result<(), String> {
    if !dir.as_os_str().is_empty() {
        fs::create_dir_all(dir)
            .map_err(|e| format!("无法创建组件目录 {}: {e}", dir.display()))?;
    }

    let meta_path = dir.join("meta.json");
    let mut map = read_json_object(&meta_path).unwrap_or_else(|| {
        let mut defaults = Map::new();
        defaults.insert("Enabled".to_string(), Value::Bool(enabled));
        defaults.insert("PosX".to_string(), json!(-1));
        defaults.insert("PosY".to_string(), json!(-1));
        defaults.insert("GrantNetwork".to_string(), Value::Bool(false));
        defaults.insert("GrantSystemStats".to_string(), Value::Bool(false));
        defaults.insert("GrantClipboardRead".to_string(), Value::Bool(false));
        defaults.insert("StorageJson".to_string(), Value::String("{}".to_string()));
        defaults
    });
    map.insert("Enabled".to_string(), Value::Bool(enabled));

    let payload = serde_json::to_string_pretty(&Value::Object(map))
        .map_err(|e| format!("序列化 meta.json 失败: {e}"))?;

    let tmp_path = append_path_suffix(&meta_path, ".tmp");
    fs::write(&tmp_path, payload.as_bytes())
        .map_err(|e| format!("写入临时文件 {} 失败: {e}", tmp_path.display()))?;

    if let Err(win_err) = atomic_replace_windows(&tmp_path, &meta_path) {
        if let Err(copy_err) = fs::copy(&tmp_path, &meta_path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(format!(
                "替换 {} 失败: {win_err}; 回退复制失败: {copy_err}",
                meta_path.display()
            ));
        }
        let _ = fs::remove_file(&tmp_path);
    }

    Ok(())
}

fn append_path_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut os = OsString::from(path.as_os_str());
    os.push(suffix);
    PathBuf::from(os)
}

fn atomic_replace_windows(src_tmp: &Path, dst: &Path) -> Result<(), String> {
    let src_w: Vec<u16> = src_tmp
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let dst_w: Vec<u16> = dst
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        MoveFileExW(
            PCWSTR(src_w.as_ptr()),
            PCWSTR(dst_w.as_ptr()),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    }
    .map_err(|e| format!("MoveFileExW failed: {e}"))
}

// ---------------------------------------------------------------------------
// 3. Internal Hitbox & Layout Geometry Structures
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
enum HitTarget {
    SkinButton {
        skin: &'static str,
        sync_all: bool,
    },
    CatalogCard(usize),
    CatalogSettings(&'static str),
    BackToCatalog,
    OpenWidgetsSettings,
    OpenWidgetStudio,
    CustomWidgetCard(usize),
    CustomWidgetSettings,
    BuiltinWidgetCard(usize),
    BuiltinWidgetSettings(&'static str),
    ClearSearch,
}

#[derive(Debug, Clone)]
struct HitBox {
    rect: Rect,
    target: HitTarget,
}

#[derive(Debug, Clone)]
struct SkinButtonLayout {
    rect: Rect,
    spec: SkinButtonSpec,
    active: bool,
    hit_idx: usize,
}

#[derive(Debug, Clone)]
struct CatalogCardLayout {
    rect: Rect,
    spec_idx: usize,
    title: String,
    subtitle: String,
    enabled: Option<bool>,
    settings_rect: Option<Rect>,
    settings_hit_idx: Option<usize>,
    action_pill_rect: Option<Rect>,
    action_pill_label: Option<&'static str>,
    card_hit_idx: usize,
}

#[derive(Debug, Clone)]
struct WidgetCardLayout {
    rect: Rect,
    switch_key: String,
    glyph: &'static str,
    title: String,
    subtitle: String,
    enabled: bool,
    settings_rect: Rect,
    settings_hit_idx: usize,
    card_hit_idx: usize,
}

#[derive(Debug, Clone)]
enum PageLayout {
    Catalog {
        skin_card_rect: Rect,
        skin_label_rect: Rect,
        skin_buttons: Vec<SkinButtonLayout>,
        cards: Vec<CatalogCardLayout>,
        empty_card: Option<(Rect, Rect, usize)>,
        content_height: f32,
    },
    Widgets {
        back_btn_rect: Rect,
        back_hit_idx: usize,
        title_rect: Rect,
        right_settings_rect: Rect,
        right_settings_hit_idx: usize,
        banner_rect: Rect,
        banner_text_rect: Rect,
        banner_btn_rect: Rect,
        banner_btn_hit_idx: usize,
        custom_header: Option<(Rect, String)>,
        custom_cards: Vec<WidgetCardLayout>,
        builtin_header: Option<Rect>,
        builtin_cards: Vec<WidgetCardLayout>,
        empty_card: Option<(Rect, Rect, usize)>,
        content_height: f32,
    },
}

// ---------------------------------------------------------------------------
// 4. BeautyView Controller & Renderer
// ---------------------------------------------------------------------------

const SCROLLBAR_PAD: f32 = 12.0;
const CARD_GAP: f32 = 12.0;
const CATALOG_CARD_H: f32 = 148.0;
const WIDGET_CARD_H: f32 = 132.0;
const CARD_RADIUS: f32 = 16.0;
const STRIP_RADIUS: f32 = 14.0;
const PAGE_PAD_BOTTOM: f32 = 24.0;

/// Stateful controller & Direct2D renderer for Tab 4 (`ConsoleTab::Beauty`).
#[derive(Debug, Clone)]
pub struct BeautyView {
    pub subpage: BeautySubPage,
    pub search_query: String,
    pub scroll: ScrollView,
    pub custom_widgets: Vec<CustomWidgetCard>,
    pub radial_registered: Option<bool>,
    hits: Vec<HitBox>,
    hovered_hit: Option<usize>,
    last_bounds: Rect,
    switches: HashMap<String, LumeSwitch>,
}

impl Default for BeautyView {
    fn default() -> Self {
        Self::new()
    }
}

impl BeautyView {
    pub fn new() -> Self {
        Self {
            subpage: BeautySubPage::Catalog,
            search_query: String::new(),
            scroll: ScrollView::new(),
            custom_widgets: Vec::new(),
            radial_registered: None,
            hits: Vec::new(),
            hovered_hit: None,
            last_bounds: Rect::ZERO,
            switches: HashMap::new(),
        }
    }

    pub fn set_subpage(&mut self, page: BeautySubPage) {
        if self.subpage != page {
            self.subpage = page;
            self.scroll.jump_to(0.0);
            self.hovered_hit = None;
            self.hits.clear();
        }
    }

    pub fn set_search_query(&mut self, q: &str) {
        if self.search_query != q {
            self.search_query = q.to_string();
            self.scroll.jump_to(0.0);
            self.hovered_hit = None;
        }
    }

    pub fn set_radial_registered(&mut self, reg: Option<bool>) {
        self.radial_registered = reg;
    }

    pub fn set_custom_widgets(&mut self, list: Vec<CustomWidgetCard>) {
        self.custom_widgets = list;
    }

    pub fn reload_custom_widgets(&mut self) {
        self.custom_widgets = scan_custom_widgets();
    }

    pub fn has_active_animations(&self) -> bool {
        if (self.scroll.target_y - self.scroll.scroll_y).abs() >= ScrollView::STOP_EPSILON_PX {
            return true;
        }
        self.switches.values().any(|sw| {
            let target = if sw.checked { 1.0 } else { 0.0 };
            (target - sw.anim_t).abs() >= 0.004
        })
    }

    pub fn step_animations(&mut self, dt_sec: f32) -> bool {
        let mut active = self.scroll.step_animation(dt_sec);
        for sw in self.switches.values_mut() {
            if sw.step(dt_sec) {
                active = true;
            }
        }
        active
    }

    #[inline]
    pub fn is_dragging(&self) -> bool {
        self.scroll.dragging_thumb
    }

    pub fn cursor_at(&self, px: f32, py: f32) -> ShellCursor {
        if self.scroll.dragging_thumb {
            return ShellCursor::Arrow;
        }
        if self.last_bounds.contains(px, py) && self.hit_test(px, py).is_some() {
            ShellCursor::Hand
        } else {
            ShellCursor::Arrow
        }
    }

    pub fn on_pointer_move(&mut self, px: f32, py: f32) -> bool {
        let sb_changed = self.scroll.on_pointer_move(self.last_bounds, px, py);
        if self.scroll.dragging_thumb {
            self.hovered_hit = None;
            return true;
        }
        let next_hover = if self.last_bounds.contains(px, py) {
            self.hit_test(px, py)
        } else {
            None
        };
        let hover_changed = next_hover != self.hovered_hit;
        self.hovered_hit = next_hover;
        sb_changed || hover_changed
    }

    pub fn on_mouse_leave(&mut self) -> bool {
        let mut changed = false;
        if self.hovered_hit.take().is_some() {
            changed = true;
        }
        if !self.scroll.dragging_thumb && self.scroll.scrollbar_hovered {
            self.scroll.scrollbar_hovered = false;
            changed = true;
        }
        changed
    }

    pub fn on_pointer_down(
        &mut self,
        px: f32,
        py: f32,
        store: &mut ConfigStore,
    ) -> (bool, Vec<BeautyAction>) {
        if !self.last_bounds.contains(px, py) {
            return (false, Vec::new());
        }
        if self.scroll.on_pointer_down(self.last_bounds, px, py) {
            return (true, Vec::new());
        }
        let Some(hit_idx) = self.hit_test(px, py) else {
            return (false, Vec::new());
        };
        let target = self.hits[hit_idx].target.clone();
        let actions = self.activate_target(target, store);
        (true, actions)
    }

    pub fn on_pointer_up(&mut self) -> bool {
        if self.scroll.dragging_thumb {
            self.scroll.on_pointer_up();
            true
        } else {
            false
        }
    }

    pub fn on_wheel(&mut self, bounds: Rect, delta_lines: f32, px: f32, py: f32) -> bool {
        if !bounds.contains(px, py) {
            return false;
        }
        self.last_bounds = bounds;
        if !self.scroll.is_scrollable() {
            return false;
        }
        self.scroll.on_wheel(delta_lines);
        true
    }

    /// Paints the active Desktop Beauty Center sub-page inside `bounds`.
    pub fn paint(
        &mut self,
        painter: &mut FramePainter<'_>,
        bounds: Rect,
        palette: &ThemePalette,
        store: &ConfigStore,
    ) {
        if bounds.is_empty() {
            return;
        }
        let layout = self.compute_layout(bounds, store);
        self.sync_switches(&layout);

        painter.push_clip(bounds);
        match &layout {
            PageLayout::Catalog {
                skin_card_rect,
                skin_label_rect,
                skin_buttons,
                cards,
                empty_card,
                ..
            } => {
                self.paint_skin_strip(
                    painter,
                    *skin_card_rect,
                    *skin_label_rect,
                    skin_buttons,
                    palette,
                );
                for card in cards {
                    if card.rect.bottom() < bounds.y - 8.0 || card.rect.y > bounds.bottom() + 8.0 {
                        continue;
                    }
                    self.paint_catalog_card(painter, card, palette);
                }
                if let Some((card_rect, btn_rect, btn_hit)) = empty_card {
                    self.paint_empty_search_card(painter, *card_rect, *btn_rect, *btn_hit, palette);
                }
            }
            PageLayout::Widgets {
                back_btn_rect,
                back_hit_idx,
                title_rect,
                right_settings_rect,
                right_settings_hit_idx,
                banner_rect,
                banner_text_rect,
                banner_btn_rect,
                banner_btn_hit_idx,
                custom_header,
                custom_cards,
                builtin_header,
                builtin_cards,
                empty_card,
                ..
            } => {
                self.paint_widgets_header(
                    painter,
                    *back_btn_rect,
                    *back_hit_idx,
                    *title_rect,
                    *right_settings_rect,
                    *right_settings_hit_idx,
                    palette,
                );
                self.paint_ai_studio_banner(
                    painter,
                    *banner_rect,
                    *banner_text_rect,
                    *banner_btn_rect,
                    *banner_btn_hit_idx,
                    palette,
                );
                if let Some((hdr_rect, text)) = custom_header {
                    if hdr_rect.bottom() >= bounds.y - 4.0 && hdr_rect.y <= bounds.bottom() + 4.0 {
                        painter.draw_text(
                            text,
                            *hdr_rect,
                            TextStyle::new(13.0)
                                .with_weight(FontWeight::SemiBold)
                                .with_valign(VerticalAlign::Center),
                            palette.fg_secondary,
                        );
                    }
                }
                for card in custom_cards {
                    if card.rect.bottom() < bounds.y - 8.0 || card.rect.y > bounds.bottom() + 8.0 {
                        continue;
                    }
                    self.paint_widget_card(painter, card, palette);
                }
                if let Some(hdr_rect) = builtin_header {
                    if hdr_rect.bottom() >= bounds.y - 4.0 && hdr_rect.y <= bounds.bottom() + 4.0 {
                        painter.draw_text(
                            "系统内置桌面组件",
                            *hdr_rect,
                            TextStyle::new(13.0)
                                .with_weight(FontWeight::SemiBold)
                                .with_valign(VerticalAlign::Center),
                            palette.fg_secondary,
                        );
                    }
                }
                for card in builtin_cards {
                    if card.rect.bottom() < bounds.y - 8.0 || card.rect.y > bounds.bottom() + 8.0 {
                        continue;
                    }
                    self.paint_widget_card(painter, card, palette);
                }
                if let Some((card_rect, btn_rect, btn_hit)) = empty_card {
                    self.paint_empty_search_card(painter, *card_rect, *btn_rect, *btn_hit, palette);
                }
            }
        }
        painter.pop_clip();
        self.scroll.paint_scrollbar(painter, bounds, palette);
    }

    // -----------------------------------------------------------------------
    // Internal Hit-Testing & Action Dispatch
    // -----------------------------------------------------------------------

    fn hit_test(&self, px: f32, py: f32) -> Option<usize> {
        for (idx, hb) in self.hits.iter().enumerate().rev() {
            if hb.rect.contains(px, py) {
                return Some(idx);
            }
        }
        None
    }

    fn activate_target(&mut self, target: HitTarget, store: &mut ConfigStore) -> Vec<BeautyAction> {
        match target {
            HitTarget::SkinButton { skin, sync_all } => {
                let effective = if sync_all {
                    store.effective_global_skin()
                } else {
                    normalize_global_skin(skin)
                };
                apply_global_skin(store, effective, sync_all);
                if let Err(err) = store.save_atomic() {
                    let msg = format!("保存全局皮肤配置失败：{err}");
                    return vec![
                        BeautyAction::ShowToast(msg.clone(), ToastKind::Error),
                        BeautyAction::SetStatus(msg),
                    ];
                }
                let display = describe_material_name(effective);
                let msg = if sync_all {
                    format!("已全站同步（含 Dock 与顶部条）光学皮肤：{display}")
                } else {
                    format!("已切换全局光学皮肤：{display}")
                };
                vec![
                    BeautyAction::IpcSyncBeauty,
                    BeautyAction::IpcSyncZones,
                    BeautyAction::IpcRefreshTray,
                    BeautyAction::IpcRefreshGlass,
                    BeautyAction::ShowToast(msg.clone(), ToastKind::Success),
                    BeautyAction::SetStatus(msg),
                ]
            }
            HitTarget::CatalogSettings(section) => {
                vec![BeautyAction::OpenSettingsSection(normalize_section_key(
                    section,
                ))]
            }
            HitTarget::CatalogCard(spec_idx) => {
                let Some(spec) = CATALOG_CARDS.get(spec_idx) else {
                    return Vec::new();
                };
                match spec.kind {
                    CatalogCardKind::Toggle {
                        section,
                        key,
                        default_val,
                        dock_auto_style,
                        refresh_runtime,
                    } => {
                        let next = !store.get_bool((section, key), default_val);
                        store.set_bool((section, key), next);
                        if dock_auto_style && next {
                            let cur_style = store.get_str(("Dock", "Style"), "");
                            if cur_style.trim().is_empty() {
                                store.set_str(("Dock", "Style"), "liquid");
                            }
                        }
                        if let Some(sw) = self.switches.get_mut(spec.id) {
                            sw.set_checked(next);
                        }
                        if let Err(err) = store.save_atomic() {
                            let msg = format!("保存「{}」配置失败：{err}", spec.title);
                            return vec![
                                BeautyAction::ShowToast(msg.clone(), ToastKind::Error),
                                BeautyAction::SetStatus(msg),
                            ];
                        }
                        let state_text = if next { "已开启" } else { "已关闭" };
                        let msg = format!("{} {}", spec.title, state_text);
                        let mut actions = vec![
                            BeautyAction::IpcSyncBeauty,
                            BeautyAction::IpcRefreshTray,
                        ];
                        if refresh_runtime {
                            actions.push(BeautyAction::RequestRefreshRuntimeStatus);
                        }
                        actions.push(BeautyAction::ShowToast(msg.clone(), ToastKind::Success));
                        actions.push(BeautyAction::SetStatus(msg));
                        actions
                    }
                    CatalogCardKind::LaunchLaunchpad => {
                        vec![
                            BeautyAction::IpcTriggerLaunchpad,
                            BeautyAction::SetStatus("已发送呼出桌面启动台指令".to_string()),
                        ]
                    }
                    CatalogCardKind::OpenWidgetsSubpage => {
                        self.subpage = BeautySubPage::Widgets;
                        self.scroll.jump_to(0.0);
                        self.hovered_hit = None;
                        Vec::new()
                    }
                }
            }
            HitTarget::BackToCatalog => {
                self.subpage = BeautySubPage::Catalog;
                self.scroll.jump_to(0.0);
                self.hovered_hit = None;
                Vec::new()
            }
            HitTarget::OpenWidgetsSettings => {
                vec![BeautyAction::OpenSettingsSection("widgets")]
            }
            HitTarget::OpenWidgetStudio | HitTarget::CustomWidgetSettings => {
                vec![BeautyAction::NavigateTab(ConsoleTab::WidgetStudio)]
            }
            HitTarget::CustomWidgetCard(idx) => {
                let Some(card) = self.custom_widgets.get_mut(idx) else {
                    return Vec::new();
                };
                let next = !card.enabled;
                let dir = card.dir.clone();
                let name = card.name.clone();
                let sw_key = format!("custom:{}", card.id);
                if let Err(err) = set_custom_widget_enabled(&dir, next) {
                    let msg = format!("更新 AI 组件「{name}」失败：{err}");
                    return vec![
                        BeautyAction::ShowToast(msg.clone(), ToastKind::Error),
                        BeautyAction::SetStatus(msg),
                    ];
                }
                card.enabled = next;
                if let Some(sw) = self.switches.get_mut(&sw_key) {
                    sw.set_checked(next);
                }
                let state_text = if next { "已开启" } else { "已关闭" };
                let msg = format!("AI 组件「{name}」{state_text}");
                vec![
                    BeautyAction::IpcSyncBeauty,
                    BeautyAction::IpcRefreshTray,
                    BeautyAction::ShowToast(msg.clone(), ToastKind::Success),
                    BeautyAction::SetStatus(msg),
                ]
            }
            HitTarget::BuiltinWidgetSettings(section) => {
                vec![BeautyAction::OpenSettingsSection(normalize_section_key(
                    section,
                ))]
            }
            HitTarget::BuiltinWidgetCard(idx) => {
                let Some(spec) = BUILTIN_WIDGETS.get(idx) else {
                    return Vec::new();
                };
                let next = !store.get_bool((spec.config_section, spec.config_key), false);
                store.set_bool((spec.config_section, spec.config_key), next);
                if let Some(sw) = self.switches.get_mut(spec.id) {
                    sw.set_checked(next);
                }
                if let Err(err) = store.save_atomic() {
                    let msg = format!("保存组件「{}」配置失败：{err}", spec.title);
                    return vec![
                        BeautyAction::ShowToast(msg.clone(), ToastKind::Error),
                        BeautyAction::SetStatus(msg),
                    ];
                }
                let state_text = if next { "已开启" } else { "已关闭" };
                let msg = format!("桌面组件「{}」{}", spec.title, state_text);
                vec![
                    BeautyAction::IpcSyncBeauty,
                    BeautyAction::IpcRefreshTray,
                    BeautyAction::ShowToast(msg.clone(), ToastKind::Success),
                    BeautyAction::SetStatus(msg),
                ]
            }
            HitTarget::ClearSearch => {
                self.search_query.clear();
                self.scroll.jump_to(0.0);
                self.hovered_hit = None;
                vec![BeautyAction::ClearSearchQuery]
            }
        }
    }

    // -----------------------------------------------------------------------
    // Deterministic Frame-0 Layout Engine
    // -----------------------------------------------------------------------

    fn push_hit(&mut self, rect: Rect, target: HitTarget) -> usize {
        let idx = self.hits.len();
        self.hits.push(HitBox { rect, target });
        idx
    }

    fn compute_layout(&mut self, bounds: Rect, store: &ConfigStore) -> PageLayout {
        self.last_bounds = bounds;
        self.hits.clear();

        let content_x = bounds.x;
        let content_w = (bounds.w - SCROLLBAR_PAD).max(240.0);

        // Two-pass scroll clamp: compute natural content height first, clamp scroll, then apply scroll_y
        // by shifting y-coordinates uniformly if scroll_y changed.
        let scroll_y = self.scroll.scroll_y;
        let layout = match self.subpage {
            BeautySubPage::Catalog => {
                self.layout_catalog(bounds, content_x, content_w, scroll_y, store)
            }
            BeautySubPage::Widgets => {
                self.layout_widgets(bounds, content_x, content_w, scroll_y, store)
            }
        };

        let content_height = match &layout {
            PageLayout::Catalog { content_height, .. } => *content_height,
            PageLayout::Widgets { content_height, .. } => *content_height,
        };
        self.scroll.set_bounds(bounds.h, content_height);

        if (self.scroll.scroll_y - scroll_y).abs() > 0.01 {
            self.hits.clear();
            let clamped_y = self.scroll.scroll_y;
            return match self.subpage {
                BeautySubPage::Catalog => {
                    self.layout_catalog(bounds, content_x, content_w, clamped_y, store)
                }
                BeautySubPage::Widgets => {
                    self.layout_widgets(bounds, content_x, content_w, clamped_y, store)
                }
            };
        }

        layout
    }

    fn catalog_subtitle(&self, spec: &CatalogCardSpec, store: &ConfigStore) -> String {
        match spec.id {
            "cat_radial" => {
                let raw_hk = store.get_str(("RadialMenu", "Hotkey"), "Alt+W");
                let hk = if raw_hk.trim().is_empty() {
                    "Alt+W"
                } else {
                    raw_hk.trim()
                };
                let status = match self.radial_registered {
                    Some(true) => "已生效",
                    Some(false) => "待调整",
                    None => "待检测",
                };
                format!("光标径向快捷菜单 · 热键 {hk}（{status}）")
            }
            "cat_widgets" => {
                let count = count_enabled_widgets(store);
                format!("已开启 {count} 款内置组件 · 时间、天气、音乐、相册与 AI 工具")
            }
            _ => spec.subtitle.to_string(),
        }
    }

    fn matches_search(&self, title: &str, subtitle: &str) -> bool {
        let needle = self.search_query.trim().to_lowercase();
        if needle.is_empty() {
            return true;
        }
        title.to_lowercase().contains(&needle) || subtitle.to_lowercase().contains(&needle)
    }

    fn layout_catalog(
        &mut self,
        bounds: Rect,
        content_x: f32,
        content_w: f32,
        scroll_y: f32,
        store: &ConfigStore,
    ) -> PageLayout {
        let mut cursor_y = bounds.y + 4.0 - scroll_y;

        // 1. Top Global Optical Skin Strip (CornerRadius=14)
        let active_skin = store.effective_global_skin();
        let strip_pad_x = 16.0;
        let strip_pad_y = 14.0;
        let btn_h = 30.0;
        let btn_gap = 8.0;
        let label_text = "全局光学皮肤（自动同步非倒影玻璃组件；保留原生倒影可选）";
        let label_h = 20.0;

        let inner_w = (content_w - strip_pad_x * 2.0).max(200.0);
        let btn_widths: Vec<f32> = SKIN_BUTTONS
            .iter()
            .map(|b| estimate_text_width(b.label, 12.0) + 24.0)
            .collect();
        let total_btns_w: f32 =
            btn_widths.iter().sum::<f32>() + btn_gap * (SKIN_BUTTONS.len().saturating_sub(1) as f32);
        let label_est_w = estimate_text_width(label_text, 12.5);

        let single_row = label_est_w + 16.0 + total_btns_w <= inner_w;
        let (skin_card_h, skin_label_rect, skin_btn_rects) = if single_row {
            let card_h = 56.0;
            let lbl = Rect::new(
                content_x + strip_pad_x,
                cursor_y + (card_h - label_h) * 0.5,
                (inner_w - total_btns_w - 14.0).max(120.0),
                label_h,
            );
            let mut bx = content_x + content_w - strip_pad_x - total_btns_w;
            let by = cursor_y + (card_h - btn_h) * 0.5;
            let mut rects = Vec::with_capacity(SKIN_BUTTONS.len());
            for &bw in &btn_widths {
                rects.push(Rect::new(bx, by, bw, btn_h));
                bx += bw + btn_gap;
            }
            (card_h, lbl, rects)
        } else {
            let lbl = Rect::new(
                content_x + strip_pad_x,
                cursor_y + strip_pad_y,
                inner_w,
                label_h,
            );
            let mut bx = content_x + strip_pad_x;
            let mut by = lbl.bottom() + 10.0;
            let max_right = content_x + content_w - strip_pad_x;
            let mut rects = Vec::with_capacity(SKIN_BUTTONS.len());
            for &bw in &btn_widths {
                let clamped_w = bw.min(inner_w);
                if bx > content_x + strip_pad_x && bx + clamped_w > max_right {
                    bx = content_x + strip_pad_x;
                    by += btn_h + btn_gap;
                }
                rects.push(Rect::new(bx, by, clamped_w, btn_h));
                bx += clamped_w + btn_gap;
            }
            let card_h = (by + btn_h + strip_pad_y - cursor_y).max(88.0);
            (card_h, lbl, rects)
        };

        let skin_card_rect = Rect::new(content_x, cursor_y, content_w, skin_card_h);
        let mut skin_buttons = Vec::with_capacity(SKIN_BUTTONS.len());
        for (spec, rect) in SKIN_BUTTONS.into_iter().zip(skin_btn_rects.into_iter()) {
            let active = !spec.sync_all && spec.skin == active_skin;
            let hit_idx = self.push_hit(
                rect,
                HitTarget::SkinButton {
                    skin: spec.skin,
                    sync_all: spec.sync_all,
                },
            );
            skin_buttons.push(SkinButtonLayout {
                rect,
                spec,
                active,
                hit_idx,
            });
        }

        cursor_y += skin_card_h + 14.0;

        // 2. 4×2 Beauty Feature Catalog
        let cols = ((content_w + 16.0) / 255.0).floor().clamp(2.0, 4.0) as usize;
        let card_w = ((content_w - CARD_GAP * ((cols - 1) as f32)) / (cols as f32)).max(160.0);

        let mut matched_indices = Vec::with_capacity(CATALOG_CARDS.len());
        let mut resolved_subtitles = Vec::with_capacity(CATALOG_CARDS.len());
        for (idx, spec) in CATALOG_CARDS.iter().enumerate() {
            let sub = self.catalog_subtitle(spec, store);
            if self.matches_search(spec.title, &sub) {
                matched_indices.push(idx);
                resolved_subtitles.push(sub);
            }
        }

        let mut cards = Vec::with_capacity(matched_indices.len());
        let mut empty_card = None;

        if matched_indices.is_empty() {
            let (ec_rect, btn_rect, btn_hit) =
                self.layout_empty_card(content_x, cursor_y, content_w);
            cursor_y = ec_rect.bottom();
            empty_card = Some((ec_rect, btn_rect, btn_hit));
        } else {
            for (pos, (spec_idx, subtitle)) in matched_indices
                .into_iter()
                .zip(resolved_subtitles.into_iter())
                .enumerate()
            {
                let spec = &CATALOG_CARDS[spec_idx];
                let row = pos / cols;
                let col = pos % cols;
                let x = content_x + (col as f32) * (card_w + CARD_GAP);
                let y = cursor_y + (row as f32) * (CATALOG_CARD_H + CARD_GAP);
                let rect = Rect::new(x, y, card_w, CATALOG_CARD_H);

                // Push whole card first, then bottom-left "参数设置" so child button wins reverse hit-test.
                let card_hit_idx = self.push_hit(rect, HitTarget::CatalogCard(spec_idx));

                let footer_y = rect.bottom() - 14.0 - 26.0;
                let (settings_rect, settings_hit_idx) = if let Some(sec) = spec.settings_section {
                    let sr = Rect::new(rect.x + 14.0, footer_y, 78.0, 26.0);
                    let hi = self.push_hit(sr, HitTarget::CatalogSettings(sec));
                    (Some(sr), Some(hi))
                } else {
                    (None, None)
                };

                let (enabled, action_pill_rect, action_pill_label) = match spec.kind {
                    CatalogCardKind::Toggle {
                        section,
                        key,
                        default_val,
                        ..
                    } => (Some(store.get_bool((section, key), default_val)), None, None),
                    CatalogCardKind::LaunchLaunchpad => {
                        let pw = 92.0;
                        let pr = Rect::new(rect.right() - 14.0 - pw, footer_y, pw, 26.0);
                        (None, Some(pr), Some("立即呼出 →"))
                    }
                    CatalogCardKind::OpenWidgetsSubpage => {
                        let pw = 92.0;
                        let pr = Rect::new(rect.right() - 14.0 - pw, footer_y, pw, 26.0);
                        (None, Some(pr), Some("打开组件 →"))
                    }
                };

                cards.push(CatalogCardLayout {
                    rect,
                    spec_idx,
                    title: spec.title.to_string(),
                    subtitle,
                    enabled,
                    settings_rect,
                    settings_hit_idx,
                    action_pill_rect,
                    action_pill_label,
                    card_hit_idx,
                });
            }

            let rows = cards.len().div_ceil(cols);
            cursor_y +=
                (rows as f32) * CATALOG_CARD_H + (rows.saturating_sub(1) as f32) * CARD_GAP;
        }

        let content_height = (cursor_y + scroll_y - bounds.y + PAGE_PAD_BOTTOM).max(0.0);
        PageLayout::Catalog {
            skin_card_rect,
            skin_label_rect,
            skin_buttons,
            cards,
            empty_card,
            content_height,
        }
    }

    fn layout_widgets(
        &mut self,
        bounds: Rect,
        content_x: f32,
        content_w: f32,
        scroll_y: f32,
        store: &ConfigStore,
    ) -> PageLayout {
        let mut cursor_y = bounds.y + 4.0 - scroll_y;

        // 1. Back Header: 34×34 circular "←" button + 18px bold title + right button
        let header_h = 38.0;
        let back_btn_rect = Rect::new(content_x, cursor_y + (header_h - 34.0) * 0.5, 34.0, 34.0);
        let back_hit_idx = self.push_hit(back_btn_rect, HitTarget::BackToCatalog);

        let right_btn_label = "皮肤与组件参数设置";
        let right_btn_w = (estimate_text_width(right_btn_label, 12.5) + 28.0).max(136.0);
        let right_settings_rect = Rect::new(
            (content_x + content_w - right_btn_w).max(back_btn_rect.right() + 96.0),
            cursor_y + (header_h - 32.0) * 0.5,
            right_btn_w,
            32.0,
        );
        let right_settings_hit_idx =
            self.push_hit(right_settings_rect, HitTarget::OpenWidgetsSettings);

        let title_rect = Rect::new(
            back_btn_rect.right() + 12.0,
            cursor_y,
            (right_settings_rect.x - back_btn_rect.right() - 24.0).max(80.0),
            header_h,
        );
        cursor_y += header_h + 12.0;

        // 2. AI Studio Banner (CornerRadius=14)
        let banner_h = 54.0;
        let banner_rect = Rect::new(content_x, cursor_y, content_w, banner_h);
        let studio_btn_label = "去 AI 工具生成新组件 →";
        let studio_btn_w = (estimate_text_width(studio_btn_label, 12.5) + 28.0).max(166.0);
        let banner_btn_rect = Rect::new(
            (banner_rect.right() - 14.0 - studio_btn_w).max(banner_rect.x + 14.0),
            banner_rect.y + (banner_h - 32.0) * 0.5,
            studio_btn_w.min((banner_rect.w - 28.0).max(80.0)),
            32.0,
        );
        let banner_btn_hit_idx = self.push_hit(banner_btn_rect, HitTarget::OpenWidgetStudio);
        let banner_text_rect = Rect::new(
            banner_rect.x + 16.0,
            banner_rect.y,
            (banner_btn_rect.x - banner_rect.x - 28.0).max(0.0),
            banner_h,
        );
        cursor_y += banner_h + 14.0;

        // Grid metrics for both custom & built-in widgets
        let cols = ((content_w + 16.0) / 245.0).floor().clamp(2.0, 4.0) as usize;
        let card_w = ((content_w - CARD_GAP * ((cols - 1) as f32)) / (cols as f32)).max(150.0);

        // 3. Custom AI Widgets Section (only when !custom_widgets.is_empty())
        let mut custom_header = None;
        let mut custom_cards = Vec::new();
        let has_any_custom = !self.custom_widgets.is_empty();

        if has_any_custom {
            let matched_custom: Vec<usize> = self
                .custom_widgets
                .iter()
                .enumerate()
                .filter(|(_, c)| {
                    self.matches_search(&c.name, &c.description)
                        || self.matches_search(&c.id, "")
                })
                .map(|(i, _)| i)
                .collect();

            if !matched_custom.is_empty() {
                let hdr_rect = Rect::new(content_x, cursor_y, content_w, 24.0);
                let hdr_text = format!(
                    "我的 AI 自建工具（{} 款 · 来自「AI 工具 → 一句话出工具」）",
                    matched_custom.len()
                );
                custom_header = Some((hdr_rect, hdr_text));
                cursor_y += 28.0;

                for (pos, custom_idx) in matched_custom.iter().copied().enumerate() {
                    let row = pos / cols;
                    let col = pos % cols;
                    let x = content_x + (col as f32) * (card_w + CARD_GAP);
                    let y = cursor_y + (row as f32) * (WIDGET_CARD_H + CARD_GAP);
                    let rect = Rect::new(x, y, card_w, WIDGET_CARD_H);

                    let card_hit_idx = self.push_hit(rect, HitTarget::CustomWidgetCard(custom_idx));
                    let footer_y = rect.bottom() - 12.0 - 26.0;
                    let settings_rect = Rect::new(rect.x + 14.0, footer_y, 78.0, 26.0);
                    let settings_hit_idx =
                        self.push_hit(settings_rect, HitTarget::CustomWidgetSettings);

                    let c = &self.custom_widgets[custom_idx];
                    let desc = if c.description.trim().is_empty() {
                        format!("AI 自建组件 · {}", c.id)
                    } else {
                        c.description.clone()
                    };
                    custom_cards.push(WidgetCardLayout {
                        rect,
                        switch_key: format!("custom:{}", c.id),
                        glyph: "✦",
                        title: c.name.clone(),
                        subtitle: desc,
                        enabled: c.enabled,
                        settings_rect,
                        settings_hit_idx,
                        card_hit_idx,
                    });
                }

                let rows = custom_cards.len().div_ceil(cols);
                cursor_y += (rows as f32) * WIDGET_CARD_H
                    + (rows.saturating_sub(1) as f32) * CARD_GAP
                    + 16.0;
            }
        }

        // 4. Built-in 12 Widgets Matrix
        let matched_builtin: Vec<usize> = BUILTIN_WIDGETS
            .iter()
            .enumerate()
            .filter(|(_, w)| self.matches_search(w.title, w.subtitle))
            .map(|(i, _)| i)
            .collect();

        let mut builtin_header = None;
        let mut builtin_cards = Vec::new();

        if !matched_builtin.is_empty() {
            if custom_header.is_some() {
                builtin_header = Some(Rect::new(content_x, cursor_y, content_w, 24.0));
                cursor_y += 28.0;
            }

            for (pos, spec_idx) in matched_builtin.iter().copied().enumerate() {
                let spec = &BUILTIN_WIDGETS[spec_idx];
                let row = pos / cols;
                let col = pos % cols;
                let x = content_x + (col as f32) * (card_w + CARD_GAP);
                let y = cursor_y + (row as f32) * (WIDGET_CARD_H + CARD_GAP);
                let rect = Rect::new(x, y, card_w, WIDGET_CARD_H);

                let card_hit_idx = self.push_hit(rect, HitTarget::BuiltinWidgetCard(spec_idx));
                let footer_y = rect.bottom() - 12.0 - 26.0;
                let settings_rect = Rect::new(rect.x + 14.0, footer_y, 78.0, 26.0);
                let settings_hit_idx = self.push_hit(
                    settings_rect,
                    HitTarget::BuiltinWidgetSettings(spec.settings_section),
                );
                let enabled = store.get_bool((spec.config_section, spec.config_key), false);

                builtin_cards.push(WidgetCardLayout {
                    rect,
                    switch_key: spec.id.to_string(),
                    glyph: spec.glyph,
                    title: spec.title.to_string(),
                    subtitle: spec.subtitle.to_string(),
                    enabled,
                    settings_rect,
                    settings_hit_idx,
                    card_hit_idx,
                });
            }

            let rows = builtin_cards.len().div_ceil(cols);
            cursor_y +=
                (rows as f32) * WIDGET_CARD_H + (rows.saturating_sub(1) as f32) * CARD_GAP;
        }

        let mut empty_card = None;
        if custom_cards.is_empty() && builtin_cards.is_empty() {
            let (ec_rect, btn_rect, btn_hit) =
                self.layout_empty_card(content_x, cursor_y, content_w);
            cursor_y = ec_rect.bottom();
            empty_card = Some((ec_rect, btn_rect, btn_hit));
        }

        let content_height = (cursor_y + scroll_y - bounds.y + PAGE_PAD_BOTTOM).max(0.0);
        PageLayout::Widgets {
            back_btn_rect,
            back_hit_idx,
            title_rect,
            right_settings_rect,
            right_settings_hit_idx,
            banner_rect,
            banner_text_rect,
            banner_btn_rect,
            banner_btn_hit_idx,
            custom_header,
            custom_cards,
            builtin_header,
            builtin_cards,
            empty_card,
            content_height,
        }
    }

    fn layout_empty_card(
        &mut self,
        content_x: f32,
        cursor_y: f32,
        content_w: f32,
    ) -> (Rect, Rect, usize) {
        let card_rect = Rect::new(content_x, cursor_y, content_w, 128.0);
        let btn_w = 104.0;
        let btn_h = 32.0;
        let btn_rect = Rect::new(
            card_rect.center_x() - btn_w * 0.5,
            card_rect.bottom() - 22.0 - btn_h,
            btn_w,
            btn_h,
        );
        let btn_hit = self.push_hit(btn_rect, HitTarget::ClearSearch);
        (card_rect, btn_rect, btn_hit)
    }

    fn sync_switches(&mut self, layout: &PageLayout) {
        match layout {
            PageLayout::Catalog { cards, .. } => {
                for c in cards {
                    if let Some(enabled) = c.enabled {
                        let key = CATALOG_CARDS[c.spec_idx].id;
                        self.switches
                            .entry(key.to_string())
                            .and_modify(|sw| sw.set_checked(enabled))
                            .or_insert_with(|| LumeSwitch::new(enabled));
                    }
                }
            }
            PageLayout::Widgets {
                custom_cards,
                builtin_cards,
                ..
            } => {
                for c in custom_cards.iter().chain(builtin_cards.iter()) {
                    self.switches
                        .entry(c.switch_key.clone())
                        .and_modify(|sw| sw.set_checked(c.enabled))
                        .or_insert_with(|| LumeSwitch::new(c.enabled));
                }
            }
        }
    }

    // -----------------------------------------------------------------------
    // Monochrome Obsidian Painting Helpers
    // -----------------------------------------------------------------------

    #[inline]
    fn border_subtle(palette: &ThemePalette) -> Color {
        if palette.is_light() {
            palette.card_rim
        } else {
            Color::WHITE.with_alpha(0.08)
        }
    }

    #[inline]
    fn border_strong(palette: &ThemePalette) -> Color {
        if palette.is_light() {
            Color::from_rgba(24, 25, 29, 54)
        } else {
            Color::WHITE.with_alpha(0.24)
        }
    }

    #[inline]
    fn card_hover_fill(palette: &ThemePalette) -> Color {
        if palette.is_light() {
            Color::from_rgb(0xF5, 0xF8, 0xFF)
        } else {
            palette.card_bg.lerp(Color::WHITE, 0.065)
        }
    }

    #[inline]
    fn card_enabled_fill(palette: &ThemePalette, hovered: bool) -> Color {
        if hovered {
            if palette.is_light() {
                Color::from_rgb(0xF1, 0xF6, 0xFF)
            } else {
                palette
                    .card_bg
                    .lerp(palette.accent, 0.10)
                    .lerp(Color::WHITE, 0.04)
            }
        } else if palette.is_light() {
            Color::from_rgb(0xFA, 0xFC, 0xFF)
        } else {
            palette.card_bg.lerp(palette.accent, 0.055)
        }
    }

    fn paint_status_pill(
        painter: &mut FramePainter<'_>,
        rect: Rect,
        enabled: bool,
        palette: &ThemePalette,
    ) {
        let radius = rect.h * 0.5;
        let (bg, border, dot_col, text_col, label) = if enabled {
            if palette.is_light() {
                (
                    Color::from_rgba(22, 163, 74, 26),
                    Color::from_rgba(22, 163, 74, 92),
                    palette.fg_success,
                    palette.fg_success,
                    "已开启",
                )
            } else {
                (
                    Color::from_rgba(74, 222, 128, 34),
                    Color::from_rgba(74, 222, 128, 102),
                    palette.fg_success,
                    palette.fg_success,
                    "已开启",
                )
            }
        } else if palette.is_light() {
            (
                Color::from_rgba(100, 116, 139, 20),
                Color::from_rgba(100, 116, 139, 54),
                palette.fg_muted.with_alpha(0.65),
                palette.fg_muted,
                "未开启",
            )
        } else {
            (
                Color::WHITE.with_alpha(0.06),
                Color::WHITE.with_alpha(0.12),
                palette.fg_muted.with_alpha(0.55),
                palette.fg_muted,
                "未开启",
            )
        };

        painter.fill_rounded_rect(rect, radius, bg);
        painter.stroke_rounded_rect(rect, radius, border, 1.0);
        painter.fill_circle(rect.x + 9.0, rect.center_y(), 2.8, dot_col);
        painter.draw_text(
            label,
            Rect::new(rect.x + 15.0, rect.y, (rect.w - 19.0).max(20.0), rect.h),
            TextStyle::new(10.5)
                .with_weight(if enabled {
                    FontWeight::SemiBold
                } else {
                    FontWeight::Medium
                })
                .with_valign(VerticalAlign::Center),
            text_col,
        );
    }

    fn paint_skin_strip(
        &self,
        painter: &mut FramePainter<'_>,
        card_rect: Rect,
        label_rect: Rect,
        buttons: &[SkinButtonLayout],
        palette: &ThemePalette,
    ) {
        painter.fill_rounded_rect(card_rect, STRIP_RADIUS, palette.card_bg);
        painter.stroke_rounded_rect(card_rect, STRIP_RADIUS, Self::border_subtle(palette), 1.0);

        painter.draw_text(
            "全局光学皮肤（自动同步非倒影玻璃组件；保留原生倒影可选）",
            label_rect,
            TextStyle::new(12.5)
                .with_weight(FontWeight::SemiBold)
                .with_valign(VerticalAlign::Center),
            palette.fg_secondary,
        );

        for btn in buttons {
            let hovered = self.hovered_hit == Some(btn.hit_idx);
            if btn.active {
                painter.stroke_rounded_rect(
                    btn.rect.inset(-1.0, -1.0),
                    (btn.rect.h + 2.0) * 0.5,
                    palette
                        .accent
                        .with_alpha(if palette.is_light() { 0.24 } else { 0.34 }),
                    2.0,
                );
                LumeButton::paint_with_font(
                    painter,
                    btn.rect,
                    btn.spec.label,
                    ButtonVariant::Primary,
                    true,
                    ButtonState {
                        hovered,
                        ..Default::default()
                    },
                    palette,
                    12.0,
                );
                painter.draw_top_specular_line(
                    btn.rect,
                    btn.rect.h * 0.5,
                    Color::WHITE.with_alpha(0.42),
                );
            } else {
                LumeButton::paint_with_font(
                    painter,
                    btn.rect,
                    btn.spec.label,
                    ButtonVariant::Secondary,
                    true,
                    ButtonState {
                        hovered,
                        ..Default::default()
                    },
                    palette,
                    12.0,
                );
                if hovered {
                    painter.stroke_rounded_rect(
                        btn.rect,
                        btn.rect.h * 0.5,
                        palette
                            .accent
                            .with_alpha(if palette.is_light() { 0.52 } else { 0.58 }),
                        1.25,
                    );
                }
            }
        }
    }

    fn paint_catalog_card(
        &self,
        painter: &mut FramePainter<'_>,
        card: &CatalogCardLayout,
        palette: &ThemePalette,
    ) {
        let spec = &CATALOG_CARDS[card.spec_idx];
        let card_hovered = self.hovered_hit == Some(card.card_hit_idx);
        let settings_hovered =
            card.settings_hit_idx.is_some() && self.hovered_hit == card.settings_hit_idx;
        let hovered = card_hovered || settings_hovered;
        let is_on = card.enabled == Some(true);

        let fill = if is_on {
            Self::card_enabled_fill(palette, hovered)
        } else if hovered {
            Self::card_hover_fill(palette)
        } else {
            palette.card_bg
        };
        let (border, border_w) = if hovered {
            if is_on {
                (palette.accent.lerp(Color::WHITE, 0.16), 1.5)
            } else if palette.is_light() {
                (palette.accent.with_alpha(0.50), 1.35)
            } else {
                (Color::WHITE.with_alpha(0.36), 1.35)
            }
        } else if is_on {
            (
                palette
                    .accent
                    .with_alpha(if palette.is_light() { 0.44 } else { 0.52 }),
                1.25,
            )
        } else {
            (Self::border_subtle(palette), 1.0)
        };

        painter.fill_rounded_rect(card.rect, CARD_RADIUS, fill);
        if is_on {
            painter.draw_top_specular_line(
                card.rect,
                CARD_RADIUS,
                palette
                    .accent
                    .lerp(Color::WHITE, 0.38)
                    .with_alpha(if hovered { 0.85 } else { 0.60 }),
            );
        } else if hovered {
            painter.draw_top_specular_line(
                card.rect,
                CARD_RADIUS,
                Color::WHITE.with_alpha(if palette.is_light() { 0.45 } else { 0.24 }),
            );
        }
        painter.stroke_rounded_rect(card.rect, CARD_RADIUS, border, border_w);

        // Top-left icon badge (32×32)
        let badge = Rect::new(card.rect.x + 16.0, card.rect.y + 15.0, 32.0, 32.0);
        let (badge_bg, badge_rim, glyph_fg) = if is_on {
            (
                palette.accent_soft,
                palette
                    .accent
                    .with_alpha(if palette.is_light() { 0.42 } else { 0.50 }),
                if palette.is_light() {
                    palette.accent
                } else {
                    palette.accent_fg
                },
            )
        } else if palette.is_light() {
            (
                palette.inner_card_bg,
                Self::border_subtle(palette),
                palette.fg_secondary,
            )
        } else {
            (
                Color::from_rgb(0x21, 0x25, 0x30),
                Self::border_subtle(palette),
                palette.fg_secondary,
            )
        };
        painter.fill_rounded_rect(badge, 9.0, badge_bg);
        painter.stroke_rounded_rect(badge, 9.0, badge_rim, 1.0);
        painter.draw_text(
            spec.glyph,
            badge,
            TextStyle::new(14.0)
                .with_weight(FontWeight::Medium)
                .with_align(TextAlign::Center)
                .with_valign(VerticalAlign::Center)
                .with_ellipsis(false),
            glyph_fg,
        );

        // Top-right toggle switch (for toggle cards)
        if let Some(enabled) = card.enabled {
            let sw = self
                .switches
                .get(spec.id)
                .copied()
                .unwrap_or_else(|| LumeSwitch::new(enabled));
            let sw_x = card.rect.right() - 16.0 - LumeSwitch::WIDTH;
            let sw_y = card.rect.y + 21.0;
            sw.paint(painter, sw_x, sw_y, palette, card_hovered);
        }

        // Title + high-clarity status capsule badge
        let title_x = badge.right() + 10.0;
        let title_right = if card.enabled.is_some() {
            card.rect.right() - 16.0 - LumeSwitch::WIDTH - 8.0
        } else {
            card.rect.right() - 16.0
        };
        let title_rect = Rect::new(
            title_x,
            card.rect.y + 13.0,
            (title_right - title_x).max(40.0),
            22.0,
        );
        painter.draw_text(
            &card.title,
            title_rect,
            TextStyle::new(14.5)
                .with_weight(FontWeight::SemiBold)
                .with_valign(VerticalAlign::Center),
            palette.fg_primary,
        );

        if let Some(enabled) = card.enabled {
            let pill_rect = Rect::new(title_x, card.rect.y + 37.0, 56.0, 18.0);
            Self::paint_status_pill(painter, pill_rect, enabled, palette);
        }

        // Subtitle (high readability 12.0px fg_secondary, 2 lines max)
        let sub_rect = Rect::new(
            card.rect.x + 16.0,
            card.rect.y + 62.0,
            (card.rect.w - 32.0).max(40.0),
            40.0,
        );
        painter.draw_text(
            &card.subtitle,
            sub_rect,
            TextStyle::new(12.0)
                .with_valign(VerticalAlign::Top)
                .with_wrap(true)
                .with_ellipsis(true),
            palette.fg_secondary,
        );

        // Footer: bottom-left "参数设置" Secondary pill button + bottom-right action pill
        if let Some(sr) = card.settings_rect {
            LumeButton::paint_with_font(
                painter,
                sr,
                "参数设置",
                ButtonVariant::Secondary,
                true,
                ButtonState {
                    hovered: settings_hovered,
                    ..Default::default()
                },
                palette,
                11.5,
            );
        }
        if let (Some(pr), Some(label)) = (card.action_pill_rect, card.action_pill_label) {
            let variant = if card_hovered {
                ButtonVariant::Primary
            } else {
                ButtonVariant::Secondary
            };
            LumeButton::paint_with_font(
                painter,
                pr,
                label,
                variant,
                true,
                ButtonState {
                    hovered: card_hovered,
                    ..Default::default()
                },
                palette,
                11.5,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_widgets_header(
        &self,
        painter: &mut FramePainter<'_>,
        back_rect: Rect,
        back_hit_idx: usize,
        title_rect: Rect,
        right_rect: Rect,
        right_hit_idx: usize,
        palette: &ThemePalette,
    ) {
        let back_hovered = self.hovered_hit == Some(back_hit_idx);
        let back_bg = if palette.is_light() {
            if back_hovered {
                Color::from_rgb(0xEE, 0xF0, 0xF4)
            } else {
                Color::WHITE
            }
        } else if back_hovered {
            Color::from_rgb(0x2A, 0x2D, 0x34)
        } else {
            Color::from_rgb(0x21, 0x23, 0x28)
        };
        painter.fill_rounded_rect(back_rect, back_rect.h * 0.5, back_bg);
        painter.stroke_rounded_rect(
            back_rect,
            back_rect.h * 0.5,
            if back_hovered {
                Self::border_strong(palette)
            } else {
                Self::border_subtle(palette)
            },
            1.0,
        );
        painter.draw_text(
            "←",
            back_rect,
            TextStyle::new(15.0)
                .with_weight(FontWeight::SemiBold)
                .with_align(TextAlign::Center)
                .with_valign(VerticalAlign::Center)
                .with_ellipsis(false),
            palette.fg_primary,
        );

        painter.draw_text(
            "桌面组件",
            title_rect,
            TextStyle::new(18.0)
                .with_weight(FontWeight::Bold)
                .with_valign(VerticalAlign::Center),
            palette.fg_primary,
        );

        let right_hovered = self.hovered_hit == Some(right_hit_idx);
        LumeButton::paint_with_font(
            painter,
            right_rect,
            "皮肤与组件参数设置",
            ButtonVariant::Secondary,
            true,
            ButtonState {
                hovered: right_hovered,
                ..Default::default()
            },
            palette,
            12.0,
        );
    }

    fn paint_ai_studio_banner(
        &self,
        painter: &mut FramePainter<'_>,
        banner_rect: Rect,
        text_rect: Rect,
        btn_rect: Rect,
        btn_hit_idx: usize,
        palette: &ThemePalette,
    ) {
        painter.fill_rounded_rect(banner_rect, STRIP_RADIUS, palette.card_bg);
        painter.stroke_rounded_rect(banner_rect, STRIP_RADIUS, Self::border_subtle(palette), 1.0);

        if !text_rect.is_empty() {
            painter.draw_text(
                "AI 一句话出工具（零 WebView · QuickJS 隔离沙箱 · 保存后自动同步到下方）",
                text_rect,
                TextStyle::new(12.5)
                    .with_weight(FontWeight::Medium)
                    .with_valign(VerticalAlign::Center),
                palette.fg_secondary,
            );
        }

        let hovered = self.hovered_hit == Some(btn_hit_idx);
        LumeButton::paint_with_font(
            painter,
            btn_rect,
            "去 AI 工具生成新组件 →",
            ButtonVariant::Primary,
            true,
            ButtonState {
                hovered,
                ..Default::default()
            },
            palette,
            12.0,
        );
    }

    fn paint_widget_card(
        &self,
        painter: &mut FramePainter<'_>,
        card: &WidgetCardLayout,
        palette: &ThemePalette,
    ) {
        let card_hovered = self.hovered_hit == Some(card.card_hit_idx);
        let settings_hovered = self.hovered_hit == Some(card.settings_hit_idx);
        let hovered = card_hovered || settings_hovered;

        let fill = if card.enabled {
            Self::card_enabled_fill(palette, hovered)
        } else if hovered {
            Self::card_hover_fill(palette)
        } else {
            palette.card_bg
        };
        let (border, border_w) = if hovered {
            if card.enabled {
                (palette.accent.lerp(Color::WHITE, 0.16), 1.5)
            } else if palette.is_light() {
                (palette.accent.with_alpha(0.50), 1.35)
            } else {
                (Color::WHITE.with_alpha(0.36), 1.35)
            }
        } else if card.enabled {
            (
                palette
                    .accent
                    .with_alpha(if palette.is_light() { 0.44 } else { 0.52 }),
                1.25,
            )
        } else {
            (Self::border_subtle(palette), 1.0)
        };

        painter.fill_rounded_rect(card.rect, CARD_RADIUS, fill);
        if card.enabled {
            painter.draw_top_specular_line(
                card.rect,
                CARD_RADIUS,
                palette
                    .accent
                    .lerp(Color::WHITE, 0.38)
                    .with_alpha(if hovered { 0.85 } else { 0.60 }),
            );
        } else if hovered {
            painter.draw_top_specular_line(
                card.rect,
                CARD_RADIUS,
                Color::WHITE.with_alpha(if palette.is_light() { 0.45 } else { 0.24 }),
            );
        }
        painter.stroke_rounded_rect(card.rect, CARD_RADIUS, border, border_w);

        // Top-left icon pill (28×28)
        let badge = Rect::new(card.rect.x + 14.0, card.rect.y + 14.0, 28.0, 28.0);
        let (badge_bg, badge_rim, glyph_fg) = if card.enabled {
            (
                palette.accent_soft,
                palette
                    .accent
                    .with_alpha(if palette.is_light() { 0.42 } else { 0.50 }),
                if palette.is_light() {
                    palette.accent
                } else {
                    palette.accent_fg
                },
            )
        } else if palette.is_light() {
            (
                palette.inner_card_bg,
                Self::border_subtle(palette),
                palette.fg_secondary,
            )
        } else {
            (
                Color::from_rgb(0x21, 0x25, 0x30),
                Self::border_subtle(palette),
                palette.fg_secondary,
            )
        };
        painter.fill_rounded_rect(badge, 8.0, badge_bg);
        painter.stroke_rounded_rect(badge, 8.0, badge_rim, 1.0);
        painter.draw_text(
            card.glyph,
            badge,
            TextStyle::new(13.0)
                .with_weight(FontWeight::Medium)
                .with_align(TextAlign::Center)
                .with_valign(VerticalAlign::Center)
                .with_ellipsis(false),
            glyph_fg,
        );

        // Top-right switch
        let sw = self
            .switches
            .get(&card.switch_key)
            .copied()
            .unwrap_or_else(|| LumeSwitch::new(card.enabled));
        let sw_x = card.rect.right() - 14.0 - LumeSwitch::WIDTH;
        let sw_y = card.rect.y + 18.0;
        sw.paint(painter, sw_x, sw_y, palette, card_hovered);

        // Title + clear status capsule badge
        let title_x = badge.right() + 9.0;
        let title_w = (sw_x - 8.0 - title_x).max(40.0);
        let title_rect = Rect::new(title_x, card.rect.y + 11.0, title_w, 20.0);
        painter.draw_text(
            &card.title,
            title_rect,
            TextStyle::new(14.0)
                .with_weight(FontWeight::SemiBold)
                .with_valign(VerticalAlign::Center),
            palette.fg_primary,
        );

        let pill_rect = Rect::new(title_x, card.rect.y + 33.0, 56.0, 17.0);
        Self::paint_status_pill(painter, pill_rect, card.enabled, palette);

        // Subtitle (high readability 12.0px fg_secondary)
        let sub_rect = Rect::new(
            card.rect.x + 14.0,
            card.rect.y + 54.0,
            (card.rect.w - 28.0).max(40.0),
            34.0,
        );
        painter.draw_text(
            &card.subtitle,
            sub_rect,
            TextStyle::new(12.0)
                .with_valign(VerticalAlign::Top)
                .with_wrap(true)
                .with_ellipsis(true),
            palette.fg_secondary,
        );

        // Footer bottom-left "参数设置" Secondary pill button
        LumeButton::paint_with_font(
            painter,
            card.settings_rect,
            "参数设置",
            ButtonVariant::Secondary,
            true,
            ButtonState {
                hovered: settings_hovered,
                ..Default::default()
            },
            palette,
            11.5,
        );
    }

    fn paint_empty_search_card(
        &self,
        painter: &mut FramePainter<'_>,
        card_rect: Rect,
        btn_rect: Rect,
        btn_hit_idx: usize,
        palette: &ThemePalette,
    ) {
        painter.fill_rounded_rect(card_rect, CARD_RADIUS, palette.card_bg);
        painter.stroke_rounded_rect(card_rect, CARD_RADIUS, Self::border_subtle(palette), 1.0);

        let title = format!("未找到匹配「{}」的美化项或组件", self.search_query.trim());
        painter.draw_text(
            &title,
            Rect::new(card_rect.x + 20.0, card_rect.y + 24.0, (card_rect.w - 40.0).max(40.0), 24.0),
            TextStyle::new(14.0)
                .with_weight(FontWeight::SemiBold)
                .with_align(TextAlign::Center)
                .with_valign(VerticalAlign::Center),
            palette.fg_primary,
        );
        painter.draw_text(
            "尝试更换关键词，或点击下方按钮恢复完整列表",
            Rect::new(card_rect.x + 20.0, card_rect.y + 50.0, (card_rect.w - 40.0).max(40.0), 20.0),
            TextStyle::new(12.0)
                .with_align(TextAlign::Center)
                .with_valign(VerticalAlign::Center),
            palette.fg_muted,
        );

        let hovered = self.hovered_hit == Some(btn_hit_idx);
        LumeButton::paint_with_font(
            painter,
            btn_rect,
            "清除筛选",
            ButtonVariant::Secondary,
            true,
            ButtonState {
                hovered,
                ..Default::default()
            },
            palette,
            12.0,
        );
    }
}

fn estimate_text_width(text: &str, font_size: f32) -> f32 {
    let mut w = 0.0_f32;
    for ch in text.chars() {
        if ch.is_ascii_whitespace() {
            w += font_size * 0.32;
        } else if ch.is_ascii() {
            w += font_size * 0.56;
        } else {
            w += font_size * 1.0;
        }
    }
    w
}

// ---------------------------------------------------------------------------
// 5. Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

    fn temp_dir_for(tag: &str) -> PathBuf {
        let id = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "deskpilot_beauty_view_{tag}_{}_{}",
            std::process::id(),
            id
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    fn temp_store(tag: &str) -> (PathBuf, ConfigStore) {
        let dir = temp_dir_for(tag);
        let path = dir.join("config.json");
        let store = ConfigStore::load_from(path);
        (dir, store)
    }

    fn find_hit(view: &BeautyView, pred: impl Fn(&HitTarget) -> bool) -> Rect {
        view.hits
            .iter()
            .find(|hb| pred(&hb.target))
            .expect("expected hitbox to exist")
            .rect
    }

    #[test]
    fn catalog_8_cards_toggle_keys_dock_autostyle_and_settings_targets() {
        let (dir, mut store) = temp_store("catalog_cards");
        // Prepare empty Dock.Style to verify auto-fill to "liquid" on enabling Dock
        store.set_str(("Dock", "Style"), "");
        store.set_bool(("Dock", "Enabled"), false);
        store.set_bool(("TaskbarBeauty", "Enabled"), false);
        store.set_bool(("TopSystemBar", "Enabled"), true);
        store.set_bool(("DynamicIsland", "Enabled"), false);
        store.set_bool(("QuickHide", "Enabled"), false);
        store.set_bool(("RadialMenu", "Enabled"), false);

        let mut view = BeautyView::new();
        view.set_radial_registered(Some(false));
        let bounds = Rect::new(0.0, 0.0, 1120.0, 720.0);
        let layout = view.compute_layout(bounds, &store);

        let PageLayout::Catalog { cards, .. } = layout else {
            panic!("expected Catalog layout");
        };
        assert_eq!(cards.len(), 8);
        let titles: Vec<&str> = cards.iter().map(|c| c.title.as_str()).collect();
        assert_eq!(
            titles,
            vec![
                "任务栏美化",
                "Dock 栏美化",
                "顶部系统条",
                "顶部灵动岛",
                "图标隐藏",
                "液态轮盘",
                "桌面启动台",
                "桌面组件",
            ]
        );
        // Verify radial dynamic subtitle reflects hotkey + 待调整
        assert!(cards[5].subtitle.contains("Alt+W"));
        assert!(cards[5].subtitle.contains("待调整"));
        // Launchpad has no settings link
        assert!(cards[6].settings_rect.is_none());

        // Check settings links for all 7 cards that have one
        let expected_sections = [
            "taskbar",
            "dock",
            "topbar",
            "island",
            "quickhide",
            "radial",
            "widgets",
        ];
        for sec in expected_sections {
            let r = find_hit(&view, |t| matches!(t, HitTarget::CatalogSettings(s) if *s == sec));
            let (handled, actions) = view.on_pointer_down(r.center_x(), r.center_y(), &mut store);
            assert!(handled);
            assert_eq!(actions, vec![BeautyAction::OpenSettingsSection(sec)]);
        }

        // Toggle Dock card -> enables Dock & sets Dock.Style = "liquid"
        let dock_rect = find_hit(&view, |t| matches!(t, HitTarget::CatalogCard(1)));
        let (handled, actions) =
            view.on_pointer_down(dock_rect.x + 20.0, dock_rect.y + 20.0, &mut store);
        assert!(handled);
        assert!(store.get_bool(("Dock", "Enabled"), false));
        assert_eq!(store.get_str(("Dock", "Style"), ""), "liquid");
        assert!(actions.contains(&BeautyAction::IpcSyncBeauty));
        assert!(actions.contains(&BeautyAction::IpcRefreshTray));

        // Toggle TopSystemBar card (defaults true -> flips to false)
        let topbar_rect = find_hit(&view, |t| matches!(t, HitTarget::CatalogCard(2)));
        let (handled, _) =
            view.on_pointer_down(topbar_rect.x + 20.0, topbar_rect.y + 20.0, &mut store);
        assert!(handled);
        assert!(!store.get_bool(("TopSystemBar", "Enabled"), true));

        // Toggle RadialMenu card -> emits RequestRefreshRuntimeStatus
        let radial_rect = find_hit(&view, |t| matches!(t, HitTarget::CatalogCard(5)));
        let (handled, actions) =
            view.on_pointer_down(radial_rect.x + 20.0, radial_rect.y + 20.0, &mut store);
        assert!(handled);
        assert!(store.get_bool(("RadialMenu", "Enabled"), false));
        assert!(actions.contains(&BeautyAction::RequestRefreshRuntimeStatus));

        // Click Launchpad card -> IpcTriggerLaunchpad
        let lp_rect = find_hit(&view, |t| matches!(t, HitTarget::CatalogCard(6)));
        let (handled, actions) =
            view.on_pointer_down(lp_rect.center_x(), lp_rect.center_y(), &mut store);
        assert!(handled);
        assert!(actions.contains(&BeautyAction::IpcTriggerLaunchpad));

        // Click Desktop Widgets card -> switches to BeautySubPage::Widgets and resets scroll
        view.scroll.scroll_y = 80.0;
        view.scroll.target_y = 80.0;
        let w_rect = find_hit(&view, |t| matches!(t, HitTarget::CatalogCard(7)));
        let (handled, _) = view.on_pointer_down(w_rect.x + 20.0, w_rect.y + 20.0, &mut store);
        assert!(handled);
        assert_eq!(view.subpage, BeautySubPage::Widgets);
        assert_eq!(view.scroll.scroll_y, 0.0);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn builtin_12_widgets_keys_and_settings_targets_including_organizer_zones() {
        let (dir, mut store) = temp_store("builtin_12");
        let mut view = BeautyView::new();
        view.set_subpage(BeautySubPage::Widgets);
        let bounds = Rect::new(0.0, 0.0, 1120.0, 960.0);
        let layout = view.compute_layout(bounds, &store);

        let PageLayout::Widgets {
            builtin_cards,
            custom_header,
            ..
        } = layout
        else {
            panic!("expected Widgets layout");
        };
        assert!(custom_header.is_none());
        assert_eq!(builtin_cards.len(), 12);

        let expected: [(&str, (&str, &str), &str); 12] = [
            ("时间", ("Widgets", "ClockEnabled"), "widgets"),
            ("日历", ("Widgets", "CalendarEnabled"), "widgets"),
            ("天气", ("Widgets", "WeatherEnabled"), "widgets"),
            ("待办清单", ("Widgets", "TodoEnabled"), "widgets"),
            ("黄历", ("Widgets", "AlmanacEnabled"), "widgets"),
            ("性能", ("Widgets", "PerfEnabled"), "widgets"),
            ("桌面音乐", ("Widgets", "MediaEnabled"), "widgets"),
            ("音频频谱", ("Widgets", "SpectrumEnabled"), "widgets"),
            ("番茄钟", ("Widgets", "PomodoroEnabled"), "widgets"),
            ("时光", ("Widgets", "PhotoEnabled"), "widgets"),
            ("倒数日", ("Widgets", "CountdownEnabled"), "widgets"),
            ("图标收纳", ("Organizer", "Enabled"), "zones"),
        ];

        for (idx, (title, key, expected_sec)) in expected.iter().enumerate() {
            assert_eq!(builtin_cards[idx].title, *title);
            assert!(!store.get_bool(*key, false));

            // Click bottom-left "参数设置"
            let sr = builtin_cards[idx].settings_rect;
            let (handled, actions) = view.on_pointer_down(sr.center_x(), sr.center_y(), &mut store);
            assert!(handled);
            assert_eq!(
                actions,
                vec![BeautyAction::OpenSettingsSection(*expected_sec)]
            );

            // Click top of card to toggle widget ON
            let cr = builtin_cards[idx].rect;
            let (handled, actions) =
                view.on_pointer_down(cr.x + 20.0, cr.y + 20.0, &mut store);
            assert!(handled);
            assert!(store.get_bool(*key, false));
            assert!(actions.contains(&BeautyAction::IpcSyncBeauty));
            assert!(actions.contains(&BeautyAction::IpcRefreshTray));
        }

        // Click Back button -> returns to Catalog
        let back = find_hit(&view, |t| matches!(t, HitTarget::BackToCatalog));
        let (handled, _) = view.on_pointer_down(back.center_x(), back.center_y(), &mut store);
        assert!(handled);
        assert_eq!(view.subpage, BeautySubPage::Catalog);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn global_skin_strip_sync_all_false_vs_true() {
        let (dir, mut store) = temp_store("skin_strip");
        store.set_str(("Dock", "Style"), "reflection");
        store.set_bool(("Dock", "ShowReflection"), true);
        store.set_str(("TopSystemBar", "Style"), "reflection");
        store.set_bool(("TopSystemBar", "ShowReflection"), true);

        let mut view = BeautyView::new();
        let bounds = Rect::new(0.0, 0.0, 1120.0, 720.0);
        let _ = view.compute_layout(bounds, &store);

        // 1) Click "极光冰晶" (sync_all = false): preserves Dock/TopSystemBar reflection
        let aurora_rect = find_hit(&view, |t| {
            matches!(
                t,
                HitTarget::SkinButton {
                    skin: "aurora",
                    sync_all: false
                }
            )
        });
        let (handled, actions) =
            view.on_pointer_down(aurora_rect.center_x(), aurora_rect.center_y(), &mut store);
        assert!(handled);
        assert_eq!(store.get_str(("Widgets", "MaterialStyle"), ""), "aurora");
        assert_eq!(store.get_str("GlobalSkin", ""), "aurora");
        assert_eq!(store.get_str(("Dock", "Style"), ""), "reflection");
        assert_eq!(store.get_str(("TopSystemBar", "Style"), ""), "reflection");
        assert!(actions.contains(&BeautyAction::IpcSyncBeauty));
        assert!(actions.contains(&BeautyAction::IpcSyncZones));
        assert!(actions.contains(&BeautyAction::IpcRefreshTray));
        assert!(actions.contains(&BeautyAction::IpcRefreshGlass));

        // 2) Click "全站含 Dock 同步当前皮肤" (sync_all = true): overwrites Dock/TopSystemBar to "aurora"
        let sync_all_rect = find_hit(&view, |t| {
            matches!(t, HitTarget::SkinButton { sync_all: true, .. })
        });
        let (handled, _) = view.on_pointer_down(
            sync_all_rect.center_x(),
            sync_all_rect.center_y(),
            &mut store,
        );
        assert!(handled);
        assert_eq!(store.get_str(("Dock", "Style"), ""), "aurora");
        assert!(!store.get_bool(("Dock", "ShowReflection"), true));
        assert_eq!(store.get_str(("TopSystemBar", "Style"), ""), "aurora");
        assert!(!store.get_bool(("TopSystemBar", "ShowReflection"), true));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn custom_widgets_scanner_filters_retired_and_meta_toggle_is_lossless() {
        let root = temp_dir_for("custom_widgets");

        // 1) Retired widget (must be ignored)
        let retired = root.join("tpl_focus_pulse");
        fs::create_dir_all(&retired).unwrap();
        fs::write(
            retired.join("manifest.json"),
            r#"{"id":"tpl_focus_pulse","name":"Focus","description":"Retired"}"#,
        )
        .unwrap();
        fs::write(retired.join("logic.js"), "function tick(){}").unwrap();

        // 2) Incomplete widget missing logic.js (must be ignored)
        let incomplete = root.join("missing_logic");
        fs::create_dir_all(&incomplete).unwrap();
        fs::write(
            incomplete.join("manifest.json"),
            r#"{"id":"missing_logic","name":"Broken","description":"No js"}"#,
        )
        .unwrap();

        // 3) Valid widget with extra custom keys in meta.json
        let valid = root.join("my_stock_ticker");
        fs::create_dir_all(&valid).unwrap();
        fs::write(
            valid.join("manifest.json"),
            r#"{"id":"my_stock_ticker","name":"行情卡片","description":"实时行情追踪"}"#,
        )
        .unwrap();
        fs::write(valid.join("logic.js"), "function render(){}").unwrap();
        fs::write(
            valid.join("meta.json"),
            r#"{"Enabled":false,"PosX":320,"PosY":140,"CustomExtra":"keep-me","StorageJson":"{\"a\":1}"}"#,
        )
        .unwrap();

        let scanned = scan_custom_widgets_in(&root);
        assert_eq!(scanned.len(), 1);
        assert_eq!(scanned[0].id, "my_stock_ticker");
        assert_eq!(scanned[0].name, "行情卡片");
        assert!(!scanned[0].enabled);

        // Toggle ON via lossless atomic helper
        set_custom_widget_enabled(&valid, true).expect("set enabled true");
        let after = read_json_object(&valid.join("meta.json")).expect("read meta.json");
        assert_eq!(after.get("Enabled"), Some(&Value::Bool(true)));
        assert_eq!(after.get("PosX"), Some(&json!(320)));
        assert_eq!(after.get("PosY"), Some(&json!(140)));
        assert_eq!(
            after.get("CustomExtra"),
            Some(&Value::String("keep-me".to_string()))
        );
        assert_eq!(
            after.get("StorageJson"),
            Some(&Value::String("{\"a\":1}".to_string()))
        );

        // Also test default creation when meta.json did not exist
        let fresh = root.join("fresh_widget");
        fs::create_dir_all(&fresh).unwrap();
        set_custom_widget_enabled(&fresh, true).expect("create default meta.json");
        let fresh_meta = read_json_object(&fresh.join("meta.json")).expect("read fresh meta");
        assert_eq!(fresh_meta.get("Enabled"), Some(&Value::Bool(true)));
        assert_eq!(fresh_meta.get("PosX"), Some(&json!(-1)));
        assert_eq!(fresh_meta.get("PosY"), Some(&json!(-1)));
        assert_eq!(fresh_meta.get("GrantNetwork"), Some(&Value::Bool(false)));
        assert_eq!(
            fresh_meta.get("GrantSystemStats"),
            Some(&Value::Bool(false))
        );
        assert_eq!(
            fresh_meta.get("GrantClipboardRead"),
            Some(&Value::Bool(false))
        );
        assert_eq!(
            fresh_meta.get("StorageJson"),
            Some(&Value::String("{}".to_string()))
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn search_filtering_and_empty_match_clear_action() {
        let (dir, mut store) = temp_store("search_filter");
        let mut view = BeautyView::new();
        let bounds = Rect::new(0.0, 0.0, 1120.0, 720.0);

        // Case-insensitive match on "dock"
        view.set_search_query("DOCK");
        let PageLayout::Catalog {
            cards, empty_card, ..
        } = view.compute_layout(bounds, &store)
        else {
            panic!("expected Catalog");
        };
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].title, "Dock 栏美化");
        assert!(empty_card.is_none());

        // Zero matches -> renders empty-state card with "清除筛选" button
        view.set_search_query("definitely_no_such_feature_xyz");
        let PageLayout::Catalog {
            cards, empty_card, ..
        } = view.compute_layout(bounds, &store)
        else {
            panic!("expected Catalog");
        };
        assert!(cards.is_empty());
        let (_, clear_btn, _) = empty_card.expect("expected empty state card");

        let (handled, actions) =
            view.on_pointer_down(clear_btn.center_x(), clear_btn.center_y(), &mut store);
        assert!(handled);
        assert_eq!(actions, vec![BeautyAction::ClearSearchQuery]);
        assert!(view.search_query.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }
}
