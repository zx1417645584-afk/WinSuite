//! Module 4: Wallpaper Library & Native 4K Center (`wallpapers_view`).
//!
//! Implements the Monochrome Obsidian wallpaper center with:
//! - Dual mode switcher (`动态壁纸库` | `原生 4K 壁纸`)
//! - Virtualized responsive 16:10 cover grid with lazy off-thread thumbnail decode queue
//! - 7 category filters, 4 sort modes, search filtering, and batch recycle-bin deletion
//! - Native 4K control strip (FPS toggle, pause/resume, 3 inline switches, 10-slider shader tuner)
//! - Seamless integration with [`WallpaperModalHost`] (`NativeShader`, `Effects`, `Engine`).

pub mod modals;

pub use modals::{
    ModalAction, NATIVE_SHADER_SPECS, NativeShaderCaptions, NativeShaderSpec, WallpaperModal,
    WallpaperModalHost, captions_for_pack,
};

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use windows::Win32::Graphics::Direct2D::ID2D1Bitmap1;
use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;

use crate::config_store::ConfigStore;
use crate::desktop_scan::format_bytes;
use crate::ipc_client::NativeWallpaperStats;
use crate::layout::{DEFAULT_WIN_H, DEFAULT_WIN_W, Rect};
use crate::renderer::{FontWeight, FramePainter, TextAlign, TextStyle, VerticalAlign};
use crate::shell::ShellCursor;
use crate::theme::{Color, ThemePalette};
use crate::wallpaper_store::{
    CoverThumbCache, EngineSettings, NativePackInfo, WallpaperEntry, WallpaperFilter,
    WallpaperSort, filter_and_sort_entries, load_wallpaper_profile, parse_project_properties,
};
use crate::widgets::{ButtonState, ButtonVariant, LumeButton, LumeSwitch, ScrollView, ToastKind};

const PAD_X: f32 = 4.0;
const PAD_TOP: f32 = 4.0;
const PAD_BOTTOM: f32 = 18.0;
const SCROLLBAR_RESERVE: f32 = 12.0;

const TOP_ROW_H: f32 = 38.0;
const SECTION_GAP: f32 = 12.0;
const CARD_GAP: f32 = 14.0;
const LIB_CARD_H: f32 = 216.0;
const LIB_COVER_H: f32 = 132.0;
const NATIVE_CARD_H: f32 = 236.0;
const NATIVE_COVER_H: f32 = 132.0;
const CONTROL_RADIUS: f32 = 14.0;
const CARD_RADIUS: f32 = 12.0;

const FILTER_CHIPS: [(WallpaperFilter, &str); 7] = [
    (WallpaperFilter::All, "全部"),
    (WallpaperFilter::Downloaded, "工坊下载"),
    (WallpaperFilter::Scene, "场景"),
    (WallpaperFilter::Video, "视频"),
    (WallpaperFilter::Web, "网页"),
    (WallpaperFilter::Pkg, "PKG"),
    (WallpaperFilter::Other, "其他"),
];

const SORT_PILLS: [(WallpaperSort, &str); 4] = [
    (WallpaperSort::Default, "默认"),
    (WallpaperSort::Newest, "最新"),
    (WallpaperSort::Size, "大小"),
    (WallpaperSort::Name, "名称"),
];

const NATIVE_TOGGLE_SPECS: [(&str, &str, bool); 3] = [
    ("全屏遮挡暂停", "PauseOnOccluded", true),
    ("自动暂停动态壁纸", "AutoPauseWe", true),
    ("兼容呈现", "ForceCompatPresent", false),
];

/// Active sub-mode inside the Wallpaper Center tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WallpaperCenterMode {
    #[default]
    Library,
    Native4k,
}

/// High-level actions emitted by [`WallpapersView`] for the shell/worker loop to execute off-thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WallpapersAction {
    None,
    ApplyLibraryEntry(WallpaperEntry),
    ApplyNativePack(NativePackInfo),
    ApplyNativeShader,
    StopActiveWallpaper,
    PauseOrResumeNative { pause: bool },
    ToggleMute { muted: bool },
    DeleteEntries(Vec<WallpaperEntry>),
    OpenFolder(PathBuf),
    RequestRescan,
    ReapplyAfterProfileOrEngine,
    ClearSearchQuery,
    ShowToast(String, ToastKind),
    SetStatus(String),
}

/// Normalizes a preview image path into a canonical case-insensitive cover cache key.
pub fn cover_cache_key(path: &Path) -> String {
    path.to_string_lossy()
        .trim()
        .replace('/', "\\")
        .to_lowercase()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WpHitTarget {
    ModeLibrary,
    ModeNative4k,
    // Library control strip
    LibMute,
    LibStop,
    LibRefresh,
    LibBatchToggle,
    LibActiveEffects,
    LibEngineSettings,
    // Filter & sort
    Filter(WallpaperFilter),
    Sort(WallpaperSort),
    // Batch bar
    BatchSelectAll,
    BatchDeleteSelected,
    BatchExit,
    // Library cards (index into `self.entries`)
    CardBatchToggle(usize),
    CardApply(usize),
    CardEffects(usize),
    CardOpenFolder(usize),
    CardDelete(usize),
    // Empty states
    ClearFilterAndSearch,
    EmptyRescan,
    // Native 4K control strip
    NativeToggleFps,
    NativeEnableOrStop,
    NativePauseOrResume,
    NativeOpenShader,
    NativeInlineToggle(usize),
    // Native 4K cards (index into `self.native_packs`)
    NativePackApply(usize),
    NativePackShader(usize),
    NativePackFolder(usize),
}

#[derive(Debug, Clone, Copy)]
struct WpHitBox {
    rect: Rect,
    target: WpHitTarget,
    disabled: bool,
}

#[derive(Debug, Clone)]
struct LibraryCardLayout {
    entry_idx: usize,
    card_rect: Rect,
    cover_rect: Rect,
    apply_rect: Rect,
    effects_rect: Rect,
    folder_rect: Rect,
    delete_rect: Rect,
    checkbox_rect: Rect,
}

#[derive(Debug, Clone)]
struct NativeCardLayout {
    pack_idx: usize,
    card_rect: Rect,
    cover_rect: Rect,
    apply_rect: Rect,
    shader_rect: Rect,
    folder_rect: Rect,
}

#[derive(Debug, Clone)]
struct WallpapersLayout {
    content_height: f32,
    mode_container_rect: Rect,
    mode_lib_rect: Rect,
    mode_native_rect: Rect,
    summary_rect: Rect,
    // Library sections
    lib_strip_rect: Rect,
    lib_strip_btns: Vec<(WpHitTarget, &'static str, ButtonVariant, Rect, bool)>,
    filter_chips: Vec<(WallpaperFilter, &'static str, Rect)>,
    sort_pills: Vec<(WallpaperSort, &'static str, Rect)>,
    batch_bar_rect: Option<Rect>,
    batch_btns: Vec<(WpHitTarget, &'static str, ButtonVariant, Rect, bool)>,
    lib_cards: Vec<LibraryCardLayout>,
    empty_card_rect: Option<Rect>,
    empty_btn_rect: Option<(WpHitTarget, &'static str, Rect)>,
    // Native 4K sections
    native_strip_rect: Rect,
    native_strip_btns: Vec<(WpHitTarget, String, ButtonVariant, Rect, bool)>,
    native_toggle_rects: Vec<(usize, &'static str, Rect, Rect)>,
    native_cards: Vec<NativeCardLayout>,
}

/// Stateful Monochrome Obsidian Wallpaper Center view (Dynamic Library + Native 4K).
#[derive(Debug, Clone)]
pub struct WallpapersView {
    pub mode: WallpaperCenterMode,
    pub entries: Vec<WallpaperEntry>,
    pub filtered_indices: Vec<usize>,
    pub native_packs: Vec<NativePackInfo>,
    pub filter: WallpaperFilter,
    pub sort: WallpaperSort,
    pub search_query: String,
    pub active_library_file: Option<String>,
    pub native_stats: Option<NativeWallpaperStats>,
    pub engine_settings: EngineSettings,
    pub muted: bool,
    pub batch_mode: bool,
    pub selected_batch_ids: HashSet<String>,
    pub scroll: ScrollView,
    pub modal: WallpaperModalHost,
    pending_cover_requests: Vec<PathBuf>,
    requested_covers: HashSet<String>,
    hits: Vec<WpHitBox>,
    hovered_hit: Option<usize>,
    pressed_hit: Option<usize>,
    last_viewport: Rect,
    native_switches: [LumeSwitch; 3],
    native_switches_synced: bool,
}

impl Default for WallpapersView {
    fn default() -> Self {
        Self::new()
    }
}

impl WallpapersView {
    pub fn new() -> Self {
        Self {
            mode: WallpaperCenterMode::Library,
            entries: Vec::new(),
            filtered_indices: Vec::new(),
            native_packs: Vec::new(),
            filter: WallpaperFilter::All,
            sort: WallpaperSort::Default,
            search_query: String::new(),
            active_library_file: None,
            native_stats: None,
            engine_settings: EngineSettings::default(),
            muted: false,
            batch_mode: false,
            selected_batch_ids: HashSet::new(),
            scroll: ScrollView::new(),
            modal: WallpaperModalHost::new(),
            pending_cover_requests: Vec::new(),
            requested_covers: HashSet::new(),
            hits: Vec::new(),
            hovered_hit: None,
            pressed_hit: None,
            last_viewport: Rect::new(0.0, 0.0, DEFAULT_WIN_W, DEFAULT_WIN_H),
            native_switches: [
                LumeSwitch::new(true),
                LumeSwitch::new(true),
                LumeSwitch::new(false),
            ],
            native_switches_synced: false,
        }
    }

    /// Replaces scanned library & Native 4K datasets, prunes stale batch IDs, and refreshes filter/sort.
    pub fn apply_scan_result(
        &mut self,
        entries: Vec<WallpaperEntry>,
        native_packs: Vec<NativePackInfo>,
        active_library_file: Option<String>,
        engine_settings: EngineSettings,
        native_stats: Option<NativeWallpaperStats>,
    ) {
        self.entries = entries;
        self.native_packs = native_packs;
        self.active_library_file = active_library_file;
        self.engine_settings = engine_settings;
        self.native_stats = native_stats;

        let valid_ids: HashSet<&str> = self.entries.iter().map(|e| e.id.as_str()).collect();
        self.selected_batch_ids
            .retain(|id| valid_ids.contains(id.as_str()));
        if self.entries.is_empty() {
            self.batch_mode = false;
            self.selected_batch_ids.clear();
        }
        self.rebuild_filtered();
    }

    /// Updates live Native 4K host telemetry without disturbing current scroll or selection.
    pub fn apply_native_stats(&mut self, stats: Option<NativeWallpaperStats>) {
        self.native_stats = stats;
    }

    /// Updates the live search filter and resets scroll offset to the top.
    pub fn set_search_query(&mut self, q: &str) {
        if self.search_query == q {
            return;
        }
        self.search_query = q.to_string();
        self.rebuild_filtered();
        self.scroll.jump_to(0.0);
    }

    /// Switches between Dynamic Wallpaper Library and Native 4K modes, resetting scroll offset.
    pub fn set_mode(&mut self, mode: WallpaperCenterMode) {
        if self.mode == mode {
            return;
        }
        self.mode = mode;
        self.hovered_hit = None;
        self.pressed_hit = None;
        self.scroll.jump_to(0.0);
    }

    /// Updates the active category filter and resets scroll offset.
    pub fn set_filter(&mut self, filter: WallpaperFilter) {
        if self.filter == filter {
            return;
        }
        self.filter = filter;
        self.rebuild_filtered();
        self.scroll.jump_to(0.0);
    }

    /// Updates the active sort mode and resets scroll offset.
    pub fn set_sort(&mut self, sort: WallpaperSort) {
        if self.sort == sort {
            return;
        }
        self.sort = sort;
        self.rebuild_filtered();
        self.scroll.jump_to(0.0);
    }

    /// Drains up to `max_batch` deduplicated cover preview paths for off-thread decoding.
    pub fn take_pending_cover_requests(&mut self, max_batch: usize) -> Vec<PathBuf> {
        if max_batch == 0 || self.pending_cover_requests.is_empty() {
            return Vec::new();
        }
        let take_n = max_batch.min(self.pending_cover_requests.len());
        self.pending_cover_requests.drain(..take_n).collect()
    }

    /// Clears cover deduplication history so visible cards re-queue after a cache trim/clear.
    pub fn reset_cover_requests(&mut self) {
        self.requested_covers.clear();
        self.pending_cover_requests.clear();
    }

    #[inline]
    pub fn has_open_overlay(&self) -> bool {
        self.modal.is_open()
    }

    #[inline]
    pub fn is_dragging(&self) -> bool {
        self.modal.is_dragging() || self.scroll.dragging_thumb
    }

    pub fn has_active_animations(&self) -> bool {
        self.modal.has_active_animations()
            || (self.scroll.target_y - self.scroll.scroll_y).abs() >= ScrollView::STOP_EPSILON_PX
            || self.native_switches.iter().any(switch_animating)
    }

    pub fn step_animations(&mut self, dt_sec: f32) -> bool {
        let mut active = self.modal.step_animations(dt_sec);
        if self.scroll.step_animation(dt_sec) {
            active = true;
        }
        for sw in &mut self.native_switches {
            if sw.step(dt_sec) {
                active = true;
            }
        }
        active
    }

    pub fn cursor_at(&self, px: f32, py: f32) -> ShellCursor {
        if self.modal.is_open() {
            return self.modal.cursor_at(px, py);
        }
        if self.scroll.dragging_thumb {
            return ShellCursor::Hand;
        }
        if self
            .scroll
            .thumb_rect(self.last_viewport)
            .is_some_and(|r| r.contains(px, py))
        {
            return ShellCursor::Hand;
        }
        if self.find_hit_index(px, py).is_some() {
            ShellCursor::Hand
        } else {
            ShellCursor::Arrow
        }
    }

    /// Handles keyboard shortcuts (`Escape` closes active modal or exits batch selection mode).
    pub fn on_key_down(&mut self, vk: u16) -> (bool, Vec<WallpapersAction>) {
        if vk == VK_ESCAPE.0 {
            if self.modal.is_open() {
                self.modal.close();
                return (true, Vec::new());
            }
            if self.batch_mode {
                self.batch_mode = false;
                self.selected_batch_ids.clear();
                return (
                    true,
                    vec![WallpapersAction::SetStatus(
                        "已退出批量管理模式".to_string(),
                    )],
                );
            }
        }
        (false, Vec::new())
    }

    pub fn on_pointer_move(
        &mut self,
        px: f32,
        py: f32,
        store: &mut ConfigStore,
    ) -> (bool, Vec<WallpapersAction>) {
        if self.modal.is_open() {
            let (dirty, modal_actions) = self.modal.on_pointer_move(px, py, store);
            let mapped = self.translate_modal_actions(modal_actions);
            return (dirty, mapped);
        }

        let scroll_changed = self.scroll.on_pointer_move(self.last_viewport, px, py);
        if self.scroll.dragging_thumb {
            self.hovered_hit = None;
            return (true, Vec::new());
        }

        let next_hover = self.find_hit_index(px, py);
        let hover_changed = next_hover != self.hovered_hit;
        self.hovered_hit = next_hover;
        (scroll_changed || hover_changed, Vec::new())
    }

    pub fn on_pointer_down(
        &mut self,
        px: f32,
        py: f32,
        store: &mut ConfigStore,
    ) -> (bool, Vec<WallpapersAction>) {
        if self.modal.is_open() {
            let (dirty, modal_actions) = self.modal.on_pointer_down(px, py, store);
            let mapped = self.translate_modal_actions(modal_actions);
            return (dirty, mapped);
        }

        if self.scroll.on_pointer_down(self.last_viewport, px, py) {
            return (true, Vec::new());
        }

        let hit_idx = self.find_hit_index(px, py);
        self.hovered_hit = hit_idx;
        self.pressed_hit = hit_idx;

        let Some(idx) = hit_idx else {
            return (false, Vec::new());
        };
        let target = self.hits[idx].target;
        let actions = self.dispatch_hit(target, store);
        (true, actions)
    }

    pub fn on_pointer_up(&mut self, store: &mut ConfigStore) -> (bool, Vec<WallpapersAction>) {
        if self.modal.is_open() {
            let (dirty, modal_actions) = self.modal.on_pointer_up(store);
            let mapped = self.translate_modal_actions(modal_actions);
            return (dirty, mapped);
        }
        let had_drag = self.scroll.dragging_thumb;
        let had_press = self.pressed_hit.take().is_some();
        self.scroll.on_pointer_up();
        (had_drag || had_press, Vec::new())
    }

    pub fn on_mouse_leave(&mut self) -> bool {
        let changed =
            self.hovered_hit.is_some() || self.pressed_hit.is_some() || self.scroll.scrollbar_hovered;
        self.hovered_hit = None;
        self.pressed_hit = None;
        self.scroll.scrollbar_hovered = false;
        changed
    }

    pub fn on_wheel(&mut self, bounds: Rect, delta_lines: f32, px: f32, py: f32) -> bool {
        if self.modal.is_open() {
            return self.modal.on_wheel(bounds, delta_lines, px, py);
        }
        self.last_viewport = bounds;
        if bounds.contains(px, py) {
            self.scroll.on_wheel(delta_lines);
            return self.scroll.is_scrollable();
        }
        false
    }

    fn rebuild_filtered(&mut self) {
        self.filtered_indices = filter_and_sort_entries(
            &self.entries,
            self.filter,
            self.sort,
            &self.search_query,
            self.active_library_file.as_deref(),
        );
    }

    fn find_hit_index(&self, px: f32, py: f32) -> Option<usize> {
        if !self.last_viewport.is_empty() && !self.last_viewport.contains(px, py) {
            return None;
        }
        for (idx, hb) in self.hits.iter().enumerate().rev() {
            if !hb.disabled && hb.rect.contains(px, py) {
                return Some(idx);
            }
        }
        None
    }

    fn translate_modal_actions(&mut self, actions: Vec<ModalAction>) -> Vec<WallpapersAction> {
        let mut out = Vec::with_capacity(actions.len());
        for act in actions {
            match act {
                ModalAction::None | ModalAction::Close => {}
                ModalAction::ApplyNativeShader => {
                    out.push(WallpapersAction::ApplyNativeShader);
                }
                ModalAction::SaveAndApplyEffects { .. } => {
                    out.push(WallpapersAction::ReapplyAfterProfileOrEngine);
                }
                ModalAction::SaveAndApplyEngine(settings) => {
                    self.engine_settings = settings;
                    out.push(WallpapersAction::ReapplyAfterProfileOrEngine);
                }
                ModalAction::ShowToast(msg, kind) => {
                    out.push(WallpapersAction::ShowToast(msg, kind));
                }
            }
        }
        out
    }

    fn dispatch_hit(&mut self, target: WpHitTarget, store: &mut ConfigStore) -> Vec<WallpapersAction> {
        let mut actions = Vec::new();
        match target {
            WpHitTarget::ModeLibrary => {
                self.set_mode(WallpaperCenterMode::Library);
            }
            WpHitTarget::ModeNative4k => {
                self.set_mode(WallpaperCenterMode::Native4k);
            }
            WpHitTarget::LibMute => {
                self.muted = !self.muted;
                actions.push(WallpapersAction::ToggleMute { muted: self.muted });
                actions.push(WallpapersAction::SetStatus(if self.muted {
                    "已切换壁纸静音".to_string()
                } else {
                    "已恢复壁纸有声".to_string()
                }));
            }
            WpHitTarget::LibStop => {
                actions.push(WallpapersAction::StopActiveWallpaper);
            }
            WpHitTarget::LibRefresh | WpHitTarget::EmptyRescan => {
                actions.push(WallpapersAction::RequestRescan);
            }
            WpHitTarget::LibBatchToggle => {
                self.batch_mode = !self.batch_mode;
                if !self.batch_mode {
                    self.selected_batch_ids.clear();
                }
            }
            WpHitTarget::LibActiveEffects => {
                if let Some(entry) = self.find_active_library_entry().cloned() {
                    self.open_effects_for_entry(&entry, &mut actions);
                } else {
                    actions.push(WallpapersAction::ShowToast(
                        "当前没有正在运行的动态壁纸，请先在下方选择壁纸或点击卡片“动效”".to_string(),
                        ToastKind::Info,
                    ));
                }
            }
            WpHitTarget::LibEngineSettings => {
                self.modal.open_engine(self.engine_settings.clone());
            }
            WpHitTarget::Filter(f) => {
                self.set_filter(f);
            }
            WpHitTarget::Sort(s) => {
                self.set_sort(s);
            }
            WpHitTarget::BatchSelectAll => {
                for &idx in &self.filtered_indices {
                    if let Some(e) = self.entries.get(idx) {
                        self.selected_batch_ids.insert(e.id.clone());
                    }
                }
            }
            WpHitTarget::BatchDeleteSelected => {
                let to_delete: Vec<WallpaperEntry> = self
                    .entries
                    .iter()
                    .filter(|e| self.selected_batch_ids.contains(&e.id))
                    .cloned()
                    .collect();
                if to_delete.is_empty() {
                    actions.push(WallpapersAction::ShowToast(
                        "请先勾选要删除的壁纸".to_string(),
                        ToastKind::Info,
                    ));
                } else {
                    self.selected_batch_ids.clear();
                    self.batch_mode = false;
                    actions.push(WallpapersAction::DeleteEntries(to_delete));
                }
            }
            WpHitTarget::BatchExit => {
                self.batch_mode = false;
                self.selected_batch_ids.clear();
            }
            WpHitTarget::CardBatchToggle(entry_idx) => {
                if let Some(entry) = self.entries.get(entry_idx) {
                    if !self.selected_batch_ids.remove(&entry.id) {
                        self.selected_batch_ids.insert(entry.id.clone());
                    }
                }
            }
            WpHitTarget::CardApply(entry_idx) => {
                if let Some(entry) = self.entries.get(entry_idx).cloned() {
                    actions.push(WallpapersAction::ApplyLibraryEntry(entry));
                }
            }
            WpHitTarget::CardEffects(entry_idx) => {
                if let Some(entry) = self.entries.get(entry_idx).cloned() {
                    self.open_effects_for_entry(&entry, &mut actions);
                }
            }
            WpHitTarget::CardOpenFolder(entry_idx) => {
                if let Some(entry) = self.entries.get(entry_idx) {
                    actions.push(WallpapersAction::OpenFolder(entry.dir.clone()));
                }
            }
            WpHitTarget::CardDelete(entry_idx) => {
                if let Some(entry) = self.entries.get(entry_idx).cloned() {
                    actions.push(WallpapersAction::DeleteEntries(vec![entry]));
                }
            }
            WpHitTarget::ClearFilterAndSearch => {
                self.filter = WallpaperFilter::All;
                self.search_query.clear();
                self.rebuild_filtered();
                self.scroll.jump_to(0.0);
                actions.push(WallpapersAction::ClearSearchQuery);
            }
            WpHitTarget::NativeToggleFps => {
                let cur = store.get_i32(("NativeWallpaper", "TargetFps"), 60);
                let next = if cur <= 30 { 60 } else { 30 };
                store.set_i32(("NativeWallpaper", "TargetFps"), next);
                match store.save_atomic() {
                    Ok(()) => {
                        actions.push(WallpapersAction::ApplyNativeShader);
                        actions.push(WallpapersAction::ShowToast(
                            format!("原生 4K 目标帧率已切换为 {next}fps"),
                            ToastKind::Info,
                        ));
                    }
                    Err(e) => {
                        actions.push(WallpapersAction::ShowToast(
                            format!("保存原生 4K 帧率失败: {e}"),
                            ToastKind::Error,
                        ));
                    }
                }
            }
            WpHitTarget::NativeEnableOrStop => {
                if self.is_native_running(store) {
                    actions.push(WallpapersAction::StopActiveWallpaper);
                } else if let Some(pack) = self.resolve_active_native_pack(store).cloned() {
                    actions.push(WallpapersAction::ApplyNativePack(pack));
                } else {
                    actions.push(WallpapersAction::ShowToast(
                        "未扫描到可用的原生 4K 壁纸资源包".to_string(),
                        ToastKind::Warning,
                    ));
                }
            }
            WpHitTarget::NativePauseOrResume => {
                let is_paused = self.native_stats.as_ref().is_some_and(|s| s.is_paused);
                actions.push(WallpapersAction::PauseOrResumeNative { pause: !is_paused });
            }
            WpHitTarget::NativeOpenShader => {
                let (pack_id, pack_title) = self.active_native_pack_identity(store);
                self.modal.open_native_shader(pack_id, pack_title, store);
            }
            WpHitTarget::NativeInlineToggle(idx) => {
                if let Some(&(label, key, default_val)) = NATIVE_TOGGLE_SPECS.get(idx) {
                    let cur = read_native_toggle(store, key, default_val);
                    let next = !cur;
                    store.set_bool(("NativeWallpaper", key), next);
                    if key == "PauseOnOccluded" {
                        store.set_bool(("NativeWallpaper", "PauseWhenOccluded"), next);
                    }
                    self.native_switches[idx].set_checked(next);
                    match store.save_atomic() {
                        Ok(()) => {
                            actions.push(WallpapersAction::ApplyNativeShader);
                            actions.push(WallpapersAction::SetStatus(format!(
                                "{}：{}",
                                label,
                                if next { "已开启" } else { "已关闭" }
                            )));
                        }
                        Err(e) => {
                            actions.push(WallpapersAction::ShowToast(
                                format!("保存原生 4K 选项失败: {e}"),
                                ToastKind::Error,
                            ));
                        }
                    }
                }
            }
            WpHitTarget::NativePackApply(pack_idx) => {
                if let Some(pack) = self.native_packs.get(pack_idx).cloned() {
                    actions.push(WallpapersAction::ApplyNativePack(pack));
                }
            }
            WpHitTarget::NativePackShader(pack_idx) => {
                if let Some(pack) = self.native_packs.get(pack_idx) {
                    self.modal
                        .open_native_shader(pack.id.clone(), pack.title.clone(), store);
                }
            }
            WpHitTarget::NativePackFolder(pack_idx) => {
                if let Some(pack) = self.native_packs.get(pack_idx) {
                    actions.push(WallpapersAction::OpenFolder(pack.dir.clone()));
                }
            }
        }
        actions
    }

    fn open_effects_for_entry(
        &mut self,
        entry: &WallpaperEntry,
        actions: &mut Vec<WallpapersAction>,
    ) {
        let Some(ref proj) = entry.project_json_path else {
            actions.push(WallpapersAction::ShowToast(
                "该壁纸缺少 project.json，不支持自定义动效参数".to_string(),
                ToastKind::Info,
            ));
            return;
        };
        let props = parse_project_properties(proj);
        let values = load_wallpaper_profile(proj);
        self.modal
            .open_effects(entry.title.clone(), proj.clone(), props, values);
    }

    fn sync_native_switches(&mut self, store: &ConfigStore) {
        for (i, &(_, key, default_val)) in NATIVE_TOGGLE_SPECS.iter().enumerate() {
            let val = read_native_toggle(store, key, default_val);
            if !self.native_switches_synced {
                self.native_switches[i].set_checked_immediate(val);
            } else if self.native_switches[i].checked != val {
                self.native_switches[i].set_checked(val);
            }
        }
        self.native_switches_synced = true;
    }

    fn is_native_running(&self, store: &ConfigStore) -> bool {
        self.native_stats.as_ref().is_some_and(|s| s.is_running)
            || store.get_bool(("NativeWallpaper", "Enabled"), false)
    }

    fn active_native_pack_id(&self, store: &ConfigStore) -> String {
        if let Some(ref stats) = self.native_stats {
            let id = stats.active_id.trim();
            if !id.is_empty() {
                return id.to_string();
            }
        }
        store.get_str(("NativeWallpaper", "ActiveWallpaperId"), "")
    }

    fn resolve_active_native_pack(&self, store: &ConfigStore) -> Option<&NativePackInfo> {
        let active_id = self.active_native_pack_id(store);
        if !active_id.is_empty() {
            if let Some(found) = self
                .native_packs
                .iter()
                .find(|p| p.id.eq_ignore_ascii_case(&active_id))
            {
                return Some(found);
            }
        }
        self.native_packs.first()
    }

    fn active_native_pack_identity(&self, store: &ConfigStore) -> (String, String) {
        if let Some(pack) = self.resolve_active_native_pack(store) {
            return (pack.id.clone(), pack.title.clone());
        }
        let id = self.active_native_pack_id(store);
        if !id.is_empty() {
            return (id.clone(), id);
        }
        ("default".to_string(), "原生 4K 壁纸".to_string())
    }

    fn find_active_library_entry(&self) -> Option<&WallpaperEntry> {
        let active_norm = self
            .active_library_file
            .as_deref()
            .map(normalize_path_str)
            .filter(|s| !s.is_empty())?;
        self.entries
            .iter()
            .find(|e| is_entry_active(e, Some(active_norm.as_str())))
    }

    fn enqueue_cover_path<T>(&mut self, path: &Path, covers: &CoverThumbCache<T>) {
        let key = cover_cache_key(path);
        if key.is_empty() {
            return;
        }
        if covers.contains_key(&key) {
            return;
        }
        let raw = path.to_string_lossy();
        if raw.as_ref() != key && covers.contains_key(raw.as_ref()) {
            return;
        }
        if self.requested_covers.insert(key) {
            self.pending_cover_requests.push(path.to_path_buf());
        }
    }

    /// Computes visible card layout and enqueues uncached visible preview paths for off-thread decode.
    pub fn queue_visible_covers<T>(
        &mut self,
        bounds: Rect,
        store: &ConfigStore,
        covers: &CoverThumbCache<T>,
    ) {
        let layout = self.build_layout(bounds, store);
        match self.mode {
            WallpaperCenterMode::Library => {
                let paths: Vec<PathBuf> = layout
                    .lib_cards
                    .iter()
                    .filter_map(|c| self.entries.get(c.entry_idx))
                    .filter_map(|e| e.preview_path.clone())
                    .collect();
                for path in paths {
                    self.enqueue_cover_path(&path, covers);
                }
            }
            WallpaperCenterMode::Native4k => {
                let paths: Vec<PathBuf> = layout
                    .native_cards
                    .iter()
                    .filter_map(|c| self.native_packs.get(c.pack_idx))
                    .filter_map(|p| p.preview_path.clone().or_else(|| p.bg_path.clone()))
                    .collect();
                for path in paths {
                    self.enqueue_cover_path(&path, covers);
                }
            }
        }
    }

    fn build_layout(&mut self, bounds: Rect, store: &ConfigStore) -> WallpapersLayout {
        self.last_viewport = bounds;
        let first = self.compute_layout_pass(bounds, store);
        self.scroll.set_bounds(bounds.h, first.content_height);
        // Second pass only if scroll_y was clamped by updated content_height so hit rects stay exact.
        let layout = self.compute_layout_pass(bounds, store);
        self.rebuild_hit_boxes(&layout);
        layout
    }

    fn compute_layout_pass(&self, bounds: Rect, store: &ConfigStore) -> WallpapersLayout {
        let scroll_y = self.scroll.scroll_y;
        let inner_x = bounds.x + PAD_X;
        let inner_w = (bounds.w - PAD_X * 2.0 - SCROLLBAR_RESERVE).max(240.0);
        let to_screen_y = |cy: f32| bounds.y + cy - scroll_y;

        let mut cy = PAD_TOP;

        // 1. Top row: segmented mode pills on left + summary count on right
        let top_row_rect = Rect::new(inner_x, to_screen_y(cy), inner_w, TOP_ROW_H);
        let mode_container_rect = Rect::new(inner_x, top_row_rect.y + 2.0, 228.0, 34.0);
        let mode_lib_rect = Rect::new(
            mode_container_rect.x + 3.0,
            mode_container_rect.y + 3.0,
            108.0,
            28.0,
        );
        let mode_native_rect = Rect::new(
            mode_lib_rect.right() + 6.0,
            mode_container_rect.y + 3.0,
            108.0,
            28.0,
        );
        let summary_x = mode_container_rect.right() + 12.0;
        let summary_rect = Rect::new(
            summary_x,
            top_row_rect.y,
            (top_row_rect.right() - summary_x).max(0.0),
            TOP_ROW_H,
        );
        cy += TOP_ROW_H + SECTION_GAP;

        let mut lib_strip_rect = Rect::ZERO;
        let mut lib_strip_btns = Vec::new();
        let mut filter_chips = Vec::new();
        let mut sort_pills = Vec::new();
        let mut batch_bar_rect = None;
        let mut batch_btns = Vec::new();
        let mut lib_cards = Vec::new();
        let mut empty_card_rect = None;
        let mut empty_btn_rect = None;

        let mut native_strip_rect = Rect::ZERO;
        let mut native_strip_btns = Vec::new();
        let mut native_toggle_rects = Vec::new();
        let mut native_cards = Vec::new();

        match self.mode {
            WallpaperCenterMode::Library => {
                // 2. Library Control Strip
                let compact_strip = inner_w < 790.0;
                let strip_h = if compact_strip { 92.0 } else { 58.0 };
                lib_strip_rect = Rect::new(inner_x, to_screen_y(cy), inner_w, strip_h);

                let has_active_effects = self
                    .find_active_library_entry()
                    .and_then(|e| e.project_json_path.as_ref())
                    .is_some();
                let btn_specs: [(WpHitTarget, &'static str, ButtonVariant, f32, bool); 6] = [
                    (
                        WpHitTarget::LibMute,
                        if self.muted { "有声" } else { "静音" },
                        ButtonVariant::Secondary,
                        56.0,
                        false,
                    ),
                    (WpHitTarget::LibStop, "停止", ButtonVariant::Danger, 56.0, false),
                    (
                        WpHitTarget::LibRefresh,
                        "刷新",
                        ButtonVariant::Secondary,
                        56.0,
                        false,
                    ),
                    (
                        WpHitTarget::LibBatchToggle,
                        "批量管理",
                        if self.batch_mode {
                            ButtonVariant::Primary
                        } else {
                            ButtonVariant::Secondary
                        },
                        74.0,
                        false,
                    ),
                    (
                        WpHitTarget::LibActiveEffects,
                        "当前动效",
                        ButtonVariant::Secondary,
                        74.0,
                        !has_active_effects,
                    ),
                    (
                        WpHitTarget::LibEngineSettings,
                        "引擎设置",
                        ButtonVariant::Secondary,
                        74.0,
                        false,
                    ),
                ];

                let btn_h = 30.0;
                let btn_gap = 6.0;
                let total_btn_w: f32 =
                    btn_specs.iter().map(|s| s.3).sum::<f32>() + btn_gap * (btn_specs.len() as f32 - 1.0);
                let (mut bx, by) = if compact_strip {
                    (lib_strip_rect.x + 14.0, lib_strip_rect.bottom() - btn_h - 10.0)
                } else {
                    (
                        (lib_strip_rect.right() - 14.0 - total_btn_w).max(lib_strip_rect.x + 14.0),
                        lib_strip_rect.y + (strip_h - btn_h) * 0.5,
                    )
                };
                for (target, label, variant, bw, disabled) in btn_specs {
                    lib_strip_btns.push((
                        target,
                        label,
                        variant,
                        Rect::new(bx, by, bw, btn_h),
                        disabled,
                    ));
                    bx += bw + btn_gap;
                }
                cy += strip_h + SECTION_GAP;

                // 3. Filter & Sort bar
                let chip_h = 28.0;
                let chip_gap = 6.0;
                let filter_widths: [f32; 7] = [50.0, 74.0, 50.0, 50.0, 50.0, 52.0, 50.0];
                let total_filter_w: f32 =
                    filter_widths.iter().sum::<f32>() + chip_gap * (filter_widths.len() as f32 - 1.0);
                let sort_w = 50.0;
                let total_sort_w = sort_w * (SORT_PILLS.len() as f32)
                    + chip_gap * (SORT_PILLS.len() as f32 - 1.0);
                let split_filter_rows = inner_w < total_filter_w + total_sort_w + 18.0;

                let mut fx = inner_x;
                let fy = to_screen_y(cy);
                for (idx, &(filter, label)) in FILTER_CHIPS.iter().enumerate() {
                    let w = filter_widths[idx];
                    filter_chips.push((filter, label, Rect::new(fx, fy, w, chip_h)));
                    fx += w + chip_gap;
                }
                let (mut sx, sy) = if split_filter_rows {
                    (inner_x, fy + chip_h + 8.0)
                } else {
                    ((inner_x + inner_w - total_sort_w).max(fx + 8.0), fy)
                };
                for &(sort, label) in &SORT_PILLS {
                    sort_pills.push((sort, label, Rect::new(sx, sy, sort_w, chip_h)));
                    sx += sort_w + chip_gap;
                }
                cy += if split_filter_rows {
                    chip_h * 2.0 + 8.0
                } else {
                    chip_h
                } + SECTION_GAP;

                // 4. Optional Batch Action Bar
                if self.batch_mode {
                    let bar_h = 44.0;
                    let rect = Rect::new(inner_x, to_screen_y(cy), inner_w, bar_h);
                    batch_bar_rect = Some(rect);
                    let bh = 28.0;
                    let by = rect.y + (bar_h - bh) * 0.5;
                    let exit_w = 74.0;
                    let del_w = 82.0;
                    let all_w = 74.0;
                    let exit_r = Rect::new(rect.right() - 12.0 - exit_w, by, exit_w, bh);
                    let del_r = Rect::new(exit_r.x - 8.0 - del_w, by, del_w, bh);
                    let all_r = Rect::new(del_r.x - 8.0 - all_w, by, all_w, bh);
                    batch_btns.push((
                        WpHitTarget::BatchSelectAll,
                        "全选当前",
                        ButtonVariant::Secondary,
                        all_r,
                        self.filtered_indices.is_empty(),
                    ));
                    batch_btns.push((
                        WpHitTarget::BatchDeleteSelected,
                        "删除选中",
                        ButtonVariant::Danger,
                        del_r,
                        self.selected_batch_ids.is_empty(),
                    ));
                    batch_btns.push((
                        WpHitTarget::BatchExit,
                        "退出批量",
                        ButtonVariant::Ghost,
                        exit_r,
                        false,
                    ));
                    cy += bar_h + SECTION_GAP;
                }

                // 5. Virtualized Responsive Cover Grid (or Empty State)
                if self.filtered_indices.is_empty() {
                    let empty_h = 164.0;
                    let er = Rect::new(inner_x, to_screen_y(cy), inner_w, empty_h);
                    empty_card_rect = Some(er);
                    let bw = 112.0;
                    let bh = 32.0;
                    let br = Rect::new(er.center_x() - bw * 0.5, er.y + 104.0, bw, bh);
                    if self.entries.is_empty() {
                        empty_btn_rect = Some((WpHitTarget::EmptyRescan, "刷新扫描", br));
                    } else {
                        empty_btn_rect = Some((WpHitTarget::ClearFilterAndSearch, "清除筛选", br));
                    }
                    cy += empty_h;
                } else {
                    let cols = (((inner_w + CARD_GAP) / 260.0).floor() as usize).clamp(2, 4);
                    let card_w =
                        ((inner_w - CARD_GAP * ((cols - 1) as f32)) / (cols as f32)).max(160.0);
                    let total = self.filtered_indices.len();
                    let total_rows = total.div_ceil(cols);
                    let stride = LIB_CARD_H + CARD_GAP;
                    let grid_top = cy;
                    let grid_h = (total_rows as f32) * LIB_CARD_H
                        + (total_rows.saturating_sub(1) as f32) * CARD_GAP;

                    let vis_top = (scroll_y - grid_top).max(0.0);
                    let vis_bot = (scroll_y + bounds.h - grid_top).max(0.0);
                    let start_row = if vis_bot <= 0.0 {
                        0
                    } else {
                        ((vis_top / stride).floor() as usize)
                            .saturating_sub(1)
                            .min(total_rows)
                    };
                    let end_row = if vis_bot <= 0.0 {
                        0
                    } else {
                        (((vis_bot / stride).ceil() as usize) + 1).min(total_rows)
                    };

                    for row in start_row..end_row {
                        for col in 0..cols {
                            let vis_idx = row * cols + col;
                            if vis_idx >= total {
                                break;
                            }
                            let entry_idx = self.filtered_indices[vis_idx];
                            let cx = inner_x + (col as f32) * (card_w + CARD_GAP);
                            let card_y = to_screen_y(grid_top + (row as f32) * stride);
                            let card_rect = Rect::new(cx, card_y, card_w, LIB_CARD_H);
                            let cover_rect = Rect::new(cx, card_y, card_w, LIB_COVER_H);
                            let checkbox_rect = Rect::new(cover_rect.right() - 28.0, cover_rect.y + 8.0, 20.0, 20.0);

                            // Bottom action row: [设为壁纸/使用中] [动效] [目录] [删除]
                            let pad = 10.0;
                            let btn_y = card_rect.bottom() - 35.0;
                            let btn_h = 25.0;
                            let gap = 5.0;
                            let mini_w = 40.0;
                            let avail_w = (card_w - pad * 2.0).max(120.0);
                            let primary_w = (avail_w - mini_w * 3.0 - gap * 3.0).max(52.0);
                            let apply_rect = Rect::new(cx + pad, btn_y, primary_w, btn_h);
                            let effects_rect = Rect::new(apply_rect.right() + gap, btn_y, mini_w, btn_h);
                            let folder_rect = Rect::new(effects_rect.right() + gap, btn_y, mini_w, btn_h);
                            let delete_rect = Rect::new(folder_rect.right() + gap, btn_y, mini_w, btn_h);

                            lib_cards.push(LibraryCardLayout {
                                entry_idx,
                                card_rect,
                                cover_rect,
                                apply_rect,
                                effects_rect,
                                folder_rect,
                                delete_rect,
                                checkbox_rect,
                            });
                        }
                    }
                    cy += grid_h;
                }
            }
            WallpaperCenterMode::Native4k => {
                // 2. Native 4K Control Strip + 3 Inline Toggles
                let compact_native = inner_w < 820.0;
                let strip_h = if compact_native { 134.0 } else { 104.0 };
                native_strip_rect = Rect::new(inner_x, to_screen_y(cy), inner_w, strip_h);

                let running = self.is_native_running(store);
                let paused = self.native_stats.as_ref().is_some_and(|s| s.is_paused);
                let target_fps = store.get_i32(("NativeWallpaper", "TargetFps"), 60).clamp(15, 144);
                let fps_label = format!("{}fps", if target_fps <= 30 { 30 } else { 60 });

                let btn_specs: [(WpHitTarget, String, ButtonVariant, f32, bool); 4] = [
                    (
                        WpHitTarget::NativeToggleFps,
                        fps_label,
                        ButtonVariant::Secondary,
                        60.0,
                        false,
                    ),
                    (
                        WpHitTarget::NativeEnableOrStop,
                        if running {
                            "停止并释放显存".to_string()
                        } else {
                            "启用原生 4K".to_string()
                        },
                        if running {
                            ButtonVariant::Danger
                        } else {
                            ButtonVariant::Primary
                        },
                        if running { 114.0 } else { 94.0 },
                        false,
                    ),
                    (
                        WpHitTarget::NativePauseOrResume,
                        if paused { "继续".to_string() } else { "暂停".to_string() },
                        ButtonVariant::Secondary,
                        56.0,
                        !running,
                    ),
                    (
                        WpHitTarget::NativeOpenShader,
                        "10 项着色器调参".to_string(),
                        ButtonVariant::Secondary,
                        116.0,
                        false,
                    ),
                ];

                let btn_h = 30.0;
                let btn_gap = 6.0;
                let total_btn_w: f32 =
                    btn_specs.iter().map(|s| s.3).sum::<f32>() + btn_gap * (btn_specs.len() as f32 - 1.0);
                let (mut bx, by) = if compact_native {
                    (native_strip_rect.x + 14.0, native_strip_rect.y + 48.0)
                } else {
                    (
                        (native_strip_rect.right() - 14.0 - total_btn_w)
                            .max(native_strip_rect.x + 14.0),
                        native_strip_rect.y + 13.0,
                    )
                };
                for (target, label, variant, bw, disabled) in btn_specs {
                    native_strip_btns.push((
                        target,
                        label,
                        variant,
                        Rect::new(bx, by, bw, btn_h),
                        disabled,
                    ));
                    bx += bw + btn_gap;
                }

                // Bottom row inside Native 4K control strip: 3 compact inline toggles
                let toggle_y = native_strip_rect.bottom() - 34.0;
                let toggle_h = 26.0;
                let mut tx = native_strip_rect.x + 14.0;
                let toggle_widths: [f32; 3] = [148.0, 174.0, 126.0];
                for (idx, &(label, _, _)) in NATIVE_TOGGLE_SPECS.iter().enumerate() {
                    let tw = toggle_widths[idx];
                    let hit_r = Rect::new(tx, toggle_y, tw, toggle_h);
                    let sw_r = Rect::new(
                        hit_r.x,
                        hit_r.y + (toggle_h - LumeSwitch::HEIGHT) * 0.5,
                        LumeSwitch::WIDTH,
                        LumeSwitch::HEIGHT,
                    );
                    native_toggle_rects.push((idx, label, hit_r, sw_r));
                    tx += tw + 16.0;
                }

                cy += strip_h + SECTION_GAP;

                // 3. Native 4K Pack Grid (or Empty State)
                if self.native_packs.is_empty() {
                    let empty_h = 156.0;
                    let er = Rect::new(inner_x, to_screen_y(cy), inner_w, empty_h);
                    empty_card_rect = Some(er);
                    let bw = 112.0;
                    let bh = 32.0;
                    let br = Rect::new(er.center_x() - bw * 0.5, er.y + 98.0, bw, bh);
                    empty_btn_rect = Some((WpHitTarget::EmptyRescan, "刷新扫描", br));
                    cy += empty_h;
                } else {
                    let cols = (((inner_w + CARD_GAP) / 300.0).floor() as usize).clamp(2, 3);
                    let card_w =
                        ((inner_w - CARD_GAP * ((cols - 1) as f32)) / (cols as f32)).max(200.0);
                    let total = self.native_packs.len();
                    let total_rows = total.div_ceil(cols);
                    let stride = NATIVE_CARD_H + CARD_GAP;
                    let grid_top = cy;
                    let grid_h = (total_rows as f32) * NATIVE_CARD_H
                        + (total_rows.saturating_sub(1) as f32) * CARD_GAP;

                    let vis_top = (scroll_y - grid_top).max(0.0);
                    let vis_bot = (scroll_y + bounds.h - grid_top).max(0.0);
                    let start_row = if vis_bot <= 0.0 {
                        0
                    } else {
                        ((vis_top / stride).floor() as usize)
                            .saturating_sub(1)
                            .min(total_rows)
                    };
                    let end_row = if vis_bot <= 0.0 {
                        0
                    } else {
                        (((vis_bot / stride).ceil() as usize) + 1).min(total_rows)
                    };

                    for row in start_row..end_row {
                        for col in 0..cols {
                            let pack_idx = row * cols + col;
                            if pack_idx >= total {
                                break;
                            }
                            let cx = inner_x + (col as f32) * (card_w + CARD_GAP);
                            let card_y = to_screen_y(grid_top + (row as f32) * stride);
                            let card_rect = Rect::new(cx, card_y, card_w, NATIVE_CARD_H);
                            let cover_rect = Rect::new(cx, card_y, card_w, NATIVE_COVER_H);

                            let pad = 12.0;
                            let btn_y = card_rect.bottom() - 38.0;
                            let btn_h = 26.0;
                            let gap = 6.0;
                            let folder_w = 68.0;
                            let shader_w = 78.0;
                            let avail_w = (card_w - pad * 2.0).max(160.0);
                            let apply_w = (avail_w - folder_w - shader_w - gap * 2.0).max(64.0);
                            let apply_rect = Rect::new(cx + pad, btn_y, apply_w, btn_h);
                            let shader_rect =
                                Rect::new(apply_rect.right() + gap, btn_y, shader_w, btn_h);
                            let folder_rect =
                                Rect::new(shader_rect.right() + gap, btn_y, folder_w, btn_h);

                            native_cards.push(NativeCardLayout {
                                pack_idx,
                                card_rect,
                                cover_rect,
                                apply_rect,
                                shader_rect,
                                folder_rect,
                            });
                        }
                    }
                    cy += grid_h;
                }
            }
        }

        let content_height = cy + PAD_BOTTOM;

        WallpapersLayout {
            content_height,
            mode_container_rect,
            mode_lib_rect,
            mode_native_rect,
            summary_rect,
            lib_strip_rect,
            lib_strip_btns,
            filter_chips,
            sort_pills,
            batch_bar_rect,
            batch_btns,
            lib_cards,
            empty_card_rect,
            empty_btn_rect,
            native_strip_rect,
            native_strip_btns,
            native_toggle_rects,
            native_cards,
        }
    }

    fn rebuild_hit_boxes(&mut self, layout: &WallpapersLayout) {
        self.hits.clear();
        self.hits.push(WpHitBox {
            rect: layout.mode_lib_rect,
            target: WpHitTarget::ModeLibrary,
            disabled: false,
        });
        self.hits.push(WpHitBox {
            rect: layout.mode_native_rect,
            target: WpHitTarget::ModeNative4k,
            disabled: false,
        });

        match self.mode {
            WallpaperCenterMode::Library => {
                for &(target, _, _, rect, disabled) in &layout.lib_strip_btns {
                    self.hits.push(WpHitBox {
                        rect,
                        target,
                        disabled,
                    });
                }
                for &(filter, _, rect) in &layout.filter_chips {
                    self.hits.push(WpHitBox {
                        rect,
                        target: WpHitTarget::Filter(filter),
                        disabled: false,
                    });
                }
                for &(sort, _, rect) in &layout.sort_pills {
                    self.hits.push(WpHitBox {
                        rect,
                        target: WpHitTarget::Sort(sort),
                        disabled: false,
                    });
                }
                for &(target, _, _, rect, disabled) in &layout.batch_btns {
                    self.hits.push(WpHitBox {
                        rect,
                        target,
                        disabled,
                    });
                }
                if let Some((target, _, rect)) = layout.empty_btn_rect {
                    self.hits.push(WpHitBox {
                        rect,
                        target,
                        disabled: false,
                    });
                }
                for card in &layout.lib_cards {
                    if self.batch_mode {
                        self.hits.push(WpHitBox {
                            rect: card.card_rect,
                            target: WpHitTarget::CardBatchToggle(card.entry_idx),
                            disabled: false,
                        });
                    } else {
                        let has_effects = self
                            .entries
                            .get(card.entry_idx)
                            .and_then(|e| e.project_json_path.as_ref())
                            .is_some();
                        self.hits.push(WpHitBox {
                            rect: card.apply_rect,
                            target: WpHitTarget::CardApply(card.entry_idx),
                            disabled: false,
                        });
                        self.hits.push(WpHitBox {
                            rect: card.effects_rect,
                            target: WpHitTarget::CardEffects(card.entry_idx),
                            disabled: !has_effects,
                        });
                        self.hits.push(WpHitBox {
                            rect: card.folder_rect,
                            target: WpHitTarget::CardOpenFolder(card.entry_idx),
                            disabled: false,
                        });
                        self.hits.push(WpHitBox {
                            rect: card.delete_rect,
                            target: WpHitTarget::CardDelete(card.entry_idx),
                            disabled: false,
                        });
                    }
                }
            }
            WallpaperCenterMode::Native4k => {
                for (target, _, _, rect, disabled) in &layout.native_strip_btns {
                    self.hits.push(WpHitBox {
                        rect: *rect,
                        target: *target,
                        disabled: *disabled,
                    });
                }
                for &(idx, _, hit_rect, _) in &layout.native_toggle_rects {
                    self.hits.push(WpHitBox {
                        rect: hit_rect,
                        target: WpHitTarget::NativeInlineToggle(idx),
                        disabled: false,
                    });
                }
                if let Some((target, _, rect)) = layout.empty_btn_rect {
                    self.hits.push(WpHitBox {
                        rect,
                        target,
                        disabled: false,
                    });
                }
                for card in &layout.native_cards {
                    self.hits.push(WpHitBox {
                        rect: card.apply_rect,
                        target: WpHitTarget::NativePackApply(card.pack_idx),
                        disabled: false,
                    });
                    self.hits.push(WpHitBox {
                        rect: card.shader_rect,
                        target: WpHitTarget::NativePackShader(card.pack_idx),
                        disabled: false,
                    });
                    self.hits.push(WpHitBox {
                        rect: card.folder_rect,
                        target: WpHitTarget::NativePackFolder(card.pack_idx),
                        disabled: false,
                    });
                }
            }
        }
    }

    fn hit_state(&self, target: WpHitTarget, disabled: bool) -> ButtonState {
        let hovered = self
            .hovered_hit
            .and_then(|i| self.hits.get(i))
            .is_some_and(|h| h.target == target);
        let pressed = self
            .pressed_hit
            .and_then(|i| self.hits.get(i))
            .is_some_and(|h| h.target == target);
        ButtonState {
            hovered,
            pressed,
            disabled,
        }
    }

    pub fn paint(
        &mut self,
        painter: &mut FramePainter<'_>,
        bounds: Rect,
        palette: &ThemePalette,
        store: &ConfigStore,
        covers: &mut CoverThumbCache<ID2D1Bitmap1>,
    ) {
        if bounds.is_empty() {
            return;
        }
        self.sync_native_switches(store);
        let layout = self.build_layout(bounds, store);

        painter.push_clip(bounds);

        // 1. Top Row: Mode Switcher + Summary
        self.paint_top_row(painter, &layout, palette);

        match self.mode {
            WallpaperCenterMode::Library => {
                self.paint_library_control_strip(painter, &layout, palette);
                self.paint_filter_sort_bar(painter, &layout, palette);
                if let Some(batch_rect) = layout.batch_bar_rect {
                    self.paint_batch_bar(painter, batch_rect, &layout, palette);
                }
                if let Some(empty_rect) = layout.empty_card_rect {
                    self.paint_empty_state(painter, empty_rect, layout.empty_btn_rect, palette);
                } else {
                    let active_norm = self
                        .active_library_file
                        .as_deref()
                        .map(normalize_path_str)
                        .filter(|s| !s.is_empty());
                    let mut to_enqueue = Vec::new();
                    for card in &layout.lib_cards {
                        if let Some(entry) = self.entries.get(card.entry_idx) {
                            let is_active = is_entry_active(entry, active_norm.as_deref());
                            if let Some(path) = self.paint_library_card(
                                painter,
                                card,
                                entry,
                                is_active,
                                palette,
                                covers,
                            ) {
                                to_enqueue.push(path);
                            }
                        }
                    }
                    for path in to_enqueue {
                        self.enqueue_cover_path(&path, covers);
                    }
                }
            }
            WallpaperCenterMode::Native4k => {
                self.paint_native_control_strip(painter, &layout, palette, store);
                if let Some(empty_rect) = layout.empty_card_rect {
                    self.paint_empty_state(painter, empty_rect, layout.empty_btn_rect, palette);
                } else {
                    let native_enabled = self.is_native_running(store);
                    let active_id = self.active_native_pack_id(store);
                    let mut to_enqueue = Vec::new();
                    for card in &layout.native_cards {
                        if let Some(pack) = self.native_packs.get(card.pack_idx) {
                            let is_active = native_enabled
                                && !active_id.is_empty()
                                && pack.id.eq_ignore_ascii_case(&active_id);
                            if let Some(path) = self.paint_native_card(
                                painter,
                                card,
                                pack,
                                is_active,
                                palette,
                                covers,
                            ) {
                                to_enqueue.push(path);
                            }
                        }
                    }
                    for path in to_enqueue {
                        self.enqueue_cover_path(&path, covers);
                    }
                }
            }
        }

        painter.pop_clip();
        self.scroll.paint_scrollbar(painter, bounds, palette);
    }

    pub fn paint_overlays(
        &mut self,
        painter: &mut FramePainter<'_>,
        viewport: Rect,
        palette: &ThemePalette,
    ) {
        self.modal.paint(painter, viewport, palette);
    }

    fn paint_top_row(
        &self,
        painter: &mut FramePainter<'_>,
        layout: &WallpapersLayout,
        palette: &ThemePalette,
    ) {
        let is_light = palette.is_light();
        let track_bg = if is_light {
            Color::from_rgba(24, 25, 29, 14)
        } else {
            Color::from_rgb(0x18, 0x1A, 0x1F)
        };
        let track_rim = if is_light {
            Color::from_rgba(24, 25, 29, 26)
        } else {
            Color::WHITE.with_alpha(0.10)
        };
        painter.fill_rounded_rect(layout.mode_container_rect, 17.0, track_bg);
        painter.stroke_rounded_rect(layout.mode_container_rect, 17.0, track_rim, 1.0);

        let lib_active = self.mode == WallpaperCenterMode::Library;
        let native_active = self.mode == WallpaperCenterMode::Native4k;
        paint_monochrome_pill(
            painter,
            layout.mode_lib_rect,
            "动态壁纸库",
            lib_active,
            self.hit_state(WpHitTarget::ModeLibrary, false),
            palette,
            12.5,
        );
        paint_monochrome_pill(
            painter,
            layout.mode_native_rect,
            "原生 4K 壁纸",
            native_active,
            self.hit_state(WpHitTarget::ModeNative4k, false),
            palette,
            12.5,
        );

        let summary = match self.mode {
            WallpaperCenterMode::Library => {
                if self.filtered_indices.len() == self.entries.len() {
                    format!("共 {} 个壁纸", self.entries.len())
                } else {
                    format!(
                        "显示 {} / 共 {} 个壁纸",
                        self.filtered_indices.len(),
                        self.entries.len()
                    )
                }
            }
            WallpaperCenterMode::Native4k => {
                format!("共 {} 套原生 4K 场景", self.native_packs.len())
            }
        };
        painter.draw_text(
            &summary,
            layout.summary_rect,
            TextStyle::new(12.0)
                .with_weight(FontWeight::Medium)
                .with_align(TextAlign::Trailing)
                .with_valign(VerticalAlign::Center),
            palette.fg_muted,
        );
    }

    fn paint_library_control_strip(
        &self,
        painter: &mut FramePainter<'_>,
        layout: &WallpapersLayout,
        palette: &ThemePalette,
    ) {
        let rect = layout.lib_strip_rect;
        if rect.is_empty() {
            return;
        }
        painter.fill_rounded_rect(rect, CONTROL_RADIUS, palette.card_bg);
        painter.stroke_rounded_rect(rect, CONTROL_RADIUS, palette.card_rim, 1.0);

        let active_entry = self.find_active_library_entry();
        let has_active = active_entry.is_some()
            || self
                .active_library_file
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty());
        let title = if let Some(e) = active_entry {
            e.title.clone()
        } else if let Some(ref raw) = self.active_library_file {
            Path::new(raw)
                .file_name()
                .and_then(|n| n.to_str())
                .filter(|s| !s.is_empty())
                .unwrap_or(raw.as_str())
                .to_string()
        } else {
            "未运行动态壁纸".to_string()
        };

        let row_y = if rect.h > 70.0 {
            rect.y + 24.0
        } else {
            rect.center_y()
        };
        let dot_col = if has_active {
            Color::from_rgb(0x6F, 0xCF, 0x97)
        } else {
            palette.fg_muted
        };
        painter.fill_circle(rect.x + 20.0, row_y, 4.0, dot_col);

        let left_limit = if rect.h > 70.0 {
            rect.right() - 14.0
        } else {
            layout
                .lib_strip_btns
                .first()
                .map(|b| b.3.x - 12.0)
                .unwrap_or(rect.right() - 14.0)
        };
        let tag_w = 116.0;
        let tag_rect = Rect::new(
            (left_limit - tag_w).max(rect.x + 140.0),
            row_y - 11.0,
            tag_w,
            22.0,
        );
        let show_tag = tag_rect.right() <= left_limit + 0.5 && tag_rect.x > rect.x + 120.0;
        let title_right = if show_tag {
            tag_rect.x - 10.0
        } else {
            left_limit
        };
        let title_rect = Rect::new(
            rect.x + 32.0,
            row_y - 11.0,
            (title_right - (rect.x + 32.0)).max(20.0),
            22.0,
        );
        painter.draw_text(
            &title,
            title_rect,
            TextStyle::new(13.5)
                .with_weight(FontWeight::SemiBold)
                .with_align(TextAlign::Leading)
                .with_valign(VerticalAlign::Center),
            palette.fg_primary,
        );

        if show_tag {
            let tag_bg = if palette.is_light() {
                Color::from_rgba(24, 25, 29, 14)
            } else {
                Color::WHITE.with_alpha(0.07)
            };
            let tag_rim = if palette.is_light() {
                Color::from_rgba(24, 25, 29, 28)
            } else {
                Color::WHITE.with_alpha(0.14)
            };
            painter.fill_rounded_rect(tag_rect, 11.0, tag_bg);
            painter.stroke_rounded_rect(tag_rect, 11.0, tag_rim, 1.0);
            painter.draw_text(
                "Rust Pure Engine",
                tag_rect,
                TextStyle::new(10.5)
                    .with_weight(FontWeight::Medium)
                    .with_align(TextAlign::Center)
                    .with_valign(VerticalAlign::Center),
                palette.fg_secondary,
            );
        }

        for &(target, label, variant, btn_rect, disabled) in &layout.lib_strip_btns {
            LumeButton::paint_with_font(
                painter,
                btn_rect,
                label,
                variant,
                false,
                self.hit_state(target, disabled),
                palette,
                12.0,
            );
        }
    }

    fn paint_filter_sort_bar(
        &self,
        painter: &mut FramePainter<'_>,
        layout: &WallpapersLayout,
        palette: &ThemePalette,
    ) {
        for &(filter, label, rect) in &layout.filter_chips {
            paint_monochrome_pill(
                painter,
                rect,
                label,
                self.filter == filter,
                self.hit_state(WpHitTarget::Filter(filter), false),
                palette,
                12.0,
            );
        }
        for &(sort, label, rect) in &layout.sort_pills {
            paint_monochrome_pill(
                painter,
                rect,
                label,
                self.sort == sort,
                self.hit_state(WpHitTarget::Sort(sort), false),
                palette,
                11.5,
            );
        }
    }

    fn paint_batch_bar(
        &self,
        painter: &mut FramePainter<'_>,
        rect: Rect,
        layout: &WallpapersLayout,
        palette: &ThemePalette,
    ) {
        let bg = if palette.is_light() {
            Color::from_rgb(0xF3, 0xF4, 0xF7)
        } else {
            Color::from_rgb(0x1B, 0x1D, 0x22)
        };
        let rim = if palette.is_light() {
            Color::from_rgba(24, 25, 29, 36)
        } else {
            Color::WHITE.with_alpha(0.18)
        };
        painter.fill_rounded_rect(rect, 12.0, bg);
        painter.stroke_rounded_rect(rect, 12.0, rim, 1.0);

        let left_limit = layout
            .batch_btns
            .first()
            .map(|b| b.3.x - 10.0)
            .unwrap_or(rect.right() - 12.0);
        let text_rect = Rect::new(
            rect.x + 14.0,
            rect.y,
            (left_limit - (rect.x + 14.0)).max(20.0),
            rect.h,
        );
        let msg = format!("批量管理模式 · 已选 {} 项", self.selected_batch_ids.len());
        painter.draw_text(
            &msg,
            text_rect,
            TextStyle::new(12.5)
                .with_weight(FontWeight::SemiBold)
                .with_align(TextAlign::Leading)
                .with_valign(VerticalAlign::Center),
            palette.fg_primary,
        );

        for &(target, label, variant, btn_rect, disabled) in &layout.batch_btns {
            LumeButton::paint_with_font(
                painter,
                btn_rect,
                label,
                variant,
                false,
                self.hit_state(target, disabled),
                palette,
                12.0,
            );
        }
    }

    fn paint_library_card(
        &self,
        painter: &mut FramePainter<'_>,
        card: &LibraryCardLayout,
        entry: &WallpaperEntry,
        is_active: bool,
        palette: &ThemePalette,
        covers: &mut CoverThumbCache<ID2D1Bitmap1>,
    ) -> Option<PathBuf> {
        let is_light = palette.is_light();
        let selected = self.batch_mode && self.selected_batch_ids.contains(&entry.id);
        let card_hov = self.batch_mode
            && self
                .hovered_hit
                .and_then(|i| self.hits.get(i))
                .is_some_and(|h| h.target == WpHitTarget::CardBatchToggle(card.entry_idx));

        let fill = if card_hov {
            if is_light {
                palette.card_bg.lerp(Color::BLACK, 0.03)
            } else {
                palette.card_bg.lerp(Color::WHITE, 0.04)
            }
        } else {
            palette.card_bg
        };
        painter.fill_rounded_rect(card.card_rect, CARD_RADIUS, fill);

        let missing_cover = paint_cover_or_placeholder(
            painter,
            card.cover_rect,
            entry.preview_path.as_deref(),
            entry.kind.label(),
            palette,
            covers,
        );

        // Top-left type/PKG overlay pill
        let kind_badge = if entry.is_pkg {
            if let Some(v) = entry.pkg_version {
                format!("PKGV{v:04}")
            } else {
                "PKG".to_string()
            }
        } else {
            entry.kind.label().to_string()
        };
        let left_badge_w = if entry.is_pkg && entry.pkg_version.is_some() {
            66.0
        } else {
            42.0
        };
        paint_overlay_badge(
            painter,
            Rect::new(card.cover_rect.x + 8.0, card.cover_rect.y + 8.0, left_badge_w, 20.0),
            &kind_badge,
            false,
        );

        // Top-right batch checkbox or source badge
        if self.batch_mode {
            paint_batch_checkbox(painter, card.checkbox_rect, selected);
        } else {
            let src_label = entry.source.label();
            let src_w = if src_label.chars().count() >= 4 {
                58.0
            } else {
                48.0
            };
            paint_overlay_badge(
                painter,
                Rect::new(
                    card.cover_rect.right() - 8.0 - src_w,
                    card.cover_rect.y + 8.0,
                    src_w,
                    20.0,
                ),
                src_label,
                false,
            );
        }

        // Title + file size row
        let pad = 10.0;
        let info_y = card.cover_rect.bottom() + 9.0;
        let size_text = format_bytes(entry.size_bytes);
        let size_w = 60.0;
        let title_rect = Rect::new(
            card.card_rect.x + pad,
            info_y,
            (card.card_rect.w - pad * 2.0 - size_w - 6.0).max(40.0),
            20.0,
        );
        let size_rect = Rect::new(
            card.card_rect.right() - pad - size_w,
            info_y,
            size_w,
            20.0,
        );
        painter.draw_text(
            &entry.title,
            title_rect,
            TextStyle::new(13.0)
                .with_weight(FontWeight::SemiBold)
                .with_align(TextAlign::Leading)
                .with_valign(VerticalAlign::Center),
            palette.fg_primary,
        );
        painter.draw_text(
            &size_text,
            size_rect,
            TextStyle::new(11.0)
                .with_weight(FontWeight::Regular)
                .with_align(TextAlign::Trailing)
                .with_valign(VerticalAlign::Center),
            palette.fg_muted,
        );

        // Bottom action buttons
        let has_effects = entry.project_json_path.is_some();
        let batch_disabled = self.batch_mode;
        let (apply_label, apply_variant) = if is_active {
            ("使用中", ButtonVariant::PillAccent)
        } else {
            ("设为壁纸", ButtonVariant::Primary)
        };
        LumeButton::paint_with_font(
            painter,
            card.apply_rect,
            apply_label,
            apply_variant,
            false,
            self.hit_state(WpHitTarget::CardApply(card.entry_idx), batch_disabled),
            palette,
            11.5,
        );
        LumeButton::paint_with_font(
            painter,
            card.effects_rect,
            "动效",
            ButtonVariant::Secondary,
            false,
            self.hit_state(
                WpHitTarget::CardEffects(card.entry_idx),
                batch_disabled || !has_effects,
            ),
            palette,
            11.0,
        );
        LumeButton::paint_with_font(
            painter,
            card.folder_rect,
            "目录",
            ButtonVariant::Secondary,
            false,
            self.hit_state(WpHitTarget::CardOpenFolder(card.entry_idx), batch_disabled),
            palette,
            11.0,
        );
        LumeButton::paint_with_font(
            painter,
            card.delete_rect,
            "删除",
            ButtonVariant::Danger,
            false,
            self.hit_state(WpHitTarget::CardDelete(card.entry_idx), batch_disabled),
            palette,
            11.0,
        );

        // Crisp card border (selection > active > default)
        let (border_col, border_w) = if selected {
            let col = if is_light {
                Color::from_rgb(0x18, 0x19, 0x1D)
            } else {
                Color::from_rgb(0xEF, 0xEF, 0xF2)
            };
            (col, 1.5)
        } else if is_active {
            let col = if is_light {
                Color::from_rgba(24, 25, 29, 130)
            } else {
                Color::WHITE.with_alpha(0.36)
            };
            (col, 1.25)
        } else {
            (palette.card_rim, 1.0)
        };
        painter.stroke_rounded_rect(card.card_rect, CARD_RADIUS, border_col, border_w);

        missing_cover
    }

    fn paint_native_control_strip(
        &self,
        painter: &mut FramePainter<'_>,
        layout: &WallpapersLayout,
        palette: &ThemePalette,
        store: &ConfigStore,
    ) {
        let rect = layout.native_strip_rect;
        if rect.is_empty() {
            return;
        }
        painter.fill_rounded_rect(rect, CONTROL_RADIUS, palette.card_bg);
        painter.stroke_rounded_rect(rect, CONTROL_RADIUS, palette.card_rim, 1.0);

        let running = self.is_native_running(store);
        let paused = self.native_stats.as_ref().is_some_and(|s| s.is_paused);
        let (_, pack_title) = self.active_native_pack_identity(store);

        let dot_col = if running && !paused {
            Color::from_rgb(0x6F, 0xCF, 0x97)
        } else if running && paused {
            Color::from_rgb(0xD4, 0xB4, 0x75)
        } else {
            palette.fg_muted
        };
        let top_row_cy = rect.y + 28.0;
        painter.fill_circle(rect.x + 20.0, top_row_cy, 4.0, dot_col);

        let left_limit = if rect.h > 115.0 {
            rect.right() - 14.0
        } else {
            layout
                .native_strip_btns
                .first()
                .map(|b| b.3.x - 12.0)
                .unwrap_or(rect.right() - 14.0)
        };
        let text_w = (left_limit - (rect.x + 32.0)).max(40.0);
        let title_str = if running {
            pack_title
        } else {
            format!("{pack_title} · 未启用")
        };
        painter.draw_text(
            &title_str,
            Rect::new(rect.x + 32.0, rect.y + 10.0, text_w, 20.0),
            TextStyle::new(13.5)
                .with_weight(FontWeight::SemiBold)
                .with_align(TextAlign::Leading)
                .with_valign(VerticalAlign::Center),
            palette.fg_primary,
        );

        let subtitle = if let Some(ref stats) = self.native_stats {
            if stats.is_running {
                let state = if stats.is_paused {
                    if stats.pause_reason.is_empty() {
                        "已暂停".to_string()
                    } else {
                        format!("已暂停 ({})", stats.pause_reason)
                    }
                } else {
                    format!("运行中 · {:.0}fps", stats.actual_fps.max(0.0))
                };
                if stats.renderer_info.is_empty() {
                    state
                } else {
                    format!("{state} · {}", stats.renderer_info)
                }
            } else if !stats.last_error.is_empty() {
                format!("状态提示：{}", stats.last_error)
            } else {
                "OpenGL 4K 着色器引擎待命中".to_string()
            }
        } else {
            let fps = store.get_i32(("NativeWallpaper", "TargetFps"), 60).clamp(15, 144);
            format!("OpenGL 4K 着色器引擎 · 目标 {fps}fps")
        };
        painter.draw_text(
            &subtitle,
            Rect::new(rect.x + 32.0, rect.y + 30.0, text_w, 16.0),
            TextStyle::new(11.0)
                .with_weight(FontWeight::Regular)
                .with_align(TextAlign::Leading)
                .with_valign(VerticalAlign::Center),
            palette.fg_muted,
        );

        for (target, label, variant, btn_rect, disabled) in &layout.native_strip_btns {
            LumeButton::paint_with_font(
                painter,
                *btn_rect,
                label,
                *variant,
                false,
                self.hit_state(*target, *disabled),
                palette,
                12.0,
            );
        }

        // Hairline divider separating inline toggles
        let div_y = rect.bottom() - 42.0;
        painter.draw_line(rect.x + 14.0, div_y, rect.right() - 14.0, div_y, palette.divider, 1.0);

        for &(idx, label, hit_rect, sw_rect) in &layout.native_toggle_rects {
            let hovered = self.hit_state(WpHitTarget::NativeInlineToggle(idx), false).hovered;
            self.native_switches[idx].paint(painter, sw_rect.x, sw_rect.y, palette, hovered);
            let label_rect = Rect::new(
                sw_rect.right() + 8.0,
                hit_rect.y,
                (hit_rect.right() - (sw_rect.right() + 8.0)).max(20.0),
                hit_rect.h,
            );
            painter.draw_text(
                label,
                label_rect,
                TextStyle::new(12.0)
                    .with_weight(FontWeight::Medium)
                    .with_align(TextAlign::Leading)
                    .with_valign(VerticalAlign::Center),
                if hovered {
                    palette.fg_primary
                } else {
                    palette.fg_secondary
                },
            );
        }
    }

    fn paint_native_card(
        &self,
        painter: &mut FramePainter<'_>,
        card: &NativeCardLayout,
        pack: &NativePackInfo,
        is_active: bool,
        palette: &ThemePalette,
        covers: &mut CoverThumbCache<ID2D1Bitmap1>,
    ) -> Option<PathBuf> {
        painter.fill_rounded_rect(card.card_rect, CARD_RADIUS, palette.card_bg);

        let cover_path = pack.preview_path.as_deref().or(pack.bg_path.as_deref());
        let missing_cover = paint_cover_or_placeholder(
            painter,
            card.cover_rect,
            cover_path,
            "原生 4K",
            palette,
            covers,
        );

        paint_overlay_badge(
            painter,
            Rect::new(card.cover_rect.x + 8.0, card.cover_rect.y + 8.0, 56.0, 20.0),
            "原生 4K",
            false,
        );
        if is_active {
            paint_overlay_badge(
                painter,
                Rect::new(card.cover_rect.right() - 62.0, card.cover_rect.y + 8.0, 54.0, 20.0),
                "运行中",
                true,
            );
        }

        let pad = 12.0;
        let text_w = (card.card_rect.w - pad * 2.0).max(40.0);
        painter.draw_text(
            &pack.title,
            Rect::new(card.card_rect.x + pad, card.cover_rect.bottom() + 9.0, text_w, 20.0),
            TextStyle::new(13.5)
                .with_weight(FontWeight::SemiBold)
                .with_align(TextAlign::Leading)
                .with_valign(VerticalAlign::Center),
            palette.fg_primary,
        );
        let desc = if pack.description.trim().is_empty() {
            "原生 OpenGL 4K 实时着色器动态壁纸"
        } else {
            pack.description.as_str()
        };
        painter.draw_text(
            desc,
            Rect::new(card.card_rect.x + pad, card.cover_rect.bottom() + 31.0, text_w, 18.0),
            TextStyle::new(11.5)
                .with_weight(FontWeight::Regular)
                .with_align(TextAlign::Leading)
                .with_valign(VerticalAlign::Center),
            palette.fg_muted,
        );

        let (apply_label, apply_variant) = if is_active {
            ("使用中", ButtonVariant::PillAccent)
        } else {
            ("启用壁纸", ButtonVariant::Primary)
        };
        LumeButton::paint_with_font(
            painter,
            card.apply_rect,
            apply_label,
            apply_variant,
            false,
            self.hit_state(WpHitTarget::NativePackApply(card.pack_idx), false),
            palette,
            11.5,
        );
        LumeButton::paint_with_font(
            painter,
            card.shader_rect,
            "10 项调参",
            ButtonVariant::Secondary,
            false,
            self.hit_state(WpHitTarget::NativePackShader(card.pack_idx), false),
            palette,
            11.5,
        );
        LumeButton::paint_with_font(
            painter,
            card.folder_rect,
            "定位目录",
            ButtonVariant::Secondary,
            false,
            self.hit_state(WpHitTarget::NativePackFolder(card.pack_idx), false),
            palette,
            11.5,
        );

        let (border_col, border_w) = if is_active {
            let col = if palette.is_light() {
                Color::from_rgba(24, 25, 29, 140)
            } else {
                Color::WHITE.with_alpha(0.38)
            };
            (col, 1.35)
        } else {
            (palette.card_rim, 1.0)
        };
        painter.stroke_rounded_rect(card.card_rect, CARD_RADIUS, border_col, border_w);

        missing_cover
    }

    fn paint_empty_state(
        &self,
        painter: &mut FramePainter<'_>,
        rect: Rect,
        btn: Option<(WpHitTarget, &'static str, Rect)>,
        palette: &ThemePalette,
    ) {
        painter.fill_rounded_rect(rect, CONTROL_RADIUS, palette.card_bg);
        painter.stroke_rounded_rect(rect, CONTROL_RADIUS, palette.card_rim, 1.0);

        let (headline, sub) = match self.mode {
            WallpaperCenterMode::Library if !self.entries.is_empty() => (
                "当前筛选或搜索条件下没有匹配的壁纸",
                "点击下方按钮清除筛选与搜索词，重新查看完整动态壁纸库",
            ),
            WallpaperCenterMode::Library => (
                "尚未扫描到本地壁纸 · 可前往创意工坊下载或刷新",
                "支持 scene / video / web / PKG 全类型壁纸目录自动识别",
            ),
            WallpaperCenterMode::Native4k => (
                "未发现原生 4K 壁纸资源包",
                "请确认 wallpapers/ 资源目录完整后点击刷新扫描",
            ),
        };

        painter.draw_text(
            headline,
            Rect::new(rect.x + 20.0, rect.y + 38.0, (rect.w - 40.0).max(40.0), 24.0),
            TextStyle::new(14.0)
                .with_weight(FontWeight::SemiBold)
                .with_align(TextAlign::Center)
                .with_valign(VerticalAlign::Center),
            palette.fg_primary,
        );
        painter.draw_text(
            sub,
            Rect::new(rect.x + 20.0, rect.y + 66.0, (rect.w - 40.0).max(40.0), 20.0),
            TextStyle::new(12.0)
                .with_weight(FontWeight::Regular)
                .with_align(TextAlign::Center)
                .with_valign(VerticalAlign::Center),
            palette.fg_muted,
        );

        if let Some((target, label, btn_rect)) = btn {
            LumeButton::paint_with_font(
                painter,
                btn_rect,
                label,
                ButtonVariant::Primary,
                true,
                self.hit_state(target, false),
                palette,
                12.0,
            );
        }
    }
}

fn paint_monochrome_pill(
    painter: &mut FramePainter<'_>,
    rect: Rect,
    label: &str,
    active: bool,
    state: ButtonState,
    palette: &ThemePalette,
    font_size: f32,
) {
    let radius = rect.h * 0.5;
    let is_light = palette.is_light();
    let (bg, border, fg, weight) = if active {
        if is_light {
            (
                Color::from_rgb(0x18, 0x19, 0x1D),
                Color::TRANSPARENT,
                Color::WHITE,
                FontWeight::SemiBold,
            )
        } else {
            (
                Color::from_rgb(0xEF, 0xEF, 0xF2),
                Color::TRANSPARENT,
                Color::from_rgb(0x12, 0x13, 0x16),
                FontWeight::SemiBold,
            )
        }
    } else if is_light {
        let fill = if state.hovered {
            Color::from_rgb(0xEC, 0xEE, 0xF3)
        } else {
            Color::WHITE
        };
        (
            fill,
            Color::from_rgba(24, 25, 29, if state.hovered { 42 } else { 24 }),
            if state.hovered {
                palette.fg_primary
            } else {
                palette.fg_secondary
            },
            FontWeight::Medium,
        )
    } else {
        let fill = if state.hovered {
            Color::from_rgb(0x26, 0x29, 0x30)
        } else {
            Color::from_rgb(0x1B, 0x1D, 0x22)
        };
        (
            fill,
            Color::WHITE.with_alpha(if state.hovered { 0.18 } else { 0.09 }),
            if state.hovered {
                palette.fg_primary
            } else {
                palette.fg_secondary
            },
            FontWeight::Medium,
        )
    };

    painter.fill_rounded_rect(rect, radius, bg);
    if border.a > 0.0 {
        painter.stroke_rounded_rect(rect, radius, border, 1.0);
    }
    painter.draw_text(
        label,
        rect.inset(6.0, 0.0),
        TextStyle::new(font_size)
            .with_weight(weight)
            .with_align(TextAlign::Center)
            .with_valign(VerticalAlign::Center),
        fg,
    );
}

fn paint_overlay_badge(painter: &mut FramePainter<'_>, rect: Rect, label: &str, bright: bool) {
    let radius = rect.h * 0.5;
    if bright {
        painter.fill_rounded_rect(rect, radius, Color::from_rgb(0xEF, 0xEF, 0xF2));
        painter.draw_text(
            label,
            rect,
            TextStyle::new(10.5)
                .with_weight(FontWeight::SemiBold)
                .with_align(TextAlign::Center)
                .with_valign(VerticalAlign::Center),
            Color::from_rgb(0x12, 0x13, 0x16),
        );
    } else {
        painter.fill_rounded_rect(rect, radius, Color::from_rgba(14, 15, 18, 200));
        painter.stroke_rounded_rect(rect, radius, Color::WHITE.with_alpha(0.18), 1.0);
        painter.draw_text(
            label,
            rect,
            TextStyle::new(10.5)
                .with_weight(FontWeight::Medium)
                .with_align(TextAlign::Center)
                .with_valign(VerticalAlign::Center),
            Color::from_rgb(0xEF, 0xEF, 0xF2),
        );
    }
}

fn paint_batch_checkbox(painter: &mut FramePainter<'_>, rect: Rect, checked: bool) {
    if checked {
        painter.fill_rounded_rect(rect, 6.0, Color::from_rgb(0xEF, 0xEF, 0xF2));
        let pts = [
            (rect.x + 5.0, rect.y + 10.2),
            (rect.x + 8.6, rect.y + 13.8),
            (rect.x + 15.0, rect.y + 6.5),
        ];
        painter.draw_polyline(&pts, false, Color::from_rgb(0x12, 0x13, 0x16), 1.9);
    } else {
        painter.fill_rounded_rect(rect, 6.0, Color::from_rgba(14, 15, 18, 198));
        painter.stroke_rounded_rect(rect, 6.0, Color::WHITE.with_alpha(0.42), 1.2);
    }
}

fn paint_cover_or_placeholder(
    painter: &mut FramePainter<'_>,
    cover_rect: Rect,
    preview_path: Option<&Path>,
    placeholder_badge: &str,
    palette: &ThemePalette,
    covers: &mut CoverThumbCache<ID2D1Bitmap1>,
) -> Option<PathBuf> {
    if let Some(path) = preview_path {
        let key = cover_cache_key(path);
        let hit = if covers.contains_key(&key) {
            covers.get_mut(&key)
        } else {
            let raw = path.to_string_lossy();
            if raw.as_ref() != key {
                covers.get_mut(raw.as_ref())
            } else {
                None
            }
        };
        if let Some(entry) = hit {
            painter.push_rounded_clip(cover_rect, CARD_RADIUS);
            painter.draw_bitmap_cover(&entry.payload, cover_rect, 1.0);
            painter.pop_layer();
            return None;
        }
        paint_monochrome_placeholder(painter, cover_rect, placeholder_badge, palette);
        return Some(path.to_path_buf());
    }

    paint_monochrome_placeholder(painter, cover_rect, placeholder_badge, palette);
    None
}

fn paint_monochrome_placeholder(
    painter: &mut FramePainter<'_>,
    rect: Rect,
    kind_label: &str,
    palette: &ThemePalette,
) {
    let is_light = palette.is_light();
    let base = if is_light {
        Color::from_rgb(0xE8, 0xEB, 0xF0)
    } else {
        Color::from_rgb(0x16, 0x18, 0x1D)
    };
    let line_col = if is_light {
        Color::from_rgba(24, 25, 29, 14)
    } else {
        Color::WHITE.with_alpha(0.05)
    };

    painter.push_rounded_clip(rect, CARD_RADIUS);
    painter.fill_rect(rect, base);
    // Subtle architectural grid lines
    let step = 28.0;
    let mut gx = rect.x + step;
    while gx < rect.right() {
        painter.draw_line(gx, rect.y, gx, rect.bottom(), line_col, 1.0);
        gx += step;
    }
    let mut gy = rect.y + step;
    while gy < rect.bottom() {
        painter.draw_line(rect.x, gy, rect.right(), gy, line_col, 1.0);
        gy += step;
    }
    painter.pop_layer();

    let badge_rect = Rect::new(rect.center_x() - 34.0, rect.center_y() - 12.0, 68.0, 24.0);
    let badge_bg = if is_light {
        Color::from_rgba(24, 25, 29, 18)
    } else {
        Color::WHITE.with_alpha(0.07)
    };
    painter.fill_rounded_rect(badge_rect, 12.0, badge_bg);
    painter.draw_text(
        kind_label,
        badge_rect,
        TextStyle::new(11.5)
            .with_weight(FontWeight::Medium)
            .with_align(TextAlign::Center)
            .with_valign(VerticalAlign::Center),
        palette.fg_muted,
    );
}

fn read_native_toggle(store: &ConfigStore, key: &str, default_val: bool) -> bool {
    if key == "PauseOnOccluded" {
        if store.get_value(("NativeWallpaper", "PauseOnOccluded")).is_some() {
            return store.get_bool(("NativeWallpaper", "PauseOnOccluded"), default_val);
        }
        return store.get_bool(("NativeWallpaper", "PauseWhenOccluded"), default_val);
    }
    store.get_bool(("NativeWallpaper", key), default_val)
}

fn switch_animating(sw: &LumeSwitch) -> bool {
    let target = if sw.checked { 1.0 } else { 0.0 };
    (target - sw.anim_t).abs() >= 0.004
}

fn normalize_path_str(raw: &str) -> String {
    raw.trim()
        .trim_matches('"')
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_lowercase()
}

fn is_entry_active(entry: &WallpaperEntry, active_norm: Option<&str>) -> bool {
    let Some(act) = active_norm else {
        return false;
    };
    let dir_norm = normalize_path_str(&entry.dir.to_string_lossy());
    if !dir_norm.is_empty() && (act == dir_norm || act.starts_with(&format!("{dir_norm}\\"))) {
        return true;
    }
    if let Some(ref p) = entry.project_json_path {
        if normalize_path_str(&p.to_string_lossy()) == act {
            return true;
        }
    }
    if let Some(ref c) = entry.content_path {
        if normalize_path_str(&c.to_string_lossy()) == act {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    use crate::wallpaper_store::{WallpaperKind, WallpaperSource};

    fn temp_test_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "deskpilot_wp_view_{tag}_{}_{}",
            std::process::id(),
            nanos
        ));
        let _ = fs::create_dir_all(&dir);
        dir
    }

    fn make_entry(
        id: &str,
        title: &str,
        kind: WallpaperKind,
        source: WallpaperSource,
        size_bytes: u64,
        modified_epoch_secs: u64,
        is_pkg: bool,
        project_json_path: Option<PathBuf>,
        preview_path: Option<PathBuf>,
    ) -> WallpaperEntry {
        WallpaperEntry {
            id: id.to_string(),
            title: title.to_string(),
            kind,
            source,
            dir: PathBuf::from(format!(r"C:\Wallpapers\{id}")),
            project_json_path,
            content_path: Some(PathBuf::from(format!(r"C:\Wallpapers\{id}\scene.pkg"))),
            preview_path,
            size_bytes,
            modified_epoch_secs,
            is_pkg,
            pkg_version: if is_pkg { Some(25) } else { None },
            effect_count: 1,
        }
    }

    fn make_pack(id: &str, title: &str) -> NativePackInfo {
        NativePackInfo {
            id: id.to_string(),
            title: title.to_string(),
            description: format!("{title} 描述"),
            dir: PathBuf::from(format!(r"C:\Native4k\{id}")),
            bg_path: Some(PathBuf::from(format!(r"C:\Native4k\{id}\bg_4k.jpg"))),
            preview_path: Some(PathBuf::from(format!(r"C:\Native4k\{id}\preview.jpg"))),
        }
    }

    fn click_target(
        view: &mut WallpapersView,
        viewport: Rect,
        store: &mut ConfigStore,
        target: WpHitTarget,
    ) -> Vec<WallpapersAction> {
        let _ = view.build_layout(viewport, store);
        let hit = view
            .hits
            .iter()
            .rev()
            .find(|h| h.target == target && !h.disabled)
            .copied()
            .unwrap_or_else(|| panic!("expected enabled hit box for {target:?}"));
        let (_, actions) = view.on_pointer_down(hit.rect.center_x(), hit.rect.center_y(), store);
        let _ = view.on_pointer_up(store);
        actions
    }

    #[test]
    fn mode_toggle_filter_sort_and_search_clear() {
        let dir = temp_test_dir("mode_filter");
        let mut store = ConfigStore::load_from(dir.join("config.json"));
        let viewport = Rect::new(0.0, 0.0, 1120.0, 720.0);

        let mut view = WallpapersView::new();
        let entries = vec![
            make_entry(
                "e1",
                "Cyberpunk City",
                WallpaperKind::Scene,
                WallpaperSource::Workshop,
                120_000_000,
                1_700_000_100,
                true,
                None,
                None,
            ),
            make_entry(
                "e2",
                "Alpine Lake Loop",
                WallpaperKind::Video,
                WallpaperSource::Local,
                350_000_000,
                1_700_000_500,
                false,
                None,
                None,
            ),
            make_entry(
                "e3",
                "Audio Visualizer Web",
                WallpaperKind::Web,
                WallpaperSource::Builtin,
                15_000_000,
                1_700_000_200,
                false,
                None,
                None,
            ),
        ];
        view.apply_scan_result(
            entries,
            vec![make_pack("shinkai", "星空物语"), make_pack("gargantua", "黑洞吸积盘")],
            None,
            EngineSettings::default(),
            None,
        );
        assert_eq!(view.mode, WallpaperCenterMode::Library);
        assert_eq!(view.filtered_indices.len(), 3);

        // Mode switch Library -> Native4k -> Library
        click_target(&mut view, viewport, &mut store, WpHitTarget::ModeNative4k);
        assert_eq!(view.mode, WallpaperCenterMode::Native4k);
        click_target(&mut view, viewport, &mut store, WpHitTarget::ModeLibrary);
        assert_eq!(view.mode, WallpaperCenterMode::Library);

        // Filter by Video
        click_target(
            &mut view,
            viewport,
            &mut store,
            WpHitTarget::Filter(WallpaperFilter::Video),
        );
        assert_eq!(view.filter, WallpaperFilter::Video);
        assert_eq!(view.filtered_indices, vec![1]);

        // Filter All + Sort by Size descending (350MB -> 120MB -> 15MB)
        click_target(
            &mut view,
            viewport,
            &mut store,
            WpHitTarget::Filter(WallpaperFilter::All),
        );
        click_target(
            &mut view,
            viewport,
            &mut store,
            WpHitTarget::Sort(WallpaperSort::Size),
        );
        assert_eq!(view.filtered_indices, vec![1, 0, 2]);

        // Search yields 0 matches -> empty state ClearFilterAndSearch emits ClearSearchQuery
        view.set_search_query("nonexistent_xyz");
        assert!(view.filtered_indices.is_empty());
        let actions = click_target(
            &mut view,
            viewport,
            &mut store,
            WpHitTarget::ClearFilterAndSearch,
        );
        assert!(actions.contains(&WallpapersAction::ClearSearchQuery));
        assert!(view.search_query.is_empty());
        assert_eq!(view.filter, WallpaperFilter::All);
        assert_eq!(view.filtered_indices.len(), 3);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn batch_mode_select_all_toggle_and_delete() {
        let dir = temp_test_dir("batch");
        let mut store = ConfigStore::load_from(dir.join("config.json"));
        let viewport = Rect::new(0.0, 0.0, 1120.0, 720.0);

        let mut view = WallpapersView::new();
        let entries = vec![
            make_entry(
                "w1",
                "Monochrome Fog",
                WallpaperKind::Scene,
                WallpaperSource::Workshop,
                50_000_000,
                100,
                true,
                None,
                None,
            ),
            make_entry(
                "w2",
                "Obsidian Waves",
                WallpaperKind::Video,
                WallpaperSource::Local,
                80_000_000,
                200,
                false,
                None,
                None,
            ),
        ];
        view.apply_scan_result(entries, Vec::new(), None, EngineSettings::default(), None);

        // Enter batch mode
        click_target(&mut view, viewport, &mut store, WpHitTarget::LibBatchToggle);
        assert!(view.batch_mode);
        assert!(view.selected_batch_ids.is_empty());

        // Toggle single card
        click_target(
            &mut view,
            viewport,
            &mut store,
            WpHitTarget::CardBatchToggle(0),
        );
        assert!(view.selected_batch_ids.contains("w1"));
        assert_eq!(view.selected_batch_ids.len(), 1);

        // Select all filtered cards
        click_target(&mut view, viewport, &mut store, WpHitTarget::BatchSelectAll);
        assert_eq!(view.selected_batch_ids.len(), 2);

        // Delete selected -> emits DeleteEntries(2) and exits batch mode cleanly
        let actions = click_target(
            &mut view,
            viewport,
            &mut store,
            WpHitTarget::BatchDeleteSelected,
        );
        assert!(!view.batch_mode);
        assert!(view.selected_batch_ids.is_empty());
        let deleted = actions.into_iter().find_map(|a| match a {
            WallpapersAction::DeleteEntries(list) => Some(list),
            _ => None,
        });
        let deleted = deleted.expect("DeleteEntries action emitted");
        assert_eq!(deleted.len(), 2);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn lazy_cover_queue_dedup_virtualization_and_reset() {
        let dir = temp_test_dir("cover_queue");
        let store = ConfigStore::load_from(dir.join("config.json"));
        // Short viewport: 4-col grid fits ~2 visible rows + 1 overscan row (< 20 total entries)
        let viewport = Rect::new(0.0, 0.0, 1120.0, 420.0);

        let mut view = WallpapersView::new();
        let entries: Vec<WallpaperEntry> = (0..20)
            .map(|i| {
                let id = format!("wp_{i:02}");
                make_entry(
                    &id,
                    &format!("Wallpaper {i:02}"),
                    WallpaperKind::Scene,
                    WallpaperSource::Local,
                    10_000_000,
                    i as u64,
                    false,
                    None,
                    Some(PathBuf::from(format!(r"C:\Covers\wp_{i:02}.jpg"))),
                )
            })
            .collect();
        view.apply_scan_result(entries, Vec::new(), None, EngineSettings::default(), None);

        // Pre-cache wp_00 so it should NOT be enqueued
        let mut covers: CoverThumbCache<()> = CoverThumbCache::with_default_budget();
        covers.insert(
            cover_cache_key(Path::new(r"C:\Covers\wp_00.jpg")),
            (),
            320,
            180,
            320 * 180 * 4,
        );

        view.queue_visible_covers(viewport, &store, &covers);
        let first_batch = view.take_pending_cover_requests(2);
        assert_eq!(first_batch.len(), 2);
        let rest_batch = view.take_pending_cover_requests(64);
        let total_first = first_batch.len() + rest_batch.len();
        assert!(total_first > 0);
        // Virtualization ensures off-screen tail cards are not eagerly queued
        assert!(total_first < 20, "expected virtualized subset, got {total_first}");
        assert!(
            !first_batch
                .iter()
                .chain(rest_batch.iter())
                .any(|p| cover_cache_key(p).ends_with("wp_00.jpg")),
            "already-cached cover must not be queued"
        );

        // Second pass without reset must be fully deduplicated
        view.queue_visible_covers(viewport, &store, &covers);
        assert!(view.take_pending_cover_requests(64).is_empty());

        // Reset clears dedup set so uncached visible cards re-enqueue
        view.reset_cover_requests();
        view.queue_visible_covers(viewport, &store, &covers);
        let requeued = view.take_pending_cover_requests(64);
        assert_eq!(requeued.len(), total_first);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn modals_open_and_escape_close() {
        let dir = temp_test_dir("modals");
        let mut store = ConfigStore::load_from(dir.join("config.json"));
        let viewport = Rect::new(0.0, 0.0, 1120.0, 720.0);

        let proj_path = dir.join("project.json");
        fs::write(
            &proj_path,
            r#"{"title":"Demo Scene","general":{"properties":{"glow":{"text":"辉光","type":"bool","value":true}}}}"#,
        )
        .expect("write project.json");

        let mut view = WallpapersView::new();
        let entry = make_entry(
            "demo",
            "Demo Scene",
            WallpaperKind::Scene,
            WallpaperSource::Workshop,
            42_000_000,
            1000,
            true,
            Some(proj_path),
            None,
        );
        view.apply_scan_result(
            vec![entry],
            vec![make_pack("shinkai", "星空物语")],
            None,
            EngineSettings::default(),
            None,
        );
        assert!(!view.has_open_overlay());

        // 1. EngineSettingsModal
        click_target(
            &mut view,
            viewport,
            &mut store,
            WpHitTarget::LibEngineSettings,
        );
        assert!(view.has_open_overlay());
        assert!(matches!(view.modal.active(), Some(WallpaperModal::Engine { .. })));
        let (handled, _) = view.on_key_down(VK_ESCAPE.0);
        assert!(handled);
        assert!(!view.has_open_overlay());

        // 2. EffectsModal via card "动效" button
        click_target(&mut view, viewport, &mut store, WpHitTarget::CardEffects(0));
        assert!(view.has_open_overlay());
        assert!(matches!(view.modal.active(), Some(WallpaperModal::Effects { .. })));
        let (handled, _) = view.on_key_down(VK_ESCAPE.0);
        assert!(handled);
        assert!(!view.has_open_overlay());

        // 3. NativeShaderModal in Native 4K mode
        click_target(&mut view, viewport, &mut store, WpHitTarget::ModeNative4k);
        click_target(&mut view, viewport, &mut store, WpHitTarget::NativeOpenShader);
        assert!(view.has_open_overlay());
        assert!(matches!(
            view.modal.active(),
            Some(WallpaperModal::NativeShader { .. })
        ));
        let (handled, _) = view.on_key_down(VK_ESCAPE.0);
        assert!(handled);
        assert!(!view.has_open_overlay());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn native_4k_inline_toggles_and_fps_persist() {
        let dir = temp_test_dir("native_toggles");
        let mut store = ConfigStore::load_from(dir.join("config.json"));
        let viewport = Rect::new(0.0, 0.0, 1120.0, 720.0);

        let mut view = WallpapersView::new();
        view.apply_scan_result(
            Vec::new(),
            vec![make_pack("ocean", "极光海浪")],
            None,
            EngineSettings::default(),
            None,
        );
        click_target(&mut view, viewport, &mut store, WpHitTarget::ModeNative4k);

        // Toggle FPS 60 -> 30
        let actions = click_target(&mut view, viewport, &mut store, WpHitTarget::NativeToggleFps);
        assert!(actions.contains(&WallpapersAction::ApplyNativeShader));
        assert_eq!(store.get_i32(("NativeWallpaper", "TargetFps"), 60), 30);

        // Toggle all 3 inline switches & verify persistence + ApplyNativeShader
        for (idx, &(_, key, default_val)) in NATIVE_TOGGLE_SPECS.iter().enumerate() {
            let acts = click_target(
                &mut view,
                viewport,
                &mut store,
                WpHitTarget::NativeInlineToggle(idx),
            );
            assert!(acts.contains(&WallpapersAction::ApplyNativeShader));
            assert_eq!(store.get_bool(("NativeWallpaper", key), default_val), !default_val);
        }

        let _ = fs::remove_dir_all(&dir);
    }
}
