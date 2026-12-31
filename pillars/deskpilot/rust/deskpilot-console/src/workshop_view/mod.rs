//! Module 5: Built-in Steam Workshop Browser, Queue Downloader & Dialog Host (`workshop_view`).
//!
//! 1:1 functional parity with `MainWindow.Workshop.cs` + `MainWindow.WorkshopDialogs.cs`,
//! rendered strictly in DeskPilot's **Monochrome Obsidian** aesthetic:
//! - Top bar: Search input (keyword or direct Steam URL/ID), `搜索`, `链接/ID`, Account Status Pill,
//!   `目录`, `换目录`, `设置`
//! - Live Download & Batch Queue panel with smooth monochrome progress bar & dynamic queue badge
//! - Filter & Pagination strip: 4 sort pills, Type & Resolution dropdowns, count, `‹ cur / total › ↻`
//! - Virtualized responsive card grid (`2..=4` cols, `±1` row overscan) with 12 MiB LRU cover cache
//! - In-window Monochrome Obsidian dialogs (`Preview`, dynamic `GuardCode`, `Settings`)

pub mod dialogs;

pub use dialogs::{
    GuardDialogState, ModalContext, PreviewDialogState, PreviewGpuFrame, SettingsDialogState,
    WorkshopModal, WorkshopModalHost,
};

use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap1;
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_ESCAPE, VK_RETURN};

use crate::ime_input::TextInputState;
use crate::layout::{DEFAULT_WIN_H, DEFAULT_WIN_W, Rect};
use crate::renderer::{
    D2DRenderer, FontWeight, FramePainter, TextAlign, TextStyle, VerticalAlign,
};
use crate::shell::ShellCursor;
use crate::theme::{Color, ThemeMode, ThemePalette};
use crate::wallpaper_store::CoverThumbCache;
use crate::widgets::{
    ButtonState, ButtonVariant, CardLevel, DropdownEvent, DropdownState, LumeButton, LumeCard,
    ScrollView, ToastKind, VirtualGrid,
};
use crate::workshop_store::{
    WorkshopBrowseQuery, WorkshopBrowseResult, WorkshopConfig, WorkshopDownloadProgress,
    WorkshopItem, WorkshopRunResult, default_download_dir, format_bytes_compact,
    format_count_compact, has_cached_steam_token, is_direct_workshop_input, load_config,
    unprotect_steam_password,
};

use self::dialogs::{error_tint, paint_monochrome_progress_bar, warning_color};

const PAD_X: f32 = 4.0;
const PAD_TOP: f32 = 4.0;
const PAD_BOTTOM: f32 = 16.0;
const SCROLLBAR_RESERVE: f32 = 12.0;
const SECTION_GAP: f32 = 10.0;

const TOP_BAR_H: f32 = 38.0;
const FILTER_BAR_H: f32 = 34.0;
const CARD_GAP: f32 = 12.0;
const CARD_COVER_H: f32 = 122.0;
const CARD_H: f32 = 212.0;
const CARD_RADIUS: f32 = 12.0;

const WORKSHOP_HOME_URL: &str = "https://steamcommunity.com/app/431960/workshop/";

const SORT_OPTIONS: [(&str, &str); 4] = [
    ("trend", "本周热门"),
    ("toprated", "历史高分"),
    ("mostrecent", "最新发布"),
    ("totaluniquesubscribers", "最多订阅"),
];

const TYPE_OPTIONS: [(&str, &str); 4] = [
    ("all", "全部类型"),
    ("Scene", "Scene"),
    ("Video", "Video"),
    ("Web", "Web"),
];

const RES_OPTIONS: [(&str, &str); 4] = [
    ("all", "全部分辨率"),
    ("1920 x 1080", "1080P"),
    ("2560 x 1440", "2K"),
    ("3840 x 2160", "4K"),
];

/// All side-effect intents emitted by [`WorkshopView`] for `ShellState` / worker threads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkshopAction {
    FetchBrowse(WorkshopBrowseQuery),
    DownloadItem {
        id: String,
        title: String,
        expected_bytes: u64,
    },
    CancelDownload,
    ReadClipboardAndDownload,
    ApplyDownloaded(String),
    DeleteDownloaded(String),
    OpenFolder(PathBuf),
    OpenUrl(String),
    PickDownloadDir,
    PickSteamCmdExe,
    InstallSteamCmd,
    VerifyLogin {
        username: String,
        password: String,
        remember: bool,
        download_dir: String,
        steamcmd_path: String,
        guard_code: String,
    },
    SaveSettings {
        username: String,
        password: String,
        remember: bool,
        download_dir: String,
        steamcmd_path: String,
    },
    SignOutSteam,
    CleanupCacheNow,
    RequestPreviewMedia {
        item_id: String,
        url: String,
    },
    CancelPreviewMedia,
    SubmitGuardCode(String),
    CancelGuardCode,
    Toast {
        msg: String,
        kind: ToastKind,
    },
}

/// Identifies which text input inside [`WorkshopView`] owns keyboard & IME focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WorkshopFocusTarget {
    Search,
    ModalField(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WsHitTarget {
    // Top bar
    SearchInput,
    SearchSubmit,
    PasteLinkOrId,
    AccountPill,
    OpenDownloadDir,
    PickDownloadDir,
    OpenSettings,
    // Live download panel
    DownloadCancel,
    DownloadApply,
    DownloadOpenFolder,
    DownloadCheckLogin,
    DownloadDismiss,
    // Filter & pagination
    SortPill(usize),
    PrevPage,
    NextPage,
    RefreshPage,
    // Grid cards (index into `self.items`)
    CardPreview(usize),
    CardPrimary(usize),
    CardOpenWeb(usize),
    // Error / Empty fallback actions
    ErrorReload,
    ErrorOpenBrowser,
    EmptyResetFilters,
}

#[derive(Debug, Clone, Copy)]
struct WsHitBox {
    rect: Rect,
    target: WsHitTarget,
    disabled: bool,
}

#[derive(Debug, Clone)]
struct CardLayout {
    item_idx: usize,
    card_rect: Rect,
    cover_rect: Rect,
    primary_rect: Rect,
    preview_rect: Rect,
    web_rect: Rect,
}

#[derive(Debug, Clone)]
struct WorkshopLayout {
    // Fixed header section (above ScrollView)
    search_rect: Rect,
    search_btn: Rect,
    link_btn: Rect,
    account_pill: Rect,
    dir_btn: Rect,
    pick_dir_btn: Rect,
    settings_btn: Rect,
    // Optional download panel
    dl_panel_rect: Option<Rect>,
    dl_btns: Vec<(WsHitTarget, &'static str, ButtonVariant, Rect, bool)>,
    // Filter & pagination strip
    sort_rects: [Rect; 4],
    type_combo_rect: Rect,
    res_combo_rect: Rect,
    count_rect: Rect,
    prev_btn: Rect,
    page_text_rect: Rect,
    next_btn: Rect,
    refresh_btn: Rect,
    // Scrollable grid viewport
    grid_vp: Rect,
    grid_content_h: f32,
    cards: Vec<CardLayout>,
    state_card_rect: Option<Rect>,
    state_btns: Vec<(WsHitTarget, &'static str, ButtonVariant, Rect)>,
}

/// Stateful Monochrome Obsidian Steam Workshop view.
#[derive(Debug)]
pub struct WorkshopView {
    pub config: WorkshopConfig,
    pub cached_token_ok: bool,
    pub search_input: TextInputState,
    pub query: WorkshopBrowseQuery,
    pub items: Vec<WorkshopItem>,
    pub current_page: u32,
    pub total_pages: u32,
    pub total_count: u32,
    pub loading: bool,
    pub has_loaded_once: bool,
    pub error_message: Option<String>,
    pub downloaded_ids: HashSet<String>,

    // Live download & batch queue state
    pub download_panel_visible: bool,
    pub download_active: bool,
    pub active_download_id: Option<String>,
    pub active_download_title: String,
    pub download_stage: String,
    pub download_target_dir: String,
    pub download_output_path: Option<PathBuf>,
    pub download_percent: i32,
    pub display_percent: f32,
    pub download_waiting_mobile: bool,
    pub last_download_success: bool,
    pub last_download_needs_login: bool,
    pub download_queue: VecDeque<(String, String, u64)>,

    // Cache metrics surfaced in Settings modal
    pub cover_cache_bytes: usize,
    pub transient_junk_bytes: u64,

    // Interactive widgets & overlays
    pub type_dropdown: DropdownState,
    pub res_dropdown: DropdownState,
    pub scroll: ScrollView,
    pub modal: WorkshopModalHost,

    // Lazy thumbnail queue & dedup
    pending_thumb_requests: Vec<String>,
    requested_thumbs: HashSet<String>,

    // Hit-testing & animation state
    hits: Vec<WsHitBox>,
    hovered_hit: Option<usize>,
    pressed_hit: Option<usize>,
    last_viewport: Rect,
    last_overlay_viewport: Rect,
    last_search_rect: Rect,
    indeterminate_phase: f32,
    spinner_phase: f32,
}

impl Default for WorkshopView {
    fn default() -> Self {
        Self::new()
    }
}

impl WorkshopView {
    pub fn new() -> Self {
        let config = load_config();
        let cached_token_ok =
            !config.steam_username.trim().is_empty() && (config.login_verified || has_cached_steam_token(&config));

        Self {
            config,
            cached_token_ok,
            search_input: TextInputState::new("搜索创意工坊壁纸关键词，或粘贴 Steam 链接 / 数字 ID…"),
            query: WorkshopBrowseQuery::default(),
            items: Vec::new(),
            current_page: 1,
            total_pages: 1,
            total_count: 0,
            loading: false,
            has_loaded_once: false,
            error_message: None,
            downloaded_ids: HashSet::new(),
            download_panel_visible: false,
            download_active: false,
            active_download_id: None,
            active_download_title: String::new(),
            download_stage: String::new(),
            download_target_dir: String::new(),
            download_output_path: None,
            download_percent: -1,
            display_percent: 0.0,
            download_waiting_mobile: false,
            last_download_success: false,
            last_download_needs_login: false,
            download_queue: VecDeque::new(),
            cover_cache_bytes: 0,
            transient_junk_bytes: 0,
            type_dropdown: DropdownState::new(
                TYPE_OPTIONS.iter().map(|(_, l)| (*l).to_string()).collect(),
                0,
            ),
            res_dropdown: DropdownState::new(
                RES_OPTIONS.iter().map(|(_, l)| (*l).to_string()).collect(),
                0,
            ),
            scroll: ScrollView::new(),
            modal: WorkshopModalHost::new(),
            pending_thumb_requests: Vec::new(),
            requested_thumbs: HashSet::new(),
            hits: Vec::new(),
            hovered_hit: None,
            pressed_hit: None,
            last_viewport: Rect::new(0.0, 0.0, DEFAULT_WIN_W, DEFAULT_WIN_H),
            last_overlay_viewport: Rect::new(0.0, 0.0, DEFAULT_WIN_W, DEFAULT_WIN_H),
            last_search_rect: Rect::ZERO,
            indeterminate_phase: 0.0,
            spinner_phase: 0.0,
        }
    }

    // ========================================================================
    // State Update Methods for ShellState / Worker Threads
    // ========================================================================

    /// Reloads persisted `workshop.json` config and refreshes cached SteamCMD token status.
    pub fn reload_config(&mut self) {
        self.config = load_config();
        self.cached_token_ok = !self.config.steam_username.trim().is_empty()
            && (self.config.login_verified || has_cached_steam_token(&self.config));
        if let Some(WorkshopModal::Settings(s)) = &mut self.modal.active {
            s.has_saved_account = !self.config.steam_username.trim().is_empty();
            s.login_verified = self.cached_token_ok;
        }
    }

    /// Updates the set of Workshop IDs already present in the user's local library.
    pub fn set_downloaded_ids(&mut self, ids: HashSet<String>) {
        self.downloaded_ids = ids;
    }

    /// Updates live memory/disk cache metrics displayed in the Settings modal.
    pub fn set_cache_metrics(&mut self, cover_bytes: usize, junk_bytes: u64) {
        self.cover_cache_bytes = cover_bytes;
        self.transient_junk_bytes = junk_bytes;
    }

    /// Updates the download directory inside an open Settings modal after a Win32 folder picker.
    pub fn set_settings_download_dir(&mut self, dir: String) {
        self.config.download_dir = dir.clone();
        if let Some(WorkshopModal::Settings(s)) = &mut self.modal.active {
            s.download_dir_input.set_text(dir);
        }
    }

    /// Updates the SteamCMD executable path inside an open Settings modal after a Win32 file picker.
    pub fn set_settings_steamcmd_path(&mut self, path: String) {
        self.config.steam_cmd_path = path.clone();
        if let Some(WorkshopModal::Settings(s)) = &mut self.modal.active {
            s.steamcmd_path_input.set_text(path);
            s.steamcmd_resolved = true;
        }
    }

    /// Triggers an initial browse load the first time the Workshop tab is opened.
    pub fn ensure_initial_fetch(&mut self) -> Option<WorkshopAction> {
        if self.has_loaded_once || self.loading {
            return None;
        }
        self.loading = true;
        self.error_message = None;
        Some(WorkshopAction::FetchBrowse(self.query.clone()))
    }

    /// Applies the result of a background Workshop browse request.
    pub fn on_browse_loaded(&mut self, result: Result<WorkshopBrowseResult, String>) {
        self.loading = false;
        self.has_loaded_once = true;
        match result {
            Ok(page) => {
                self.items = page.items;
                self.current_page = page.current_page.max(1);
                self.total_pages = page.total_pages.max(1);
                self.total_count = page.total_count;
                self.query.page = self.current_page;
                self.error_message = None;
                self.scroll.jump_to(0.0);
            }
            Err(err) => {
                self.error_message = Some(err);
            }
        }
    }

    /// Enters active download state for `(id, title, target_dir)`.
    pub fn start_download_state(&mut self, id: String, title: String, target_dir: String) {
        self.download_panel_visible = true;
        self.download_active = true;
        self.active_download_id = Some(id);
        self.active_download_title = title;
        self.download_target_dir = target_dir;
        self.download_output_path = None;
        self.download_stage = "正在启动隔离 SteamCMD 下载任务…".to_string();
        self.download_percent = -1;
        self.display_percent = 0.0;
        self.download_waiting_mobile = false;
        self.last_download_success = false;
        self.last_download_needs_login = false;
    }

    /// Appends a download item to the batch queue, returning `false` if already active or queued.
    pub fn enqueue_download(&mut self, id: String, title: String, expected_bytes: u64) -> bool {
        let trimmed = id.trim();
        if trimmed.is_empty() {
            return false;
        }
        if self.download_active
            && self
                .active_download_id
                .as_deref()
                .is_some_and(|cur| cur.eq_ignore_ascii_case(trimmed))
        {
            return false;
        }
        if self
            .download_queue
            .iter()
            .any(|(qid, _, _)| qid.eq_ignore_ascii_case(trimmed))
        {
            return false;
        }
        self.download_queue
            .push_back((trimmed.to_string(), title, expected_bytes));
        self.download_panel_visible = true;
        true
    }

    /// Drains all pending queued downloads in FIFO order.
    pub fn drain_download_queue(&mut self) -> Vec<(String, String, u64)> {
        self.download_queue.drain(..).collect()
    }

    /// Clears all pending queued downloads.
    pub fn clear_download_queue(&mut self) {
        self.download_queue.clear();
    }

    /// Updates live progress metrics from SteamCMD background runner.
    pub fn on_download_progress(&mut self, prog: WorkshopDownloadProgress) {
        self.download_panel_visible = true;
        self.download_stage = prog.stage;
        self.download_percent = prog.percent;
        if prog.percent >= 0 {
            self.display_percent = self.display_percent.max(0.0);
        }
        self.download_waiting_mobile = prog.waiting_mobile_confirm;
    }

    /// Finalizes the active download task and records outcome flags for the live panel.
    pub fn on_download_finished(&mut self, res: &WorkshopRunResult, is_batch: bool) {
        self.download_active = false;
        self.download_waiting_mobile = false;
        self.last_download_success = res.success;
        self.last_download_needs_login = res.needs_login;
        self.download_output_path = res.output_path.clone();

        if res.success {
            self.download_percent = 100;
            self.display_percent = 100.0;
            if let Some(id) = self.active_download_id.clone() {
                self.downloaded_ids.insert(id);
            }
            self.download_stage = if res.message.trim().is_empty() {
                if is_batch {
                    "队列项下载完成，继续处理后续壁纸…".to_string()
                } else {
                    "下载完成，已就绪可直接应用。".to_string()
                }
            } else {
                res.message.clone()
            };
        } else {
            self.download_percent = -1;
            self.download_stage = if res.message.trim().is_empty() {
                if res.cancelled {
                    "下载已取消。".to_string()
                } else {
                    "下载未完成，请检查网络或 Steam 账号状态。".to_string()
                }
            } else {
                res.message.clone()
            };
        }
    }

    /// Updates isolated SteamCMD install/verify progress inside the Settings modal.
    pub fn on_settings_busy(&mut self, busy: bool, stage: &str, percent: i32) {
        if let Some(WorkshopModal::Settings(s)) = &mut self.modal.active {
            s.set_busy(busy, stage, percent);
        }
    }

    /// Updates the Settings modal & top-bar account status after a Steam login verification finishes.
    pub fn on_settings_verify_finished(&mut self, res: &WorkshopRunResult) {
        if res.success {
            self.reload_config();
        }
        if let Some(WorkshopModal::Settings(s)) = &mut self.modal.active {
            s.on_verify_finished(res);
        }
    }

    /// Updates the Settings modal after an official SteamCMD installation completes.
    pub fn on_steamcmd_install_finished(&mut self, res: &Result<PathBuf, String>) {
        self.reload_config();
        if let Some(WorkshopModal::Settings(s)) = &mut self.modal.active {
            s.busy = false;
            s.stage_text.clear();
            match res {
                Ok(exe) => {
                    s.steamcmd_resolved = true;
                    s.steamcmd_path_input
                        .set_text(exe.to_string_lossy().into_owned());
                    s.progress_percent = 100;
                    s.status_is_success = true;
                    s.status_is_error = false;
                    s.status_message =
                        "✓ 官方隔离 SteamCMD 已安装并初始化完成，现可验证账号并下载壁纸。"
                            .to_string();
                }
                Err(err) => {
                    s.progress_percent = -1;
                    s.status_is_success = false;
                    s.status_is_error = true;
                    s.status_message = err.clone();
                }
            }
        }
    }

    /// Clears credentials in an open Settings modal after signing out of the isolated account.
    pub fn on_account_signed_out(&mut self) {
        self.reload_config();
        if let Some(WorkshopModal::Settings(s)) = &mut self.modal.active {
            s.username_input.set_text("");
            s.password_input.set_text("");
            s.has_saved_account = false;
            s.login_verified = false;
            s.status_is_success = false;
            s.status_is_error = false;
            s.status_message = "已清除隔离 Steam 账号与登录令牌，可重新填写账号。".to_string();
        }
    }

    /// Closes the Settings modal if it is currently open.
    pub fn close_settings_modal(&mut self) {
        if matches!(self.modal.active, Some(WorkshopModal::Settings(_))) {
            let _ = self.modal.close();
        }
    }

    /// Opens the Workshop Settings modal pre-populated with persisted config & DPAPI-decrypted password.
    pub fn open_settings_dialog(&mut self) {
        self.close_dropdowns();
        self.search_input.focused = false;
        let plain_pw = if self.config.remember_password && !self.config.encrypted_password.is_empty()
        {
            unprotect_steam_password(&self.config.encrypted_password).unwrap_or_default()
        } else {
            String::new()
        };
        self.modal.open_settings(&self.config, plain_pw);
    }

    /// Dynamically opens the Steam Guard code modal (triggered ONLY when `needs_guard_code == true`).
    pub fn open_guard_dialog(&mut self, context_title: String) {
        self.close_dropdowns();
        self.search_input.focused = false;
        self.modal.open_guard(context_title);
    }

    /// Opens the high-resolution / animated GIF preview modal for `item`.
    pub fn open_preview_dialog(&mut self, item: WorkshopItem) {
        self.close_dropdowns();
        self.search_input.focused = false;
        self.modal.open_preview(item);
    }

    /// Delivers decoded GPU preview frames to the open Preview modal.
    ///
    /// Enforces **0-second retention**: if the modal is already closed or now showing a different
    /// item ID, `frames` are dropped immediately without retaining any GPU bitmaps.
    pub fn on_preview_media_loaded(
        &mut self,
        item_id: &str,
        frames: Vec<PreviewGpuFrame>,
        is_animated: bool,
        width: u32,
        height: u32,
    ) {
        match &mut self.modal.active {
            Some(WorkshopModal::Preview(p)) if p.item.id == item_id => {
                p.set_media_loaded(frames, is_animated, width, height);
            }
            _ => {
                // Modal closed or switched to another item: drop GPU frames immediately!
                drop(frames);
            }
        }
    }

    /// Marks preview media loading as failed if the matching Preview modal is still open.
    pub fn on_preview_media_failed(&mut self, item_id: &str) {
        if let Some(WorkshopModal::Preview(p)) = &mut self.modal.active {
            if p.item.id == item_id {
                p.set_media_failed();
            }
        }
    }

    /// Drains up to `max` deduplicated thumbnail URLs awaiting off-thread download/decode.
    pub fn take_pending_thumb_requests(&mut self, max: usize) -> Vec<String> {
        if max == 0 || self.pending_thumb_requests.is_empty() {
            return Vec::new();
        }
        let n = max.min(self.pending_thumb_requests.len());
        self.pending_thumb_requests.drain(..n).collect()
    }

    /// Resets thumbnail deduplication tracking so visible cards re-queue after cache clear/trim.
    pub fn reset_thumb_requests(&mut self) {
        self.requested_thumbs.clear();
        self.pending_thumb_requests.clear();
    }

    /// Releases all GPU resources held by `WorkshopView` (preview frames + thumb dedup).
    pub fn clear_gpu_resources(&mut self) {
        self.modal.clear_gpu_resources();
        self.reset_thumb_requests();
    }

    // ========================================================================
    // Focus, Overlay, Animation & Caret Blink Queries
    // ========================================================================

    #[inline]
    pub fn has_open_overlay(&self) -> bool {
        self.modal.is_open() || self.type_dropdown.open || self.res_dropdown.open
    }

    #[inline]
    pub fn is_downloading(&self) -> bool {
        self.download_active
    }

    #[inline]
    pub fn is_preview_open_for(&self, item_id: &str) -> bool {
        matches!(&self.modal.active, Some(WorkshopModal::Preview(p)) if p.item.id == item_id)
    }

    pub fn is_dragging(&self) -> bool {
        self.scroll.dragging_thumb
            || self.search_input.dragging_select
            || match &self.modal.active {
                Some(WorkshopModal::GuardCode(g)) => g.code_input.dragging_select,
                Some(WorkshopModal::Settings(s)) => {
                    s.scroll.dragging_thumb
                        || s.username_input.dragging_select
                        || s.password_input.dragging_select
                        || s.download_dir_input.dragging_select
                        || s.steamcmd_path_input.dragging_select
                }
                _ => false,
            }
    }

    pub fn focus_target(&self) -> Option<WorkshopFocusTarget> {
        if let Some(idx) = self.modal.focused_field_index() {
            return Some(WorkshopFocusTarget::ModalField(idx));
        }
        if self.search_input.focused {
            return Some(WorkshopFocusTarget::Search);
        }
        None
    }

    pub fn clear_focus(&mut self) {
        self.search_input.focused = false;
        self.search_input.dragging_select = false;
        match &mut self.modal.active {
            Some(WorkshopModal::GuardCode(g)) => {
                g.code_input.focused = false;
                g.code_input.dragging_select = false;
            }
            Some(WorkshopModal::Settings(s)) => s.focus_field(None),
            _ => {}
        }
    }

    pub fn active_text_input(&self) -> Option<&TextInputState> {
        if self.modal.is_open() {
            return self.modal.active_text_input();
        }
        self.search_input.focused.then_some(&self.search_input)
    }

    pub fn active_text_input_mut(&mut self) -> Option<&mut TextInputState> {
        if self.modal.is_open() {
            return self.modal.active_text_input_mut();
        }
        self.search_input.focused.then_some(&mut self.search_input)
    }

    pub fn active_text_input_rect(&self) -> Option<Rect> {
        if self.modal.is_open() {
            return self.modal.active_text_input_rect();
        }
        if self.search_input.focused && !self.last_search_rect.is_empty() {
            Some(self.last_search_rect)
        } else {
            None
        }
    }

    pub fn needs_caret_blink(&self) -> bool {
        if self.modal.is_open() {
            return self.modal.needs_caret_blink();
        }
        self.search_input.focused && !self.search_input.ime_composing
    }

    pub fn step_caret_blink(&mut self, dt: f32) -> bool {
        if self.modal.is_open() {
            return self.modal.step_caret_blink(dt);
        }
        self.search_input.step_caret_blink(dt)
    }

    pub fn has_active_animations(&self) -> bool {
        let dl_bar_anim = self.download_active
            && (self.download_percent < 0
                || (self.display_percent - self.download_percent as f32).abs() > 0.3);
        self.modal.has_active_animations()
            || self.loading
            || dl_bar_anim
            || (self.scroll.target_y - self.scroll.scroll_y).abs() >= ScrollView::STOP_EPSILON_PX
    }

    pub fn step_animations(&mut self, dt: f32) -> bool {
        let clamped = dt.clamp(0.0, 0.1);
        let mut active = self.modal.step_animations(clamped);
        if self.scroll.step_animation(clamped) {
            active = true;
        }
        if self.loading {
            self.spinner_phase = (self.spinner_phase + clamped * 4.5) % std::f32::consts::TAU;
            active = true;
        }
        if self.download_active {
            if self.download_percent < 0 {
                self.indeterminate_phase = (self.indeterminate_phase + clamped * 1.1) % 1.0;
                active = true;
            } else {
                let target = self.download_percent.clamp(0, 100) as f32;
                let diff = target - self.display_percent;
                if diff.abs() > 0.3 {
                    let alpha = 1.0 - (-12.0 * clamped).exp();
                    self.display_percent += diff * alpha;
                    active = true;
                } else {
                    self.display_percent = target;
                }
            }
        }
        active
    }

    // ========================================================================
    // Pointer, Wheel, Keyboard & IME Delegation
    // ========================================================================

    pub fn cursor_at(&self, px: f32, py: f32) -> ShellCursor {
        if self.modal.is_open() {
            return self.modal.cursor_at(px, py);
        }
        if self.type_dropdown.open || self.res_dropdown.open {
            return ShellCursor::Hand;
        }
        if self.scroll.dragging_thumb {
            return ShellCursor::Hand;
        }
        if self.type_dropdown.trigger_rect.contains(px, py)
            || self.res_dropdown.trigger_rect.contains(px, py)
        {
            return ShellCursor::Hand;
        }
        if let Some(idx) = self.find_hit_index(px, py) {
            return match self.hits[idx].target {
                WsHitTarget::SearchInput => ShellCursor::IBeam,
                _ => ShellCursor::Hand,
            };
        }
        ShellCursor::Arrow
    }

    pub fn on_pointer_move(
        &mut self,
        renderer: Option<&mut D2DRenderer>,
        px: f32,
        py: f32,
    ) -> bool {
        if self.modal.is_open() {
            return self.modal.on_pointer_move(renderer, px, py);
        }
        if self.search_input.dragging_select {
            let rect = self.last_search_rect;
            return self.search_input.on_pointer_move(renderer, rect, 13.0, px, py);
        }

        let vp = self.overlay_bounds();
        let d1 = self.type_dropdown.on_pointer_move(vp, px, py);
        let d2 = self.res_dropdown.on_pointer_move(vp, px, py);
        if self.type_dropdown.open || self.res_dropdown.open {
            return d1 || d2;
        }

        let grid_vp = self.grid_viewport_for(self.last_viewport);
        let sc = self.scroll.on_pointer_move(grid_vp, px, py);
        if self.scroll.dragging_thumb {
            self.hovered_hit = None;
            return true;
        }

        let next_hover = self.find_hit_index(px, py);
        let hover_changed = next_hover != self.hovered_hit;
        self.hovered_hit = next_hover;
        d1 || d2 || sc || hover_changed
    }

    pub fn on_pointer_down(
        &mut self,
        renderer: Option<&mut D2DRenderer>,
        px: f32,
        py: f32,
        shift: bool,
    ) -> (bool, Vec<WorkshopAction>) {
        if self.modal.is_open() {
            let ctx = self.current_modal_context();
            return self.modal.on_pointer_down(renderer, px, py, shift, ctx);
        }

        let vp = self.overlay_bounds();

        // 1. Open dropdowns take top priority
        if self.type_dropdown.open {
            match self.type_dropdown.on_pointer_down(vp, px, py) {
                DropdownEvent::Selected(idx) => {
                    return (true, self.apply_type_index(idx));
                }
                DropdownEvent::Closed => return (true, Vec::new()),
                _ => return (true, Vec::new()),
            }
        }
        if self.res_dropdown.open {
            match self.res_dropdown.on_pointer_down(vp, px, py) {
                DropdownEvent::Selected(idx) => {
                    return (true, self.apply_res_index(idx));
                }
                DropdownEvent::Closed => return (true, Vec::new()),
                _ => return (true, Vec::new()),
            }
        }

        // 2. Dropdown trigger clicks
        match self.type_dropdown.on_pointer_down(vp, px, py) {
            DropdownEvent::Opened => {
                self.search_input.focused = false;
                return (true, Vec::new());
            }
            DropdownEvent::Selected(idx) => return (true, self.apply_type_index(idx)),
            _ => {}
        }
        match self.res_dropdown.on_pointer_down(vp, px, py) {
            DropdownEvent::Opened => {
                self.search_input.focused = false;
                return (true, Vec::new());
            }
            DropdownEvent::Selected(idx) => return (true, self.apply_res_index(idx)),
            _ => {}
        }

        // 3. Search input click / blur
        if !self.last_search_rect.is_empty() && self.last_search_rect.contains(px, py) {
            let rect = self.last_search_rect;
            self.search_input
                .on_pointer_down(renderer, rect, 13.0, px, py, shift);
            return (true, Vec::new());
        } else if self.search_input.focused {
            self.search_input.focused = false;
            self.search_input.dragging_select = false;
        }

        // 4. Scrollbar drag
        let grid_vp = self.grid_viewport_for(self.last_viewport);
        if self.scroll.on_pointer_down(grid_vp, px, py) {
            return (true, Vec::new());
        }

        // 5. Regular hit-boxes
        let hit_idx = self.find_hit_index(px, py);
        self.hovered_hit = hit_idx;
        self.pressed_hit = hit_idx;
        let Some(idx) = hit_idx else {
            return (false, Vec::new());
        };
        let target = self.hits[idx].target;
        let actions = self.dispatch_hit(target);
        (true, actions)
    }

    pub fn on_pointer_up(&mut self) -> bool {
        if self.modal.is_open() {
            return self.modal.on_pointer_up();
        }
        let had_drag = self.scroll.dragging_thumb || self.search_input.dragging_select;
        let had_press = self.pressed_hit.take().is_some();
        self.scroll.on_pointer_up();
        self.search_input.on_pointer_up();
        had_drag || had_press
    }

    pub fn on_mouse_leave(&mut self) -> bool {
        let changed = self.hovered_hit.is_some()
            || self.pressed_hit.is_some()
            || self.scroll.scrollbar_hovered;
        self.hovered_hit = None;
        self.pressed_hit = None;
        self.scroll.scrollbar_hovered = false;
        changed
    }

    pub fn on_wheel(&mut self, bounds: Rect, delta_lines: f32, px: f32, py: f32) -> bool {
        if self.modal.is_open() {
            return self.modal.on_wheel(delta_lines, px, py);
        }
        if self.type_dropdown.open || self.res_dropdown.open {
            return true;
        }
        self.last_viewport = bounds;
        let grid_vp = self.grid_viewport_for(bounds);
        if grid_vp.contains(px, py) || bounds.contains(px, py) {
            self.scroll.on_wheel(delta_lines);
            return self.scroll.is_scrollable();
        }
        false
    }

    pub fn on_key_down(
        &mut self,
        vk: u16,
        ctrl: bool,
        shift: bool,
        hwnd: HWND,
    ) -> (bool, Vec<WorkshopAction>) {
        if self.modal.is_open() {
            return self.modal.on_key_down(vk, ctrl, shift, hwnd);
        }

        if self.type_dropdown.open {
            match self.type_dropdown.on_key_down(vk) {
                DropdownEvent::Selected(idx) => return (true, self.apply_type_index(idx)),
                DropdownEvent::Closed => return (true, Vec::new()),
                _ => return (true, Vec::new()),
            }
        }
        if self.res_dropdown.open {
            match self.res_dropdown.on_key_down(vk) {
                DropdownEvent::Selected(idx) => return (true, self.apply_res_index(idx)),
                DropdownEvent::Closed => return (true, Vec::new()),
                _ => return (true, Vec::new()),
            }
        }

        if self.search_input.focused {
            if vk == VK_RETURN.0 {
                let actions = self.submit_search_or_direct_id();
                return (true, actions);
            }
            if vk == VK_ESCAPE.0 {
                self.search_input.focused = false;
                return (true, Vec::new());
            }
            let handled = self.search_input.handle_key_down(vk, ctrl, shift, hwnd);
            return (handled, Vec::new());
        }

        (false, Vec::new())
    }

    pub fn on_char(&mut self, wparam: usize) -> (bool, Vec<WorkshopAction>) {
        if self.modal.is_open() {
            return self.modal.on_char(wparam);
        }
        if self.search_input.focused {
            return (self.search_input.handle_wm_char(wparam), Vec::new());
        }
        (false, Vec::new())
    }

    pub fn on_ime_start(&mut self, hwnd: HWND, dpi: f32) -> bool {
        if self.modal.is_open() {
            return self.modal.on_ime_start(hwnd, dpi);
        }
        if self.search_input.focused && !self.last_search_rect.is_empty() {
            self.search_input
                .handle_ime_start(hwnd, self.last_search_rect, dpi);
            return true;
        }
        false
    }

    pub fn on_ime_composition(&mut self, hwnd: HWND, lparam: isize, dpi: f32) -> bool {
        if self.modal.is_open() {
            return self.modal.on_ime_composition(hwnd, lparam, dpi);
        }
        if self.search_input.focused && !self.last_search_rect.is_empty() {
            return self.search_input.handle_ime_composition(
                hwnd,
                lparam,
                self.last_search_rect,
                dpi,
            );
        }
        false
    }

    pub fn on_ime_end(&mut self) -> bool {
        if self.modal.is_open() {
            return self.modal.on_ime_end();
        }
        if self.search_input.focused {
            self.search_input.handle_ime_end();
            return true;
        }
        false
    }

    // ========================================================================
    // Internal Dispatch & Query Helpers
    // ========================================================================

    fn close_dropdowns(&mut self) {
        self.type_dropdown.close();
        self.res_dropdown.close();
    }

    fn overlay_bounds(&self) -> Rect {
        if !self.last_overlay_viewport.is_empty() {
            self.last_overlay_viewport
        } else {
            self.last_viewport
        }
    }

    fn effective_download_dir_path(&self) -> PathBuf {
        let dl = self.config.download_dir.trim();
        if dl.is_empty() {
            default_download_dir()
        } else {
            PathBuf::from(dl)
        }
    }

    fn is_item_downloading(&self, id: &str) -> bool {
        self.download_active
            && self
                .active_download_id
                .as_deref()
                .is_some_and(|cur| cur.eq_ignore_ascii_case(id))
    }

    fn is_item_queued(&self, id: &str) -> bool {
        self.download_queue
            .iter()
            .any(|(qid, _, _)| qid.eq_ignore_ascii_case(id))
    }

    fn is_item_downloaded(&self, id: &str) -> bool {
        self.downloaded_ids.contains(id)
    }

    fn current_modal_context(&self) -> ModalContext {
        let (is_downloaded, is_downloading, is_queued) = match &self.modal.active {
            Some(WorkshopModal::Preview(p)) => (
                self.is_item_downloaded(&p.item.id),
                self.is_item_downloading(&p.item.id),
                self.is_item_queued(&p.item.id),
            ),
            _ => (false, false, false),
        };
        ModalContext {
            is_downloaded,
            is_downloading,
            is_queued,
            cover_bytes: self.cover_cache_bytes,
            junk_bytes: self.transient_junk_bytes,
        }
    }

    fn trigger_fetch(&mut self, page: u32) -> Vec<WorkshopAction> {
        self.query.page = page.max(1);
        self.loading = true;
        self.error_message = None;
        vec![WorkshopAction::FetchBrowse(self.query.clone())]
    }

    /// Dispatches either a direct Workshop ID download or a keyword browse query based on
    /// `self.search_input.text`.
    pub fn submit_search_or_direct_id(&mut self) -> Vec<WorkshopAction> {
        let raw = self.search_input.text.trim().to_string();
        if let Some(id) = is_direct_workshop_input(&raw) {
            let title = format!("Workshop #{id}");
            return vec![WorkshopAction::DownloadItem {
                id,
                title,
                expected_bytes: 0,
            }];
        }
        self.query.query = raw;
        self.trigger_fetch(1)
    }

    fn apply_type_index(&mut self, idx: usize) -> Vec<WorkshopAction> {
        if let Some(&(tag, _)) = TYPE_OPTIONS.get(idx) {
            if self.query.type_tag != tag {
                self.query.type_tag = tag.to_string();
                return self.trigger_fetch(1);
            }
        }
        Vec::new()
    }

    fn apply_res_index(&mut self, idx: usize) -> Vec<WorkshopAction> {
        if let Some(&(tag, _)) = RES_OPTIONS.get(idx) {
            if self.query.resolution_tag != tag {
                self.query.resolution_tag = tag.to_string();
                return self.trigger_fetch(1);
            }
        }
        Vec::new()
    }

    fn dispatch_hit(&mut self, target: WsHitTarget) -> Vec<WorkshopAction> {
        match target {
            WsHitTarget::SearchInput => Vec::new(),
            WsHitTarget::SearchSubmit => self.submit_search_or_direct_id(),
            WsHitTarget::PasteLinkOrId => {
                let raw = self.search_input.text.trim().to_string();
                if let Some(id) = is_direct_workshop_input(&raw) {
                    vec![WorkshopAction::DownloadItem {
                        id: id.clone(),
                        title: format!("Workshop #{id}"),
                        expected_bytes: 0,
                    }]
                } else {
                    vec![WorkshopAction::ReadClipboardAndDownload]
                }
            }
            WsHitTarget::AccountPill | WsHitTarget::OpenSettings | WsHitTarget::DownloadCheckLogin => {
                self.open_settings_dialog();
                Vec::new()
            }
            WsHitTarget::OpenDownloadDir => {
                vec![WorkshopAction::OpenFolder(self.effective_download_dir_path())]
            }
            WsHitTarget::PickDownloadDir => vec![WorkshopAction::PickDownloadDir],
            WsHitTarget::DownloadCancel => vec![WorkshopAction::CancelDownload],
            WsHitTarget::DownloadApply => {
                if let Some(id) = self.active_download_id.clone() {
                    vec![WorkshopAction::ApplyDownloaded(id)]
                } else {
                    Vec::new()
                }
            }
            WsHitTarget::DownloadOpenFolder => {
                let dir = self
                    .download_output_path
                    .clone()
                    .unwrap_or_else(|| self.effective_download_dir_path());
                vec![WorkshopAction::OpenFolder(dir)]
            }
            WsHitTarget::DownloadDismiss => {
                if !self.download_active {
                    self.download_panel_visible = false;
                }
                Vec::new()
            }
            WsHitTarget::SortPill(idx) => {
                if let Some(&(sort_key, _)) = SORT_OPTIONS.get(idx) {
                    if self.query.sort != sort_key {
                        self.query.sort = sort_key.to_string();
                        return self.trigger_fetch(1);
                    }
                }
                Vec::new()
            }
            WsHitTarget::PrevPage => {
                if self.current_page > 1 && !self.loading {
                    self.trigger_fetch(self.current_page - 1)
                } else {
                    Vec::new()
                }
            }
            WsHitTarget::NextPage => {
                if self.current_page < self.total_pages && !self.loading {
                    self.trigger_fetch(self.current_page + 1)
                } else {
                    Vec::new()
                }
            }
            WsHitTarget::RefreshPage | WsHitTarget::ErrorReload => {
                self.trigger_fetch(self.current_page)
            }
            WsHitTarget::ErrorOpenBrowser => {
                vec![WorkshopAction::OpenUrl(WORKSHOP_HOME_URL.to_string())]
            }
            WsHitTarget::EmptyResetFilters => {
                self.search_input.set_text("");
                self.query = WorkshopBrowseQuery::default();
                self.type_dropdown.selected = 0;
                self.res_dropdown.selected = 0;
                self.trigger_fetch(1)
            }
            WsHitTarget::CardPreview(idx) => {
                if let Some(item) = self.items.get(idx).cloned() {
                    let media_url = if !item.preview_url.trim().is_empty() {
                        item.preview_url.clone()
                    } else {
                        item.thumbnail_url.clone()
                    };
                    let item_id = item.id.clone();
                    self.open_preview_dialog(item);
                    if !media_url.is_empty() {
                        return vec![WorkshopAction::RequestPreviewMedia {
                            item_id,
                            url: media_url,
                        }];
                    }
                }
                Vec::new()
            }
            WsHitTarget::CardPrimary(idx) => {
                let Some(item) = self.items.get(idx).cloned() else {
                    return Vec::new();
                };
                if self.is_item_downloaded(&item.id) {
                    vec![WorkshopAction::ApplyDownloaded(item.id)]
                } else if self.is_item_downloading(&item.id) || self.is_item_queued(&item.id) {
                    Vec::new()
                } else {
                    vec![WorkshopAction::DownloadItem {
                        id: item.id,
                        title: item.title,
                        expected_bytes: item.file_size_bytes,
                    }]
                }
            }
            WsHitTarget::CardOpenWeb(idx) => {
                if let Some(item) = self.items.get(idx) {
                    vec![WorkshopAction::OpenUrl(item.web_url.clone())]
                } else {
                    Vec::new()
                }
            }
        }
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

    fn hit_state(&self, target: WsHitTarget, disabled: bool) -> ButtonState {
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

    fn grid_viewport_for(&self, bounds: Rect) -> Rect {
        let mut top = bounds.y + PAD_TOP + TOP_BAR_H + SECTION_GAP;
        if self.download_panel_visible {
            top += 88.0 + SECTION_GAP;
        }
        top += FILTER_BAR_H + SECTION_GAP;
        Rect::new(
            bounds.x + PAD_X,
            top,
            (bounds.w - PAD_X * 2.0).max(200.0),
            (bounds.bottom() - top - 4.0).max(40.0),
        )
    }

    // ========================================================================
    // Layout Engine & Hitbox Builder
    // ========================================================================

    fn compute_layout(&mut self, bounds: Rect) -> WorkshopLayout {
        self.last_viewport = bounds;
        let first = self.layout_pass(bounds);
        self.scroll
            .set_bounds(first.grid_vp.h, first.grid_content_h);
        let layout = self.layout_pass(bounds);
        self.last_search_rect = layout.search_rect;
        self.rebuild_hits(&layout);
        layout
    }

    fn layout_pass(&self, bounds: Rect) -> WorkshopLayout {
        let inner_x = bounds.x + PAD_X;
        let inner_w = (bounds.w - PAD_X * 2.0).max(320.0);
        let mut y = bounds.y + PAD_TOP;

        // 1. Top Bar
        let btn_gap = 6.0;
        let settings_w = 56.0;
        let pick_dir_w = 64.0;
        let dir_w = 52.0;
        let acc_w = 122.0;
        let link_w = 72.0;
        let search_btn_w = 58.0;
        let right_total =
            search_btn_w + link_w + acc_w + dir_w + pick_dir_w + settings_w + btn_gap * 6.0;
        let search_w = (inner_w - right_total).max(120.0);

        let search_rect = Rect::new(inner_x, y + 1.0, search_w, TOP_BAR_H - 2.0);
        let search_btn = Rect::new(search_rect.right() + btn_gap, y + 2.0, search_btn_w, 34.0);
        let link_btn = Rect::new(search_btn.right() + btn_gap, y + 2.0, link_w, 34.0);
        let account_pill = Rect::new(link_btn.right() + btn_gap, y + 2.0, acc_w, 34.0);
        let dir_btn = Rect::new(account_pill.right() + btn_gap, y + 2.0, dir_w, 34.0);
        let pick_dir_btn = Rect::new(dir_btn.right() + btn_gap, y + 2.0, pick_dir_w, 34.0);
        let settings_btn = Rect::new(pick_dir_btn.right() + btn_gap, y + 2.0, settings_w, 34.0);
        y += TOP_BAR_H + SECTION_GAP;

        // 2. Live Download & Queue Panel
        let mut dl_panel_rect = None;
        let mut dl_btns = Vec::new();
        if self.download_panel_visible {
            let panel = Rect::new(inner_x, y, inner_w, 88.0);
            let btn_y = panel.bottom() - 34.0;
            let mut rx = panel.right() - 12.0;

            if self.download_active {
                let w = 84.0;
                let r = Rect::new(rx - w, btn_y, w, 26.0);
                dl_btns.push((WsHitTarget::DownloadCancel, "取消下载", ButtonVariant::Danger, r, false));
            } else {
                let close_r = Rect::new(rx - 26.0, btn_y, 26.0, 26.0);
                dl_btns.push((WsHitTarget::DownloadDismiss, "×", ButtonVariant::Ghost, close_r, false));
                rx = close_r.x - 6.0;

                if self.last_download_success {
                    let open_r = Rect::new(rx - 74.0, btn_y, 74.0, 26.0);
                    dl_btns.push((
                        WsHitTarget::DownloadOpenFolder,
                        "打开目录",
                        ButtonVariant::Secondary,
                        open_r,
                        false,
                    ));
                    rx = open_r.x - 6.0;

                    let apply_r = Rect::new(rx - 78.0, btn_y, 78.0, 26.0);
                    dl_btns.push((
                        WsHitTarget::DownloadApply,
                        "立即应用",
                        ButtonVariant::Primary,
                        apply_r,
                        false,
                    ));
                } else if self.last_download_needs_login {
                    let login_r = Rect::new(rx - 78.0, btn_y, 78.0, 26.0);
                    dl_btns.push((
                        WsHitTarget::DownloadCheckLogin,
                        "检查登录",
                        ButtonVariant::Primary,
                        login_r,
                        false,
                    ));
                } else {
                    let open_r = Rect::new(rx - 74.0, btn_y, 74.0, 26.0);
                    dl_btns.push((
                        WsHitTarget::DownloadOpenFolder,
                        "打开目录",
                        ButtonVariant::Secondary,
                        open_r,
                        false,
                    ));
                }
            }
            dl_panel_rect = Some(panel);
            y += panel.h + SECTION_GAP;
        }

        // 3. Filter & Pagination Strip
        let mut fx = inner_x;
        let mut sort_rects = [Rect::ZERO; 4];
        let pill_w = 72.0;
        for slot in &mut sort_rects {
            *slot = Rect::new(fx, y + 2.0, pill_w, 30.0);
            fx += pill_w + 5.0;
        }
        fx += 8.0; // subtle divider spacing
        let type_combo_rect = Rect::new(fx, y + 2.0, 98.0, 30.0);
        fx = type_combo_rect.right() + 6.0;
        let res_combo_rect = Rect::new(fx, y + 2.0, 108.0, 30.0);

        let refresh_btn = Rect::new(inner_x + inner_w - 30.0, y + 2.0, 30.0, 30.0);
        let next_btn = Rect::new(refresh_btn.x - 34.0, y + 2.0, 30.0, 30.0);
        let page_text_rect = Rect::new(next_btn.x - 64.0, y + 2.0, 60.0, 30.0);
        let prev_btn = Rect::new(page_text_rect.x - 34.0, y + 2.0, 30.0, 30.0);
        let count_w = (prev_btn.x - res_combo_rect.right() - 12.0).clamp(0.0, 110.0);
        let count_rect = Rect::new(prev_btn.x - count_w - 8.0, y + 2.0, count_w, 30.0);

        y += FILTER_BAR_H + SECTION_GAP;

        // 4. Virtualized Responsive Grid Viewport
        let grid_vp = Rect::new(inner_x, y, inner_w, (bounds.bottom() - y - 4.0).max(40.0));
        let grid_inner_w = (grid_vp.w - SCROLLBAR_RESERVE).max(200.0);
        let grid_inner_rect = Rect::new(grid_vp.x, grid_vp.y, grid_inner_w, grid_vp.h);

        let mut cards = Vec::new();
        let mut state_card_rect = None;
        let mut state_btns = Vec::new();
        let grid_content_h;

        if self.loading && self.items.is_empty() {
            let box_rect = Rect::new(grid_inner_rect.x, grid_inner_rect.y + 8.0, grid_inner_w, 180.0);
            state_card_rect = Some(box_rect);
            grid_content_h = 196.0;
        } else if self.error_message.is_some() && self.items.is_empty() {
            let box_rect = Rect::new(grid_inner_rect.x, grid_inner_rect.y + 8.0, grid_inner_w, 196.0);
            let b1 = Rect::new(box_rect.center_x() - 118.0, box_rect.bottom() - 52.0, 104.0, 34.0);
            let b2 = Rect::new(box_rect.center_x() + 10.0, box_rect.bottom() - 52.0, 126.0, 34.0);
            state_btns.push((WsHitTarget::ErrorReload, "重新加载", ButtonVariant::Primary, b1));
            state_btns.push((
                WsHitTarget::ErrorOpenBrowser,
                "浏览器打开工坊",
                ButtonVariant::Secondary,
                b2,
            ));
            state_card_rect = Some(box_rect);
            grid_content_h = 212.0;
        } else if self.items.is_empty() {
            let box_rect = Rect::new(grid_inner_rect.x, grid_inner_rect.y + 8.0, grid_inner_w, 176.0);
            let reset_btn = Rect::new(box_rect.center_x() - 58.0, box_rect.bottom() - 50.0, 116.0, 34.0);
            state_btns.push((
                WsHitTarget::EmptyResetFilters,
                "重置筛选并刷新",
                ButtonVariant::Secondary,
                reset_btn,
            ));
            state_card_rect = Some(box_rect);
            grid_content_h = 192.0;
        } else {
            let cols = (((grid_inner_w + CARD_GAP) / 248.0).floor() as usize).clamp(2, 4);
            let total = self.items.len();
            grid_content_h = VirtualGrid::total_height(CARD_H, CARD_GAP, cols, total) + PAD_BOTTOM;
            let visible = VirtualGrid::visible_range(
                self.scroll.scroll_y,
                grid_vp.h,
                CARD_H,
                CARD_GAP,
                cols,
                total,
                1, // ±1 row overscan
            );
            for idx in visible {
                let card_rect = VirtualGrid::cell_rect(
                    grid_inner_rect,
                    self.scroll.scroll_y,
                    cols,
                    CARD_H,
                    CARD_GAP,
                    CARD_GAP,
                    idx,
                );
                let cover_rect = Rect::new(card_rect.x, card_rect.y, card_rect.w, CARD_COVER_H);
                let btn_y = card_rect.bottom() - 35.0;
                let btn_h = 27.0;
                let web_w = 42.0;
                let prev_w = 42.0;
                let web_rect = Rect::new(card_rect.right() - 8.0 - web_w, btn_y, web_w, btn_h);
                let preview_rect = Rect::new(web_rect.x - 5.0 - prev_w, btn_y, prev_w, btn_h);
                let primary_w = (preview_rect.x - (card_rect.x + 8.0) - 6.0).max(56.0);
                let primary_rect = Rect::new(card_rect.x + 8.0, btn_y, primary_w, btn_h);
                cards.push(CardLayout {
                    item_idx: idx,
                    card_rect,
                    cover_rect,
                    primary_rect,
                    preview_rect,
                    web_rect,
                });
            }
        }

        WorkshopLayout {
            search_rect,
            search_btn,
            link_btn,
            account_pill,
            dir_btn,
            pick_dir_btn,
            settings_btn,
            dl_panel_rect,
            dl_btns,
            sort_rects,
            type_combo_rect,
            res_combo_rect,
            count_rect,
            prev_btn,
            page_text_rect,
            next_btn,
            refresh_btn,
            grid_vp,
            grid_content_h,
            cards,
            state_card_rect,
            state_btns,
        }
    }

    fn rebuild_hits(&mut self, layout: &WorkshopLayout) {
        self.hits.clear();
        self.hits.push(WsHitBox {
            rect: layout.search_rect,
            target: WsHitTarget::SearchInput,
            disabled: false,
        });
        self.hits.push(WsHitBox {
            rect: layout.search_btn,
            target: WsHitTarget::SearchSubmit,
            disabled: false,
        });
        self.hits.push(WsHitBox {
            rect: layout.link_btn,
            target: WsHitTarget::PasteLinkOrId,
            disabled: false,
        });
        self.hits.push(WsHitBox {
            rect: layout.account_pill,
            target: WsHitTarget::AccountPill,
            disabled: false,
        });
        self.hits.push(WsHitBox {
            rect: layout.dir_btn,
            target: WsHitTarget::OpenDownloadDir,
            disabled: false,
        });
        self.hits.push(WsHitBox {
            rect: layout.pick_dir_btn,
            target: WsHitTarget::PickDownloadDir,
            disabled: false,
        });
        self.hits.push(WsHitBox {
            rect: layout.settings_btn,
            target: WsHitTarget::OpenSettings,
            disabled: false,
        });

        for &(target, _, _, rect, disabled) in &layout.dl_btns {
            self.hits.push(WsHitBox {
                rect,
                target,
                disabled,
            });
        }

        for (i, &rect) in layout.sort_rects.iter().enumerate() {
            self.hits.push(WsHitBox {
                rect,
                target: WsHitTarget::SortPill(i),
                disabled: self.loading,
            });
        }

        self.hits.push(WsHitBox {
            rect: layout.prev_btn,
            target: WsHitTarget::PrevPage,
            disabled: self.current_page <= 1 || self.loading,
        });
        self.hits.push(WsHitBox {
            rect: layout.next_btn,
            target: WsHitTarget::NextPage,
            disabled: self.current_page >= self.total_pages || self.loading,
        });
        self.hits.push(WsHitBox {
            rect: layout.refresh_btn,
            target: WsHitTarget::RefreshPage,
            disabled: self.loading,
        });

        for &(target, _, _, rect) in &layout.state_btns {
            self.hits.push(WsHitBox {
                rect,
                target,
                disabled: false,
            });
        }

        for card in &layout.cards {
            if card.card_rect.bottom() < layout.grid_vp.y
                || card.card_rect.y > layout.grid_vp.bottom()
            {
                continue;
            }
            let disabled_primary = self.items.get(card.item_idx).is_some_and(|item| {
                !self.is_item_downloaded(&item.id)
                    && (self.is_item_downloading(&item.id) || self.is_item_queued(&item.id))
            });
            self.hits.push(WsHitBox {
                rect: card.cover_rect,
                target: WsHitTarget::CardPreview(card.item_idx),
                disabled: false,
            });
            self.hits.push(WsHitBox {
                rect: card.primary_rect,
                target: WsHitTarget::CardPrimary(card.item_idx),
                disabled: disabled_primary,
            });
            self.hits.push(WsHitBox {
                rect: card.preview_rect,
                target: WsHitTarget::CardPreview(card.item_idx),
                disabled: false,
            });
            self.hits.push(WsHitBox {
                rect: card.web_rect,
                target: WsHitTarget::CardOpenWeb(card.item_idx),
                disabled: false,
            });
        }
    }

    fn enqueue_thumb_if_needed<T>(&mut self, url: &str, covers: &CoverThumbCache<T>) {
        let trimmed = url.trim();
        if trimmed.is_empty() || covers.contains_key(trimmed) {
            return;
        }
        if self.requested_thumbs.insert(trimmed.to_string()) {
            self.pending_thumb_requests.push(trimmed.to_string());
        }
    }

    // ========================================================================
    // Direct2D Rendering (Main Content + Top-Most Overlays)
    // ========================================================================

    /// Paints the Workshop main content area inside `bounds`.
    pub fn paint(
        &mut self,
        painter: &mut FramePainter<'_>,
        bounds: Rect,
        mode: ThemeMode,
        palette: &ThemePalette,
        covers: &mut CoverThumbCache<ID2D1Bitmap1>,
    ) {
        if bounds.is_empty() {
            return;
        }
        let layout = self.compute_layout(bounds);

        // 1. Top Bar
        self.paint_top_bar(painter, &layout, palette);

        // 2. Optional Live Download & Batch Queue Panel
        if let Some(panel_rect) = layout.dl_panel_rect {
            self.paint_download_panel(painter, panel_rect, &layout, mode, palette);
        }

        // 3. Filter & Pagination Strip
        self.paint_filter_bar(painter, &layout, palette);

        // 4. Scrollable Virtualized Grid / State Area
        painter.push_clip(layout.grid_vp);
        if let Some(state_rect) = layout.state_card_rect {
            self.paint_state_card(painter, state_rect, &layout, mode, palette);
        } else {
            let mut thumbs_to_enqueue = Vec::new();
            for card in &layout.cards {
                if let Some(url) = self.paint_card(painter, card, mode, palette, covers) {
                    thumbs_to_enqueue.push(url);
                }
            }
            for url in thumbs_to_enqueue {
                self.enqueue_thumb_if_needed(&url, covers);
            }
            self.scroll.paint_scrollbar(painter, layout.grid_vp, palette);
        }
        painter.pop_clip();
    }

    /// Paints unclipped dropdown popups and active in-window modals over `full_viewport`.
    pub fn paint_overlay(
        &mut self,
        painter: &mut FramePainter<'_>,
        full_viewport: Rect,
        mode: ThemeMode,
        palette: &ThemePalette,
        covers: &mut CoverThumbCache<ID2D1Bitmap1>,
    ) {
        if full_viewport.is_empty() {
            return;
        }
        self.last_overlay_viewport = full_viewport;

        if self.type_dropdown.open {
            self.type_dropdown
                .paint_overlay(painter, full_viewport, mode, palette);
        }
        if self.res_dropdown.open {
            self.res_dropdown
                .paint_overlay(painter, full_viewport, mode, palette);
        }
        if self.modal.is_open() {
            let ctx = self.current_modal_context();
            self.modal
                .paint(painter, full_viewport, mode, palette, ctx, covers);
        }
    }

    fn paint_top_bar(
        &mut self,
        painter: &mut FramePainter<'_>,
        layout: &WorkshopLayout,
        palette: &ThemePalette,
    ) {
        let search_hovered = self.hit_state(WsHitTarget::SearchInput, false).hovered;
        self.search_input
            .paint(painter, layout.search_rect, palette, 13.0, search_hovered);

        LumeButton::paint_with_font(
            painter,
            layout.search_btn,
            "搜索",
            ButtonVariant::Primary,
            false,
            self.hit_state(WsHitTarget::SearchSubmit, false),
            palette,
            12.2,
        );
        LumeButton::paint_with_font(
            painter,
            layout.link_btn,
            "链接/ID",
            ButtonVariant::Secondary,
            false,
            self.hit_state(WsHitTarget::PasteLinkOrId, false),
            palette,
            12.0,
        );

        // Account status pill (6.5px dot + username or "登录 Steam")
        let acc_state = self.hit_state(WsHitTarget::AccountPill, false);
        let acc_rect = layout.account_pill;
        let acc_radius = acc_rect.h * 0.5;
        let acc_bg = if acc_state.hovered {
            palette.control_hover_bg
        } else {
            palette.control_bg
        };
        painter.fill_rounded_rect(acc_rect, acc_radius, acc_bg);
        painter.stroke_rounded_rect(acc_rect, acc_radius, palette.card_rim, 1.0);

        let user_trimmed = self.config.steam_username.trim();
        let dot_color = if !user_trimmed.is_empty() && self.cached_token_ok {
            palette.fg_success
        } else if !user_trimmed.is_empty() {
            warning_color(palette)
        } else {
            palette.fg_muted
        };
        painter.fill_circle(acc_rect.x + 13.5, acc_rect.center_y(), 3.25, dot_color);
        let acc_label = if user_trimmed.is_empty() {
            "登录 Steam"
        } else {
            user_trimmed
        };
        painter.draw_text(
            acc_label,
            Rect::new(acc_rect.x + 23.0, acc_rect.y, (acc_rect.w - 31.0).max(20.0), acc_rect.h),
            TextStyle::new(12.0)
                .with_weight(FontWeight::Medium)
                .with_ellipsis(true),
            palette.fg_primary,
        );

        LumeButton::paint_with_font(
            painter,
            layout.dir_btn,
            "目录",
            ButtonVariant::Secondary,
            false,
            self.hit_state(WsHitTarget::OpenDownloadDir, false),
            palette,
            12.0,
        );
        LumeButton::paint_with_font(
            painter,
            layout.pick_dir_btn,
            "换目录",
            ButtonVariant::Secondary,
            false,
            self.hit_state(WsHitTarget::PickDownloadDir, false),
            palette,
            12.0,
        );
        LumeButton::paint_with_font(
            painter,
            layout.settings_btn,
            "设置",
            ButtonVariant::Secondary,
            false,
            self.hit_state(WsHitTarget::OpenSettings, false),
            palette,
            12.0,
        );
    }

    fn paint_download_panel(
        &self,
        painter: &mut FramePainter<'_>,
        rect: Rect,
        layout: &WorkshopLayout,
        mode: ThemeMode,
        palette: &ThemePalette,
    ) {
        LumeCard::paint(painter, rect, mode, palette, CardLevel::Inner, false);

        let dot_col = if self.download_waiting_mobile {
            warning_color(palette)
        } else if self.download_active {
            if palette.is_light() {
                Color::from_rgb(0x1C, 0x1E, 0x24)
            } else {
                Color::from_rgb(0xEF, 0xEF, 0xF2)
            }
        } else if self.last_download_success {
            palette.fg_success
        } else {
            error_tint(palette)
        };

        let row1_y = rect.y + 8.0;
        painter.fill_circle(rect.x + 15.0, row1_y + 10.0, 3.25, dot_col);

        let title_prefix = if self.download_active {
            "正在下载："
        } else if self.last_download_success {
            "下载完成："
        } else {
            "下载状态："
        };
        let title_text = format!("{title_prefix}{}", self.active_download_title);

        let right_status = if self.download_waiting_mobile {
            "等待手机确认".to_string()
        } else if self.download_percent >= 0 {
            format!("{}%", self.download_percent.clamp(0, 100))
        } else if self.download_active {
            "进行中".to_string()
        } else if self.last_download_success {
            "已完成".to_string()
        } else {
            "已结束".to_string()
        };

        let pct_w = 96.0;
        let pct_rect = Rect::new(rect.right() - 12.0 - pct_w, row1_y, pct_w, 20.0);
        painter.draw_text(
            &right_status,
            pct_rect,
            TextStyle::new(12.0)
                .with_weight(FontWeight::SemiBold)
                .with_align(TextAlign::Trailing),
            if self.download_waiting_mobile {
                warning_color(palette)
            } else {
                palette.fg_primary
            },
        );

        let mut title_max_x = pct_rect.x - 8.0;
        if !self.download_queue.is_empty() {
            let badge = format!("排队中 +{} 张", self.download_queue.len());
            let bw = 88.0;
            let badge_rect = Rect::new(title_max_x - bw, row1_y + 1.0, bw, 18.0);
            painter.fill_rounded_rect(badge_rect, 9.0, palette.control_bg);
            painter.stroke_rounded_rect(badge_rect, 9.0, palette.card_rim, 1.0);
            painter.draw_text(
                &badge,
                badge_rect,
                TextStyle::new(10.5)
                    .with_weight(FontWeight::Medium)
                    .with_align(TextAlign::Center),
                palette.fg_secondary,
            );
            title_max_x = badge_rect.x - 8.0;
        }

        painter.draw_text(
            &title_text,
            Rect::new(rect.x + 26.0, row1_y, (title_max_x - (rect.x + 26.0)).max(60.0), 20.0),
            TextStyle::new(12.5)
                .with_weight(FontWeight::SemiBold)
                .with_ellipsis(true),
            palette.fg_primary,
        );

        // Stage subtitle + progress bar
        painter.draw_text(
            &self.download_stage,
            Rect::new(rect.x + 14.0, rect.y + 30.0, (rect.w - 28.0).max(60.0), 16.0),
            TextStyle::new(11.3).with_ellipsis(true),
            palette.fg_secondary,
        );

        let bar_rect = Rect::new(rect.x + 14.0, rect.y + 49.0, (rect.w - 28.0).max(60.0), 5.0);
        let pct_for_bar = if self.download_percent >= 0 {
            self.display_percent.round() as i32
        } else if self.download_active {
            -1
        } else if self.last_download_success {
            100
        } else {
            0
        };
        paint_monochrome_progress_bar(
            painter,
            bar_rect,
            palette,
            pct_for_bar,
            self.indeterminate_phase,
        );

        // Bottom row: target path + action buttons
        let left_limit = layout
            .dl_btns
            .iter()
            .map(|b| b.3.x)
            .fold(rect.right() - 14.0, f32::min);
        let path_text = if self.download_target_dir.is_empty() {
            format!("保存目录：{}", self.effective_download_dir_path().display())
        } else {
            format!("保存目录：{}", self.download_target_dir)
        };
        painter.draw_text(
            &path_text,
            Rect::new(rect.x + 14.0, rect.bottom() - 28.0, (left_limit - rect.x - 22.0).max(40.0), 18.0),
            TextStyle::new(11.0).with_ellipsis(true),
            palette.fg_muted,
        );

        for &(target, label, variant, btn_rect, disabled) in &layout.dl_btns {
            LumeButton::paint_with_font(
                painter,
                btn_rect,
                label,
                variant,
                target == WsHitTarget::DownloadDismiss,
                self.hit_state(target, disabled),
                palette,
                if target == WsHitTarget::DownloadDismiss { 14.0 } else { 11.5 },
            );
        }
    }

    fn paint_filter_bar(
        &mut self,
        painter: &mut FramePainter<'_>,
        layout: &WorkshopLayout,
        palette: &ThemePalette,
    ) {
        for (i, &(key, label)) in SORT_OPTIONS.iter().enumerate() {
            let active = self.query.sort == key;
            let variant = if active {
                ButtonVariant::Primary
            } else {
                ButtonVariant::Secondary
            };
            LumeButton::paint_with_font(
                painter,
                layout.sort_rects[i],
                label,
                variant,
                true,
                self.hit_state(WsHitTarget::SortPill(i), self.loading),
                palette,
                11.8,
            );
        }

        // Subtle vertical divider between sort pills and dropdowns
        let div_x = layout.sort_rects[3].right() + 6.0;
        painter.draw_line(
            div_x,
            layout.type_combo_rect.y + 6.0,
            div_x,
            layout.type_combo_rect.bottom() - 6.0,
            palette.divider,
            1.0,
        );

        self.type_dropdown
            .paint_trigger(painter, layout.type_combo_rect, palette);
        self.res_dropdown
            .paint_trigger(painter, layout.res_combo_rect, palette);

        if layout.count_rect.w >= 36.0 && self.total_count > 0 {
            let count_txt = format!("{} 项", format_count_compact(self.total_count as u64));
            painter.draw_text(
                &count_txt,
                layout.count_rect,
                TextStyle::new(11.5).with_align(TextAlign::Trailing),
                palette.fg_muted,
            );
        }

        LumeButton::paint_with_font(
            painter,
            layout.prev_btn,
            "‹",
            ButtonVariant::Secondary,
            false,
            self.hit_state(WsHitTarget::PrevPage, self.current_page <= 1 || self.loading),
            palette,
            14.0,
        );
        let page_txt = format!("{} / {}", self.current_page, self.total_pages);
        painter.draw_text(
            &page_txt,
            layout.page_text_rect,
            TextStyle::new(11.8)
                .with_weight(FontWeight::Medium)
                .with_align(TextAlign::Center),
            palette.fg_secondary,
        );
        LumeButton::paint_with_font(
            painter,
            layout.next_btn,
            "›",
            ButtonVariant::Secondary,
            false,
            self.hit_state(
                WsHitTarget::NextPage,
                self.current_page >= self.total_pages || self.loading,
            ),
            palette,
            14.0,
        );
        LumeButton::paint_with_font(
            painter,
            layout.refresh_btn,
            "↻",
            ButtonVariant::Secondary,
            false,
            self.hit_state(WsHitTarget::RefreshPage, self.loading),
            palette,
            13.5,
        );
    }

    fn paint_state_card(
        &self,
        painter: &mut FramePainter<'_>,
        rect: Rect,
        layout: &WorkshopLayout,
        mode: ThemeMode,
        palette: &ThemePalette,
    ) {
        LumeCard::paint(painter, rect, mode, palette, CardLevel::Inner, false);

        if self.loading {
            painter.draw_arc(
                rect.center_x(),
                rect.y + 66.0,
                14.0,
                self.spinner_phase,
                4.2,
                palette.fg_primary,
                2.2,
            );
            painter.draw_text(
                "正在连接 Steam 创意工坊获取壁纸目录…",
                Rect::new(rect.x + 20.0, rect.y + 98.0, rect.w - 40.0, 24.0),
                TextStyle::new(13.5)
                    .with_weight(FontWeight::Medium)
                    .with_align(TextAlign::Center),
                palette.fg_primary,
            );
            painter.draw_text(
                "首次加载会按当前筛选条件解析 Steam 工坊页面，请稍候",
                Rect::new(rect.x + 20.0, rect.y + 124.0, rect.w - 40.0, 20.0),
                TextStyle::new(11.8).with_align(TextAlign::Center),
                palette.fg_muted,
            );
        } else if let Some(ref err) = self.error_message {
            painter.draw_text(
                "暂时无法加载 Steam 创意工坊列表",
                Rect::new(rect.x + 20.0, rect.y + 34.0, rect.w - 40.0, 24.0),
                TextStyle::new(14.5)
                    .with_weight(FontWeight::SemiBold)
                    .with_align(TextAlign::Center),
                palette.fg_primary,
            );
            painter.draw_text(
                err,
                Rect::new(rect.x + 36.0, rect.y + 66.0, rect.w - 72.0, 56.0),
                TextStyle::new(12.2)
                    .with_align(TextAlign::Center)
                    .with_valign(VerticalAlign::Top)
                    .with_wrap(true)
                    .with_ellipsis(true),
                palette.fg_secondary,
            );
        } else {
            painter.draw_text(
                "当前筛选条件下没有找到工坊壁纸",
                Rect::new(rect.x + 20.0, rect.y + 42.0, rect.w - 40.0, 24.0),
                TextStyle::new(14.0)
                    .with_weight(FontWeight::SemiBold)
                    .with_align(TextAlign::Center),
                palette.fg_primary,
            );
            painter.draw_text(
                "可以尝试切换关键词、分辨率或类型筛选，或直接粘贴 Steam 链接/数字 ID 下载",
                Rect::new(rect.x + 24.0, rect.y + 72.0, rect.w - 48.0, 24.0),
                TextStyle::new(12.0).with_align(TextAlign::Center),
                palette.fg_muted,
            );
        }

        for &(target, label, variant, btn_rect) in &layout.state_btns {
            LumeButton::paint(
                painter,
                btn_rect,
                label,
                variant,
                false,
                self.hit_state(target, false),
                palette,
            );
        }
    }

    /// Paints a single virtualized Workshop card and returns `Some(thumbnail_url)` if it still
    /// needs to be queued for lazy background download.
    fn paint_card(
        &self,
        painter: &mut FramePainter<'_>,
        card: &CardLayout,
        mode: ThemeMode,
        palette: &ThemePalette,
        covers: &mut CoverThumbCache<ID2D1Bitmap1>,
    ) -> Option<String> {
        let item = self.items.get(card.item_idx)?;
        let cover_hovered = self.hit_state(WsHitTarget::CardPreview(card.item_idx), false).hovered;
        let card_hovered = cover_hovered
            || self.hit_state(WsHitTarget::CardPrimary(card.item_idx), false).hovered
            || self.hit_state(WsHitTarget::CardOpenWeb(card.item_idx), false).hovered;

        LumeCard::paint(
            painter,
            card.card_rect,
            mode,
            palette,
            CardLevel::Inner,
            card_hovered,
        );

        // Cover thumbnail area (122px tall)
        let mut missing_thumb = None;
        let cover_bg = if palette.is_light() {
            Color::from_rgb(0xE8, 0xEA, 0xF0)
        } else {
            Color::from_rgb(0x11, 0x13, 0x17)
        };
        painter.push_rounded_clip(card.cover_rect, CARD_RADIUS);
        painter.fill_rect(card.cover_rect, cover_bg);

        if let Some(entry) = covers.get_mut(&item.thumbnail_url) {
            painter.draw_bitmap_cover(&entry.payload, card.cover_rect, 1.0);
        } else {
            painter.draw_text(
                "PREVIEW",
                card.cover_rect,
                TextStyle::new(11.0)
                    .with_weight(FontWeight::SemiBold)
                    .with_align(TextAlign::Center),
                palette.fg_muted.with_alpha(0.55),
            );
            if !item.thumbnail_url.trim().is_empty() {
                missing_thumb = Some(item.thumbnail_url.clone());
            }
        }

        if cover_hovered {
            painter.fill_rect(card.cover_rect, Color::WHITE.with_alpha(0.06));
        }

        // Top-left type badge (SCENE / VIDEO / WEB)
        let type_badge = item.wallpaper_type.to_ascii_uppercase();
        let tb_w = (type_badge.len() as f32 * 6.8 + 14.0).clamp(42.0, 74.0);
        let tb_rect = Rect::new(card.cover_rect.x + 8.0, card.cover_rect.y + 8.0, tb_w, 19.0);
        painter.fill_rounded_rect(tb_rect, 6.0, Color::from_rgba(12, 13, 16, 196));
        painter.stroke_rounded_rect(tb_rect, 6.0, Color::WHITE.with_alpha(0.14), 1.0);
        painter.draw_text(
            &type_badge,
            tb_rect,
            TextStyle::new(9.8)
                .with_weight(FontWeight::SemiBold)
                .with_align(TextAlign::Center),
            Color::from_rgb(0xEF, 0xEF, 0xF2),
        );

        // Top-right badge: "已在库中" or formatted file size
        let is_downloaded = self.is_item_downloaded(&item.id);
        let right_badge = if is_downloaded {
            "已在库中".to_string()
        } else {
            format_bytes_compact(item.file_size_bytes)
        };
        if !right_badge.is_empty() {
            let rb_w = if is_downloaded { 58.0 } else { 54.0 };
            let rb_rect = Rect::new(
                card.cover_rect.right() - 8.0 - rb_w,
                card.cover_rect.y + 8.0,
                rb_w,
                19.0,
            );
            painter.fill_rounded_rect(rb_rect, 6.0, Color::from_rgba(12, 13, 16, 204));
            let rb_border = if is_downloaded {
                palette.fg_success.with_alpha(0.55)
            } else {
                Color::WHITE.with_alpha(0.14)
            };
            painter.stroke_rounded_rect(rb_rect, 6.0, rb_border, 1.0);
            painter.draw_text(
                &right_badge,
                rb_rect,
                TextStyle::new(9.8)
                    .with_weight(FontWeight::SemiBold)
                    .with_align(TextAlign::Center),
                if is_downloaded {
                    palette.fg_success
                } else {
                    Color::from_rgb(0xD8, 0xDC, 0xE2)
                },
            );
        }
        painter.pop_layer();

        // Title (single-line ellipsis)
        let title_rect = Rect::new(
            card.card_rect.x + 10.0,
            card.cover_rect.bottom() + 7.0,
            (card.card_rect.w - 20.0).max(20.0),
            20.0,
        );
        painter.draw_text(
            &item.title,
            title_rect,
            TextStyle::new(12.5)
                .with_weight(FontWeight::SemiBold)
                .with_ellipsis(true),
            palette.fg_primary,
        );

        // Meta ({N} 订阅 · {res})
        let subs_str = format!("{} 订阅", format_count_compact(item.subscriptions));
        let meta = if item.resolution.is_empty() {
            subs_str
        } else {
            format!("{subs_str} · {}", item.resolution)
        };
        let meta_rect = Rect::new(
            card.card_rect.x + 10.0,
            title_rect.bottom() + 2.0,
            (card.card_rect.w - 20.0).max(20.0),
            16.0,
        );
        painter.draw_text(
            &meta,
            meta_rect,
            TextStyle::new(11.0).with_ellipsis(true),
            palette.fg_muted,
        );

        // Action row: Primary CTA + 预览 + 网页
        let is_dl = self.is_item_downloading(&item.id);
        let is_q = self.is_item_queued(&item.id);
        let (primary_label, primary_variant, primary_disabled) = if is_downloaded {
            ("立即应用", ButtonVariant::Primary, false)
        } else if is_dl {
            ("下载中…", ButtonVariant::Secondary, true)
        } else if is_q {
            ("排队中", ButtonVariant::Secondary, true)
        } else {
            ("下载", ButtonVariant::Primary, false)
        };

        LumeButton::paint_with_font(
            painter,
            card.primary_rect,
            primary_label,
            primary_variant,
            false,
            self.hit_state(WsHitTarget::CardPrimary(card.item_idx), primary_disabled),
            palette,
            11.8,
        );
        LumeButton::paint_with_font(
            painter,
            card.preview_rect,
            "预览",
            ButtonVariant::Secondary,
            false,
            self.hit_state(WsHitTarget::CardPreview(card.item_idx), false),
            palette,
            11.2,
        );
        LumeButton::paint_with_font(
            painter,
            card.web_rect,
            "网页",
            ButtonVariant::Secondary,
            false,
            self.hit_state(WsHitTarget::CardOpenWeb(card.item_idx), false),
            palette,
            11.2,
        );

        missing_thumb
    }
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_item(id: &str, title: &str) -> WorkshopItem {
        WorkshopItem {
            id: id.to_string(),
            title: title.to_string(),
            short_description: "A test workshop wallpaper".to_string(),
            preview_url: format!("https://example.com/{id}.gif"),
            thumbnail_url: format!("https://example.com/{id}_thumb.jpg"),
            wallpaper_type: "scene".to_string(),
            resolution: "3840 x 2160".to_string(),
            tags: vec!["Scene".to_string(), "4K".to_string(), "Anime".to_string()],
            file_size_bytes: 25 * 1024 * 1024,
            subscriptions: 15_400,
            favorited: 2_300,
            star_rating: 4.8,
            web_url: format!("https://steamcommunity.com/sharedfiles/filedetails/?id={id}"),
        }
    }

    #[test]
    fn queue_deduplication_ignores_active_and_duplicate_ids_and_drains_all() {
        let mut view = WorkshopView::new();
        view.start_download_state(
            "2987654321".to_string(),
            "Active Wallpaper".to_string(),
            "C:\\Downloads".to_string(),
        );

        // Duplicate of currently active download must be rejected
        assert!(!view.enqueue_download("2987654321".to_string(), "Dup Active".to_string(), 100));

        // New IDs enqueue cleanly
        assert!(view.enqueue_download("111111111".to_string(), "First".to_string(), 1024));
        assert!(view.enqueue_download("222222222".to_string(), "Second".to_string(), 2048));

        // Duplicate of already queued ID must be rejected
        assert!(!view.enqueue_download("111111111".to_string(), "Dup Queued".to_string(), 1024));
        assert!(!view.enqueue_download("   ".to_string(), "Blank".to_string(), 0));

        let drained = view.drain_download_queue();
        assert_eq!(
            drained,
            vec![
                ("111111111".to_string(), "First".to_string(), 1024),
                ("222222222".to_string(), "Second".to_string(), 2048),
            ]
        );
        assert!(view.download_queue.is_empty());
    }

    #[test]
    fn enter_dispatches_direct_id_download_or_keyword_browse_query() {
        let mut view = WorkshopView::new();
        let null_hwnd = HWND::default();

        // 1. Direct numeric Workshop ID -> DownloadItem
        view.search_input.set_text("2987654321");
        view.search_input.focused = true;
        let (handled, actions) = view.on_key_down(VK_RETURN.0, false, false, null_hwnd);
        assert!(handled);
        assert_eq!(
            actions,
            vec![WorkshopAction::DownloadItem {
                id: "2987654321".to_string(),
                title: "Workshop #2987654321".to_string(),
                expected_bytes: 0,
            }]
        );

        // 2. Steam Workshop URL -> DownloadItem
        view.search_input
            .set_text("https://steamcommunity.com/sharedfiles/filedetails/?id=3123456789&searchtext=sky");
        let (_, actions_url) = view.on_key_down(VK_RETURN.0, false, false, null_hwnd);
        assert_eq!(
            actions_url,
            vec![WorkshopAction::DownloadItem {
                id: "3123456789".to_string(),
                title: "Workshop #3123456789".to_string(),
                expected_bytes: 0,
            }]
        );

        // 3. Regular keyword -> FetchBrowse(page=1)
        view.search_input.set_text("cyberpunk rain");
        let (_, actions_kw) = view.on_key_down(VK_RETURN.0, false, false, null_hwnd);
        assert_eq!(actions_kw.len(), 1);
        match &actions_kw[0] {
            WorkshopAction::FetchBrowse(q) => {
                assert_eq!(q.query, "cyberpunk rain");
                assert_eq!(q.page, 1);
            }
            other => panic!("expected FetchBrowse, got {other:?}"),
        }
    }

    #[test]
    fn preview_modal_zero_retention_on_close_and_late_mismatch_drop() {
        let mut view = WorkshopView::new();
        let item_a = sample_item("1000001", "Aurora");
        view.open_preview_dialog(item_a);
        assert!(view.has_open_overlay());

        // Late arrival for a mismatched item_id must be dropped and leave current preview loading
        view.on_preview_media_loaded("9999999", Vec::new(), true, 640, 360);
        match &view.modal.active {
            Some(WorkshopModal::Preview(p)) => {
                assert_eq!(p.item.id, "1000001");
                assert!(p.loading, "mismatched arrival must not mutate active preview");
                assert!(p.frames.is_empty());
            }
            other => panic!("expected open Preview modal, got {other:?}"),
        }

        // Escape closes Preview modal, resets state to None, and emits CancelPreviewMedia
        let (handled, actions) = view.on_key_down(VK_ESCAPE.0, false, false, HWND::default());
        assert!(handled);
        assert!(!view.modal.is_open());
        assert_eq!(actions, vec![WorkshopAction::CancelPreviewMedia]);

        // Late arrival after modal closed must drop safely without panicking or reopening
        view.on_preview_media_loaded("1000001", Vec::new(), false, 640, 360);
        assert!(!view.modal.is_open());
    }

    #[test]
    fn guard_modal_uppercases_input_and_emits_submit_or_cancel() {
        let mut view = WorkshopView::new();
        let null_hwnd = HWND::default();

        view.open_guard_dialog("登录验证".to_string());
        assert_eq!(view.focus_target(), Some(WorkshopFocusTarget::ModalField(0)));

        for ch in ['a', 'b', ' ', '3', 'z', '9'] {
            let _ = view.on_char(ch as usize);
        }
        assert_eq!(
            view.active_text_input().map(|i| i.text.as_str()),
            Some("AB3Z9")
        );

        let (handled, actions) = view.on_key_down(VK_RETURN.0, false, false, null_hwnd);
        assert!(handled);
        assert!(!view.modal.is_open());
        assert_eq!(
            actions,
            vec![WorkshopAction::SubmitGuardCode("AB3Z9".to_string())]
        );

        // Escape cancels dynamic Guard modal
        view.open_guard_dialog("下载壁纸".to_string());
        let (esc_handled, esc_actions) = view.on_key_down(VK_ESCAPE.0, false, false, null_hwnd);
        assert!(esc_handled);
        assert!(!view.modal.is_open());
        assert_eq!(esc_actions, vec![WorkshopAction::CancelGuardCode]);
    }

    #[test]
    fn settings_dialog_never_exposes_static_guard_field_and_preserves_config() {
        let mut view = WorkshopView::new();
        view.config = WorkshopConfig {
            steam_username: "demo_user".to_string(),
            encrypted_password: String::new(),
            remember_password: false,
            login_verified: false,
            steam_cmd_path: "D:\\Sandbox\\SteamCMD\\steamcmd.exe".to_string(),
            download_dir: "D:\\Wallpapers\\Workshop".to_string(),
        };

        view.open_settings_dialog();
        assert_eq!(SettingsDialogState::FIELD_COUNT, 4);

        let Some(WorkshopModal::Settings(s)) = &view.modal.active else {
            panic!("expected Settings modal");
        };
        assert_eq!(s.username_input.text, "demo_user");
        assert!(!s.remember_switch.checked);
        assert_eq!(s.download_dir_input.text, "D:\\Wallpapers\\Workshop");
        assert_eq!(s.steamcmd_path_input.text, "D:\\Sandbox\\SteamCMD\\steamcmd.exe");

        // Tab cycles strictly across the 4 fields (0 -> 1 -> 2 -> 3 -> 0): NO static Guard field
        let null_hwnd = HWND::default();
        assert_eq!(view.focus_target(), Some(WorkshopFocusTarget::ModalField(0)));
        let _ = view.on_key_down(0x09, false, false, null_hwnd); // VK_TAB
        assert_eq!(view.focus_target(), Some(WorkshopFocusTarget::ModalField(1)));
        let _ = view.on_key_down(0x09, false, false, null_hwnd);
        assert_eq!(view.focus_target(), Some(WorkshopFocusTarget::ModalField(2)));
        let _ = view.on_key_down(0x09, false, false, null_hwnd);
        assert_eq!(view.focus_target(), Some(WorkshopFocusTarget::ModalField(3)));
        let _ = view.on_key_down(0x09, false, false, null_hwnd);
        assert_eq!(view.focus_target(), Some(WorkshopFocusTarget::ModalField(0)));

        // Enter emits VerifyLogin with empty guard_code (guard is dynamic-only!)
        let (_, actions) = view.on_key_down(VK_RETURN.0, false, false, null_hwnd);
        assert_eq!(
            actions,
            vec![WorkshopAction::VerifyLogin {
                username: "demo_user".to_string(),
                password: String::new(),
                remember: false,
                download_dir: "D:\\Wallpapers\\Workshop".to_string(),
                steamcmd_path: "D:\\Sandbox\\SteamCMD\\steamcmd.exe".to_string(),
                guard_code: String::new(),
            }]
        );
    }
}
