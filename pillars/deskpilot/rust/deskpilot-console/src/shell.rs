//! 1:1 DeskPilot Pure-Rust Console Shell State Machine, Vector Chrome Renderer,
//! and Module 0 High-Fidelity Widget Acceptance Workbench.
//!
//! Renders the complete 5-row frameless Lume shell (`Titlebar -> Floating 7-Pill Nav + Search
//! -> Contextual Sub-Nav -> Scrollable Workbench Content -> Status Log Bar`) plus an unclipped
//! top-most Overlay pass (`DropdownState` -> `ModalState` -> `ToastHost`).

use std::collections::HashSet;
use std::f32::consts::TAU;
use std::path::PathBuf;

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap1;
use windows::Win32::System::ProcessStatus::{
    K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::Threading::GetCurrentProcess;
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_ESCAPE, VK_RETURN};

use crate::ai_store::{self, AiConfigSnapshot, TranslateConfigSnapshot};
use crate::ai_view::{AiTranslateAction, AiTranslateView, AutoWatchAction, AutoWatchAiView};
use crate::beauty_view::{self, BeautyAction, BeautySubPage, BeautyView, CustomWidgetCard};
use crate::cleanup_store::{CleanupSummary, LooseFilePlanItem, TransactionRecord};
use crate::cleanup_view::{CleanupAction, CleanupRadarView, LooseFilesView};
use crate::config_store::ConfigStore;
use crate::desktop_scan::{self, DecodedImage, DesktopEntry};
use crate::ime_input::{self, TextInputState};
use crate::ipc_client::{self, DesktopLayoutSnapshot, NativeWallpaperStats};
use crate::layout::{
    ConsoleTab, DesktopQuickAction, NavGroup, PILL_NAV_RADIUS, PILL_TAB_RADIUS, Rect, ResizeHit,
    SEARCH_RADIUS, SUBNAV_PILL_RADIUS, ShellLayout,
};
use crate::maintenance_store::{
    CleanupExecutionSummary, InstalledAppInfo, JunkCategoryInfo, LeftoverItem, MovableAppInfo,
    MoveDriveInfo, SoftwareMoveProgress, SoftwareMoveRecord, SoftwareMoveResult, StartupEntryInfo,
};
use crate::maintenance_view::{MaintenanceAction, MaintenanceSubTab, MaintenanceView};
use crate::renderer::{
    D2DRenderer, FontWeight, FramePainter, TextAlign, TextStyle, VerticalAlign,
};
use crate::settings_view::{SettingsAction, SettingsRuntimeStatus, SettingsView};
use crate::storage_view::{StorageAction, StorageView};
use crate::theme::{Color, ThemeMode, ThemePalette};
use crate::wallpaper_store::{
    CoverThumbCache, EngineSettings, NativePackInfo, WallpaperEntry,
};
use crate::wallpapers_view::{WallpapersAction, WallpapersView, cover_cache_key};
use crate::widget_studio_store;
use crate::widget_studio_view::{WidgetStudioAction, WidgetStudioView};
use crate::widgets::{
    ButtonState, ButtonVariant, CardLevel, DropdownEvent, DropdownState, LumeButton, LumeCard,
    LumeSlider, LumeSwitch, ModalAction, ModalState, ScrollView, ToastHost, ToastKind, VirtualList,
};
use crate::workshop_store::{
    self, WORKSHOP_COVER_CACHE_BUDGET_BYTES, WorkshopBrowseQuery, WorkshopConfig,
    WorkshopDownloadProgress, WorkshopRunResult,
};
use crate::workshop_view::{WorkshopAction, WorkshopView};
use crate::zones_view::{ZonesAction, ZonesCursor, ZonesView};

// ---------------------------------------------------------------------------
// Public Shell Integration Types
// ---------------------------------------------------------------------------

/// Cursor shape requested by [`ConsoleShell`] for `WM_SETCURSOR`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ShellCursor {
    #[default]
    Arrow,
    Hand,
    IBeam,
    SizeAll,
    SizeNS,
    SizeWE,
    SizeNWSE,
    SizeNESW,
}

impl From<ZonesCursor> for ShellCursor {
    #[inline]
    fn from(c: ZonesCursor) -> Self {
        match c {
            ZonesCursor::Arrow => Self::Arrow,
            ZonesCursor::Hand => Self::Hand,
            ZonesCursor::IBeam => Self::IBeam,
            ZonesCursor::SizeAll => Self::SizeAll,
            ZonesCursor::SizeNS => Self::SizeNS,
            ZonesCursor::SizeWE => Self::SizeWE,
            ZonesCursor::SizeNWSE => Self::SizeNWSE,
            ZonesCursor::SizeNESW => Self::SizeNESW,
        }
    }
}

/// Non-blocking background reload job requested by [`ConsoleShell`] for `main.rs` to spawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BgReloadKind {
    Full,
    DesktopOnly,
    WallpaperOnly,
    CustomWidgetsOnly,
    DesktopAndCustomWidgets,
}

/// Typed host IPC operation queued by [`ConsoleShell`] for `main.rs` to execute off-thread
/// and deliver the real [`ipc_client::IpcResponse`] back to the UI thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HostIpcOpKind {
    DaemonTrigger,
    SyncZones,
    SyncZonesArrangeOnly,
    RestoreIconLayout,
    ToggleSpatialEdit,
    SyncBeauty,
    RefreshGlass,
    RefreshTray,
}

/// Queued non-blocking host IPC request with optional delayed desktop layout snapshot refresh.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingHostIpcOp {
    pub kind: HostIpcOpKind,
    pub reload_desktop_after_ms: Option<u64>,
    pub toast_on_success: bool,
    pub custom_success_msg: Option<String>,
}

/// Result delivered from the background IPC worker thread back into [`ConsoleShell::on_host_ipc_result`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostIpcOpResult {
    pub kind: HostIpcOpKind,
    pub response: Option<ipc_client::IpcResponse>,
    pub toast_on_success: bool,
    pub custom_success_msg: Option<String>,
}

/// Window-level host command returned to the Win32 event loop in `main.rs`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ShellCommand {
    #[default]
    None,
    Minimize,
    ToggleMaximize,
    Close,
    ExitAll,
}

/// Live runtime metrics displayed in the titlebar and Card A.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShellMetrics {
    pub memory_mb: f32,
    pub dpi: f32,
    pub win_w: f32,
    pub win_h: f32,
    pub is_warp: bool,
}

impl Default for ShellMetrics {
    fn default() -> Self {
        Self {
            memory_mb: 0.0,
            dpi: 96.0,
            win_w: crate::layout::DEFAULT_WIN_W,
            win_h: crate::layout::DEFAULT_WIN_H,
            is_warp: false,
        }
    }
}

/// Non-blocking Workshop SteamCMD operation queued by [`ConsoleShell`] for `main.rs` to run off-thread.
#[derive(Debug, Clone)]
pub enum PendingWorkshopOp {
    InstallSteamCmd,
    VerifyLogin {
        cfg: WorkshopConfig,
        password: String,
        guard_code: String,
    },
    DownloadSingle {
        cfg: WorkshopConfig,
        id: String,
        title: String,
        expected_bytes: u64,
        password: String,
        guard_code: String,
    },
    DownloadBatch {
        cfg: WorkshopConfig,
        items: Vec<(String, String, u64)>,
        password: String,
        guard_code: String,
    },
}

/// Completion outcome posted back from a Workshop SteamCMD background worker thread.
#[derive(Debug, Clone)]
pub enum WorkshopOpDone {
    InstallSteamCmd(Result<PathBuf, String>),
    VerifyLogin(WorkshopRunResult),
    Download {
        result: WorkshopRunResult,
        is_batch: bool,
    },
}

/// Non-blocking desktop cleanup / loose-file / undo transaction queued by [`ConsoleShell`].
/// Never cancelled mid-flight to preserve OS file integrity.
#[derive(Debug, Clone)]
pub enum PendingCleanupOp {
    Recycle(Vec<String>),
    LooseMove(Vec<LooseFilePlanItem>),
    UndoTx(String),
}

/// Combined desktop cleanup radar + loose-file plan + undo ledger scan result.
#[derive(Debug, Clone)]
pub struct CleanupScanPayload {
    pub summary: CleanupSummary,
    pub plan: Vec<LooseFilePlanItem>,
    pub transactions: Vec<TransactionRecord>,
}

/// Completion outcome posted back from a cleanup / loose-file / undo worker thread.
#[derive(Debug, Clone)]
pub enum CleanupOpDone {
    Recycle {
        moved: usize,
        failed: usize,
        errors: Vec<String>,
    },
    LooseMove {
        moved: usize,
        failed: usize,
        errors: Vec<String>,
    },
    UndoTx {
        tx_id: String,
        result: Result<String, String>,
    },
}

/// Cancellable read-only scan queued for [`MaintenanceView`].
#[derive(Debug, Clone)]
pub enum PendingMaintScan {
    Apps { include_uwp: bool },
    Leftovers { app: InstalledAppInfo, force_mode: bool },
    Startup,
    SystemJunk,
    SoftwareMove,
}

/// Non-cancellable file/registry maintenance transaction queued for [`MaintenanceView`].
#[derive(Debug, Clone)]
pub enum PendingMaintOp {
    RemoveGhosts(Vec<InstalledAppInfo>),
    Uninstall {
        app: InstalledAppInfo,
        silent: bool,
    },
    CleanLeftovers {
        app: InstalledAppInfo,
        items: Vec<LeftoverItem>,
        force_mode: bool,
    },
    ToggleAutostart(bool),
    RemoveStartup(StartupEntryInfo),
    CleanJunk(Vec<JunkCategoryInfo>),
    MoveSoftware {
        app: MovableAppInfo,
        target_drive: char,
    },
    UndoSoftwareMove(SoftwareMoveRecord),
}

/// Read-only scan payload posted back to [`MaintenanceView`].
#[derive(Debug, Clone)]
pub enum MaintScanPayload {
    Apps(Vec<InstalledAppInfo>),
    Leftovers {
        app: InstalledAppInfo,
        items: Vec<LeftoverItem>,
        force_mode: bool,
        still_present: bool,
    },
    Startup {
        deskpilot_autostart: bool,
        entries: Vec<StartupEntryInfo>,
    },
    SystemJunk(Vec<JunkCategoryInfo>),
    SoftwareMove {
        drives: Vec<MoveDriveInfo>,
        records: Vec<SoftwareMoveRecord>,
        apps: Vec<MovableAppInfo>,
    },
}

/// Transaction outcome posted back from a System Maintenance worker thread.
#[derive(Debug, Clone)]
pub enum MaintOpDone {
    RemoveGhosts(CleanupExecutionSummary),
    Uninstall {
        app: InstalledAppInfo,
        run_result: Result<(), String>,
        still_present: bool,
        leftovers: Vec<LeftoverItem>,
    },
    CleanLeftovers {
        app: InstalledAppInfo,
        force_mode: bool,
        summary: CleanupExecutionSummary,
    },
    ToggleAutostart {
        enabled: bool,
        result: Result<(), String>,
    },
    RemoveStartup {
        name: String,
        result: Result<(), String>,
    },
    CleanJunk(CleanupExecutionSummary),
    MoveSoftware {
        app_name: String,
        result: SoftwareMoveResult,
    },
    UndoSoftwareMove {
        app_name: String,
        result: SoftwareMoveResult,
    },
}

/// Context preserved while waiting for the user to enter a dynamic Steam Guard verification code.
#[derive(Debug, Clone)]
enum WorkshopGuardRetryContext {
    VerifyLogin {
        username: String,
        password: String,
        remember: bool,
        download_dir: String,
        steamcmd_path: String,
        attempts: u8,
    },
    DownloadSingle {
        id: String,
        title: String,
        expected_bytes: u64,
        password: String,
    },
    DownloadBatch {
        items: Vec<(String, String, u64)>,
        password: String,
    },
}

/// Which text input currently owns keyboard & IME focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum FocusedInput {
    #[default]
    None,
    Search,
    DemoIme,
    ZonesRename,
    SettingsField,
    Workshop,
    AiTranslate,
    AutoWatchAi,
    WidgetStudio,
}

/// Purpose of the currently open [`ModalState`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
enum ModalPurpose {
    #[default]
    None,
    ConfirmExit,
    DemoDialog,
}

/// Which interactive titlebar button (0..6) is hovered or pressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum TitlebarBtn {
    Theme = 0,
    Refresh = 1,
    Exit = 2,
    Minimize = 3,
    Maximize = 4,
    Hide = 5,
}

impl TitlebarBtn {
    const ALL: [Self; 6] = [
        Self::Theme,
        Self::Refresh,
        Self::Exit,
        Self::Minimize,
        Self::Maximize,
        Self::Hide,
    ];

    #[inline]
    const fn tooltip_label(self, maximized: bool) -> &'static str {
        match self {
            Self::Theme => "切换主题",
            Self::Refresh => "刷新数据",
            Self::Exit => "彻底退出 DeskPilot",
            Self::Minimize => "最小化",
            Self::Maximize => {
                if maximized {
                    "还原"
                } else {
                    "最大化"
                }
            }
            Self::Hide => "隐藏到托盘",
        }
    }
}

/// Interactive press target for tactile button feedback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PressedTarget {
    Titlebar(TitlebarBtn),
    QuickAction(usize),
    ThemePill(usize),
    DemoButton(usize),
    DemoImeSample,
    DemoImeClear,
}

/// Entry in Card D's 10,000-item [`VirtualList`] benchmark.
#[derive(Debug, Clone)]
pub struct DemoListItem {
    pub id: u32,
    pub category: &'static str,
    pub category_idx: u8,
    pub title: String,
    pub detail: String,
    pub tag: &'static str,
    search_haystack: String,
}

// ---------------------------------------------------------------------------
// Deterministic Module 0 Content Layout (Single Source of Truth)
// ---------------------------------------------------------------------------

const CARD_GAP: f32 = 14.0;
const CARD_PAD: f32 = 18.0;
const LIST_VIEWPORT_H: f32 = 260.0;
const LIST_ROW_H: f32 = 34.0;
#[cfg(test)]
const DEMO_LIST_TOTAL: usize = 10_000;

#[derive(Debug, Clone)]
struct DemoContentLayout {
    total_height: f32,
    header_rect: Rect,
    // Card A: Shell & Theme Real-time Metrics
    card_a: Rect,
    theme_pills: [Rect; 3],
    metric_tiles: [Rect; 4],
    // Card B: Core Interactive Widgets
    card_b: Rect,
    switch_rows: [Rect; 3],
    switch_rects: [Rect; 3],
    dropdown_rect: Rect,
    slider_rects: [Rect; 2],
    preview_box: Rect,
    demo_buttons: [Rect; 5],
    // Card C: Native Chinese IME Input
    card_c: Rect,
    demo_ime_rect: Rect,
    demo_ime_sample_btn: Rect,
    demo_ime_clear_btn: Rect,
    // Card D: 10,000-item VirtualList
    card_d: Rect,
    list_viewport: Rect,
}

impl DemoContentLayout {
    fn compute(content_rect: Rect, scroll_y: f32) -> Self {
        let base_x = content_rect.x;
        let inner_w = (content_rect.w - 14.0).max(260.0);
        let mut y = content_rect.y + 4.0 - scroll_y;

        // Compact Page Header
        let header_h = 52.0;
        let header_rect = Rect::new(base_x, y, inner_w, header_h);
        y += header_h + 12.0;

        // --- Card A: Shell & Theme Real-time Metrics ---
        let card_a_h = 152.0;
        let card_a = Rect::new(base_x, y, inner_w, card_a_h);
        let ca_inner_x = card_a.x + CARD_PAD;
        let ca_inner_w = (card_a.w - CARD_PAD * 2.0).max(120.0);

        let pill_y = card_a.y + 44.0;
        let pill_h = 30.0;
        let pill_gap = 10.0;
        let pill_w = 122.0_f32.min(((ca_inner_w - pill_gap * 2.0) / 3.0).max(76.0));
        let theme_pills = [
            Rect::new(ca_inner_x, pill_y, pill_w, pill_h),
            Rect::new(ca_inner_x + pill_w + pill_gap, pill_y, pill_w, pill_h),
            Rect::new(ca_inner_x + (pill_w + pill_gap) * 2.0, pill_y, pill_w, pill_h),
        ];

        let tile_y = pill_y + pill_h + 14.0;
        let tile_h = 48.0;
        let tile_gap = 10.0;
        let tile_w = ((ca_inner_w - tile_gap * 3.0) / 4.0).max(60.0);
        let metric_tiles = [
            Rect::new(ca_inner_x, tile_y, tile_w, tile_h),
            Rect::new(ca_inner_x + (tile_w + tile_gap), tile_y, tile_w, tile_h),
            Rect::new(ca_inner_x + (tile_w + tile_gap) * 2.0, tile_y, tile_w, tile_h),
            Rect::new(ca_inner_x + (tile_w + tile_gap) * 3.0, tile_y, tile_w, tile_h),
        ];
        y += card_a_h + CARD_GAP;

        // --- Card B: Core Interactive Widgets ---
        let card_b_h = 318.0;
        let card_b = Rect::new(base_x, y, inner_w, card_b_h);
        let cb_inner_x = card_b.x + CARD_PAD;
        let cb_inner_w = (card_b.w - CARD_PAD * 2.0).max(200.0);
        let col_gap = 20.0;
        let left_w = ((cb_inner_w - col_gap) * 0.52).max(120.0);
        let right_x = cb_inner_x + left_w + col_gap;
        let right_w = (cb_inner_w - left_w - col_gap).max(120.0);

        let body_top = card_b.y + 52.0;
        let sw_row_h = 44.0;
        let mut switch_rows = [Rect::ZERO; 3];
        let mut switch_rects = [Rect::ZERO; 3];
        for i in 0..3 {
            let ry = body_top + (i as f32) * sw_row_h;
            let row = Rect::new(cb_inner_x, ry, left_w, sw_row_h - 4.0);
            let sw_x = row.right() - LumeSwitch::WIDTH - 6.0;
            let sw_y = row.center_y() - LumeSwitch::HEIGHT * 0.5;
            switch_rows[i] = row;
            switch_rects[i] = Rect::new(sw_x, sw_y, LumeSwitch::WIDTH, LumeSwitch::HEIGHT);
        }

        let dropdown_y = body_top + sw_row_h * 3.0 + 10.0;
        let dropdown_label_w = 104.0;
        let dropdown_rect = Rect::new(
            cb_inner_x + dropdown_label_w,
            dropdown_y,
            (left_w - dropdown_label_w).max(130.0),
            34.0,
        );

        // Right column: 2 sliders + live preview box
        let slider1_y = body_top + 22.0;
        let slider2_y = body_top + 76.0;
        let slider_rects = [
            Rect::new(right_x, slider1_y, right_w, 22.0),
            Rect::new(right_x, slider2_y, right_w, 22.0),
        ];
        let preview_box = Rect::new(right_x, body_top + 114.0, right_w, 64.0);

        // Bottom row: 5 semantic LumeButtons
        let btn_y = card_b.bottom() - CARD_PAD - 34.0;
        let btn_gap = 10.0;
        let btn_w = ((cb_inner_w - btn_gap * 4.0) / 5.0).max(70.0);
        let mut demo_buttons = [Rect::ZERO; 5];
        for (i, slot) in demo_buttons.iter_mut().enumerate() {
            *slot = Rect::new(cb_inner_x + (btn_w + btn_gap) * (i as f32), btn_y, btn_w, 34.0);
        }
        y += card_b_h + CARD_GAP;

        // --- Card C: Native Chinese IME Input ---
        let card_c_h = 138.0;
        let card_c = Rect::new(base_x, y, inner_w, card_c_h);
        let cc_inner_x = card_c.x + CARD_PAD;
        let cc_inner_w = (card_c.w - CARD_PAD * 2.0).max(180.0);
        let input_y = card_c.y + 78.0;
        let clear_w = 64.0;
        let sample_w = 88.0;
        let action_gap = 8.0;
        let demo_ime_clear_btn = Rect::new(cc_inner_x + cc_inner_w - clear_w, input_y, clear_w, 38.0);
        let demo_ime_sample_btn = Rect::new(
            demo_ime_clear_btn.x - action_gap - sample_w,
            input_y,
            sample_w,
            38.0,
        );
        let demo_ime_w = (demo_ime_sample_btn.x - action_gap - cc_inner_x).max(140.0);
        let demo_ime_rect = Rect::new(cc_inner_x, input_y, demo_ime_w, 38.0);
        y += card_c_h + CARD_GAP;

        // --- Card D: 10,000-item VirtualList ---
        let card_d_h = 56.0 + LIST_VIEWPORT_H + CARD_PAD;
        let card_d = Rect::new(base_x, y, inner_w, card_d_h);
        let list_viewport = Rect::new(
            card_d.x + CARD_PAD,
            card_d.y + 52.0,
            (card_d.w - CARD_PAD * 2.0).max(120.0),
            LIST_VIEWPORT_H,
        );
        y += card_d_h + 16.0;

        let total_height = (y - (content_rect.y - scroll_y)).max(0.0);

        Self {
            total_height,
            header_rect,
            card_a,
            theme_pills,
            metric_tiles,
            card_b,
            switch_rows,
            switch_rects,
            dropdown_rect,
            slider_rects,
            preview_box,
            demo_buttons,
            card_c,
            demo_ime_rect,
            demo_ime_sample_btn,
            demo_ime_clear_btn,
            card_d,
            list_viewport,
        }
    }
}

// ---------------------------------------------------------------------------
// System Helpers (Working Set Memory + Local Timestamp)
// ---------------------------------------------------------------------------

/// Queries the current process private committed memory (`PrivateUsage`) in MiB
/// via `K32GetProcessMemoryInfo` (`PROCESS_MEMORY_COUNTERS_EX`), excluding shared OS/GPU DLLs.
pub fn query_process_private_mb() -> f32 {
    let cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
    let mut pmc = PROCESS_MEMORY_COUNTERS_EX {
        cb,
        ..Default::default()
    };
    let ok = unsafe {
        K32GetProcessMemoryInfo(
            GetCurrentProcess(),
            (&mut pmc as *mut PROCESS_MEMORY_COUNTERS_EX).cast::<PROCESS_MEMORY_COUNTERS>(),
            cb,
        )
    };
    if ok.as_bool() {
        (pmc.PrivateUsage as f32) / (1024.0 * 1024.0)
    } else {
        0.0
    }
}

/// Formats current local wall-clock time as `HH:mm:ss`.
pub fn format_local_hms() -> String {
    let st = unsafe { GetLocalTime() };
    format!("{:02}:{:02}:{:02}", st.wHour, st.wMinute, st.wSecond)
}

#[inline]
pub const fn theme_short_name(mode: ThemeMode) -> &'static str {
    match mode {
        ThemeMode::LumeDark => "深空哑光",
        ThemeMode::LumeGlass => "液态深玻",
        ThemeMode::LumeLight => "浅蓝极简",
    }
}

fn tab_display_title(group: NavGroup, tab: ConsoleTab) -> &'static str {
    match (group, tab) {
        (NavGroup::DesktopSpace, ConsoleTab::ZonesMap) => "桌面空间 · 分区画布",
        (NavGroup::DesktopSpace, ConsoleTab::StorageMap) => "桌面空间 · 空间排行",
        (NavGroup::MyWallpapers, _) => "我的壁纸",
        (NavGroup::Workshop, _) => "创意工坊",
        (NavGroup::Beauty, _) => "桌面美化",
        (NavGroup::Cleanup, ConsoleTab::CleanupRadar) => "清理维护 · 清理体检雷达",
        (NavGroup::Cleanup, ConsoleTab::LooseFiles) => "清理维护 · 散落文件归类",
        (NavGroup::Cleanup, ConsoleTab::Maintenance) => "清理维护 · 软件卸载 & 维护",
        (NavGroup::AiTools, ConsoleTab::AiTranslate) => "AI 工具 · AI 翻译",
        (NavGroup::AiTools, ConsoleTab::WidgetStudio) => "AI 工具 · ✨ 一句话出工具",
        (NavGroup::AiTools, ConsoleTab::AutoWatchAi) => "AI 工具 · 自动守护 & AI",
        (NavGroup::Settings, _) => "设置",
        _ => group.label(),
    }
}

#[cfg(test)]
fn build_demo_list_items() -> Vec<DemoListItem> {
    const CATEGORIES: [&str; 6] = [
        "桌面分区",
        "动态壁纸",
        "创意工坊",
        "清理维护",
        "AI 工具",
        "系统设置",
    ];
    const TEMPLATES: [(&str, &str, &str); 12] = [
        ("常用软件分区", "SysListView32 网格坐标守护与自动吸附", "Desktop"),
        ("工作文档归档", "散落文件一键归类与可逆撤销快照", "Docs"),
        ("游戏快捷入口", "全屏独占检测与低功耗自动暂停", "Games"),
        ("4K 动态极光壁纸", "原生 OpenGL 60FPS 硬件解码渲染", "4K Video"),
        ("赛博雨夜交互场景", "Wallpaper Engine PKG 兼容解析引擎", "Scene"),
        ("液态玻璃任务栏", "DirectComposition 自适应对比度美化", "LumeGlass"),
        ("深度缓存清理规则", "浏览器与临时目录零误删体检扫描", "Cleaner"),
        ("软件残留卸载器", "注册表与 AppData 联动清理守护", "Uninstall"),
        ("Alt+Q 截屏翻译", "WinRT 原生 OCR + DeepSeek 实时翻译", "AI OCR"),
        ("Alt+W 径向菜单", "光标跟随零延迟纯 Rust 快捷轮盘", "Radial"),
        ("一句话生成微工具", "QuickJS 安全沙箱实时热加载微组件", "Widget"),
        ("DPAPI 凭据加密", "CurrentUser 本地加密存储零明文落盘", "Security"),
    ];

    let mut items = Vec::with_capacity(DEMO_LIST_TOTAL);
    for i in 0..DEMO_LIST_TOTAL {
        let cat_idx = i % CATEGORIES.len();
        let tpl = TEMPLATES[i % TEMPLATES.len()];
        let num = i + 1;
        let title = format!("{} #{:05}", tpl.0, num);
        let detail = format!("{} · 索引组 G{:02}", tpl.1, (i % 32) + 1);
        let search_haystack = format!(
            "{} {} {} {} #{:05}",
            CATEGORIES[cat_idx], title, detail, tpl.2, num
        )
        .to_lowercase();
        items.push(DemoListItem {
            id: num as u32,
            category: CATEGORIES[cat_idx],
            category_idx: cat_idx as u8,
            title,
            detail,
            tag: tpl.2,
            search_haystack,
        });
    }
    items
}

// ---------------------------------------------------------------------------
// ConsoleShell Main State Machine
// ---------------------------------------------------------------------------

/// Complete pure-Rust DeskPilot Console Shell state machine and Module 0 workbench.
pub struct ConsoleShell {
    pub theme: ThemeMode,
    pub maximized: bool,
    pub active_group: NavGroup,
    pub active_tab: ConsoleTab,
    last_group_tab: [ConsoleTab; 7],
    pub layout: ShellLayout,
    pub metrics: ShellMetrics,

    // Top search & IME inputs
    pub search_input: TextInputState,
    pub demo_input: TextInputState,
    pub focused_input: FocusedInput,
    last_search_query: String,

    // Scrollable containers
    pub content_scroll: ScrollView,
    pub list_scroll: ScrollView,

    // Card B interactive controls
    pub switches: [LumeSwitch; 3],
    pub radius_slider: LumeSlider,
    pub opacity_slider: LumeSlider,
    pub skin_dropdown: DropdownState,

    // Card D 10,000-item virtual list
    pub demo_items: Vec<DemoListItem>,
    pub filtered_indices: Vec<usize>,
    pub selected_list_item: Option<usize>,

    // Top-level Overlays
    pub modal: ModalState,
    modal_purpose: ModalPurpose,
    pub toasts: ToastHost,

    // Module 1: Desktop Space (ZonesMap + StorageMap)
    pub config_store: ConfigStore,
    pub desktop_entries: Vec<DesktopEntry>,
    pub zones_view: ZonesView,
    pub storage_view: StorageView,
    pub wallpaper_bmp: Option<ID2D1Bitmap1>,
    pub last_wallpaper_img: Option<DecodedImage>,
    zones_cursor: ZonesCursor,
    pending_bg_reload: Option<BgReloadKind>,
    pending_host_ipc_ops: Vec<PendingHostIpcOp>,

    // Module 2: Settings Workspace 2.0 (Tab 9)
    pub settings_view: SettingsView,
    pending_settings_runtime_refresh: bool,

    // Module 3: Desktop Beauty Center (Tab 4)
    pub beauty_view: BeautyView,

    // Module 4: Wallpaper Center (MyWallpapers — Tab 5 under NavGroup::MyWallpapers)
    pub wallpapers_view: WallpapersView,
    pub cover_cache: CoverThumbCache<ID2D1Bitmap1>,
    pending_wallpaper_scan: bool,
    wallpaper_dirty_for_canvas: bool,

    // Module 5: Steam Workshop (Tab 5 under NavGroup::Workshop)
    pub workshop_view: WorkshopView,
    pub workshop_cover_cache: CoverThumbCache<ID2D1Bitmap1>,
    pub pending_workshop_browse: Option<WorkshopBrowseQuery>,
    pub pending_workshop_preview: Option<(String, String)>,
    pub cancel_workshop_preview: bool,
    pub pending_workshop_op: Option<PendingWorkshopOp>,
    pub cancel_workshop_op: bool,
    pub pending_workshop_junk_probe: bool,
    workshop_guard_retry: Option<WorkshopGuardRetryContext>,
    owner_hwnd: HWND,

    // Module 6: Cleanup Radar, Loose Files & System Maintenance (Tabs 1, 2, 6)
    pub cleanup_radar_view: CleanupRadarView,
    pub loose_files_view: LooseFilesView,
    pub maintenance_view: MaintenanceView,
    pub pending_cleanup_scan: bool,
    pub pending_cleanup_op: Option<PendingCleanupOp>,
    pub cleanup_op_in_flight: bool,
    pub pending_maint_scan: Option<PendingMaintScan>,
    pub cancel_maint_scan: bool,
    pub pending_maint_op: Option<PendingMaintOp>,
    cleanup_scanned_once: bool,
    maint_scanned: [bool; 4],

    // Module 7: AI Tools (Tab 8 AiTranslate, Tab 6 AutoWatchAi, Tab 10 WidgetStudio)
    pub ai_translate_view: AiTranslateView,
    pub autowatch_view: AutoWatchAiView,
    pub widget_studio_view: WidgetStudioView,
    pub pending_translate_start: Option<(String, AiConfigSnapshot, TranslateConfigSnapshot)>,
    pub cancel_translate: bool,
    pub pending_translate_test: Option<AiConfigSnapshot>,
    pub pending_translate_hotkey_probe: bool,
    pub pending_daemon_status_probe: bool,
    pub pending_ai_diag: Option<AiConfigSnapshot>,
    pub pending_widget_packages_scan: bool,
    pub pending_widget_generate: Option<(String, AiConfigSnapshot)>,
    pub cancel_widget_generate: bool,

    // Status bar
    pub status_time: String,
    pub status_text: String,

    // Hover & press tracking
    pointer_x: f32,
    pointer_y: f32,
    pointer_inside: bool,
    hovered_titlebar_btn: Option<TitlebarBtn>,
    hovered_pill_tab: Option<usize>,
    hovered_search: bool,
    hovered_search_clear: bool,
    hovered_subtab: Option<usize>,
    hovered_quick_action: Option<usize>,
    hovered_theme_pill: Option<usize>,
    hovered_switch: Option<usize>,
    hovered_demo_btn: Option<usize>,
    hovered_demo_ime: bool,
    hovered_demo_ime_sample: bool,
    hovered_demo_ime_clear: bool,
    hovered_list_row: Option<usize>,
    pressed: Option<PressedTarget>,
}

impl ConsoleShell {
    /// Resolves persisted `PanelGlassMode` from `config_store` into a [`ThemeMode`].
    pub fn theme_from_config(store: &ConfigStore) -> ThemeMode {
        let raw = store.get_str("PanelGlassMode", "lume_dark");
        match raw.trim().to_ascii_lowercase().as_str() {
            "lume_light" | "day" => ThemeMode::LumeLight,
            "lume_glass" | "crystal" => ThemeMode::LumeGlass,
            _ => ThemeMode::LumeDark,
        }
    }

    /// Creates a new console shell initialized from `config.json` (`PanelGlassMode`) and `initial_tab`.
    pub fn from_config(initial_tab: ConsoleTab) -> Self {
        let config_store = ConfigStore::load_default();
        Self::with_store(None, initial_tab, config_store)
    }

    /// Creates a new console shell initialized with an explicit theme and starting tab.
    pub fn new(initial_theme: ThemeMode, initial_tab: ConsoleTab) -> Self {
        let config_store = ConfigStore::load_default();
        Self::with_store(Some(initial_theme), initial_tab, config_store)
    }

    /// Creates a new console shell backed by an explicit [`ConfigStore`] (reading `PanelGlassMode`
    /// when `override_theme` is `None`).
    pub fn with_store(
        override_theme: Option<ThemeMode>,
        initial_tab: ConsoleTab,
        config_store: ConfigStore,
    ) -> Self {
        let initial_theme = override_theme.unwrap_or_else(|| Self::theme_from_config(&config_store));
        let active_group = initial_tab.nav_group(false);
        let mut last_group_tab = [
            NavGroup::DesktopSpace.default_tab(),
            NavGroup::MyWallpapers.default_tab(),
            NavGroup::Workshop.default_tab(),
            NavGroup::Beauty.default_tab(),
            NavGroup::Cleanup.default_tab(),
            NavGroup::AiTools.default_tab(),
            NavGroup::Settings.default_tab(),
        ];
        last_group_tab[active_group.index()] = initial_tab;

        let metrics = ShellMetrics {
            memory_mb: query_process_private_mb(),
            ..ShellMetrics::default()
        };
        let layout = ShellLayout::compute(metrics.win_w, metrics.win_h, false, active_group);

        let demo_items = Vec::new();
        let filtered_indices: Vec<usize> = Vec::new();

        let dropdown_selected = match initial_theme {
            ThemeMode::LumeDark => 0,
            ThemeMode::LumeGlass => 1,
            ThemeMode::LumeLight => 2,
        };
        let skin_dropdown = DropdownState::new(
            vec![
                "深空哑光 (LumeDark)".to_string(),
                "液态深玻 (LumeGlass)".to_string(),
                "浅蓝极简 (LumeLight)".to_string(),
                "冰蓝折射 · 光学高光预设".to_string(),
                "极夜专注 · 低干扰预设".to_string(),
            ],
            dropdown_selected,
        );

        let zones_view = ZonesView::new(&config_store);
        let storage_view = StorageView::new();
        let settings_view = SettingsView::new(&config_store);
        let beauty_view = BeautyView::new();
        let wallpapers_view = WallpapersView::new();
        let cover_cache = CoverThumbCache::with_default_budget();
        let workshop_view = WorkshopView::new();
        let workshop_cover_cache = CoverThumbCache::new(WORKSHOP_COVER_CACHE_BUDGET_BYTES);
        let cleanup_radar_view = CleanupRadarView::new();
        let loose_files_view = LooseFilesView::new();
        let maintenance_view = MaintenanceView::new();
        let mut ai_translate_view = AiTranslateView::new();
        ai_translate_view.sync_from_config(&config_store);
        let mut autowatch_view = AutoWatchAiView::new();
        autowatch_view.sync_from_config(&config_store);
        let mut widget_studio_view = WidgetStudioView::new();
        {
            let ai = ai_store::load_ai_config(&config_store);
            let configured =
                !ai_store::requires_api_key(&ai.base_url) || !ai.api_key_plain.trim().is_empty();
            widget_studio_view.set_ai_key_configured(configured);
        }

        let mut shell = Self {
            theme: initial_theme,
            maximized: false,
            active_group,
            active_tab: initial_tab,
            last_group_tab,
            layout,
            metrics,
            search_input: TextInputState::new(active_group.search_placeholder()).with_max_chars(64),
            demo_input: TextInputState::new(
                "点击此处切换中文输入法键入测试（支持鼠标拖选、Ctrl+A/C/V/X/Z）...",
            )
            .with_max_chars(180),
            focused_input: FocusedInput::None,
            last_search_query: String::new(),
            content_scroll: ScrollView::new(),
            list_scroll: ScrollView::new(),
            switches: [
                LumeSwitch::new(true),
                LumeSwitch::new(true),
                LumeSwitch::new(false),
            ],
            radius_slider: LumeSlider::new(4.0, 28.0, 1.0, 16.0),
            opacity_slider: LumeSlider::new(40.0, 100.0, 1.0, 88.0),
            skin_dropdown,
            demo_items,
            filtered_indices,
            selected_list_item: None,
            modal: ModalState::new(),
            modal_purpose: ModalPurpose::None,
            toasts: ToastHost::new(),
            config_store,
            desktop_entries: Vec::new(),
            zones_view,
            storage_view,
            wallpaper_bmp: None,
            last_wallpaper_img: None,
            zones_cursor: ZonesCursor::Arrow,
            pending_bg_reload: None,
            pending_host_ipc_ops: Vec::new(),
            settings_view,
            pending_settings_runtime_refresh: true,
            beauty_view,
            wallpapers_view,
            cover_cache,
            pending_wallpaper_scan: true,
            wallpaper_dirty_for_canvas: false,
            workshop_view,
            workshop_cover_cache,
            pending_workshop_browse: None,
            pending_workshop_preview: None,
            cancel_workshop_preview: false,
            pending_workshop_op: None,
            cancel_workshop_op: false,
            pending_workshop_junk_probe: false,
            workshop_guard_retry: None,
            owner_hwnd: HWND::default(),
            cleanup_radar_view,
            loose_files_view,
            maintenance_view,
            pending_cleanup_scan: false,
            pending_cleanup_op: None,
            cleanup_op_in_flight: false,
            pending_maint_scan: None,
            cancel_maint_scan: false,
            pending_maint_op: None,
            cleanup_scanned_once: false,
            maint_scanned: [false; 4],
            ai_translate_view,
            autowatch_view,
            widget_studio_view,
            pending_translate_start: None,
            cancel_translate: false,
            pending_translate_test: None,
            pending_translate_hotkey_probe: false,
            pending_daemon_status_probe: false,
            pending_ai_diag: None,
            pending_widget_packages_scan: false,
            pending_widget_generate: None,
            cancel_widget_generate: false,
            status_time: format_local_hms(),
            status_text: "DeskPilot 已就绪".to_string(),
            pointer_x: -1.0,
            pointer_y: -1.0,
            pointer_inside: false,
            hovered_titlebar_btn: None,
            hovered_pill_tab: None,
            hovered_search: false,
            hovered_search_clear: false,
            hovered_subtab: None,
            hovered_quick_action: None,
            hovered_theme_pill: None,
            hovered_switch: None,
            hovered_demo_btn: None,
            hovered_demo_ime: false,
            hovered_demo_ime_sample: false,
            hovered_demo_ime_clear: false,
            hovered_list_row: None,
            pressed: None,
        };
        shell.sync_scroll_bounds();
        match initial_tab {
            ConsoleTab::CleanupRadar | ConsoleTab::LooseFiles => {
                shell.trigger_cleanup_scan();
            }
            ConsoleTab::Maintenance => {
                shell.ensure_maint_sub_tab_scanned(MaintenanceSubTab::Apps);
            }
            ConsoleTab::AiTranslate => {
                shell.ai_translate_view.sync_from_config(&shell.config_store);
                shell.pending_translate_hotkey_probe = true;
            }
            ConsoleTab::AutoWatchAi => {
                shell.autowatch_view.sync_from_config(&shell.config_store);
                shell.pending_daemon_status_probe = true;
            }
            ConsoleTab::WidgetStudio => {
                shell.sync_widget_studio_ai_status();
                shell.pending_widget_packages_scan = true;
            }
            _ => {}
        }
        shell
    }

    /// Updates logical window size, DPI, backend flag, and maximized state, recomputing geometry.
    pub fn set_viewport(&mut self, win_w: f32, win_h: f32, dpi: f32, maximized: bool, is_warp: bool) {
        self.maximized = maximized;
        self.metrics.win_w = win_w.max(1.0);
        self.metrics.win_h = win_h.max(1.0);
        self.metrics.dpi = dpi.max(48.0);
        self.metrics.is_warp = is_warp;
        self.recompute_layout();
    }

    /// Refreshes private committed memory reading; returns `true` if displayed value changed meaningfully.
    pub fn refresh_memory(&mut self) -> bool {
        let mb = query_process_private_mb();
        let changed = (mb - self.metrics.memory_mb).abs() >= 0.05;
        self.metrics.memory_mb = mb;
        changed
    }

    /// Records a timestamped status line in Row 4.
    pub fn set_status(&mut self, msg: impl Into<String>) {
        self.status_time = format_local_hms();
        self.status_text = msg.into();
    }

    /// Cycles the active theme (`LumeDark -> LumeGlass -> LumeLight -> LumeDark`).
    pub fn cycle_theme(&mut self) {
        let next = self.theme.next();
        self.set_theme(next);
    }

    /// Directly selects a specific theme mode, synchronizes UI state, and persists `PanelGlassMode`.
    pub fn set_theme(&mut self, mode: ThemeMode) {
        self.theme = mode;
        self.skin_dropdown.selected = match mode {
            ThemeMode::LumeDark => 0,
            ThemeMode::LumeGlass => 1,
            ThemeMode::LumeLight => 2,
        };
        let canonical = mode.as_config_str();
        if self.config_store.get_str("PanelGlassMode", "") != canonical {
            self.config_store.set_str("PanelGlassMode", canonical);
            let _ = self.config_store.save_atomic();
        }
        let label = theme_short_name(mode);
        self.set_status(format!("已切换外观主题: {}", mode.display_name()));
        self.toasts.push(format!("已切换主题 · {}", label), ToastKind::Info);
    }

    /// Records the native owner `HWND` so Win32 dialogs & clipboard helpers parent cleanly.
    pub fn set_owner_hwnd(&mut self, hwnd: HWND) {
        self.owner_hwnd = hwnd;
    }

    /// Returns `true` when Module 4 ("我的壁纸") is active, keeping `NavGroup::Workshop` cleanly separated.
    #[inline]
    pub fn is_my_wallpapers_active(&self) -> bool {
        self.active_tab == ConsoleTab::Wallpapers && self.active_group == NavGroup::MyWallpapers
    }

    /// Returns `true` when Module 5 ("创意工坊") is active.
    #[inline]
    pub fn is_workshop_active(&self) -> bool {
        self.active_tab == ConsoleTab::Wallpapers && self.active_group == NavGroup::Workshop
    }

    /// Switches to a top-level navigation group, restoring its last selected sub-tab.
    pub fn select_nav_group(&mut self, group: NavGroup) {
        if group == NavGroup::Beauty {
            self.beauty_view.set_subpage(BeautySubPage::Catalog);
            self.pending_settings_runtime_refresh = true;
            self.queue_bg_reload(BgReloadKind::CustomWidgetsOnly);
        } else if group == NavGroup::MyWallpapers {
            self.pending_wallpaper_scan = true;
        }
        if self.active_group == group {
            if self.is_workshop_active() {
                if let Some(act) = self.workshop_view.ensure_initial_fetch() {
                    self.handle_workshop_action(self.owner_hwnd, act);
                }
                self.pending_workshop_junk_probe = true;
            }
            return;
        }
        let prev_tab = self.active_tab;
        self.active_group = group;
        self.active_tab = self.last_group_tab[group.index()];
        self.search_input.placeholder = self.active_group.search_placeholder().to_string();
        if matches!(self.active_tab, ConsoleTab::Settings | ConsoleTab::Beauty) {
            self.pending_settings_runtime_refresh = true;
        }
        if self.is_workshop_active() {
            if let Some(act) = self.workshop_view.ensure_initial_fetch() {
                self.handle_workshop_action(self.owner_hwnd, act);
            }
            self.pending_workshop_junk_probe = true;
        }
        self.on_tab_transition(prev_tab, self.active_tab);
        self.skin_dropdown.close();
        self.recompute_layout();
        self.set_status(format!(
            "已切换至「{}」",
            tab_display_title(self.active_group, self.active_tab)
        ));
    }

    /// Switches directly to an internal [`ConsoleTab`] (and its owning [`NavGroup`]).
    pub fn select_tab(&mut self, tab: ConsoleTab) {
        let prev_tab = self.active_tab;
        let workshop_mode =
            self.active_group == NavGroup::Workshop && tab == ConsoleTab::Wallpapers;
        self.active_group = tab.nav_group(workshop_mode);
        self.active_tab = tab;
        self.last_group_tab[self.active_group.index()] = tab;
        self.search_input.placeholder = self.active_group.search_placeholder().to_string();
        if matches!(self.active_tab, ConsoleTab::Settings | ConsoleTab::Beauty) {
            self.pending_settings_runtime_refresh = true;
        }
        if self.is_my_wallpapers_active() {
            self.pending_wallpaper_scan = true;
        }
        if self.is_workshop_active() {
            if let Some(act) = self.workshop_view.ensure_initial_fetch() {
                self.handle_workshop_action(self.owner_hwnd, act);
            }
            self.pending_workshop_junk_probe = true;
        }
        self.on_tab_transition(prev_tab, self.active_tab);
        self.skin_dropdown.close();
        self.recompute_layout();
        self.set_status(format!(
            "当前视图: {}",
            tab_display_title(self.active_group, self.active_tab)
        ));
    }

    fn trigger_cleanup_scan(&mut self) {
        self.pending_cleanup_scan = true;
        self.cleanup_radar_view.set_loading(true);
        self.loose_files_view.set_loading(true);
    }

    #[inline]
    const fn maint_sub_tab_index(tab: MaintenanceSubTab) -> usize {
        match tab {
            MaintenanceSubTab::Apps => 0,
            MaintenanceSubTab::Startup => 1,
            MaintenanceSubTab::SystemJunk => 2,
            MaintenanceSubTab::SoftwareMove => 3,
        }
    }

    fn ensure_maint_sub_tab_scanned(&mut self, sub_tab: MaintenanceSubTab) {
        let idx = Self::maint_sub_tab_index(sub_tab);
        if self.maint_scanned[idx] {
            return;
        }
        match sub_tab {
            MaintenanceSubTab::Apps => {
                let include_uwp = self.maintenance_view.apps_state.include_uwp();
                self.maintenance_view.set_apps_loading(true);
                self.pending_maint_scan = Some(PendingMaintScan::Apps { include_uwp });
            }
            MaintenanceSubTab::Startup => {
                self.maintenance_view.set_startup_loading(true);
                self.pending_maint_scan = Some(PendingMaintScan::Startup);
            }
            MaintenanceSubTab::SystemJunk => {
                self.maintenance_view.set_junk_loading(true);
                self.pending_maint_scan = Some(PendingMaintScan::SystemJunk);
            }
            MaintenanceSubTab::SoftwareMove => {
                self.maintenance_view.set_move_loading(true);
                self.pending_maint_scan = Some(PendingMaintScan::SoftwareMove);
            }
        }
    }

    fn on_tab_transition(&mut self, prev_tab: ConsoleTab, next_tab: ConsoleTab) {
        // Redline: leaving Maintenance cancels in-flight read-only SCANS only (never active file transactions).
        if prev_tab == ConsoleTab::Maintenance && next_tab != ConsoleTab::Maintenance {
            self.cancel_maint_scan = true;
            self.pending_maint_scan = None;
            if !self.maint_scanned[0] {
                self.maintenance_view.set_apps_loading(false);
            }
            if !self.maint_scanned[1] {
                self.maintenance_view.set_startup_loading(false);
            }
            if !self.maint_scanned[2] {
                self.maintenance_view.set_junk_loading(false);
            }
            if !self.maint_scanned[3] {
                self.maintenance_view.set_move_loading(false);
            }
        }

        if matches!(
            next_tab,
            ConsoleTab::ZonesMap | ConsoleTab::Settings | ConsoleTab::Beauty
        ) {
            if self.config_store.reload().is_ok() {
                match next_tab {
                    ConsoleTab::ZonesMap => {
                        self.zones_view
                            .sync_from_store(&self.config_store, None, &[]);
                    }
                    ConsoleTab::Settings => {
                        self.settings_view.sync_from_store(&self.config_store);
                    }
                    ConsoleTab::Beauty => {}
                    _ => {}
                }
            }
        }
        if next_tab == ConsoleTab::ZonesMap && self.wallpaper_dirty_for_canvas {
            self.wallpaper_dirty_for_canvas = false;
            self.queue_bg_reload(BgReloadKind::WallpaperOnly);
        }

        if matches!(next_tab, ConsoleTab::CleanupRadar | ConsoleTab::LooseFiles)
            && !self.cleanup_scanned_once
            && !self.pending_cleanup_scan
        {
            self.trigger_cleanup_scan();
        } else if next_tab == ConsoleTab::Maintenance {
            let sub = self.maintenance_view.active_sub_tab();
            self.ensure_maint_sub_tab_scanned(sub);
        } else if next_tab == ConsoleTab::AiTranslate {
            self.ai_translate_view.sync_from_config(&self.config_store);
            self.pending_translate_hotkey_probe = true;
        } else if next_tab == ConsoleTab::AutoWatchAi {
            self.autowatch_view.sync_from_config(&self.config_store);
            self.pending_daemon_status_probe = true;
        } else if next_tab == ConsoleTab::WidgetStudio {
            self.sync_widget_studio_ai_status();
            self.pending_widget_packages_scan = true;
        }
    }

    /// Updates the top search input query programmatically (used by tests & clear action).
    pub fn set_search_query(&mut self, query: &str) {
        self.search_input.set_text(query);
        self.sync_search_filter();
    }

    /// Queues a non-blocking background reload job (merging orthogonal reload kinds cleanly).
    fn queue_bg_reload(&mut self, kind: BgReloadKind) {
        self.pending_bg_reload = match (self.pending_bg_reload, kind) {
            (None, k) => Some(k),
            (Some(BgReloadKind::Full), _) | (_, BgReloadKind::Full) => Some(BgReloadKind::Full),
            (Some(a), b) if a == b => Some(a),
            (
                Some(
                    BgReloadKind::DesktopOnly
                    | BgReloadKind::CustomWidgetsOnly
                    | BgReloadKind::DesktopAndCustomWidgets,
                ),
                BgReloadKind::DesktopOnly
                | BgReloadKind::CustomWidgetsOnly
                | BgReloadKind::DesktopAndCustomWidgets,
            ) => Some(BgReloadKind::DesktopAndCustomWidgets),
            (Some(_), _) => Some(BgReloadKind::Full),
        };
    }

    /// Drains any pending background reload request for `main.rs` to spawn off-thread.
    pub fn take_pending_bg_reload(&mut self) -> Option<BgReloadKind> {
        self.pending_bg_reload.take()
    }

    /// Queues a non-blocking host IPC operation for `main.rs` to run off-thread.
    fn queue_host_ipc_op(&mut self, op: PendingHostIpcOp) {
        self.pending_host_ipc_ops.push(op);
    }

    /// Drains all queued host IPC operations for `main.rs` to execute off-thread.
    pub fn take_pending_host_ipc_ops(&mut self) -> Vec<PendingHostIpcOp> {
        std::mem::take(&mut self.pending_host_ipc_ops)
    }

    /// Processes the real [`ipc_client::IpcResponse`] returned from an off-thread host IPC call
    /// and updates the status bar / toast host with clear user-facing feedback.
    pub fn on_host_ipc_result(&mut self, result: HostIpcOpResult) {
        let (op_label, default_ok_msg, default_err_msg) = match result.kind {
            HostIpcOpKind::DaemonTrigger => (
                "收散落并排布",
                "已完成「收散落并排布」",
                "「收散落并排布」执行失败",
            ),
            HostIpcOpKind::SyncZones => (
                "同步分区布局",
                "分区布局已同步至常驻宿主",
                "同步分区布局失败",
            ),
            HostIpcOpKind::SyncZonesArrangeOnly => (
                "仅排布图标",
                "已完成「仅排布图标」",
                "「仅排布图标」执行失败",
            ),
            HostIpcOpKind::RestoreIconLayout => (
                "还原位置",
                "已还原桌面图标位置",
                "暂无可还原的桌面图标位置快照",
            ),
            HostIpcOpKind::ToggleSpatialEdit => (
                "桌面 Alt+E 空间微调",
                "已切换桌面 3D 空间微调模式 (Alt+E)",
                "切换桌面空间微调模式失败",
            ),
            HostIpcOpKind::SyncBeauty => (
                "同步桌面美化",
                "桌面美化与浮条配置已同步",
                "同步桌面美化配置失败",
            ),
            HostIpcOpKind::RefreshGlass => (
                "刷新玻璃外观",
                "玻璃边框外观已同步至桌面",
                "刷新玻璃边框外观失败",
            ),
            HostIpcOpKind::RefreshTray => (
                "刷新系统托盘",
                "系统托盘状态已刷新",
                "刷新系统托盘失败",
            ),
        };

        match result.response {
            Some(resp) if resp.ok => {
                let raw = resp.message.trim();
                let msg = if !raw.is_empty() && !is_terse_ipc_token(raw) {
                    raw.to_string()
                } else if let Some(custom) = result.custom_success_msg {
                    custom
                } else {
                    default_ok_msg.to_string()
                };
                self.set_status(msg.clone());
                if result.toast_on_success {
                    self.toasts.push(msg, ToastKind::Success);
                }
            }
            Some(resp) => {
                let raw = resp.message.trim();
                let msg = if !raw.is_empty() {
                    raw.to_string()
                } else {
                    default_err_msg.to_string()
                };
                self.set_status(msg.clone());
                self.toasts.push(msg, ToastKind::Warning);
            }
            None => {
                let msg = format!("常驻宿主未运行或连接超时，无法执行「{op_label}」");
                self.set_status(msg.clone());
                self.toasts.push(msg, ToastKind::Warning);
            }
        }
    }

    /// Drains any pending Settings runtime status probe request for `main.rs` to spawn off-thread.
    pub fn take_pending_settings_runtime_refresh(&mut self) -> bool {
        std::mem::replace(&mut self.pending_settings_runtime_refresh, false)
    }

    /// Reloads `config.json` and schedules lightweight background refreshes after receiving a
    /// reverse IPC notification (`OpenTab`, `Activate`, `RefreshTab`, or `NotifyDesktopChanged`).
    pub fn reload_from_host_notification(&mut self, tab_hint: Option<ConsoleTab>) {
        let _ = self.config_store.reload();
        self.zones_view
            .sync_from_store(&self.config_store, None, &[]);
        self.settings_view.sync_from_store(&self.config_store);
        self.ai_translate_view.sync_from_config(&self.config_store);
        self.autowatch_view.sync_from_config(&self.config_store);
        self.sync_widget_studio_ai_status();

        match tab_hint {
            None => {
                self.cleanup_scanned_once = false;
                self.pending_cleanup_scan = true;
                self.queue_bg_reload(BgReloadKind::Full);
                if matches!(self.active_tab, ConsoleTab::Settings | ConsoleTab::Beauty) {
                    self.pending_settings_runtime_refresh = true;
                }
                if self.is_my_wallpapers_active() {
                    self.pending_wallpaper_scan = true;
                }
                if self.active_tab == ConsoleTab::AiTranslate {
                    self.pending_translate_hotkey_probe = true;
                }
                if self.active_tab == ConsoleTab::AutoWatchAi {
                    self.pending_daemon_status_probe = true;
                }
                if self.active_tab == ConsoleTab::WidgetStudio {
                    self.pending_widget_packages_scan = true;
                }
            }
            Some(ConsoleTab::ZonesMap)
            | Some(ConsoleTab::StorageMap)
            | Some(ConsoleTab::CleanupRadar)
            | Some(ConsoleTab::LooseFiles)
            | Some(ConsoleTab::Maintenance) => {
                self.cleanup_scanned_once = false;
                self.pending_cleanup_scan = true;
                self.queue_bg_reload(BgReloadKind::DesktopOnly);
            }
            Some(ConsoleTab::Beauty) => {
                self.pending_settings_runtime_refresh = true;
                self.queue_bg_reload(BgReloadKind::DesktopAndCustomWidgets);
            }
            Some(ConsoleTab::Wallpapers) => {
                self.pending_wallpaper_scan = true;
                self.queue_bg_reload(BgReloadKind::WallpaperOnly);
            }
            Some(ConsoleTab::AiTranslate) => {
                self.pending_translate_hotkey_probe = true;
            }
            Some(ConsoleTab::AutoWatchAi) => {
                self.pending_daemon_status_probe = true;
            }
            Some(ConsoleTab::Settings) => {
                self.pending_settings_runtime_refresh = true;
            }
            Some(ConsoleTab::WidgetStudio) => {
                self.pending_widget_packages_scan = true;
            }
        }

        // Whenever ZonesMap is currently active, always refresh DesktopLayoutSnapshot so any
        // host-side widget, floating bar, or zone coordinate change mirrors immediately.
        if self.active_tab == ConsoleTab::ZonesMap {
            self.queue_bg_reload(BgReloadKind::DesktopOnly);
        }
    }

    /// Drains any pending Wallpaper Center library & Native 4K scan request for `main.rs`.
    pub fn take_pending_wallpaper_scan(&mut self) -> bool {
        std::mem::replace(&mut self.pending_wallpaper_scan, false)
    }

    /// Drains up to `max_batch` deduplicated cover preview paths for off-thread thumbnail decoding.
    pub fn take_pending_cover_requests(&mut self, max_batch: usize) -> Vec<PathBuf> {
        self.wallpapers_view.take_pending_cover_requests(max_batch)
    }

    /// Drains up to `max` deduplicated Workshop card thumbnail URLs for off-thread WinHTTP fetch.
    pub fn take_pending_workshop_thumb_requests(&mut self, max: usize) -> Vec<String> {
        self.workshop_view.take_pending_thumb_requests(max)
    }

    /// Applies Wallpaper Center library entries, Native 4K packs, engine settings, and host stats
    /// scanned on a background worker thread, and syncs downloaded Workshop IDs.
    pub fn apply_wallpapers_scan(
        &mut self,
        entries: Vec<WallpaperEntry>,
        native_packs: Vec<NativePackInfo>,
        active_library_file: Option<String>,
        engine_settings: EngineSettings,
        native_stats: Option<NativeWallpaperStats>,
    ) {
        let downloaded_ids: HashSet<String> = entries.iter().map(|e| e.id.clone()).collect();
        self.workshop_view.set_downloaded_ids(downloaded_ids);
        self.wallpapers_view.apply_scan_result(
            entries,
            native_packs,
            active_library_file,
            engine_settings,
            native_stats,
        );
        self.wallpapers_view.set_search_query(&self.search_input.text);
    }

    /// Triggers a non-blocking canvas wallpaper resample after a library/native wallpaper
    /// apply or stop operation completes.
    pub fn apply_wallpaper_op_done(&mut self) {
        self.wallpaper_dirty_for_canvas = false;
        self.queue_bg_reload(BgReloadKind::WallpaperOnly);
    }

    /// Returns `true` only when no Workshop download, Maintenance transaction, or Cleanup
    /// file operation is in flight, guarding the 45-second tray idle hibernation trim.
    pub fn can_trim_idle_caches(&self) -> bool {
        !self.workshop_view.is_downloading()
            && !self.maintenance_view.is_busy_transaction()
            && !self.cleanup_op_in_flight
            && !self.ai_translate_view.is_translating()
            && !self.widget_studio_view.is_generating()
    }

    /// Releases Workshop thumbnail GPU bitmaps after prolonged minimization (45s idle hibernation).
    pub fn trim_workshop_idle_cache(&mut self) {
        self.workshop_cover_cache.trim_to(0);
        self.workshop_view.reset_thumb_requests();
        let junk = self.workshop_view.transient_junk_bytes;
        self.workshop_view.set_cache_metrics(0, junk);
    }

    /// Releases all idle-trimmable caches (Workshop thumbnails + Maintenance scan lists)
    /// strictly when [`Self::can_trim_idle_caches`] permits.
    pub fn trim_all_idle_caches(&mut self) {
        if !self.can_trim_idle_caches() {
            return;
        }
        self.trim_workshop_idle_cache();
        self.maintenance_view.clear_lists_for_idle();
        self.maint_scanned = [false; 4];
    }

    /// Deterministically releases all Direct2D GPU bitmaps held by the shell and resets
    /// cover decode deduplication state. MUST be called before dropping `D2DRenderer` on
    /// `WM_DESTROY` and `FrameStatus::DeviceLost`.
    pub fn clear_gpu_resources(&mut self) {
        self.wallpaper_bmp = None;
        self.cover_cache.clear();
        self.wallpapers_view.reset_cover_requests();
        self.workshop_cover_cache.clear();
        self.workshop_view.clear_gpu_resources();
        let junk = self.workshop_view.transient_junk_bytes;
        self.workshop_view.set_cache_metrics(0, junk);
    }

    /// Applies live host & system runtime probes fetched off-thread into [`SettingsView`]
    /// and [`BeautyView`].
    pub fn apply_settings_runtime_status(&mut self, status: SettingsRuntimeStatus) {
        self.beauty_view
            .set_radial_registered(status.hotkeys.as_ref().map(|h| h.radial_registered));
        self.settings_view.apply_runtime_status(status);
    }

    /// Applies custom QuickJS widgets scanned off-thread into [`BeautyView`].
    pub fn apply_custom_widgets(&mut self, widgets: Vec<CustomWidgetCard>) {
        self.beauty_view.set_custom_widgets(widgets);
    }

    /// Applies results completed on a background worker thread (`entries`, host `snapshot`,
    /// decoded wallpaper image and uploaded D2D bitmap) without blocking the UI thread.
    pub fn apply_bg_load(
        &mut self,
        entries: Option<Vec<DesktopEntry>>,
        snapshot: Option<Option<DesktopLayoutSnapshot>>,
        wallpaper_img: Option<Option<DecodedImage>>,
        wallpaper_bmp: Option<Option<ID2D1Bitmap1>>,
    ) {
        let mut entries_updated = false;
        if let Some(list) = entries {
            self.desktop_entries = list;
            self.storage_view.rebuild(&self.desktop_entries);
            entries_updated = true;
        }
        if let Some(snap) = snapshot {
            self.zones_view
                .sync_from_store(&self.config_store, snap, &self.desktop_entries);
        } else if entries_updated {
            self.zones_view
                .sync_from_store(&self.config_store, None, &self.desktop_entries);
        }
        if let Some(img) = wallpaper_img {
            self.last_wallpaper_img = img;
        }
        if let Some(bmp) = wallpaper_bmp {
            self.wallpaper_bmp = bmp;
        }

        if self.focused_input != FocusedInput::SettingsField {
            self.settings_view.sync_from_store(&self.config_store);
        }

        let q = self.search_input.text.clone();
        self.zones_view.set_search_query(&q);
        self.storage_view
            .set_search_query(&q, &self.desktop_entries);
        self.settings_view.set_search_query(&q);
        self.beauty_view.set_search_query(&q);
        self.wallpapers_view.set_search_query(&q);
        self.cleanup_radar_view.set_search_query(&q);
        self.loose_files_view.set_search_query(&q);
        self.maintenance_view.set_search_query(&q);
    }

    fn recompute_layout(&mut self) {
        self.layout = ShellLayout::compute(
            self.metrics.win_w,
            self.metrics.win_h,
            self.maximized,
            self.active_group,
        );
        self.sync_scroll_bounds();
    }

    fn sync_scroll_bounds(&mut self) {
        let demo = DemoContentLayout::compute(self.layout.content_rect, self.content_scroll.scroll_y);
        self.content_scroll
            .set_bounds(self.layout.content_rect.h, demo.total_height);
        let list_total_h = VirtualList::total_height(LIST_ROW_H, self.filtered_indices.len());
        self.list_scroll
            .set_bounds(demo.list_viewport.h, list_total_h);
    }

    fn sync_search_filter(&mut self) {
        if self.search_input.text == self.last_search_query {
            return;
        }
        self.last_search_query = self.search_input.text.clone();
        let needle = self.last_search_query.trim().to_lowercase();
        self.filtered_indices.clear();
        if needle.is_empty() {
            self.filtered_indices.extend(0..self.demo_items.len());
        } else {
            for (idx, item) in self.demo_items.iter().enumerate() {
                if item.search_haystack.contains(&needle) {
                    self.filtered_indices.push(idx);
                }
            }
        }
        self.list_scroll.jump_to(0.0);
        self.selected_list_item = self.filtered_indices.first().copied();
        self.sync_scroll_bounds();
        self.zones_view.set_search_query(&self.last_search_query);
        self.storage_view
            .set_search_query(&self.last_search_query, &self.desktop_entries);
        self.settings_view.set_search_query(&self.last_search_query);
        self.beauty_view.set_search_query(&self.last_search_query);
        self.wallpapers_view
            .set_search_query(&self.last_search_query);
        self.cleanup_radar_view
            .set_search_query(&self.last_search_query);
        self.loose_files_view
            .set_search_query(&self.last_search_query);
        self.maintenance_view
            .set_search_query(&self.last_search_query);
        if needle.is_empty() {
            self.set_status("搜索已清空");
        } else {
            self.set_status(format!("正在筛选「{}」", self.last_search_query.trim()));
        }
    }

    fn search_text_rect(&self) -> Rect {
        let sr = self.layout.search_rect;
        let has_clear =
            !self.search_input.text.is_empty() || !self.search_input.ime_preedit.is_empty();
        let right_pad = if has_clear { 32.0 } else { 10.0 };
        let left_pad = 24.0;
        Rect::new(
            sr.x + left_pad,
            sr.y,
            (sr.w - left_pad - right_pad).max(16.0),
            sr.h,
        )
    }

    fn demo_layout(&self) -> DemoContentLayout {
        DemoContentLayout::compute(self.layout.content_rect, self.content_scroll.scroll_y)
    }

    /// Sets focus cleanly to the target input, blurring any previously focused input.
    fn set_focus(&mut self, focus: FocusedInput) {
        let prev = self.focused_input;
        self.focused_input = focus;
        self.search_input.focused = focus == FocusedInput::Search;
        self.demo_input.focused = focus == FocusedInput::DemoIme;
        if focus != FocusedInput::Search {
            self.search_input.dragging_select = false;
            self.search_input.handle_ime_end();
        }
        if focus != FocusedInput::DemoIme {
            self.demo_input.dragging_select = false;
            self.demo_input.handle_ime_end();
        }
        if prev == FocusedInput::ZonesRename && focus != FocusedInput::ZonesRename {
            let act = self.zones_view.blur_inputs(&mut self.config_store);
            self.handle_zones_action(act);
        }
        if prev == FocusedInput::SettingsField && focus != FocusedInput::SettingsField {
            let acts = self.settings_view.blur_inputs(&mut self.config_store);
            self.handle_settings_actions(acts);
        }
        if prev == FocusedInput::Workshop && focus != FocusedInput::Workshop {
            self.workshop_view.clear_focus();
        }
        if prev == FocusedInput::AiTranslate && focus != FocusedInput::AiTranslate {
            self.ai_translate_view.clear_focus();
        }
        if prev == FocusedInput::AutoWatchAi && focus != FocusedInput::AutoWatchAi {
            self.autowatch_view.clear_focus();
        }
        if prev == FocusedInput::WidgetStudio && focus != FocusedInput::WidgetStudio {
            self.widget_studio_view.clear_focus();
        }
    }

    fn sync_ai_translate_focus(&mut self) {
        if self.active_tab == ConsoleTab::AiTranslate
            && self.ai_translate_view.active_text_input().is_some()
        {
            if self.focused_input != FocusedInput::AiTranslate {
                self.set_focus(FocusedInput::AiTranslate);
            }
        } else if self.focused_input == FocusedInput::AiTranslate {
            self.set_focus(FocusedInput::None);
        }
    }

    fn sync_autowatch_focus(&mut self) {
        if self.active_tab == ConsoleTab::AutoWatchAi
            && self.autowatch_view.active_text_input().is_some()
        {
            if self.focused_input != FocusedInput::AutoWatchAi {
                self.set_focus(FocusedInput::AutoWatchAi);
            }
        } else if self.focused_input == FocusedInput::AutoWatchAi {
            self.set_focus(FocusedInput::None);
        }
    }

    fn sync_widget_studio_focus(&mut self) {
        if self.active_tab == ConsoleTab::WidgetStudio
            && self.widget_studio_view.active_text_input().is_some()
        {
            if self.focused_input != FocusedInput::WidgetStudio {
                self.set_focus(FocusedInput::WidgetStudio);
            }
        } else if self.focused_input == FocusedInput::WidgetStudio {
            self.set_focus(FocusedInput::None);
        }
    }

    fn sync_workshop_focus(&mut self) {
        if self.is_workshop_active() && self.workshop_view.focus_target().is_some() {
            if self.focused_input != FocusedInput::Workshop {
                self.set_focus(FocusedInput::Workshop);
            }
        } else if self.focused_input == FocusedInput::Workshop {
            self.set_focus(FocusedInput::None);
        }
    }

    fn sync_zones_rename_focus(&mut self) {
        if self.zones_view.active_ime_input_mut().is_some() {
            if self.focused_input != FocusedInput::ZonesRename {
                self.set_focus(FocusedInput::ZonesRename);
            }
        } else if self.focused_input != FocusedInput::None {
            self.set_focus(FocusedInput::None);
        }
    }

    fn sync_settings_field_focus(&mut self) {
        if self.settings_view.active_ime_input_mut().is_some() {
            if self.focused_input != FocusedInput::SettingsField {
                self.set_focus(FocusedInput::SettingsField);
            }
        } else if self.focused_input != FocusedInput::None {
            self.set_focus(FocusedInput::None);
        }
    }

    /// Returns `true` while any inertial scroll, switch transition, or toast requires 60Hz ticks.
    pub fn has_active_animations(&self) -> bool {
        let scroll_active = (self.content_scroll.target_y - self.content_scroll.scroll_y).abs()
            >= ScrollView::STOP_EPSILON_PX
            || (self.list_scroll.target_y - self.list_scroll.scroll_y).abs()
                >= ScrollView::STOP_EPSILON_PX;
        let switch_active = self.switches.iter().any(|s| {
            let target = if s.checked { 1.0 } else { 0.0 };
            (target - s.anim_t).abs() >= 0.004
        });
        scroll_active
            || switch_active
            || !self.toasts.is_empty()
            || self.zones_view.has_active_animations()
            || self.storage_view.has_active_animations()
            || self.settings_view.has_active_animations()
            || self.beauty_view.has_active_animations()
            || self.wallpapers_view.has_active_animations()
            || self.workshop_view.has_active_animations()
            || self.cleanup_radar_view.has_active_animations()
            || self.loose_files_view.has_active_animations()
            || self.maintenance_view.has_active_animations()
            || self.ai_translate_view.has_active_animations()
            || self.autowatch_view.has_active_animations()
            || self.widget_studio_view.has_active_animations()
    }

    /// Returns `true` when an input is focused and not actively composing IME pre-edit.
    pub fn needs_caret_blink(&self) -> bool {
        match self.focused_input {
            FocusedInput::Search => self.search_input.focused && !self.search_input.ime_composing,
            FocusedInput::DemoIme => self.demo_input.focused && !self.demo_input.ime_composing,
            FocusedInput::ZonesRename => self.zones_view.needs_caret_blink(),
            FocusedInput::SettingsField => self.settings_view.needs_caret_blink(),
            FocusedInput::Workshop => self.workshop_view.needs_caret_blink(),
            FocusedInput::AiTranslate => self.ai_translate_view.needs_caret_blink(),
            FocusedInput::AutoWatchAi => self.autowatch_view.needs_caret_blink(),
            FocusedInput::WidgetStudio => self.widget_studio_view.needs_caret_blink(),
            FocusedInput::None => false,
        }
    }

    /// Advances all smooth UI animations by `dt_sec`.
    /// Returns `true` if a frame repaint is needed.
    pub fn step_animations(&mut self, dt_sec: f32) -> bool {
        let mut dirty = false;
        if self.content_scroll.step_animation(dt_sec) {
            dirty = true;
        }
        if self.list_scroll.step_animation(dt_sec) {
            dirty = true;
        }
        for sw in &mut self.switches {
            if sw.step(dt_sec) {
                dirty = true;
            }
        }
        if self.toasts.step(dt_sec) {
            dirty = true;
        }
        if self.zones_view.step_animation(dt_sec) {
            dirty = true;
        }
        if self.storage_view.step_animations(dt_sec) {
            dirty = true;
        }
        if self.settings_view.step_animations(dt_sec) {
            dirty = true;
        }
        if self.beauty_view.step_animations(dt_sec) {
            dirty = true;
        }
        if self.wallpapers_view.step_animations(dt_sec) {
            dirty = true;
        }
        if self.workshop_view.step_animations(dt_sec) {
            dirty = true;
        }
        if self.cleanup_radar_view.step_animations(dt_sec) {
            dirty = true;
        }
        if self.loose_files_view.step_animations(dt_sec) {
            dirty = true;
        }
        if self.maintenance_view.step_animations(dt_sec) {
            dirty = true;
        }
        if self.ai_translate_view.step_animations(dt_sec) {
            dirty = true;
        }
        if self.active_tab == ConsoleTab::AiTranslate {
            if let Some(act) = self.ai_translate_view.take_debounced_action() {
                self.handle_ai_translate_action(act);
                dirty = true;
            }
        }
        if self.autowatch_view.step_animations(dt_sec) {
            dirty = true;
        }
        if self.widget_studio_view.step_animations(dt_sec) {
            dirty = true;
        }
        dirty
    }

    /// Steps focused input caret blink timer. Returns `true` only when caret visibility toggles.
    pub fn step_caret_blink(&mut self, dt_sec: f32) -> bool {
        match self.focused_input {
            FocusedInput::Search => self.search_input.step_caret_blink(dt_sec),
            FocusedInput::DemoIme => self.demo_input.step_caret_blink(dt_sec),
            FocusedInput::ZonesRename => self.zones_view.step_caret_blink(dt_sec),
            FocusedInput::SettingsField => self.settings_view.step_caret_blink(dt_sec),
            FocusedInput::Workshop => self.workshop_view.step_caret_blink(dt_sec),
            FocusedInput::AiTranslate => self.ai_translate_view.step_caret_blink(dt_sec),
            FocusedInput::AutoWatchAi => self.autowatch_view.step_caret_blink(dt_sec),
            FocusedInput::WidgetStudio => self.widget_studio_view.step_caret_blink(dt_sec),
            FocusedInput::None => false,
        }
    }

    // -----------------------------------------------------------------------
    // Win32 Non-Client Hit-Testing & Cursor Shape
    // -----------------------------------------------------------------------

    /// Returns Win32 `WM_NCHITTEST` `HT*` code (`HTCLIENT=1`, `HTCAPTION=2`, `HTLEFT=10..17`).
    pub fn hit_test_nc(&self, px: f32, py: f32) -> isize {
        const HTCLIENT: isize = 1;
        const HTCAPTION: isize = 2;

        // Overlays capture all client hits inside the shell.
        if self.modal.open
            || self.skin_dropdown.open
            || (self.active_tab == ConsoleTab::ZonesMap && self.zones_view.has_open_overlay())
            || (self.active_tab == ConsoleTab::Settings && self.settings_view.has_open_overlay())
            || (self.is_my_wallpapers_active() && self.wallpapers_view.has_open_overlay())
            || (self.is_workshop_active() && self.workshop_view.has_open_overlay())
            || (self.active_tab == ConsoleTab::Maintenance
                && self.maintenance_view.has_open_overlay())
            || (self.active_tab == ConsoleTab::AiTranslate
                && self.ai_translate_view.has_open_overlay())
            || (self.active_tab == ConsoleTab::WidgetStudio
                && self.widget_studio_view.has_open_overlay())
        {
            return HTCLIENT;
        }

        // 8-way frameless resize border (disabled automatically when maximized).
        let resize = self.layout.hit_test_resize_border(px, py);
        if resize != ResizeHit::None {
            return resize.to_ht_code();
        }

        // Row 0 titlebar blank area -> native drag, double-click maximize & Aero Snap!
        if self.layout.titlebar_rect.contains(px, py) {
            for btn_rect in self.layout.titlebar_buttons.interactive_rects() {
                if btn_rect.contains(px, py) {
                    return HTCLIENT;
                }
            }
            return HTCAPTION;
        }

        HTCLIENT
    }

    /// Returns the appropriate system cursor shape for client DIP coordinate `(px, py)`.
    pub fn cursor_at(&self, px: f32, py: f32) -> ShellCursor {
        if self.modal.open {
            let (_, cancel, confirm) = self.modal.layout_rects(self.layout.shell_rect);
            if confirm.contains(px, py) || (!self.modal.cancel_label.is_empty() && cancel.contains(px, py)) {
                return ShellCursor::Hand;
            }
            return ShellCursor::Arrow;
        }

        if self.skin_dropdown.open {
            let popup = self.skin_dropdown.popup_rect(self.layout.shell_rect);
            if popup.contains(px, py) || self.skin_dropdown.trigger_rect.contains(px, py) {
                return ShellCursor::Hand;
            }
            return ShellCursor::Arrow;
        }

        // Active drags keep their semantic cursor.
        if self.search_input.dragging_select || self.demo_input.dragging_select {
            return ShellCursor::IBeam;
        }
        if self.active_tab == ConsoleTab::ZonesMap
            && (self.zones_view.has_open_overlay() || self.zones_view.is_dragging())
        {
            return ShellCursor::from(self.zones_cursor);
        }
        if self.active_tab == ConsoleTab::StorageMap && self.storage_view.is_dragging() {
            return ShellCursor::Hand;
        }
        if self.active_tab == ConsoleTab::Settings
            && (self.settings_view.has_open_overlay() || self.settings_view.is_dragging())
        {
            return self.settings_view.cursor_at(px, py);
        }
        if self.active_tab == ConsoleTab::Beauty && self.beauty_view.is_dragging() {
            return self.beauty_view.cursor_at(px, py);
        }
        if self.is_my_wallpapers_active()
            && (self.wallpapers_view.has_open_overlay() || self.wallpapers_view.is_dragging())
        {
            return self.wallpapers_view.cursor_at(px, py);
        }
        if self.is_workshop_active()
            && (self.workshop_view.has_open_overlay() || self.workshop_view.is_dragging())
        {
            return self.workshop_view.cursor_at(px, py);
        }
        if self.active_tab == ConsoleTab::CleanupRadar && self.cleanup_radar_view.is_dragging() {
            return ShellCursor::Hand;
        }
        if self.active_tab == ConsoleTab::LooseFiles && self.loose_files_view.is_dragging() {
            return ShellCursor::Hand;
        }
        if self.active_tab == ConsoleTab::Maintenance
            && (self.maintenance_view.has_open_overlay() || self.maintenance_view.is_dragging())
        {
            return self
                .maintenance_view
                .cursor_at(self.layout.content_rect, px, py);
        }
        if self.active_tab == ConsoleTab::AiTranslate
            && (self.ai_translate_view.has_open_overlay() || self.ai_translate_view.is_dragging())
        {
            return self.ai_translate_view.cursor_at(px, py);
        }
        if self.active_tab == ConsoleTab::AutoWatchAi && self.autowatch_view.is_dragging() {
            return self.autowatch_view.cursor_at(px, py);
        }
        if self.active_tab == ConsoleTab::WidgetStudio
            && (self.widget_studio_view.has_open_overlay() || self.widget_studio_view.is_dragging())
        {
            return self.widget_studio_view.cursor_at(px, py);
        }
        if self.radius_slider.dragging
            || self.opacity_slider.dragging
            || self.content_scroll.dragging_thumb
            || self.list_scroll.dragging_thumb
        {
            return ShellCursor::Hand;
        }

        // Row 0 titlebar chrome buttons
        for r in self.layout.titlebar_buttons.interactive_rects() {
            if r.contains(px, py) {
                return ShellCursor::Hand;
            }
        }

        // Row 1 pill nav & search box
        for pill in &self.layout.pill_tabs {
            if pill.rect.contains(px, py) {
                return ShellCursor::Hand;
            }
        }
        if self.layout.search_rect.contains(px, py) {
            let has_clear =
                !self.search_input.text.is_empty() || !self.search_input.ime_preedit.is_empty();
            if has_clear && self.layout.search_clear_rect.contains(px, py) {
                return ShellCursor::Hand;
            }
            return ShellCursor::IBeam;
        }

        // Row 2 sub-navigation & quick actions
        for sub in &self.layout.subnav_tabs {
            if sub.rect.contains(px, py) {
                return ShellCursor::Hand;
            }
        }
        for act in &self.layout.subnav_actions {
            if act.rect.contains(px, py) {
                return ShellCursor::Hand;
            }
        }

        // Row 3 scrollable workbench
        if self.layout.content_rect.contains(px, py) {
            match self.active_tab {
                ConsoleTab::ZonesMap => return ShellCursor::from(self.zones_cursor),
                ConsoleTab::StorageMap => {
                    return self.storage_view.cursor_at(
                        self.layout.content_rect,
                        &self.desktop_entries,
                        px,
                        py,
                    );
                }
                ConsoleTab::Settings => return self.settings_view.cursor_at(px, py),
                ConsoleTab::Beauty => return self.beauty_view.cursor_at(px, py),
                ConsoleTab::Wallpapers if self.is_my_wallpapers_active() => {
                    return self.wallpapers_view.cursor_at(px, py);
                }
                ConsoleTab::Wallpapers if self.is_workshop_active() => {
                    return self.workshop_view.cursor_at(px, py);
                }
                ConsoleTab::CleanupRadar => {
                    return self
                        .cleanup_radar_view
                        .cursor_at(self.layout.content_rect, px, py);
                }
                ConsoleTab::LooseFiles => {
                    return self
                        .loose_files_view
                        .cursor_at(self.layout.content_rect, px, py);
                }
                ConsoleTab::Maintenance => {
                    return self
                        .maintenance_view
                        .cursor_at(self.layout.content_rect, px, py);
                }
                ConsoleTab::AiTranslate => return self.ai_translate_view.cursor_at(px, py),
                ConsoleTab::AutoWatchAi => return self.autowatch_view.cursor_at(px, py),
                ConsoleTab::WidgetStudio => return self.widget_studio_view.cursor_at(px, py),
                _ => {
                    if self.content_scroll.scrollbar_hovered {
                        return ShellCursor::Hand;
                    }
                    let demo = self.demo_layout();
                    if demo.demo_ime_rect.contains(px, py) {
                        return ShellCursor::IBeam;
                    }
                    if demo.demo_ime_sample_btn.contains(px, py)
                        || demo.demo_ime_clear_btn.contains(px, py)
                        || demo.dropdown_rect.contains(px, py)
                        || demo.theme_pills.iter().any(|r| r.contains(px, py))
                        || demo.switch_rows.iter().any(|r| r.contains(px, py))
                        || demo.slider_rects.iter().any(|r| r.contains(px, py))
                        || demo.demo_buttons.iter().any(|r| r.contains(px, py))
                        || demo.list_viewport.contains(px, py)
                    {
                        return ShellCursor::Hand;
                    }
                }
            }
        }

        ShellCursor::Arrow
    }

    // -----------------------------------------------------------------------
    // Pointer, Wheel, Keyboard & Chinese IME Input Handlers
    // -----------------------------------------------------------------------

    /// Handles `WM_MOUSEMOVE`. Returns `true` if a repaint is required.
    pub fn on_pointer_move(
        &mut self,
        renderer: Option<&mut D2DRenderer>,
        px: f32,
        py: f32,
    ) -> bool {
        self.on_pointer_move_ex(renderer, px, py, false)
    }

    /// Handles `WM_MOUSEMOVE` with modifier state (`alt_held` disables magnetic snap on Tab 0).
    pub fn on_pointer_move_ex(
        &mut self,
        mut renderer: Option<&mut D2DRenderer>,
        px: f32,
        py: f32,
        alt_held: bool,
    ) -> bool {
        self.pointer_x = px;
        self.pointer_y = py;
        self.pointer_inside = true;

        // 1. Active captured drags first
        if self.search_input.dragging_select {
            let rect = self.search_text_rect();
            return self
                .search_input
                .on_pointer_move(renderer.as_deref_mut(), rect, 12.5, px, py);
        }
        if self.demo_input.dragging_select {
            let demo = self.demo_layout();
            return self
                .demo_input
                .on_pointer_move(renderer.as_deref_mut(), demo.demo_ime_rect, 13.0, px, py);
        }
        if self.active_tab == ConsoleTab::ZonesMap && self.zones_view.is_dragging() {
            let (cursor, act) = self
                .zones_view
                .on_pointer_move(px, py, alt_held, &mut self.config_store);
            self.zones_cursor = cursor;
            self.handle_zones_action(act);
            return true;
        }
        if self.active_tab == ConsoleTab::StorageMap && self.storage_view.is_dragging() {
            return self.storage_view.on_pointer_move(
                self.layout.content_rect,
                &self.desktop_entries,
                px,
                py,
            );
        }
        if self.active_tab == ConsoleTab::Settings && self.settings_view.is_dragging() {
            let (dirty, acts) = self
                .settings_view
                .on_pointer_move(px, py, &mut self.config_store);
            self.handle_settings_actions(acts);
            return dirty;
        }
        if self.active_tab == ConsoleTab::Beauty && self.beauty_view.is_dragging() {
            return self.beauty_view.on_pointer_move(px, py);
        }
        if self.is_my_wallpapers_active() && self.wallpapers_view.is_dragging() {
            let (dirty, acts) = self
                .wallpapers_view
                .on_pointer_move(px, py, &mut self.config_store);
            self.handle_wallpapers_actions(acts);
            return dirty;
        }
        if self.is_workshop_active() && self.workshop_view.is_dragging() {
            return self.workshop_view.on_pointer_move(renderer, px, py);
        }
        if self.active_tab == ConsoleTab::CleanupRadar && self.cleanup_radar_view.is_dragging() {
            return self
                .cleanup_radar_view
                .on_pointer_move(self.layout.content_rect, px, py);
        }
        if self.active_tab == ConsoleTab::LooseFiles && self.loose_files_view.is_dragging() {
            return self
                .loose_files_view
                .on_pointer_move(self.layout.content_rect, px, py);
        }
        if self.active_tab == ConsoleTab::Maintenance && self.maintenance_view.is_dragging() {
            return self
                .maintenance_view
                .on_pointer_move(self.layout.content_rect, px, py);
        }
        if self.active_tab == ConsoleTab::AiTranslate && self.ai_translate_view.is_dragging() {
            return self.ai_translate_view.on_pointer_move(px, py);
        }
        if self.active_tab == ConsoleTab::AutoWatchAi && self.autowatch_view.is_dragging() {
            return self.autowatch_view.on_pointer_move(px, py);
        }
        if self.active_tab == ConsoleTab::WidgetStudio && self.widget_studio_view.is_dragging() {
            return self.widget_studio_view.on_pointer_move(px, py);
        }
        if self.content_scroll.dragging_thumb {
            return self
                .content_scroll
                .on_pointer_move(self.layout.content_rect, px, py);
        }
        if self.list_scroll.dragging_thumb {
            let demo = self.demo_layout();
            return self.list_scroll.on_pointer_move(demo.list_viewport, px, py);
        }
        if self.radius_slider.dragging {
            let demo = self.demo_layout();
            return self.radius_slider.on_pointer_move(demo.slider_rects[0], px, py);
        }
        if self.opacity_slider.dragging {
            let demo = self.demo_layout();
            return self
                .opacity_slider
                .on_pointer_move(demo.slider_rects[1], px, py);
        }

        // 2. Top-level Modal overlay
        if self.modal.open {
            return self.modal.on_pointer_move(self.layout.shell_rect, px, py);
        }

        // 3. Top-level Dropdown overlays
        if self.active_tab == ConsoleTab::ZonesMap && self.zones_view.has_open_overlay() {
            let (cursor, act) = self
                .zones_view
                .on_pointer_move(px, py, alt_held, &mut self.config_store);
            self.zones_cursor = cursor;
            self.handle_zones_action(act);
            return true;
        }
        if self.active_tab == ConsoleTab::Settings && self.settings_view.has_open_overlay() {
            let (dirty, acts) = self
                .settings_view
                .on_pointer_move(px, py, &mut self.config_store);
            self.handle_settings_actions(acts);
            return dirty;
        }
        if self.is_my_wallpapers_active() && self.wallpapers_view.has_open_overlay() {
            let (dirty, acts) = self
                .wallpapers_view
                .on_pointer_move(px, py, &mut self.config_store);
            self.handle_wallpapers_actions(acts);
            return dirty;
        }
        if self.is_workshop_active() && self.workshop_view.has_open_overlay() {
            return self.workshop_view.on_pointer_move(renderer, px, py);
        }
        if self.active_tab == ConsoleTab::Maintenance && self.maintenance_view.has_open_overlay() {
            return self
                .maintenance_view
                .on_pointer_move(self.layout.content_rect, px, py);
        }
        if self.active_tab == ConsoleTab::AiTranslate && self.ai_translate_view.has_open_overlay() {
            return self.ai_translate_view.on_pointer_move(px, py);
        }
        if self.active_tab == ConsoleTab::WidgetStudio && self.widget_studio_view.has_open_overlay()
        {
            return self.widget_studio_view.on_pointer_move(px, py);
        }
        let demo = self.demo_layout();
        self.skin_dropdown.trigger_rect = demo.dropdown_rect;
        if self.skin_dropdown.open {
            return self
                .skin_dropdown
                .on_pointer_move(self.layout.shell_rect, px, py);
        }

        // 4. Regular shell & workbench hover tracking
        let mut dirty = false;

        let next_tb = TitlebarBtn::ALL
            .into_iter()
            .zip(self.layout.titlebar_buttons.interactive_rects())
            .find(|(_, r)| r.contains(px, py))
            .map(|(b, _)| b);
        if next_tb != self.hovered_titlebar_btn {
            self.hovered_titlebar_btn = next_tb;
            dirty = true;
        }

        let next_pill = self
            .layout
            .pill_tabs
            .iter()
            .position(|p| p.rect.contains(px, py));
        if next_pill != self.hovered_pill_tab {
            self.hovered_pill_tab = next_pill;
            dirty = true;
        }

        let next_search = self.layout.search_rect.contains(px, py);
        let has_clear =
            !self.search_input.text.is_empty() || !self.search_input.ime_preedit.is_empty();
        let next_search_clear = has_clear && self.layout.search_clear_rect.contains(px, py);
        if next_search != self.hovered_search || next_search_clear != self.hovered_search_clear {
            self.hovered_search = next_search;
            self.hovered_search_clear = next_search_clear;
            dirty = true;
        }

        let next_subtab = self
            .layout
            .subnav_tabs
            .iter()
            .position(|s| s.rect.contains(px, py));
        if next_subtab != self.hovered_subtab {
            self.hovered_subtab = next_subtab;
            dirty = true;
        }

        let next_qa = self
            .layout
            .subnav_actions
            .iter()
            .position(|a| a.rect.contains(px, py));
        if next_qa != self.hovered_quick_action {
            self.hovered_quick_action = next_qa;
            dirty = true;
        }

        let in_content = self.layout.content_rect.contains(px, py);
        match self.active_tab {
            ConsoleTab::ZonesMap => {
                if in_content {
                    let (cursor, act) = self
                        .zones_view
                        .on_pointer_move(px, py, alt_held, &mut self.config_store);
                    self.zones_cursor = cursor;
                    self.handle_zones_action(act);
                    dirty = true;
                } else {
                    self.zones_cursor = ZonesCursor::Arrow;
                    if self.zones_view.on_mouse_leave() {
                        dirty = true;
                    }
                }
                return dirty;
            }
            ConsoleTab::StorageMap => {
                if in_content {
                    if self.storage_view.on_pointer_move(
                        self.layout.content_rect,
                        &self.desktop_entries,
                        px,
                        py,
                    ) {
                        dirty = true;
                    }
                } else if self.storage_view.on_mouse_leave() {
                    dirty = true;
                }
                return dirty;
            }
            ConsoleTab::Settings => {
                if in_content {
                    let (sd, acts) = self
                        .settings_view
                        .on_pointer_move(px, py, &mut self.config_store);
                    self.handle_settings_actions(acts);
                    if sd {
                        dirty = true;
                    }
                } else if self.settings_view.on_mouse_leave() {
                    dirty = true;
                }
                return dirty;
            }
            ConsoleTab::Beauty => {
                if in_content {
                    if self.beauty_view.on_pointer_move(px, py) {
                        dirty = true;
                    }
                } else if self.beauty_view.on_mouse_leave() {
                    dirty = true;
                }
                return dirty;
            }
            ConsoleTab::Wallpapers if self.is_my_wallpapers_active() => {
                if in_content {
                    let (wd, acts) = self
                        .wallpapers_view
                        .on_pointer_move(px, py, &mut self.config_store);
                    self.handle_wallpapers_actions(acts);
                    if wd {
                        dirty = true;
                    }
                } else if self.wallpapers_view.on_mouse_leave() {
                    dirty = true;
                }
                return dirty;
            }
            ConsoleTab::Wallpapers if self.is_workshop_active() => {
                if in_content {
                    if self.workshop_view.on_pointer_move(renderer, px, py) {
                        dirty = true;
                    }
                } else if self.workshop_view.on_mouse_leave() {
                    dirty = true;
                }
                return dirty;
            }
            ConsoleTab::CleanupRadar => {
                if in_content {
                    if self
                        .cleanup_radar_view
                        .on_pointer_move(self.layout.content_rect, px, py)
                    {
                        dirty = true;
                    }
                } else if self.cleanup_radar_view.on_mouse_leave() {
                    dirty = true;
                }
                return dirty;
            }
            ConsoleTab::LooseFiles => {
                if in_content {
                    if self
                        .loose_files_view
                        .on_pointer_move(self.layout.content_rect, px, py)
                    {
                        dirty = true;
                    }
                } else if self.loose_files_view.on_mouse_leave() {
                    dirty = true;
                }
                return dirty;
            }
            ConsoleTab::Maintenance => {
                if in_content {
                    if self
                        .maintenance_view
                        .on_pointer_move(self.layout.content_rect, px, py)
                    {
                        dirty = true;
                    }
                } else if self.maintenance_view.on_mouse_leave() {
                    dirty = true;
                }
                return dirty;
            }
            ConsoleTab::AiTranslate => {
                if in_content {
                    if self.ai_translate_view.on_pointer_move(px, py) {
                        dirty = true;
                    }
                } else if self.ai_translate_view.on_mouse_leave() {
                    dirty = true;
                }
                return dirty;
            }
            ConsoleTab::AutoWatchAi => {
                if in_content {
                    if self.autowatch_view.on_pointer_move(px, py) {
                        dirty = true;
                    }
                } else if self.autowatch_view.on_mouse_leave() {
                    dirty = true;
                }
                return dirty;
            }
            ConsoleTab::WidgetStudio => {
                if in_content {
                    if self.widget_studio_view.on_pointer_move(px, py) {
                        dirty = true;
                    }
                } else if self.widget_studio_view.on_mouse_leave() {
                    dirty = true;
                }
                return dirty;
            }
            _ => {}
        }

        if self
            .content_scroll
            .on_pointer_move(self.layout.content_rect, px, py)
        {
            dirty = true;
        }
        if self.list_scroll.on_pointer_move(
            demo.list_viewport,
            if in_content { px } else { -1.0 },
            if in_content { py } else { -1.0 },
        ) {
            dirty = true;
        }
        if self.skin_dropdown.on_pointer_move(
            self.layout.shell_rect,
            if in_content { px } else { -1.0 },
            if in_content { py } else { -1.0 },
        ) {
            dirty = true;
        }
        if self.radius_slider.on_pointer_move(
            demo.slider_rects[0],
            if in_content { px } else { -1.0 },
            if in_content { py } else { -1.0 },
        ) {
            dirty = true;
        }
        if self.opacity_slider.on_pointer_move(
            demo.slider_rects[1],
            if in_content { px } else { -1.0 },
            if in_content { py } else { -1.0 },
        ) {
            dirty = true;
        }

        let next_theme_pill = if in_content {
            demo.theme_pills.iter().position(|r| r.contains(px, py))
        } else {
            None
        };
        let next_sw = if in_content {
            demo.switch_rows.iter().position(|r| r.contains(px, py))
        } else {
            None
        };
        let next_demo_btn = if in_content {
            demo.demo_buttons.iter().position(|r| r.contains(px, py))
        } else {
            None
        };
        let next_demo_ime = in_content && demo.demo_ime_rect.contains(px, py);
        let next_demo_sample = in_content && demo.demo_ime_sample_btn.contains(px, py);
        let next_demo_clear = in_content && demo.demo_ime_clear_btn.contains(px, py);

        let next_list_row = if in_content && demo.list_viewport.contains(px, py) {
            let local_y = py - demo.list_viewport.y + self.list_scroll.scroll_y;
            if local_y >= 0.0 {
                let vis_idx = (local_y / LIST_ROW_H).floor() as usize;
                if vis_idx < self.filtered_indices.len() {
                    Some(vis_idx)
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };

        if next_theme_pill != self.hovered_theme_pill
            || next_sw != self.hovered_switch
            || next_demo_btn != self.hovered_demo_btn
            || next_demo_ime != self.hovered_demo_ime
            || next_demo_sample != self.hovered_demo_ime_sample
            || next_demo_clear != self.hovered_demo_ime_clear
            || next_list_row != self.hovered_list_row
        {
            self.hovered_theme_pill = next_theme_pill;
            self.hovered_switch = next_sw;
            self.hovered_demo_btn = next_demo_btn;
            self.hovered_demo_ime = next_demo_ime;
            self.hovered_demo_ime_sample = next_demo_sample;
            self.hovered_demo_ime_clear = next_demo_clear;
            self.hovered_list_row = next_list_row;
            dirty = true;
        }

        dirty
    }

    /// Handles `WM_MOUSELEAVE` to clear all hover highlights cleanly.
    pub fn on_mouse_leave(&mut self) -> bool {
        if !self.pointer_inside {
            return false;
        }
        self.pointer_inside = false;
        self.hovered_titlebar_btn = None;
        self.hovered_pill_tab = None;
        self.hovered_search = false;
        self.hovered_search_clear = false;
        self.hovered_subtab = None;
        self.hovered_quick_action = None;
        self.hovered_theme_pill = None;
        self.hovered_switch = None;
        self.hovered_demo_btn = None;
        self.hovered_demo_ime = false;
        self.hovered_demo_ime_sample = false;
        self.hovered_demo_ime_clear = false;
        self.hovered_list_row = None;
        self.content_scroll.scrollbar_hovered = self.content_scroll.dragging_thumb;
        self.list_scroll.scrollbar_hovered = self.list_scroll.dragging_thumb;
        self.skin_dropdown.trigger_hovered = false;
        self.radius_slider.hovered = self.radius_slider.dragging;
        self.opacity_slider.hovered = self.opacity_slider.dragging;
        self.modal.hovered_confirm = false;
        self.modal.hovered_cancel = false;
        let _ = self.zones_view.on_mouse_leave();
        let _ = self.storage_view.on_mouse_leave();
        let _ = self.settings_view.on_mouse_leave();
        let _ = self.beauty_view.on_mouse_leave();
        let _ = self.wallpapers_view.on_mouse_leave();
        let _ = self.workshop_view.on_mouse_leave();
        let _ = self.cleanup_radar_view.on_mouse_leave();
        let _ = self.loose_files_view.on_mouse_leave();
        let _ = self.maintenance_view.on_mouse_leave();
        let _ = self.ai_translate_view.on_mouse_leave();
        let _ = self.autowatch_view.on_mouse_leave();
        let _ = self.widget_studio_view.on_mouse_leave();
        self.zones_cursor = ZonesCursor::Arrow;
        true
    }

    /// Handles `WM_LBUTTONDOWN`. Returns `(needs_repaint, host_command)`.
    pub fn on_pointer_down(
        &mut self,
        renderer: Option<&mut D2DRenderer>,
        px: f32,
        py: f32,
        shift: bool,
    ) -> (bool, ShellCommand) {
        self.on_pointer_down_ex(renderer, px, py, shift, false, false)
    }

    /// Handles `WM_LBUTTONDOWN` / `WM_LBUTTONDBLCLK` with modifier & double-click context.
    pub fn on_pointer_down_ex(
        &mut self,
        mut renderer: Option<&mut D2DRenderer>,
        px: f32,
        py: f32,
        shift: bool,
        alt_held: bool,
        double_click: bool,
    ) -> (bool, ShellCommand) {
        self.pointer_x = px;
        self.pointer_y = py;
        self.pressed = None;

        // 1. Top-most Modal captures all clicks
        if self.modal.open {
            let action = self.modal.on_pointer_down(self.layout.shell_rect, px, py);
            return self.handle_modal_action(action);
        }

        // 2. Open Dropdown overlays capture all clicks (option pick or dismiss)
        if self.active_tab == ConsoleTab::ZonesMap && self.zones_view.has_open_overlay() {
            let act = self.zones_view.on_pointer_down(
                px,
                py,
                alt_held,
                double_click,
                &mut self.config_store,
                &self.desktop_entries,
            );
            self.sync_zones_rename_focus();
            self.handle_zones_action(act);
            return (true, ShellCommand::None);
        }
        if self.active_tab == ConsoleTab::Settings && self.settings_view.has_open_overlay() {
            let (dirty, acts) = self.settings_view.on_pointer_down(
                px,
                py,
                &mut self.config_store,
                &self.desktop_entries,
            );
            self.sync_settings_field_focus();
            self.handle_settings_actions(acts);
            return (dirty, ShellCommand::None);
        }
        if self.is_my_wallpapers_active() && self.wallpapers_view.has_open_overlay() {
            let (dirty, acts) = self
                .wallpapers_view
                .on_pointer_down(px, py, &mut self.config_store);
            self.handle_wallpapers_actions(acts);
            return (dirty, ShellCommand::None);
        }
        if self.is_workshop_active() && self.workshop_view.has_open_overlay() {
            let (dirty, acts) = self
                .workshop_view
                .on_pointer_down(renderer, px, py, shift);
            self.sync_workshop_focus();
            self.handle_workshop_actions(self.owner_hwnd, acts);
            return (dirty, ShellCommand::None);
        }
        if self.active_tab == ConsoleTab::Maintenance && self.maintenance_view.has_open_overlay() {
            let (dirty, action) = self
                .maintenance_view
                .on_pointer_down(self.layout.content_rect, px, py);
            if let Some(act) = action {
                self.handle_maintenance_action(act);
            }
            return (dirty, ShellCommand::None);
        }
        if self.active_tab == ConsoleTab::AiTranslate && self.ai_translate_view.has_open_overlay() {
            let (dirty, acts) = self.ai_translate_view.on_pointer_down(px, py, shift);
            self.sync_ai_translate_focus();
            self.handle_ai_translate_actions(acts);
            return (dirty, ShellCommand::None);
        }
        if self.active_tab == ConsoleTab::WidgetStudio && self.widget_studio_view.has_open_overlay()
        {
            let (dirty, acts) = self.widget_studio_view.on_pointer_down(px, py, shift);
            self.sync_widget_studio_focus();
            self.handle_widget_studio_actions(self.owner_hwnd, acts);
            return (dirty, ShellCommand::None);
        }
        let demo = self.demo_layout();
        self.skin_dropdown.trigger_rect = demo.dropdown_rect;
        if self.skin_dropdown.open {
            let ev = self
                .skin_dropdown
                .on_pointer_down(self.layout.shell_rect, px, py);
            self.handle_dropdown_event(ev);
            return (true, ShellCommand::None);
        }

        // 3. Row 0 Titlebar 6 chrome buttons
        for (btn, rect) in TitlebarBtn::ALL
            .into_iter()
            .zip(self.layout.titlebar_buttons.interactive_rects())
        {
            if rect.contains(px, py) {
                self.set_focus(FocusedInput::None);
                self.pressed = Some(PressedTarget::Titlebar(btn));
                let cmd = self.activate_titlebar_button(btn);
                return (true, cmd);
            }
        }

        // 4. Row 1 Top 7 pill navigation tabs
        if let Some(group) = self
            .layout
            .pill_tabs
            .iter()
            .find(|p| p.rect.contains(px, py))
            .map(|p| p.group)
        {
            self.set_focus(FocusedInput::None);
            self.select_nav_group(group);
            return (true, ShellCommand::None);
        }

        // 5. Row 1 Right 210×38 search box
        if self.layout.search_rect.contains(px, py) {
            let has_clear =
                !self.search_input.text.is_empty() || !self.search_input.ime_preedit.is_empty();
            if has_clear && self.layout.search_clear_rect.contains(px, py) {
                self.search_input.clear();
                self.sync_search_filter();
                self.set_focus(FocusedInput::Search);
                return (true, ShellCommand::None);
            }
            self.set_focus(FocusedInput::Search);
            let text_rect = self.search_text_rect();
            self.search_input.on_pointer_down(
                renderer.as_deref_mut(),
                text_rect,
                12.5,
                px,
                py,
                shift,
            );
            return (true, ShellCommand::None);
        }

        // 6. Row 2 Contextual sub-navigation tabs & quick actions
        if let Some(tab) = self
            .layout
            .subnav_tabs
            .iter()
            .find(|s| s.rect.contains(px, py))
            .map(|s| s.tab)
        {
            self.set_focus(FocusedInput::None);
            self.select_tab(tab);
            return (true, ShellCommand::None);
        }
        if let Some((i, action, label)) = self
            .layout
            .subnav_actions
            .iter()
            .enumerate()
            .find(|(_, a)| a.rect.contains(px, py))
            .map(|(i, a)| (i, a.action, a.label))
        {
            self.set_focus(FocusedInput::None);
            self.pressed = Some(PressedTarget::QuickAction(i));
            self.activate_quick_action(action, label);
            return (true, ShellCommand::None);
        }

        // 7. Row 3 Scrollable workbench content
        if self.layout.content_rect.contains(px, py) {
            if self.active_tab == ConsoleTab::ZonesMap {
                let act = self.zones_view.on_pointer_down(
                    px,
                    py,
                    alt_held,
                    double_click,
                    &mut self.config_store,
                    &self.desktop_entries,
                );
                self.sync_zones_rename_focus();
                self.handle_zones_action(act);
                return (true, ShellCommand::None);
            }
            if self.active_tab == ConsoleTab::StorageMap {
                self.set_focus(FocusedInput::None);
                let (dirty, act) = self.storage_view.on_pointer_down(
                    self.layout.content_rect,
                    &self.desktop_entries,
                    px,
                    py,
                );
                self.handle_storage_action(act);
                return (dirty, ShellCommand::None);
            }
            if self.active_tab == ConsoleTab::Settings {
                let (dirty, acts) = self.settings_view.on_pointer_down(
                    px,
                    py,
                    &mut self.config_store,
                    &self.desktop_entries,
                );
                self.sync_settings_field_focus();
                self.handle_settings_actions(acts);
                return (dirty, ShellCommand::None);
            }
            if self.active_tab == ConsoleTab::Beauty {
                let had_focus = self.focused_input != FocusedInput::None;
                self.set_focus(FocusedInput::None);
                let (dirty, actions) = self
                    .beauty_view
                    .on_pointer_down(px, py, &mut self.config_store);
                self.handle_beauty_actions(actions);
                return (dirty || had_focus, ShellCommand::None);
            }
            if self.is_my_wallpapers_active() {
                let had_focus = self.focused_input != FocusedInput::None;
                self.set_focus(FocusedInput::None);
                let (dirty, actions) = self
                    .wallpapers_view
                    .on_pointer_down(px, py, &mut self.config_store);
                self.handle_wallpapers_actions(actions);
                return (dirty || had_focus, ShellCommand::None);
            }
            if self.is_workshop_active() {
                let had_non_ws_focus = self.focused_input != FocusedInput::None
                    && self.focused_input != FocusedInput::Workshop;
                let (dirty, actions) = self
                    .workshop_view
                    .on_pointer_down(renderer, px, py, shift);
                if self.workshop_view.focus_target().is_some() {
                    self.sync_workshop_focus();
                } else if self.focused_input != FocusedInput::None {
                    self.set_focus(FocusedInput::None);
                }
                self.handle_workshop_actions(self.owner_hwnd, actions);
                return (dirty || had_non_ws_focus, ShellCommand::None);
            }
            if self.active_tab == ConsoleTab::CleanupRadar {
                let had_focus = self.focused_input != FocusedInput::None;
                self.set_focus(FocusedInput::None);
                let (dirty, action) = self
                    .cleanup_radar_view
                    .on_pointer_down(self.layout.content_rect, px, py);
                if let Some(act) = action {
                    self.handle_cleanup_action(act);
                }
                return (dirty || had_focus, ShellCommand::None);
            }
            if self.active_tab == ConsoleTab::LooseFiles {
                let had_focus = self.focused_input != FocusedInput::None;
                self.set_focus(FocusedInput::None);
                let (dirty, action) = self
                    .loose_files_view
                    .on_pointer_down(self.layout.content_rect, px, py);
                if let Some(act) = action {
                    self.handle_cleanup_action(act);
                }
                return (dirty || had_focus, ShellCommand::None);
            }
            if self.active_tab == ConsoleTab::Maintenance {
                let had_focus = self.focused_input != FocusedInput::None;
                self.set_focus(FocusedInput::None);
                let prev_sub = self.maintenance_view.active_sub_tab();
                let (dirty, action) = self
                    .maintenance_view
                    .on_pointer_down(self.layout.content_rect, px, py);
                let next_sub = self.maintenance_view.active_sub_tab();
                if next_sub != prev_sub {
                    self.ensure_maint_sub_tab_scanned(next_sub);
                }
                if let Some(act) = action {
                    self.handle_maintenance_action(act);
                }
                return (dirty || had_focus, ShellCommand::None);
            }
            if self.active_tab == ConsoleTab::AiTranslate {
                let had_other_focus = self.focused_input != FocusedInput::None
                    && self.focused_input != FocusedInput::AiTranslate;
                let (dirty, acts) = self.ai_translate_view.on_pointer_down(px, py, shift);
                if self.ai_translate_view.active_text_input().is_some() {
                    self.sync_ai_translate_focus();
                } else if self.focused_input != FocusedInput::None {
                    self.set_focus(FocusedInput::None);
                }
                self.handle_ai_translate_actions(acts);
                return (dirty || had_other_focus, ShellCommand::None);
            }
            if self.active_tab == ConsoleTab::AutoWatchAi {
                let had_other_focus = self.focused_input != FocusedInput::None
                    && self.focused_input != FocusedInput::AutoWatchAi;
                let (dirty, acts) = self.autowatch_view.on_pointer_down(px, py, shift);
                if self.autowatch_view.active_text_input().is_some() {
                    self.sync_autowatch_focus();
                } else if self.focused_input != FocusedInput::None {
                    self.set_focus(FocusedInput::None);
                }
                self.handle_autowatch_actions(acts);
                return (dirty || had_other_focus, ShellCommand::None);
            }
            if self.active_tab == ConsoleTab::WidgetStudio {
                let had_other_focus = self.focused_input != FocusedInput::None
                    && self.focused_input != FocusedInput::WidgetStudio;
                let (dirty, acts) = self.widget_studio_view.on_pointer_down(px, py, shift);
                if self.widget_studio_view.active_text_input().is_some() {
                    self.sync_widget_studio_focus();
                } else if self.focused_input != FocusedInput::None {
                    self.set_focus(FocusedInput::None);
                }
                self.handle_widget_studio_actions(self.owner_hwnd, acts);
                return (dirty || had_other_focus, ShellCommand::None);
            }

            // Outer scrollbar grab
            if self
                .content_scroll
                .on_pointer_down(self.layout.content_rect, px, py)
            {
                self.set_focus(FocusedInput::None);
                return (true, ShellCommand::None);
            }

            // Card A: 3 direct theme pills
            const THEMES: [ThemeMode; 3] =
                [ThemeMode::LumeDark, ThemeMode::LumeGlass, ThemeMode::LumeLight];
            for (i, &r) in demo.theme_pills.iter().enumerate() {
                if r.contains(px, py) {
                    self.set_focus(FocusedInput::None);
                    self.pressed = Some(PressedTarget::ThemePill(i));
                    self.set_theme(THEMES[i]);
                    return (true, ShellCommand::None);
                }
            }

            // Card B: 3 LumeSwitch rows
            const SWITCH_NAMES: [&str; 3] = [
                "液态玻璃折射高光",
                "惯性平滑滚动",
                "后台守护自动入区",
            ];
            for (i, &r) in demo.switch_rows.iter().enumerate() {
                if r.contains(px, py) {
                    self.set_focus(FocusedInput::None);
                    let on = self.switches[i].toggle();
                    self.set_status(format!(
                        "开关「{}」已{}",
                        SWITCH_NAMES[i],
                        if on { "开启" } else { "关闭" }
                    ));
                    return (true, ShellCommand::None);
                }
            }

            // Card B: Dropdown trigger
            if demo.dropdown_rect.contains(px, py) {
                self.set_focus(FocusedInput::None);
                let ev = self
                    .skin_dropdown
                    .on_pointer_down(self.layout.shell_rect, px, py);
                self.handle_dropdown_event(ev);
                return (true, ShellCommand::None);
            }

            // Card B: 2 LumeSliders
            if self.radius_slider.on_pointer_down(demo.slider_rects[0], px, py) {
                self.set_focus(FocusedInput::None);
                self.set_status(format!("预览圆角调整为 {:.0} px", self.radius_slider.value));
                return (true, ShellCommand::None);
            }
            if self
                .opacity_slider
                .on_pointer_down(demo.slider_rects[1], px, py)
            {
                self.set_focus(FocusedInput::None);
                self.set_status(format!("预览透明度调整为 {:.0}%", self.opacity_slider.value));
                return (true, ShellCommand::None);
            }

            // Card B: 5 Semantic LumeButtons
            for (i, &r) in demo.demo_buttons.iter().enumerate() {
                if r.contains(px, py) {
                    self.set_focus(FocusedInput::None);
                    self.pressed = Some(PressedTarget::DemoButton(i));
                    self.activate_demo_button(i);
                    return (true, ShellCommand::None);
                }
            }

            // Card C: Standalone Native Chinese IME input + quick buttons
            if demo.demo_ime_rect.contains(px, py) {
                self.set_focus(FocusedInput::DemoIme);
                self.demo_input.on_pointer_down(
                    renderer.as_deref_mut(),
                    demo.demo_ime_rect,
                    13.0,
                    px,
                    py,
                    shift,
                );
                return (true, ShellCommand::None);
            }
            if demo.demo_ime_sample_btn.contains(px, py) {
                self.pressed = Some(PressedTarget::DemoImeSample);
                self.demo_input
                    .set_text("DeskPilot 纯 Rust 液态玻璃控制台 · 原生中文输入法零卡顿体验");
                self.set_focus(FocusedInput::DemoIme);
                self.set_status("已填入中文 IME 验收示例文本（可拖拽选区或 Ctrl+A/C/Z 测试）");
                return (true, ShellCommand::None);
            }
            if demo.demo_ime_clear_btn.contains(px, py) {
                self.pressed = Some(PressedTarget::DemoImeClear);
                self.demo_input.clear();
                self.set_focus(FocusedInput::DemoIme);
                self.set_status("已清空 IME 演示输入框（支持 Ctrl+Z 撤销恢复）");
                return (true, ShellCommand::None);
            }

            // Card D: 10,000-item VirtualList inner scrollbar or row selection
            if demo.list_viewport.contains(px, py) {
                self.set_focus(FocusedInput::None);
                if self.list_scroll.on_pointer_down(demo.list_viewport, px, py) {
                    return (true, ShellCommand::None);
                }
                let local_y = py - demo.list_viewport.y + self.list_scroll.scroll_y;
                if local_y >= 0.0 {
                    let vis_idx = (local_y / LIST_ROW_H).floor() as usize;
                    if let Some(&item_idx) = self.filtered_indices.get(vis_idx) {
                        self.selected_list_item = Some(item_idx);
                        let item = &self.demo_items[item_idx];
                        self.set_status(format!(
                            "已选中虚拟列表条目 [{}] {}",
                            item.category, item.title
                        ));
                        return (true, ShellCommand::None);
                    }
                }
            }
        }

        // Clicking any blank surface blurs active text inputs.
        let had_focus = self.focused_input != FocusedInput::None;
        if had_focus {
            self.set_focus(FocusedInput::None);
        }
        (had_focus, ShellCommand::None)
    }

    /// Handles `WM_LBUTTONUP`. Returns `true` if visual state changed.
    pub fn on_pointer_up(&mut self) -> bool {
        let mut dirty = self.pressed.take().is_some();
        if self.search_input.dragging_select {
            self.search_input.on_pointer_up();
            dirty = true;
        }
        if self.demo_input.dragging_select {
            self.demo_input.on_pointer_up();
            dirty = true;
        }
        if self.content_scroll.dragging_thumb {
            self.content_scroll.on_pointer_up();
            dirty = true;
        }
        if self.list_scroll.dragging_thumb {
            self.list_scroll.on_pointer_up();
            dirty = true;
        }
        if self.radius_slider.on_pointer_up() {
            self.set_status(format!("预览圆角已设为 {:.0} px", self.radius_slider.value));
            dirty = true;
        }
        if self.opacity_slider.on_pointer_up() {
            self.set_status(format!(
                "预览透明度已设为 {:.0}%",
                self.opacity_slider.value
            ));
            dirty = true;
        }
        if self.active_tab == ConsoleTab::ZonesMap || self.zones_view.is_dragging() {
            let was_dragging = self.zones_view.is_dragging();
            let act = self.zones_view.on_pointer_up(
                self.pointer_x,
                self.pointer_y,
                &mut self.config_store,
            );
            if act != ZonesAction::None || was_dragging {
                self.handle_zones_action(act);
                dirty = true;
            }
        }
        if self.active_tab == ConsoleTab::StorageMap || self.storage_view.is_dragging() {
            if self.storage_view.on_pointer_up() {
                dirty = true;
            }
        }
        if self.active_tab == ConsoleTab::Settings || self.settings_view.is_dragging() {
            let (sd, acts) = self.settings_view.on_pointer_up(&mut self.config_store);
            if !acts.is_empty() {
                self.handle_settings_actions(acts);
                dirty = true;
            }
            if sd {
                dirty = true;
            }
        }
        if self.active_tab == ConsoleTab::Beauty || self.beauty_view.is_dragging() {
            if self.beauty_view.on_pointer_up() {
                dirty = true;
            }
        }
        if self.is_my_wallpapers_active() || self.wallpapers_view.is_dragging() {
            let (wd, acts) = self.wallpapers_view.on_pointer_up(&mut self.config_store);
            if !acts.is_empty() {
                self.handle_wallpapers_actions(acts);
                dirty = true;
            }
            if wd {
                dirty = true;
            }
        }
        if self.is_workshop_active() || self.workshop_view.is_dragging() {
            if self.workshop_view.on_pointer_up() {
                dirty = true;
            }
        }
        if self.active_tab == ConsoleTab::CleanupRadar || self.cleanup_radar_view.is_dragging() {
            if self.cleanup_radar_view.on_pointer_up() {
                dirty = true;
            }
        }
        if self.active_tab == ConsoleTab::LooseFiles || self.loose_files_view.is_dragging() {
            if self.loose_files_view.on_pointer_up() {
                dirty = true;
            }
        }
        if self.active_tab == ConsoleTab::Maintenance || self.maintenance_view.is_dragging() {
            if self.maintenance_view.on_pointer_up() {
                dirty = true;
            }
        }
        if self.active_tab == ConsoleTab::AiTranslate || self.ai_translate_view.is_dragging() {
            if self.ai_translate_view.on_pointer_up() {
                dirty = true;
            }
        }
        if self.active_tab == ConsoleTab::AutoWatchAi || self.autowatch_view.is_dragging() {
            if self.autowatch_view.on_pointer_up() {
                dirty = true;
            }
        }
        if self.active_tab == ConsoleTab::WidgetStudio || self.widget_studio_view.is_dragging() {
            if self.widget_studio_view.on_pointer_up() {
                dirty = true;
            }
        }
        dirty
    }

    /// Handles `WM_MOUSEWHEEL` (`delta_lines > 0` scrolls up, `< 0` scrolls down).
    pub fn on_wheel(&mut self, delta_lines: f32, px: f32, py: f32) -> bool {
        if self.modal.open || self.skin_dropdown.open {
            return false;
        }
        if self.is_my_wallpapers_active() && self.wallpapers_view.has_open_overlay() {
            return self
                .wallpapers_view
                .on_wheel(self.layout.window_rect, delta_lines, px, py);
        }
        if self.is_workshop_active() && self.workshop_view.has_open_overlay() {
            return self
                .workshop_view
                .on_wheel(self.layout.window_rect, delta_lines, px, py);
        }
        if self.active_tab == ConsoleTab::Maintenance && self.maintenance_view.has_open_overlay() {
            return self
                .maintenance_view
                .on_wheel(self.layout.content_rect, delta_lines, px, py);
        }
        if self.active_tab == ConsoleTab::AiTranslate && self.ai_translate_view.has_open_overlay() {
            return self.ai_translate_view.on_wheel(delta_lines, px, py);
        }
        if self.active_tab == ConsoleTab::WidgetStudio && self.widget_studio_view.has_open_overlay()
        {
            return false;
        }
        if !self.layout.content_rect.contains(px, py) {
            return false;
        }
        if self.active_tab == ConsoleTab::ZonesMap {
            if self.zones_view.has_open_overlay() {
                return false;
            }
            let act = self.zones_view.on_wheel(
                px,
                py,
                delta_lines,
                false,
                &mut self.config_store,
            );
            let acted = act != ZonesAction::None;
            self.handle_zones_action(act);
            return acted || self.zones_view.has_active_animations();
        }
        if self.active_tab == ConsoleTab::StorageMap {
            return self
                .storage_view
                .on_wheel(self.layout.content_rect, delta_lines, px, py);
        }
        if self.active_tab == ConsoleTab::Settings {
            return self
                .settings_view
                .on_wheel(self.layout.content_rect, delta_lines, px, py);
        }
        if self.active_tab == ConsoleTab::Beauty {
            return self
                .beauty_view
                .on_wheel(self.layout.content_rect, delta_lines, px, py);
        }
        if self.is_my_wallpapers_active() {
            return self
                .wallpapers_view
                .on_wheel(self.layout.content_rect, delta_lines, px, py);
        }
        if self.is_workshop_active() {
            return self
                .workshop_view
                .on_wheel(self.layout.content_rect, delta_lines, px, py);
        }
        if self.active_tab == ConsoleTab::CleanupRadar {
            return self
                .cleanup_radar_view
                .on_wheel(self.layout.content_rect, delta_lines, px, py);
        }
        if self.active_tab == ConsoleTab::LooseFiles {
            return self
                .loose_files_view
                .on_wheel(self.layout.content_rect, delta_lines, px, py);
        }
        if self.active_tab == ConsoleTab::Maintenance {
            return self
                .maintenance_view
                .on_wheel(self.layout.content_rect, delta_lines, px, py);
        }
        if self.active_tab == ConsoleTab::AiTranslate {
            return self.ai_translate_view.on_wheel(delta_lines, px, py);
        }
        if self.active_tab == ConsoleTab::AutoWatchAi {
            return self.autowatch_view.on_wheel(delta_lines, px, py);
        }
        if self.active_tab == ConsoleTab::WidgetStudio {
            return self.widget_studio_view.on_wheel(delta_lines, px, py);
        }
        let demo = self.demo_layout();
        // Nested scroll ergonomics: wheel over the 10,000-item VirtualList scrolls the list first,
        // chaining smoothly to the outer ScrollView only when hitting the list top/bottom edge.
        if demo.list_viewport.contains(px, py) && self.list_scroll.is_scrollable() {
            let at_top = self.list_scroll.target_y <= 0.5 && delta_lines > 0.0;
            let at_bottom =
                self.list_scroll.target_y >= self.list_scroll.max_scroll() - 0.5 && delta_lines < 0.0;
            if !at_top && !at_bottom {
                self.list_scroll.on_wheel(delta_lines);
                return true;
            }
        }
        if self.content_scroll.is_scrollable() {
            self.content_scroll.on_wheel(delta_lines);
            return true;
        }
        false
    }

    /// Handles `WM_KEYDOWN`. Returns `(needs_repaint, host_command)`.
    pub fn on_key_down(&mut self, vk: u16, ctrl: bool, shift: bool, hwnd: HWND) -> (bool, ShellCommand) {
        if self.modal.open {
            let action = self.modal.on_key_down(vk);
            return self.handle_modal_action(action);
        }
        if self.skin_dropdown.open {
            let ev = self.skin_dropdown.on_key_down(vk);
            self.handle_dropdown_event(ev);
            return (true, ShellCommand::None);
        }
        if self.is_workshop_active()
            && (self.workshop_view.has_open_overlay() || self.focused_input == FocusedInput::Workshop)
        {
            let (handled, actions) = self.workshop_view.on_key_down(vk, ctrl, shift, hwnd);
            self.sync_workshop_focus();
            if !actions.is_empty() {
                self.handle_workshop_actions(hwnd, actions);
            }
            if handled {
                return (true, ShellCommand::None);
            }
        }
        if self.active_tab == ConsoleTab::Maintenance && self.maintenance_view.has_open_overlay() {
            let (handled, action) = self.maintenance_view.on_key_down(vk);
            if let Some(act) = action {
                self.handle_maintenance_action(act);
            }
            if handled {
                return (true, ShellCommand::None);
            }
        }
        if self.active_tab == ConsoleTab::AiTranslate
            && (self.ai_translate_view.has_open_overlay()
                || self.focused_input == FocusedInput::AiTranslate)
        {
            let (handled, acts) = self.ai_translate_view.on_key_down(vk, ctrl, shift, hwnd);
            self.sync_ai_translate_focus();
            if !acts.is_empty() {
                self.handle_ai_translate_actions(acts);
            }
            if handled {
                return (true, ShellCommand::None);
            }
        }
        if self.active_tab == ConsoleTab::AutoWatchAi
            && self.focused_input == FocusedInput::AutoWatchAi
        {
            let (handled, acts) = self.autowatch_view.on_key_down(vk, ctrl, shift, hwnd);
            self.sync_autowatch_focus();
            if !acts.is_empty() {
                self.handle_autowatch_actions(acts);
            }
            if handled {
                return (true, ShellCommand::None);
            }
        }
        if self.active_tab == ConsoleTab::WidgetStudio
            && (self.widget_studio_view.has_open_overlay()
                || self.focused_input == FocusedInput::WidgetStudio)
        {
            let (handled, acts) = self.widget_studio_view.on_key_down(vk, ctrl, shift, hwnd);
            self.sync_widget_studio_focus();
            if !acts.is_empty() {
                self.handle_widget_studio_actions(hwnd, acts);
            }
            if handled {
                return (true, ShellCommand::None);
            }
        }
        if vk == VK_ESCAPE.0 && self.focused_input != FocusedInput::None {
            if self.focused_input == FocusedInput::ZonesRename {
                self.zones_view.cancel_rename();
            }
            self.set_focus(FocusedInput::None);
            return (true, ShellCommand::None);
        }
        if vk == VK_RETURN.0 && self.focused_input == FocusedInput::ZonesRename {
            self.set_focus(FocusedInput::None);
            return (true, ShellCommand::None);
        }
        if vk == VK_RETURN.0 && self.focused_input == FocusedInput::SettingsField {
            let acts = self
                .settings_view
                .commit_focused_input(&mut self.config_store);
            self.handle_settings_actions(acts);
            return (true, ShellCommand::None);
        }
        if self.is_my_wallpapers_active() && self.focused_input == FocusedInput::None {
            let (handled, actions) = self.wallpapers_view.on_key_down(vk);
            if !actions.is_empty() {
                self.handle_wallpapers_actions(actions);
            }
            if handled {
                return (true, ShellCommand::None);
            }
        }
        if self.active_tab == ConsoleTab::Maintenance && self.focused_input == FocusedInput::None {
            let (handled, action) = self.maintenance_view.on_key_down(vk);
            if let Some(act) = action {
                self.handle_maintenance_action(act);
            }
            if handled {
                return (true, ShellCommand::None);
            }
        }
        let handled = match self.focused_input {
            FocusedInput::Search => {
                let h = self.search_input.handle_key_down(vk, ctrl, shift, hwnd);
                if h {
                    self.sync_search_filter();
                }
                h
            }
            FocusedInput::DemoIme => self.demo_input.handle_key_down(vk, ctrl, shift, hwnd),
            FocusedInput::ZonesRename => {
                if let Some((input, _)) = self.zones_view.active_ime_input_mut() {
                    input.handle_key_down(vk, ctrl, shift, hwnd)
                } else {
                    false
                }
            }
            FocusedInput::SettingsField => {
                if let Some((input, _)) = self.settings_view.active_ime_input_mut() {
                    input.handle_key_down(vk, ctrl, shift, hwnd)
                } else {
                    false
                }
            }
            FocusedInput::Workshop
            | FocusedInput::AiTranslate
            | FocusedInput::AutoWatchAi
            | FocusedInput::WidgetStudio => false,
            FocusedInput::None => false,
        };
        (handled, ShellCommand::None)
    }

    /// Handles `WM_CHAR`. Returns `true` if content changed.
    pub fn on_wm_char(&mut self, wparam: usize) -> bool {
        if self.modal.open
            || self.skin_dropdown.open
            || (self.active_tab == ConsoleTab::ZonesMap && self.zones_view.has_open_overlay())
            || (self.active_tab == ConsoleTab::Settings && self.settings_view.has_open_overlay())
            || (self.active_tab == ConsoleTab::Maintenance
                && self.maintenance_view.has_open_overlay())
            || (self.active_tab == ConsoleTab::WidgetStudio
                && self.widget_studio_view.has_open_overlay())
        {
            return false;
        }
        match self.focused_input {
            FocusedInput::Search => {
                let changed = self.search_input.handle_wm_char(wparam);
                if changed {
                    self.sync_search_filter();
                }
                changed
            }
            FocusedInput::DemoIme => self.demo_input.handle_wm_char(wparam),
            FocusedInput::ZonesRename => {
                if let Some((input, _)) = self.zones_view.active_ime_input_mut() {
                    input.handle_wm_char(wparam)
                } else {
                    false
                }
            }
            FocusedInput::SettingsField => {
                if let Some((input, _)) = self.settings_view.active_ime_input_mut() {
                    input.handle_wm_char(wparam)
                } else {
                    false
                }
            }
            FocusedInput::Workshop => {
                let (changed, actions) = self.workshop_view.on_char(wparam);
                if !actions.is_empty() {
                    self.handle_workshop_actions(self.owner_hwnd, actions);
                }
                changed
            }
            FocusedInput::AiTranslate => self.ai_translate_view.on_char(wparam),
            FocusedInput::AutoWatchAi => self.autowatch_view.on_char(wparam),
            FocusedInput::WidgetStudio => self.widget_studio_view.on_char(wparam),
            FocusedInput::None => false,
        }
    }

    /// Handles `WM_IME_STARTCOMPOSITION`, anchoring the system candidate popup to the focused input.
    pub fn on_ime_start(&mut self, hwnd: HWND) -> bool {
        match self.focused_input {
            FocusedInput::Search => {
                let r = self.search_text_rect();
                self.search_input.handle_ime_start(hwnd, r, self.metrics.dpi);
                true
            }
            FocusedInput::DemoIme => {
                let r = self.demo_layout().demo_ime_rect;
                self.demo_input.handle_ime_start(hwnd, r, self.metrics.dpi);
                true
            }
            FocusedInput::ZonesRename => {
                let dpi = self.metrics.dpi;
                if let Some((input, r)) = self.zones_view.active_ime_input_mut() {
                    input.handle_ime_start(hwnd, r, dpi);
                    true
                } else {
                    false
                }
            }
            FocusedInput::SettingsField => {
                let dpi = self.metrics.dpi;
                if let Some((input, r)) = self.settings_view.active_ime_input_mut() {
                    input.handle_ime_start(hwnd, r, dpi);
                    true
                } else {
                    false
                }
            }
            FocusedInput::Workshop => self.workshop_view.on_ime_start(hwnd, self.metrics.dpi),
            FocusedInput::AiTranslate => {
                self.ai_translate_view.on_ime_start(hwnd, self.metrics.dpi);
                self.ai_translate_view.active_text_input().is_some()
            }
            FocusedInput::AutoWatchAi => {
                self.autowatch_view.on_ime_start(hwnd, self.metrics.dpi);
                self.autowatch_view.active_text_input().is_some()
            }
            FocusedInput::WidgetStudio => {
                self.widget_studio_view.on_ime_start(hwnd, self.metrics.dpi);
                self.widget_studio_view.active_text_input().is_some()
            }
            FocusedInput::None => false,
        }
    }

    /// Handles `WM_IME_COMPOSITION`. Returns `true` if composition or committed text changed.
    pub fn on_ime_composition(&mut self, hwnd: HWND, lparam: isize) -> bool {
        match self.focused_input {
            FocusedInput::Search => {
                let r = self.search_text_rect();
                let changed =
                    self.search_input
                        .handle_ime_composition(hwnd, lparam, r, self.metrics.dpi);
                if changed {
                    self.sync_search_filter();
                }
                changed
            }
            FocusedInput::DemoIme => {
                let r = self.demo_layout().demo_ime_rect;
                self.demo_input
                    .handle_ime_composition(hwnd, lparam, r, self.metrics.dpi)
            }
            FocusedInput::ZonesRename => {
                let dpi = self.metrics.dpi;
                if let Some((input, r)) = self.zones_view.active_ime_input_mut() {
                    input.handle_ime_composition(hwnd, lparam, r, dpi)
                } else {
                    false
                }
            }
            FocusedInput::SettingsField => {
                let dpi = self.metrics.dpi;
                if let Some((input, r)) = self.settings_view.active_ime_input_mut() {
                    input.handle_ime_composition(hwnd, lparam, r, dpi)
                } else {
                    false
                }
            }
            FocusedInput::Workshop => {
                self.workshop_view
                    .on_ime_composition(hwnd, lparam, self.metrics.dpi)
            }
            FocusedInput::AiTranslate => {
                self.ai_translate_view
                    .on_ime_composition(hwnd, lparam, self.metrics.dpi)
            }
            FocusedInput::AutoWatchAi => {
                self.autowatch_view
                    .on_ime_composition(hwnd, lparam, self.metrics.dpi)
            }
            FocusedInput::WidgetStudio => {
                self.widget_studio_view
                    .on_ime_composition(hwnd, lparam, self.metrics.dpi)
            }
            FocusedInput::None => false,
        }
    }

    /// Handles `WM_IME_ENDCOMPOSITION`.
    pub fn on_ime_end(&mut self) -> bool {
        match self.focused_input {
            FocusedInput::Search => {
                self.search_input.handle_ime_end();
                true
            }
            FocusedInput::DemoIme => {
                self.demo_input.handle_ime_end();
                true
            }
            FocusedInput::ZonesRename => {
                if let Some((input, _)) = self.zones_view.active_ime_input_mut() {
                    input.handle_ime_end();
                    true
                } else {
                    false
                }
            }
            FocusedInput::SettingsField => {
                if let Some((input, _)) = self.settings_view.active_ime_input_mut() {
                    input.handle_ime_end();
                    true
                } else {
                    false
                }
            }
            FocusedInput::Workshop => self.workshop_view.on_ime_end(),
            FocusedInput::AiTranslate => {
                self.ai_translate_view.on_ime_end();
                true
            }
            FocusedInput::AutoWatchAi => {
                self.autowatch_view.on_ime_end();
                true
            }
            FocusedInput::WidgetStudio => {
                self.widget_studio_view.on_ime_end();
                true
            }
            FocusedInput::None => false,
        }
    }

    // -----------------------------------------------------------------------
    // Internal Action Dispatchers
    // -----------------------------------------------------------------------

    fn activate_titlebar_button(&mut self, btn: TitlebarBtn) -> ShellCommand {
        match btn {
            TitlebarBtn::Theme => {
                self.cycle_theme();
                ShellCommand::None
            }
            TitlebarBtn::Refresh => {
                self.refresh_memory();
                self.queue_bg_reload(BgReloadKind::Full);
                let msg = format!(
                    "已刷新桌面数据与控制台指标 · 专用内存 {:.1} MB · DPI {:.0}%",
                    self.metrics.memory_mb,
                    self.metrics.dpi / 96.0 * 100.0
                );
                self.set_status(msg.clone());
                self.toasts.push(msg, ToastKind::Success);
                ShellCommand::None
            }
            TitlebarBtn::Exit => {
                self.modal_purpose = ModalPurpose::ConfirmExit;
                self.modal.show(
                    "退出 DeskPilot",
                    "确定要退出 DeskPilot 吗？这将通知常驻宿主优雅退出并还原系统状态，同时关闭控制台窗口。",
                    "确认退出",
                    "取消",
                    true,
                );
                ShellCommand::None
            }
            TitlebarBtn::Minimize => ShellCommand::Minimize,
            TitlebarBtn::Maximize => ShellCommand::ToggleMaximize,
            TitlebarBtn::Hide => ShellCommand::Close,
        }
    }

    fn activate_quick_action(&mut self, action: DesktopQuickAction, label: &str) {
        let kind = match action {
            DesktopQuickAction::OrganizeAndArrange => HostIpcOpKind::DaemonTrigger,
            DesktopQuickAction::ArrangeOnly => HostIpcOpKind::SyncZonesArrangeOnly,
            DesktopQuickAction::RestoreIconLayout => HostIpcOpKind::RestoreIconLayout,
        };
        self.queue_host_ipc_op(PendingHostIpcOp {
            kind,
            reload_desktop_after_ms: Some(220),
            toast_on_success: true,
            custom_success_msg: None,
        });
        self.set_status(format!("正在通知常驻宿主执行「{label}」..."));
    }

    fn handle_zones_action(&mut self, action: ZonesAction) {
        match action {
            ZonesAction::None => {}
            ZonesAction::ConfigSavedSyncZones => {
                self.queue_host_ipc_op(PendingHostIpcOp {
                    kind: HostIpcOpKind::SyncZones,
                    reload_desktop_after_ms: Some(200),
                    toast_on_success: false,
                    custom_success_msg: None,
                });
                self.set_status("分区配置已保存，正在同步至常驻宿主...");
            }
            ZonesAction::ConfigSavedSyncZonesWithToast(msg, kind) => {
                self.queue_host_ipc_op(PendingHostIpcOp {
                    kind: HostIpcOpKind::SyncZones,
                    reload_desktop_after_ms: Some(200),
                    toast_on_success: false,
                    custom_success_msg: Some(msg.clone()),
                });
                self.set_status(msg.clone());
                self.toasts.push(msg, kind);
            }
            ZonesAction::ConfigSavedSyncBeauty => {
                self.queue_host_ipc_op(PendingHostIpcOp {
                    kind: HostIpcOpKind::SyncBeauty,
                    reload_desktop_after_ms: Some(200),
                    toast_on_success: false,
                    custom_success_msg: None,
                });
                self.set_status("桌面美化与浮条配置已保存，正在同步...");
            }
            ZonesAction::ConfigSavedRefreshGlass => {
                self.queue_host_ipc_op(PendingHostIpcOp {
                    kind: HostIpcOpKind::RefreshGlass,
                    reload_desktop_after_ms: Some(200),
                    toast_on_success: false,
                    custom_success_msg: None,
                });
                self.set_status("玻璃边框外观已更新，正在同步至桌面...");
            }
            ZonesAction::RequestReloadWallpaper => {
                self.queue_bg_reload(BgReloadKind::WallpaperOnly);
                self.set_status("正在后台重新采样当前桌面壁纸...");
            }
            ZonesAction::RequestRescanDesktop => {
                self.queue_bg_reload(BgReloadKind::DesktopOnly);
                self.set_status("正在后台重新扫描桌面条目与分区成员...");
            }
            ZonesAction::RequestToggleSpatialEdit => {
                self.queue_host_ipc_op(PendingHostIpcOp {
                    kind: HostIpcOpKind::ToggleSpatialEdit,
                    reload_desktop_after_ms: Some(180),
                    toast_on_success: true,
                    custom_success_msg: None,
                });
                self.set_status("正在请求切换桌面实时空间框编辑模式 (Alt+E)...");
            }
            ZonesAction::ShowToast(msg, kind) => {
                self.set_status(msg.clone());
                self.toasts.push(msg, kind);
            }
            ZonesAction::SetStatus(msg) => {
                self.set_status(msg);
            }
        }
    }

    fn handle_storage_action(&mut self, action: StorageAction) {
        match action {
            StorageAction::None => {}
            StorageAction::Notify {
                status,
                toast,
                rescan_desktop,
            } => {
                self.set_status(status);
                if let Some((msg, kind)) = toast {
                    self.toasts.push(msg, kind);
                }
                if rescan_desktop {
                    self.queue_bg_reload(BgReloadKind::DesktopOnly);
                }
            }
        }
    }

    fn handle_settings_actions(&mut self, actions: Vec<SettingsAction>) {
        if actions.is_empty() {
            return;
        }
        let mut ipc_batch = Vec::new();
        let mut sync_zones_view = false;
        for action in actions {
            match action {
                SettingsAction::IpcSyncZones
                | SettingsAction::IpcSyncBeauty
                | SettingsAction::IpcRefreshGlass => {
                    sync_zones_view = true;
                    ipc_batch.push(action);
                }
                SettingsAction::IpcRefreshTray
                | SettingsAction::IpcTaskbarAction(_)
                | SettingsAction::IpcDaemonAction(_)
                | SettingsAction::IpcSyncTranslateHotkey
                | SettingsAction::IpcLiveDock(_, _)
                | SettingsAction::IpcLiveTopBar(_, _)
                | SettingsAction::IpcLiveSpatial(_, _, _)
                | SettingsAction::IpcTriggerLaunchpad
                | SettingsAction::IpcTriggerRadialMenu
                | SettingsAction::IpcOpenClipboard
                | SettingsAction::IpcClearClipboard(_)
                | SettingsAction::IpcOpenQuickSearch => {
                    ipc_batch.push(action);
                }
                SettingsAction::ThemeChanged(mode) => {
                    self.theme = mode;
                    self.skin_dropdown.selected = match mode {
                        ThemeMode::LumeDark => 0,
                        ThemeMode::LumeGlass => 1,
                        ThemeMode::LumeLight => 2,
                    };
                }
                SettingsAction::NavigateTab(tab) => {
                    self.select_tab(tab);
                    if tab == ConsoleTab::Beauty {
                        self.beauty_view.set_subpage(BeautySubPage::Widgets);
                        self.pending_settings_runtime_refresh = true;
                        self.queue_bg_reload(BgReloadKind::CustomWidgetsOnly);
                    }
                }
                SettingsAction::RequestRefreshRuntimeStatus => {
                    self.pending_settings_runtime_refresh = true;
                }
                SettingsAction::ClearSearchQuery => {
                    self.set_search_query("");
                }
                SettingsAction::ShowToast(msg, kind) => {
                    self.set_status(msg.clone());
                    self.toasts.push(msg, kind);
                }
                SettingsAction::SetStatus(msg) => {
                    self.set_status(msg);
                }
                SettingsAction::RequestBrowseDockApp => {
                    let msg = "请从下方桌面常用应用快捷卡片点击「固定」，或在 Dock 图标管理中快速添加".to_string();
                    self.set_status(msg.clone());
                    self.toasts.push(msg, ToastKind::Info);
                }
                SettingsAction::RequestBrowsePhotoFolder => {
                    let msg = "请直接在上方相册目录输入框粘贴本地文件夹路径，按回车或失焦即可保存".to_string();
                    self.set_status(msg.clone());
                    self.toasts.push(msg, ToastKind::Info);
                }
                SettingsAction::RequestKillConflictProcess(proc_name) => {
                    let msg = format!(
                        "检测到第三方美化工具「{proc_name}」正在运行，建议从系统托盘或任务管理器退出以避免样式冲突"
                    );
                    self.set_status(msg.clone());
                    self.toasts.push(msg, ToastKind::Warning);
                }
                SettingsAction::RequestAiDiagnose => {
                    let msg = "AI 配置已通过 DPAPI 加密保存，请在「AI 工具 · 自动守护 & AI」面板执行一键诊断".to_string();
                    self.set_status(msg.clone());
                    self.toasts.push(msg, ToastKind::Info);
                }
            }
        }
        if sync_zones_view {
            self.zones_view
                .sync_from_store(&self.config_store, None, &[]);
        }
        if !ipc_batch.is_empty() {
            #[cfg(not(test))]
            spawn_settings_ipc_batch(ipc_batch);
            #[cfg(test)]
            let _ = ipc_batch;
        }
    }

    fn handle_beauty_actions(&mut self, actions: Vec<BeautyAction>) {
        if actions.is_empty() {
            return;
        }
        let mut ipc_batch = Vec::new();
        let mut sync_zones_view = false;
        for action in actions {
            match action {
                BeautyAction::None => {}
                BeautyAction::OpenSettingsSection(sec) => {
                    self.select_tab(ConsoleTab::Settings);
                    self.settings_view.sync_from_store(&self.config_store);
                    self.settings_view.set_section(sec);
                    self.pending_settings_runtime_refresh = true;
                }
                BeautyAction::NavigateTab(tab) => {
                    self.select_tab(tab);
                }
                BeautyAction::RequestRefreshRuntimeStatus => {
                    self.pending_settings_runtime_refresh = true;
                }
                BeautyAction::ClearSearchQuery => {
                    self.set_search_query("");
                }
                BeautyAction::ShowToast(msg, kind) => {
                    self.set_status(msg.clone());
                    self.toasts.push(msg, kind);
                }
                BeautyAction::SetStatus(msg) => {
                    self.set_status(msg);
                }
                BeautyAction::IpcSyncBeauty
                | BeautyAction::IpcSyncZones
                | BeautyAction::IpcRefreshGlass => {
                    sync_zones_view = true;
                    ipc_batch.push(action);
                }
                BeautyAction::IpcRefreshTray
                | BeautyAction::IpcTriggerLaunchpad => {
                    ipc_batch.push(action);
                }
            }
        }
        if sync_zones_view {
            self.zones_view
                .sync_from_store(&self.config_store, None, &[]);
        }
        if !ipc_batch.is_empty() {
            #[cfg(not(test))]
            spawn_beauty_ipc_batch(ipc_batch);
            #[cfg(test)]
            let _ = ipc_batch;
        }
    }

    fn find_active_wallpaper_entry(&self) -> Option<WallpaperEntry> {
        let active_norm = self
            .wallpapers_view
            .active_library_file
            .as_deref()
            .map(normalize_wp_path)
            .filter(|s| !s.is_empty())?;
        self.wallpapers_view
            .entries
            .iter()
            .find(|e| entry_matches_active(e, &active_norm))
            .cloned()
    }

    fn handle_wallpapers_actions(&mut self, actions: Vec<WallpapersAction>) {
        if actions.is_empty() {
            return;
        }
        let mut bg_tasks: Vec<WallpaperBgTask> = Vec::new();
        for action in actions {
            match action {
                WallpapersAction::None => {}
                WallpapersAction::ClearSearchQuery => {
                    self.set_search_query("");
                }
                WallpapersAction::ShowToast(msg, kind) => {
                    self.set_status(msg.clone());
                    self.toasts.push(msg, kind);
                }
                WallpapersAction::SetStatus(msg) => {
                    self.set_status(msg);
                }
                WallpapersAction::RequestRescan => {
                    self.pending_wallpaper_scan = true;
                }
                WallpapersAction::OpenFolder(path) => {
                    self.set_status(format!("正在打开目录：{}", path.display()));
                    bg_tasks.push(WallpaperBgTask::OpenFolder(path));
                }
                WallpapersAction::ApplyLibraryEntry(entry) => {
                    let selected_file = entry
                        .project_json_path
                        .as_ref()
                        .or(entry.content_path.as_ref())
                        .map(|p| p.to_string_lossy().into_owned());
                    self.wallpapers_view.active_library_file = selected_file;
                    self.config_store
                        .set_bool(("NativeWallpaper", "Enabled"), false);
                    self.config_store.set_bool("SuppressWeAutoRestore", false);
                    let msg = format!("正在应用动态壁纸：{}", entry.title);
                    self.set_status(msg.clone());
                    self.toasts.push(msg, ToastKind::Info);
                    bg_tasks.push(WallpaperBgTask::ApplyLibrary {
                        entry,
                        store: self.config_store.clone(),
                        engine: self.wallpapers_view.engine_settings.clone(),
                        muted: self.wallpapers_view.muted,
                    });
                    self.wallpaper_dirty_for_canvas = true;
                    self.queue_bg_reload(BgReloadKind::WallpaperOnly);
                }
                WallpapersAction::ApplyNativePack(pack) => {
                    self.config_store
                        .set_bool(("NativeWallpaper", "Enabled"), true);
                    self.config_store
                        .set_str(("NativeWallpaper", "ActiveWallpaperId"), &pack.id);
                    self.config_store.set_bool("SuppressWeAutoRestore", true);
                    let msg = format!("正在启用原生 4K 壁纸：{}", pack.title);
                    self.set_status(msg.clone());
                    self.toasts.push(msg, ToastKind::Info);
                    bg_tasks.push(WallpaperBgTask::ApplyNativePack {
                        pack,
                        store: self.config_store.clone(),
                    });
                    self.wallpaper_dirty_for_canvas = true;
                    self.queue_bg_reload(BgReloadKind::WallpaperOnly);
                }
                WallpapersAction::ApplyNativeShader => {
                    bg_tasks.push(WallpaperBgTask::ApplyNativeShader);
                }
                WallpapersAction::StopActiveWallpaper => {
                    self.wallpapers_view.active_library_file = None;
                    self.wallpapers_view.native_stats = None;
                    self.config_store
                        .set_bool(("NativeWallpaper", "Enabled"), false);
                    self.config_store.set_bool("SuppressWeAutoRestore", true);
                    self.set_status("已停止当前动态壁纸");
                    self.toasts.push("已停止当前动态壁纸", ToastKind::Info);
                    bg_tasks.push(WallpaperBgTask::StopActive {
                        store: self.config_store.clone(),
                    });
                    self.wallpaper_dirty_for_canvas = true;
                    self.queue_bg_reload(BgReloadKind::WallpaperOnly);
                }
                WallpapersAction::PauseOrResumeNative { pause } => {
                    if let Some(stats) = self.wallpapers_view.native_stats.as_mut() {
                        stats.is_paused = pause;
                    }
                    self.set_status(if pause {
                        "已暂停原生 4K 壁纸渲染"
                    } else {
                        "已恢复原生 4K 壁纸渲染"
                    });
                    bg_tasks.push(WallpaperBgTask::PauseOrResumeNative { pause });
                }
                WallpapersAction::ToggleMute { muted } => {
                    self.wallpapers_view.muted = muted;
                    if let Some(entry) = self.find_active_wallpaper_entry() {
                        bg_tasks.push(WallpaperBgTask::ApplyLibrary {
                            entry,
                            store: self.config_store.clone(),
                            engine: self.wallpapers_view.engine_settings.clone(),
                            muted,
                        });
                    }
                }
                WallpapersAction::DeleteEntries(entries) => {
                    if entries.is_empty() {
                        continue;
                    }
                    let active_norm = self
                        .wallpapers_view
                        .active_library_file
                        .as_deref()
                        .map(normalize_wp_path)
                        .unwrap_or_default();
                    let mut deleted_ids = HashSet::with_capacity(entries.len());
                    let mut delete_items = Vec::with_capacity(entries.len());
                    let mut deleted_active = false;
                    for entry in entries {
                        let is_active = entry_matches_active(&entry, &active_norm);
                        if is_active {
                            deleted_active = true;
                        }
                        if let Some(ref preview) = entry.preview_path {
                            self.cover_cache.remove(&cover_cache_key(preview));
                        }
                        deleted_ids.insert(entry.id.clone());
                        delete_items.push((entry, is_active));
                    }
                    if deleted_active {
                        self.wallpapers_view.active_library_file = None;
                    }
                    let retained: Vec<WallpaperEntry> = self
                        .wallpapers_view
                        .entries
                        .iter()
                        .filter(|e| !deleted_ids.contains(&e.id))
                        .cloned()
                        .collect();
                    let native_packs = self.wallpapers_view.native_packs.clone();
                    let active_file = self.wallpapers_view.active_library_file.clone();
                    let engine_settings = self.wallpapers_view.engine_settings.clone();
                    let native_stats = self.wallpapers_view.native_stats.clone();
                    self.wallpapers_view.apply_scan_result(
                        retained,
                        native_packs,
                        active_file,
                        engine_settings,
                        native_stats,
                    );
                    self.pending_wallpaper_scan = true;
                    let msg = format!("已将 {} 项壁纸移入回收站", delete_items.len());
                    self.set_status(msg.clone());
                    self.toasts.push(msg, ToastKind::Info);
                    bg_tasks.push(WallpaperBgTask::DeleteEntries(delete_items));
                }
                WallpapersAction::ReapplyAfterProfileOrEngine => {
                    if let Some(entry) = self.find_active_wallpaper_entry() {
                        bg_tasks.push(WallpaperBgTask::ApplyLibrary {
                            entry,
                            store: self.config_store.clone(),
                            engine: self.wallpapers_view.engine_settings.clone(),
                            muted: self.wallpapers_view.muted,
                        });
                        self.wallpaper_dirty_for_canvas = true;
                        self.queue_bg_reload(BgReloadKind::WallpaperOnly);
                    }
                }
            }
        }
        if !bg_tasks.is_empty() {
            #[cfg(not(test))]
            spawn_wallpapers_bg_batch(bg_tasks);
            #[cfg(test)]
            let _ = bg_tasks;
        }
    }

    fn handle_workshop_actions(&mut self, hwnd: HWND, actions: Vec<WorkshopAction>) {
        for action in actions {
            self.handle_workshop_action(hwnd, action);
        }
    }

    fn find_local_wallpaper_entry(&self, workshop_id: &str) -> Option<WallpaperEntry> {
        let needle = workshop_id.trim();
        if needle.is_empty() {
            return None;
        }
        let matches_entry = |e: &WallpaperEntry| -> bool {
            e.id.eq_ignore_ascii_case(needle)
                || e.dir
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.eq_ignore_ascii_case(needle))
        };
        if let Some(found) = self.wallpapers_view.entries.iter().find(|e| matches_entry(e)) {
            return Some(found.clone());
        }
        #[cfg(not(test))]
        {
            crate::wallpaper_store::scan_library_entries()
                .into_iter()
                .find(matches_entry)
        }
        #[cfg(test)]
        {
            None
        }
    }

    fn build_updated_workshop_config(
        &self,
        username: &str,
        password: &str,
        remember: bool,
        download_dir: &str,
        steamcmd_path: &str,
    ) -> WorkshopConfig {
        let prev = &self.workshop_view.config;
        let user_trimmed = username.trim();
        let user_changed = !prev.steam_username.trim().eq_ignore_ascii_case(user_trimmed);
        let login_verified = if user_trimmed.is_empty() || user_changed {
            false
        } else {
            prev.login_verified
        };
        let encrypted_password = if remember {
            if !password.is_empty() {
                workshop_store::protect_steam_password(password).unwrap_or_default()
            } else if !user_changed {
                prev.encrypted_password.clone()
            } else {
                String::new()
            }
        } else {
            String::new()
        };
        let dl_trimmed = download_dir.trim();
        let final_dl = if dl_trimmed.is_empty() {
            workshop_store::default_download_dir()
                .to_string_lossy()
                .into_owned()
        } else {
            dl_trimmed.to_string()
        };
        WorkshopConfig {
            steam_username: user_trimmed.to_string(),
            encrypted_password,
            remember_password: remember,
            login_verified,
            steam_cmd_path: steamcmd_path.trim().to_string(),
            download_dir: final_dl,
        }
    }

    /// Executes a single [`WorkshopAction`] emitted by [`WorkshopView`] or its in-window dialogs.
    pub fn handle_workshop_action(&mut self, hwnd: HWND, action: WorkshopAction) {
        match action {
            WorkshopAction::FetchBrowse(q) => {
                self.pending_workshop_browse = Some(q);
            }
            WorkshopAction::DownloadItem {
                id,
                title,
                expected_bytes,
            } => {
                let wid = id.trim().to_string();
                if wid.is_empty() {
                    self.toasts.push("无效的工坊壁纸 ID", ToastKind::Warning);
                    return;
                }
                if self.workshop_view.is_downloading() {
                    if self
                        .workshop_view
                        .enqueue_download(wid, title.clone(), expected_bytes)
                    {
                        let msg = format!("已加入下载队列：{title}");
                        self.set_status(msg.clone());
                        self.toasts.push(msg, ToastKind::Info);
                    } else {
                        self.toasts.push("该壁纸已在下载中或队列中", ToastKind::Info);
                    }
                    return;
                }
                if self.workshop_view.config.steam_username.trim().is_empty() {
                    self.workshop_view.open_settings_dialog();
                    self.sync_workshop_focus();
                    let msg = "请先登录拥有 Wallpaper Engine 的 Steam 账号后再下载";
                    self.set_status(msg);
                    self.toasts.push(msg, ToastKind::Warning);
                    return;
                }
                let cfg = self.workshop_view.config.clone();
                let target_dir = if cfg.download_dir.trim().is_empty() {
                    workshop_store::default_download_dir()
                        .to_string_lossy()
                        .into_owned()
                } else {
                    cfg.download_dir.clone()
                };
                self.workshop_view
                    .start_download_state(wid.clone(), title.clone(), target_dir);
                self.workshop_guard_retry = Some(WorkshopGuardRetryContext::DownloadSingle {
                    id: wid.clone(),
                    title: title.clone(),
                    expected_bytes,
                    password: String::new(),
                });
                self.pending_workshop_op = Some(PendingWorkshopOp::DownloadSingle {
                    cfg,
                    id: wid,
                    title: title.clone(),
                    expected_bytes,
                    password: String::new(),
                    guard_code: String::new(),
                });
                self.set_status(format!("正在准备下载工坊壁纸：{title}"));
            }
            WorkshopAction::CancelDownload => {
                self.cancel_workshop_op = true;
                self.workshop_view.clear_download_queue();
                self.workshop_guard_retry = None;
                self.set_status("正在取消创意工坊下载任务…");
            }
            WorkshopAction::ReadClipboardAndDownload => {
                let clip_text = crate::ime_input::read_clipboard_text(hwnd).unwrap_or_default();
                if let Some(id) = workshop_store::extract_workshop_id(&clip_text) {
                    let title = format!("Workshop #{id}");
                    self.handle_workshop_action(
                        hwnd,
                        WorkshopAction::DownloadItem {
                            id,
                            title,
                            expected_bytes: 0,
                        },
                    );
                } else {
                    let msg = "剪贴板中未检测到有效的 Steam 创意工坊链接或数字 ID";
                    self.set_status(msg);
                    self.toasts.push(msg, ToastKind::Warning);
                }
            }
            WorkshopAction::ApplyDownloaded(id) => {
                if let Some(entry) = self.find_local_wallpaper_entry(&id) {
                    self.handle_wallpapers_actions(vec![WallpapersAction::ApplyLibraryEntry(entry)]);
                } else {
                    self.pending_wallpaper_scan = true;
                    let msg = "正在刷新本地壁纸库，请稍候重试应用";
                    self.set_status(msg);
                    self.toasts.push(msg, ToastKind::Warning);
                }
            }
            WorkshopAction::DeleteDownloaded(id) => {
                if let Some(entry) = self.find_local_wallpaper_entry(&id) {
                    self.workshop_view.downloaded_ids.remove(&id);
                    self.handle_wallpapers_actions(vec![WallpapersAction::DeleteEntries(vec![
                        entry,
                    ])]);
                } else {
                    let msg = "未在本地壁纸库中找到对应已下载壁纸";
                    self.set_status(msg);
                    self.toasts.push(msg, ToastKind::Warning);
                }
            }
            WorkshopAction::OpenFolder(path) => {
                let _ = std::fs::create_dir_all(&path);
                let display = path.display().to_string();
                self.set_status(format!("正在打开目录：{display}"));
                #[cfg(not(test))]
                {
                    let _ = crate::desktop_scan::open_path(&display);
                }
            }
            WorkshopAction::OpenUrl(url) => {
                let trimmed = url.trim();
                let lower = trimmed.to_ascii_lowercase();
                if lower.starts_with("https://") || lower.starts_with("http://") {
                    self.set_status(format!("正在浏览器打开：{trimmed}"));
                    #[cfg(not(test))]
                    {
                        let _ = crate::desktop_scan::open_path(trimmed);
                    }
                } else {
                    self.toasts.push("无效的网页链接地址", ToastKind::Warning);
                }
            }
            WorkshopAction::PickDownloadDir => {
                #[cfg(not(test))]
                {
                    let initial = {
                        let cur = self.workshop_view.config.download_dir.trim();
                        if cur.is_empty() {
                            workshop_store::default_download_dir()
                        } else {
                            PathBuf::from(cur)
                        }
                    };
                    if let Some(picked) =
                        pick_folder_dialog(hwnd, "选择创意工坊壁纸下载目录", &initial)
                    {
                        let _ = std::fs::create_dir_all(&picked);
                        let dir_str = picked.to_string_lossy().into_owned();
                        self.workshop_view.config.download_dir = dir_str.clone();
                        let _ = workshop_store::save_config(&self.workshop_view.config);
                        let _ = crate::wallpaper_store::register_library_directory(&picked);
                        self.workshop_view.set_settings_download_dir(dir_str.clone());
                        self.pending_wallpaper_scan = true;
                        self.pending_workshop_junk_probe = true;
                        let msg = format!("已切换工坊下载目录：{dir_str}");
                        self.set_status(msg.clone());
                        self.toasts.push(msg, ToastKind::Success);
                    }
                }
                #[cfg(test)]
                let _ = hwnd;
            }
            WorkshopAction::PickSteamCmdExe => {
                #[cfg(not(test))]
                {
                    let initial = workshop_store::resolve_steamcmd_path(&self.workshop_view.config)
                        .and_then(|p| p.parent().map(PathBuf::from))
                        .unwrap_or_else(workshop_store::default_steamcmd_dir);
                    if let Some(picked) =
                        pick_exe_file_dialog(hwnd, "选择 steamcmd.exe 可执行文件", &initial)
                    {
                        let is_exe = picked
                            .extension()
                            .and_then(|e| e.to_str())
                            .is_some_and(|e| e.eq_ignore_ascii_case("exe"));
                        if !picked.is_file() || !is_exe {
                            self.toasts
                                .push("请选择有效的 steamcmd.exe 文件", ToastKind::Warning);
                            return;
                        }
                        let path_str = picked.to_string_lossy().into_owned();
                        self.workshop_view.config.steam_cmd_path = path_str.clone();
                        let _ = workshop_store::save_config(&self.workshop_view.config);
                        self.workshop_view
                            .set_settings_steamcmd_path(path_str.clone());
                        let msg = format!("已指定 SteamCMD 路径：{path_str}");
                        self.set_status(msg.clone());
                        self.toasts.push(msg, ToastKind::Success);
                    }
                }
                #[cfg(test)]
                let _ = hwnd;
            }
            WorkshopAction::InstallSteamCmd => {
                self.workshop_view
                    .on_settings_busy(true, "正在下载并初始化官方隔离 SteamCMD…", -1);
                self.pending_workshop_op = Some(PendingWorkshopOp::InstallSteamCmd);
                self.set_status("正在后台安装官方隔离 SteamCMD…");
            }
            WorkshopAction::VerifyLogin {
                username,
                password,
                remember,
                download_dir,
                steamcmd_path,
                guard_code,
            } => {
                let cfg = self.build_updated_workshop_config(
                    &username,
                    &password,
                    remember,
                    &download_dir,
                    &steamcmd_path,
                );
                #[cfg(not(test))]
                {
                    let _ = workshop_store::save_config(&cfg);
                    if !cfg.download_dir.trim().is_empty() {
                        let dl_path = PathBuf::from(&cfg.download_dir);
                        let _ = std::fs::create_dir_all(&dl_path);
                        let _ = crate::wallpaper_store::register_library_directory(&dl_path);
                    }
                }
                self.workshop_view.config = cfg.clone();
                self.workshop_view
                    .on_settings_busy(true, "正在连接 Steam 并验证账号…", -1);
                self.workshop_guard_retry = Some(WorkshopGuardRetryContext::VerifyLogin {
                    username,
                    password: password.clone(),
                    remember,
                    download_dir,
                    steamcmd_path,
                    attempts: 0,
                });
                self.pending_workshop_op = Some(PendingWorkshopOp::VerifyLogin {
                    cfg,
                    password,
                    guard_code,
                });
                self.set_status("正在后台验证 Steam 工坊账号…");
            }
            WorkshopAction::SaveSettings {
                username,
                password,
                remember,
                download_dir,
                steamcmd_path,
            } => {
                let cfg = self.build_updated_workshop_config(
                    &username,
                    &password,
                    remember,
                    &download_dir,
                    &steamcmd_path,
                );
                #[cfg(not(test))]
                {
                    let _ = workshop_store::save_config(&cfg);
                    if !cfg.download_dir.trim().is_empty() {
                        let dl_path = PathBuf::from(&cfg.download_dir);
                        let _ = std::fs::create_dir_all(&dl_path);
                        let _ = crate::wallpaper_store::register_library_directory(&dl_path);
                    }
                    self.workshop_view.reload_config();
                }
                #[cfg(test)]
                {
                    self.workshop_view.config = cfg;
                }
                self.workshop_view.close_settings_modal();
                self.sync_workshop_focus();
                self.pending_wallpaper_scan = true;
                self.pending_workshop_junk_probe = true;
                self.set_status("工坊设置已保存");
                self.toasts.push("工坊设置已保存", ToastKind::Success);
            }
            WorkshopAction::SignOutSteam => {
                #[cfg(not(test))]
                {
                    let _ = workshop_store::sign_out_isolated_account(&mut self.workshop_view.config);
                }
                #[cfg(test)]
                {
                    self.workshop_view.config.steam_username.clear();
                    self.workshop_view.config.encrypted_password.clear();
                    self.workshop_view.config.login_verified = false;
                }
                self.workshop_view.on_account_signed_out();
                self.set_status("已退出隔离工坊账号");
                self.toasts.push("已退出隔离工坊账号", ToastKind::Success);
            }
            WorkshopAction::CleanupCacheNow => {
                let mem_freed = self.workshop_cover_cache.total_bytes();
                self.workshop_cover_cache.trim_to(0);
                self.workshop_view.reset_thumb_requests();
                #[cfg(not(test))]
                let (disk_freed, rem_junk) = {
                    let freed =
                        workshop_store::cleanup_transient_junk(&self.workshop_view.config, true);
                    let rem =
                        workshop_store::estimate_transient_junk_bytes(&self.workshop_view.config);
                    (freed, rem)
                };
                #[cfg(test)]
                let (disk_freed, rem_junk) = (0u64, 0u64);
                self.workshop_view.set_cache_metrics(0, rem_junk);
                let total_freed = (mem_freed as u64).saturating_add(disk_freed);
                let msg = if total_freed > 0 {
                    format!(
                        "已清理工坊缓存，共释放 {}",
                        workshop_store::format_bytes_compact(total_freed)
                    )
                } else {
                    "工坊内存与临时缓存已处于干净状态".to_string()
                };
                self.set_status(msg.clone());
                self.toasts.push(msg, ToastKind::Success);
            }
            WorkshopAction::RequestPreviewMedia { item_id, url } => {
                self.pending_workshop_preview = Some((item_id, url));
            }
            WorkshopAction::CancelPreviewMedia => {
                self.cancel_workshop_preview = true;
            }
            WorkshopAction::SubmitGuardCode(code) => {
                let Some(ctx) = self.workshop_guard_retry.take() else {
                    self.toasts
                        .push("没有等待令牌验证的 Steam 任务", ToastKind::Info);
                    return;
                };
                match ctx {
                    WorkshopGuardRetryContext::VerifyLogin {
                        username,
                        password,
                        remember,
                        download_dir,
                        steamcmd_path,
                        attempts,
                    } => {
                        let cfg = self.build_updated_workshop_config(
                            &username,
                            &password,
                            remember,
                            &download_dir,
                            &steamcmd_path,
                        );
                        self.workshop_view.config = cfg.clone();
                        self.workshop_view.open_settings_dialog();
                        self.workshop_view.on_settings_busy(
                            true,
                            "正在提交 Steam 令牌验证码…",
                            -1,
                        );
                        self.workshop_guard_retry = Some(WorkshopGuardRetryContext::VerifyLogin {
                            username,
                            password: password.clone(),
                            remember,
                            download_dir,
                            steamcmd_path,
                            attempts,
                        });
                        self.pending_workshop_op = Some(PendingWorkshopOp::VerifyLogin {
                            cfg,
                            password,
                            guard_code: code,
                        });
                    }
                    WorkshopGuardRetryContext::DownloadSingle {
                        id,
                        title,
                        expected_bytes,
                        password,
                    } => {
                        let cfg = self.workshop_view.config.clone();
                        let target_dir = if cfg.download_dir.trim().is_empty() {
                            workshop_store::default_download_dir()
                                .to_string_lossy()
                                .into_owned()
                        } else {
                            cfg.download_dir.clone()
                        };
                        self.workshop_view.start_download_state(
                            id.clone(),
                            title.clone(),
                            target_dir,
                        );
                        self.workshop_view.download_stage =
                            "正在提交 Steam 令牌并恢复下载…".to_string();
                        self.workshop_guard_retry = Some(WorkshopGuardRetryContext::DownloadSingle {
                            id: id.clone(),
                            title: title.clone(),
                            expected_bytes,
                            password: password.clone(),
                        });
                        self.pending_workshop_op = Some(PendingWorkshopOp::DownloadSingle {
                            cfg,
                            id,
                            title,
                            expected_bytes,
                            password,
                            guard_code: code,
                        });
                    }
                    WorkshopGuardRetryContext::DownloadBatch { items, password } => {
                        let cfg = self.workshop_view.config.clone();
                        self.workshop_view.download_panel_visible = true;
                        self.workshop_view.download_active = true;
                        self.workshop_view.download_stage =
                            "正在提交 Steam 令牌并继续批量下载…".to_string();
                        self.workshop_guard_retry = Some(WorkshopGuardRetryContext::DownloadBatch {
                            items: items.clone(),
                            password: password.clone(),
                        });
                        self.pending_workshop_op = Some(PendingWorkshopOp::DownloadBatch {
                            cfg,
                            items,
                            password,
                            guard_code: code,
                        });
                    }
                }
                self.sync_workshop_focus();
            }
            WorkshopAction::CancelGuardCode => {
                let prev = self.workshop_guard_retry.take();
                self.workshop_view.clear_download_queue();
                match prev {
                    Some(WorkshopGuardRetryContext::VerifyLogin { .. }) => {
                        let cancelled = WorkshopRunResult {
                            cancelled: true,
                            message: "已取消 Steam 令牌验证。".to_string(),
                            ..Default::default()
                        };
                        self.workshop_view.on_settings_verify_finished(&cancelled);
                    }
                    Some(
                        WorkshopGuardRetryContext::DownloadSingle { .. }
                        | WorkshopGuardRetryContext::DownloadBatch { .. },
                    ) => {
                        let cancelled = WorkshopRunResult {
                            cancelled: true,
                            message: "已取消 Steam 令牌验证，下载已中止。".to_string(),
                            ..Default::default()
                        };
                        self.workshop_view.on_download_finished(&cancelled, false);
                    }
                    None => {}
                }
                self.sync_workshop_focus();
                self.set_status("已取消 Steam 令牌验证");
            }
            WorkshopAction::Toast { msg, kind } => {
                self.set_status(msg.clone());
                self.toasts.push(msg, kind);
            }
        }
    }

    /// Applies live progress ticks from a background Workshop SteamCMD worker.
    pub fn on_workshop_op_progress(
        &mut self,
        for_settings: bool,
        prog: WorkshopDownloadProgress,
    ) {
        if for_settings {
            self.workshop_view
                .on_settings_busy(true, &prog.stage, prog.percent);
        } else {
            self.workshop_view.on_download_progress(prog);
        }
    }

    /// Finalizes a completed background Workshop SteamCMD operation, opening the dynamic
    /// Steam Guard modal when required or auto-launching queued batch downloads.
    pub fn on_workshop_op_done(&mut self, done: WorkshopOpDone) {
        match done {
            WorkshopOpDone::InstallSteamCmd(res) => {
                self.workshop_view.on_steamcmd_install_finished(&res);
                match res {
                    Ok(path) => {
                        let msg = format!("隔离 SteamCMD 已就绪：{}", path.display());
                        self.set_status(msg);
                        self.toasts
                            .push("官方隔离 SteamCMD 安装完成", ToastKind::Success);
                    }
                    Err(err) => {
                        self.set_status(err.clone());
                        self.toasts.push(err, ToastKind::Error);
                    }
                }
            }
            WorkshopOpDone::VerifyLogin(result) => {
                if result.needs_guard_code && !result.cancelled {
                    if let Some(WorkshopGuardRetryContext::VerifyLogin { attempts, .. }) =
                        self.workshop_guard_retry.as_mut()
                    {
                        if *attempts < 3 {
                            *attempts += 1;
                            self.workshop_view.on_settings_busy(false, "", -1);
                            self.workshop_view
                                .open_guard_dialog("验证 Steam 账号".to_string());
                            self.sync_workshop_focus();
                            self.set_status("Steam 需要邮箱/手机令牌验证码，请输入后继续");
                            return;
                        }
                    }
                }
                self.workshop_guard_retry = None;
                self.workshop_view.on_settings_verify_finished(&result);
                if result.success {
                    self.set_status("Steam 账号验证成功，已缓存隔离登录态");
                    self.toasts
                        .push("Steam 账号登录验证成功", ToastKind::Success);
                } else if result.cancelled {
                    self.set_status("已取消 Steam 账号验证");
                } else {
                    let msg = if result.message.trim().is_empty() {
                        "Steam 账号验证失败".to_string()
                    } else {
                        result.message.clone()
                    };
                    self.set_status(msg.clone());
                    self.toasts.push(msg, ToastKind::Error);
                }
            }
            WorkshopOpDone::Download { result, is_batch } => {
                if result.needs_guard_code && !result.cancelled {
                    let ctx_title = if is_batch {
                        "批量下载创意工坊壁纸".to_string()
                    } else {
                        format!("下载壁纸 {}", self.workshop_view.active_download_title)
                    };
                    self.workshop_view.download_active = false;
                    self.workshop_view.open_guard_dialog(ctx_title);
                    self.sync_workshop_focus();
                    self.set_status("下载需要 Steam 令牌验证，请输入验证码继续");
                    return;
                }

                let prev_ctx = self.workshop_guard_retry.take();
                if result.success {
                    if let Some(WorkshopGuardRetryContext::DownloadBatch { items, .. }) = prev_ctx {
                        for (id, _, _) in items {
                            self.workshop_view.downloaded_ids.insert(id);
                        }
                    }
                }
                self.workshop_view.on_download_finished(&result, is_batch);
                #[cfg(not(test))]
                self.workshop_view.reload_config();

                if result.success {
                    self.pending_wallpaper_scan = true;
                    self.pending_workshop_junk_probe = true;
                    let msg = if result.message.trim().is_empty() {
                        "工坊壁纸下载完成，已入库".to_string()
                    } else {
                        result.message.clone()
                    };
                    self.set_status(msg.clone());
                    self.toasts.push(msg, ToastKind::Success);
                } else if result.cancelled {
                    self.set_status("已取消工坊下载");
                    self.toasts.push("已取消工坊下载", ToastKind::Info);
                } else {
                    let msg = if result.message.trim().is_empty() {
                        "工坊壁纸下载失败".to_string()
                    } else {
                        result.message.clone()
                    };
                    self.set_status(msg.clone());
                    self.toasts.push(msg, ToastKind::Error);
                }

                if !result.cancelled && !result.needs_guard_code {
                    let queued = self.workshop_view.drain_download_queue();
                    if !queued.is_empty() {
                        let cfg = self.workshop_view.config.clone();
                        let target_dir = if cfg.download_dir.trim().is_empty() {
                            workshop_store::default_download_dir()
                                .to_string_lossy()
                                .into_owned()
                        } else {
                            cfg.download_dir.clone()
                        };
                        let (first_id, first_title, _) = queued[0].clone();
                        let label = if queued.len() == 1 {
                            first_title
                        } else {
                            format!("{first_title} 等 {} 项", queued.len())
                        };
                        self.workshop_view
                            .start_download_state(first_id, label, target_dir);
                        self.workshop_guard_retry =
                            Some(WorkshopGuardRetryContext::DownloadBatch {
                                items: queued.clone(),
                                password: String::new(),
                            });
                        self.pending_workshop_op = Some(PendingWorkshopOp::DownloadBatch {
                            cfg,
                            items: queued,
                            password: String::new(),
                            guard_code: String::new(),
                        });
                    }
                }
            }
        }
    }

    /// Handles actions emitted by [`CleanupRadarView`] and [`LooseFilesView`].
    pub fn handle_cleanup_action(&mut self, action: CleanupAction) {
        match action {
            CleanupAction::RescanCleanupRadar | CleanupAction::RescanLooseFiles => {
                self.trigger_cleanup_scan();
                self.set_status("正在重新扫描桌面清理体检与散落文件...");
            }
            CleanupAction::RecycleSelected(paths) => {
                if self.cleanup_op_in_flight || paths.is_empty() {
                    return;
                }
                self.cleanup_op_in_flight = true;
                self.cleanup_radar_view.set_busy_recycling(true);
                let count = paths.len();
                self.pending_cleanup_op = Some(PendingCleanupOp::Recycle(paths));
                self.set_status(format!("正在安全移入回收站 ({count} 项)..."));
            }
            CleanupAction::RevealInExplorer(p) => {
                let _ = desktop_scan::reveal_in_explorer(&p);
            }
            CleanupAction::IgnoreAndProtect(p) => {
                self.config_store.add_protected_path(&p);
                let _ = self.config_store.save_atomic();
                self.toasts.push("已加入保护白名单", ToastKind::Success);
                self.set_status("已加入保护白名单并触发重新扫描");
                self.trigger_cleanup_scan();
            }
            CleanupAction::ExecuteLooseMoves(items) => {
                if self.cleanup_op_in_flight || items.is_empty() {
                    return;
                }
                self.cleanup_op_in_flight = true;
                self.loose_files_view.set_busy_moving(true);
                let count = items.len();
                self.pending_cleanup_op = Some(PendingCleanupOp::LooseMove(items));
                self.set_status(format!("正在归类整理 {count} 个散落文件..."));
            }
            CleanupAction::UndoTransaction(tx_id) => {
                if self.cleanup_op_in_flight {
                    return;
                }
                self.cleanup_op_in_flight = true;
                self.loose_files_view.set_busy_undoing(Some(tx_id.clone()));
                self.pending_cleanup_op = Some(PendingCleanupOp::UndoTx(tx_id));
                self.set_status("正在撤销选中的归类批次...");
            }
            CleanupAction::Toast { msg, kind } => {
                self.toasts.push(msg, kind);
            }
        }
    }

    /// Applies a completed desktop cleanup radar + loose-file + transaction scan payload.
    pub fn apply_cleanup_scan(&mut self, payload: CleanupScanPayload) {
        let finding_count = payload.summary.findings.len();
        let loose_count = payload.plan.len();
        self.cleanup_scanned_once = true;
        self.cleanup_radar_view.apply_scan_result(payload.summary);
        self.loose_files_view
            .apply_data(payload.plan, payload.transactions);
        self.set_status(format!(
            "桌面体检完成 · 发现 {finding_count} 条建议 · {loose_count} 个可归类散落文件"
        ));
    }

    /// Handles completion of an off-thread cleanup / loose-file / undo transaction.
    pub fn on_cleanup_op_done(&mut self, done: CleanupOpDone) {
        self.cleanup_op_in_flight = false;
        self.cleanup_radar_view.set_busy_recycling(false);
        self.loose_files_view.set_busy_moving(false);
        self.loose_files_view.set_busy_undoing(None);

        match done {
            CleanupOpDone::Recycle {
                moved,
                failed,
                errors,
            } => {
                let (msg, kind) = if failed == 0 && moved > 0 {
                    (
                        format!("已将 {moved} 项安全移入回收站（可随时从回收站还原）"),
                        ToastKind::Success,
                    )
                } else if moved > 0 {
                    let tail = errors.first().map(String::as_str).unwrap_or("");
                    (
                        format!("已移入回收站 {moved} 项，失败 {failed} 项 {tail}")
                            .trim()
                            .to_string(),
                        ToastKind::Warning,
                    )
                } else {
                    let reason = errors
                        .first()
                        .map(String::as_str)
                        .unwrap_or("未移入任何项目");
                    (format!("移入回收站未成功：{reason}"), ToastKind::Error)
                };
                self.set_status(&msg);
                self.toasts.push(msg, kind);
            }
            CleanupOpDone::LooseMove {
                moved,
                failed,
                errors,
            } => {
                let (msg, kind) = if failed == 0 && moved > 0 {
                    (
                        format!("已归类 {moved} 个散落文件，可在右侧历史记录一键撤销"),
                        ToastKind::Success,
                    )
                } else if moved > 0 {
                    let tail = errors.first().map(String::as_str).unwrap_or("");
                    (
                        format!("已归类 {moved} 个文件，失败 {failed} 个 {tail}")
                            .trim()
                            .to_string(),
                        ToastKind::Warning,
                    )
                } else {
                    let reason = errors
                        .first()
                        .map(String::as_str)
                        .unwrap_or("没有文件被移动");
                    (format!("归类未执行：{reason}"), ToastKind::Error)
                };
                self.set_status(&msg);
                self.toasts.push(msg, kind);
            }
            CleanupOpDone::UndoTx { tx_id: _, result } => match result {
                Ok(msg) => {
                    self.set_status(&msg);
                    self.toasts.push(msg, ToastKind::Success);
                }
                Err(err) => {
                    let msg = format!("撤销失败：{err}");
                    self.set_status(&msg);
                    self.toasts.push(msg, ToastKind::Error);
                }
            },
        }

        self.trigger_cleanup_scan();
        self.queue_bg_reload(BgReloadKind::DesktopOnly);
    }

    /// Handles actions emitted by [`MaintenanceView`].
    pub fn handle_maintenance_action(&mut self, action: MaintenanceAction) {
        match action {
            MaintenanceAction::ScanApps { include_uwp } => {
                self.maintenance_view.set_apps_loading(true);
                self.pending_maint_scan = Some(PendingMaintScan::Apps { include_uwp });
                self.set_status("正在扫描已安装软件列表...");
            }
            MaintenanceAction::ScanLeftovers { app, force_mode } => {
                let name = app.display_name.clone();
                self.maintenance_view
                    .set_leftovers_loading(app.clone(), force_mode);
                self.pending_maint_scan = Some(PendingMaintScan::Leftovers { app, force_mode });
                self.set_status(format!("正在扫描「{name}」残留文件与注册表项..."));
            }
            MaintenanceAction::ScanStartup => {
                self.maintenance_view.set_startup_loading(true);
                self.pending_maint_scan = Some(PendingMaintScan::Startup);
                self.set_status("正在扫描开机自启项...");
            }
            MaintenanceAction::ScanSystemJunk => {
                self.maintenance_view.set_junk_loading(true);
                self.pending_maint_scan = Some(PendingMaintScan::SystemJunk);
                self.set_status("正在扫描系统大头垃圾与孤立应用目录...");
            }
            MaintenanceAction::ScanSoftwareMove => {
                self.maintenance_view.set_move_loading(true);
                self.pending_maint_scan = Some(PendingMaintScan::SoftwareMove);
                self.set_status("正在扫描可搬家软件与目标 NTFS 分区...");
            }
            MaintenanceAction::RemoveAllGhosts(ghosts) => {
                if self.maintenance_view.is_busy_transaction() || ghosts.is_empty() {
                    return;
                }
                let count = ghosts.len();
                self.maintenance_view
                    .set_busy_transaction(true, Some(format!("正在清理 {count} 条幽灵项...")));
                self.pending_maint_op = Some(PendingMaintOp::RemoveGhosts(ghosts));
            }
            MaintenanceAction::RemoveSingleGhost(ghost) => {
                if self.maintenance_view.is_busy_transaction() {
                    return;
                }
                let name = ghost.display_name.clone();
                self.maintenance_view
                    .set_busy_transaction(true, Some(format!("正在清理幽灵项「{name}」...")));
                self.pending_maint_op = Some(PendingMaintOp::RemoveGhosts(vec![ghost]));
            }
            MaintenanceAction::UninstallApp { app, silent } => {
                if self.maintenance_view.is_busy_transaction() {
                    return;
                }
                let name = app.display_name.clone();
                self.maintenance_view
                    .set_busy_transaction(true, Some(format!("正在卸载「{name}」...")));
                self.pending_maint_op = Some(PendingMaintOp::Uninstall { app, silent });
            }
            MaintenanceAction::CleanSelectedLeftovers {
                app,
                items,
                force_mode,
            } => {
                if self.maintenance_view.is_busy_transaction() || items.is_empty() {
                    return;
                }
                let name = app.display_name.clone();
                self.maintenance_view
                    .set_busy_transaction(true, Some(format!("正在清理「{name}」残留...")));
                self.pending_maint_op = Some(PendingMaintOp::CleanLeftovers {
                    app,
                    items,
                    force_mode,
                });
            }
            MaintenanceAction::ToggleDeskPilotAutostart(enabled) => {
                if self.maintenance_view.is_busy_transaction() {
                    return;
                }
                self.maintenance_view
                    .set_busy_transaction(true, Some("正在更新开机自启设置...".to_string()));
                self.pending_maint_op = Some(PendingMaintOp::ToggleAutostart(enabled));
            }
            MaintenanceAction::RemoveStartupEntry(entry) => {
                if self.maintenance_view.is_busy_transaction() {
                    return;
                }
                let name = entry.name.clone();
                self.maintenance_view
                    .set_busy_transaction(true, Some(format!("正在移除启动项「{name}」...")));
                self.pending_maint_op = Some(PendingMaintOp::RemoveStartup(entry));
            }
            MaintenanceAction::CleanSelectedJunk(categories) => {
                if self.maintenance_view.is_busy_transaction() || categories.is_empty() {
                    return;
                }
                self.maintenance_view
                    .set_busy_transaction(true, Some("正在清理所选系统垃圾...".to_string()));
                self.pending_maint_op = Some(PendingMaintOp::CleanJunk(categories));
            }
            MaintenanceAction::ExecuteSoftwareMove { app, target_drive } => {
                if self.maintenance_view.is_busy_transaction() {
                    return;
                }
                let name = app.display_name.clone();
                self.maintenance_view.set_busy_transaction(
                    true,
                    Some(format!("正在搬家「{name}」至 {target_drive}: 盘...")),
                );
                self.pending_maint_op = Some(PendingMaintOp::MoveSoftware { app, target_drive });
            }
            MaintenanceAction::ExecuteSoftwareUndo(record) => {
                if self.maintenance_view.is_busy_transaction() {
                    return;
                }
                let name = record.app_name.clone();
                self.maintenance_view
                    .set_busy_transaction(true, Some(format!("正在还原「{name}」...")));
                self.pending_maint_op = Some(PendingMaintOp::UndoSoftwareMove(record));
            }
            MaintenanceAction::OpenFolder(p) => {
                let _ = desktop_scan::open_path(&p);
            }
            MaintenanceAction::RevealInExplorer(p) => {
                let _ = desktop_scan::reveal_in_explorer(&p);
            }
            MaintenanceAction::Toast { msg, kind } => {
                self.toasts.push(msg, kind);
            }
        }
    }

    /// Applies a completed read-only scan payload into [`MaintenanceView`].
    pub fn apply_maint_scan(&mut self, payload: MaintScanPayload) {
        match payload {
            MaintScanPayload::Apps(apps) => {
                let count = apps.len();
                self.maint_scanned[0] = true;
                self.maintenance_view.apply_apps_scan(apps);
                self.set_status(format!("软件列表扫描完成 · 共发现 {count} 款应用"));
            }
            MaintScanPayload::Leftovers {
                app,
                items,
                force_mode,
                still_present,
            } => {
                let count = items.len();
                let name = app.display_name.clone();
                self.maintenance_view
                    .apply_leftovers_scan(app, items, force_mode, still_present);
                self.set_status(format!("「{name}」残留扫描完成 · 共 {count} 项"));
            }
            MaintScanPayload::Startup {
                deskpilot_autostart,
                entries,
            } => {
                let count = entries.len();
                self.maint_scanned[1] = true;
                self.maintenance_view
                    .apply_startup_scan(deskpilot_autostart, entries);
                self.set_status(format!("开机自启扫描完成 · 共 {count} 项"));
            }
            MaintScanPayload::SystemJunk(categories) => {
                let count = categories.len();
                self.maint_scanned[2] = true;
                self.maintenance_view.apply_junk_scan(categories);
                self.set_status(format!("大头垃圾扫描完成 · 共 {count} 个分类"));
            }
            MaintScanPayload::SoftwareMove {
                drives,
                records,
                apps,
            } => {
                let count = apps.len();
                self.maint_scanned[3] = true;
                self.maintenance_view.apply_move_scan(drives, records, apps);
                self.set_status(format!("软件搬家扫描完成 · 可迁移 {count} 款应用"));
            }
        }
    }

    /// Updates live software-migration progress bar in [`MaintenanceView`].
    pub fn on_maint_move_progress(&mut self, prog: SoftwareMoveProgress) {
        self.maintenance_view.set_move_progress(Some(prog));
    }

    fn format_human_bytes(bytes: u64) -> String {
        const KB: f64 = 1024.0;
        const MB: f64 = KB * 1024.0;
        const GB: f64 = MB * 1024.0;
        let b = bytes as f64;
        if b >= GB {
            format!("{:.2} GB", b / GB)
        } else if b >= MB {
            format!("{:.1} MB", b / MB)
        } else if b >= KB {
            format!("{:.0} KB", b / KB)
        } else {
            format!("{bytes} B")
        }
    }

    fn format_maint_cleanup_toast(
        verb: &str,
        s: &CleanupExecutionSummary,
    ) -> (String, ToastKind) {
        let mut notes: Vec<&'static str> = Vec::new();
        if s.reboot_scheduled > 0 {
            notes.push("部分锁定文件已安排重启后删除");
        }
        if s.registry_preserved_due_to_file_failure {
            notes.push("因文件删除未完成已保留卸载注册表项");
        }
        if s.needs_elevation {
            notes.push("部分受保护项需管理员权限");
        }
        let freed_str = if s.freed_bytes > 0 {
            format!(" · 释放 {}", Self::format_human_bytes(s.freed_bytes))
        } else {
            String::new()
        };
        let suffix = if notes.is_empty() {
            String::new()
        } else {
            format!("（{}）", notes.join("；"))
        };
        let msg = format!(
            "{verb}：成功 {} 项，失败 {} 项{freed_str}{suffix}",
            s.succeeded, s.failed
        );
        let kind = if s.failed == 0 && !s.needs_elevation && !s.registry_preserved_due_to_file_failure
        {
            if s.reboot_scheduled > 0 {
                ToastKind::Warning
            } else {
                ToastKind::Success
            }
        } else if s.succeeded > 0 || s.reboot_scheduled > 0 {
            ToastKind::Warning
        } else {
            ToastKind::Error
        };
        (msg, kind)
    }

    /// Handles completion of an off-thread System Maintenance transaction.
    pub fn on_maint_op_done(&mut self, done: MaintOpDone) {
        self.maintenance_view.set_busy_transaction(false, None);
        self.maintenance_view.set_move_progress(None);

        match done {
            MaintOpDone::RemoveGhosts(summary) => {
                let (msg, kind) = Self::format_maint_cleanup_toast("幽灵项清理完成", &summary);
                self.set_status(&msg);
                self.toasts.push(msg, kind);
                let include_uwp = self.maintenance_view.apps_state.include_uwp();
                self.maintenance_view.set_apps_loading(true);
                self.pending_maint_scan = Some(PendingMaintScan::Apps { include_uwp });
            }
            MaintOpDone::Uninstall {
                app,
                run_result,
                still_present,
                leftovers,
            } => {
                let name = app.display_name.clone();
                let leftover_count = leftovers.len();
                self.maintenance_view.apply_leftovers_scan(
                    app,
                    leftovers,
                    false,
                    still_present,
                );
                let (msg, kind) = match run_result {
                    Ok(()) if !still_present => (
                        format!("「{name}」卸载完成 · 检测到 {leftover_count} 项可审阅残留"),
                        ToastKind::Success,
                    ),
                    Ok(()) => (
                        format!(
                            "「{name}」官方卸载已退出但应用仍在列表中 · 可使用强力残留扫描处理"
                        ),
                        ToastKind::Warning,
                    ),
                    Err(err) => (
                        format!("「{name}」官方卸载未完成：{err} · 已展示残留审阅面板"),
                        ToastKind::Warning,
                    ),
                };
                self.set_status(&msg);
                self.toasts.push(msg, kind);
                let include_uwp = self.maintenance_view.apps_state.include_uwp();
                self.maintenance_view.set_apps_loading(true);
                self.pending_maint_scan = Some(PendingMaintScan::Apps { include_uwp });
            }
            MaintOpDone::CleanLeftovers {
                app: _,
                force_mode: _,
                summary,
            } => {
                let (msg, kind) = Self::format_maint_cleanup_toast("残留清理完成", &summary);
                self.set_status(&msg);
                self.toasts.push(msg, kind);
                if summary.failed == 0 && !summary.registry_preserved_due_to_file_failure {
                    self.maintenance_view.apps_state.close_leftover_panel();
                }
                let include_uwp = self.maintenance_view.apps_state.include_uwp();
                self.maintenance_view.set_apps_loading(true);
                self.pending_maint_scan = Some(PendingMaintScan::Apps { include_uwp });
            }
            MaintOpDone::ToggleAutostart { enabled, result } => {
                match result {
                    Ok(()) => {
                        let msg = if enabled {
                            "已开启 DeskPilot 开机自启"
                        } else {
                            "已关闭 DeskPilot 开机自启"
                        };
                        self.set_status(msg);
                        self.toasts.push(msg, ToastKind::Success);
                    }
                    Err(err) => {
                        let msg = format!("开机自启设置失败：{err}");
                        self.set_status(&msg);
                        self.toasts.push(msg, ToastKind::Error);
                    }
                }
                self.maintenance_view.set_startup_loading(true);
                self.pending_maint_scan = Some(PendingMaintScan::Startup);
            }
            MaintOpDone::RemoveStartup { name, result } => {
                match result {
                    Ok(()) => {
                        let msg = format!("已移除开机启动项「{name}」");
                        self.set_status(&msg);
                        self.toasts.push(msg, ToastKind::Success);
                    }
                    Err(err) => {
                        let msg = format!("移除启动项「{name}」失败：{err}");
                        self.set_status(&msg);
                        self.toasts.push(msg, ToastKind::Error);
                    }
                }
                self.maintenance_view.set_startup_loading(true);
                self.pending_maint_scan = Some(PendingMaintScan::Startup);
            }
            MaintOpDone::CleanJunk(summary) => {
                let (msg, kind) = Self::format_maint_cleanup_toast("系统垃圾清理完成", &summary);
                self.set_status(&msg);
                self.toasts.push(msg, kind);
                self.maintenance_view.set_junk_loading(true);
                self.pending_maint_scan = Some(PendingMaintScan::SystemJunk);
            }
            MaintOpDone::MoveSoftware { app_name, result } => {
                let (msg, kind) = if result.success {
                    let tail = if result.warnings.is_empty() {
                        String::new()
                    } else {
                        format!("（{}）", result.warnings[0])
                    };
                    (
                        format!("「{app_name}」已搬家并通过联接验证{tail}"),
                        if result.warnings.is_empty() {
                            ToastKind::Success
                        } else {
                            ToastKind::Warning
                        },
                    )
                } else {
                    let elev = if result.needs_elevation {
                        "（需管理员权限）"
                    } else {
                        ""
                    };
                    (
                        format!("「{app_name}」搬家失败{elev}：{}", result.message),
                        ToastKind::Error,
                    )
                };
                self.set_status(&msg);
                self.toasts.push(msg, kind);
                self.maintenance_view.set_move_loading(true);
                self.pending_maint_scan = Some(PendingMaintScan::SoftwareMove);
            }
            MaintOpDone::UndoSoftwareMove { app_name, result } => {
                let (msg, kind) = if result.success {
                    (format!("「{app_name}」已完整还原至原目录"), ToastKind::Success)
                } else {
                    let elev = if result.needs_elevation {
                        "（需管理员权限）"
                    } else {
                        ""
                    };
                    (
                        format!("「{app_name}」还原失败{elev}：{}", result.message),
                        ToastKind::Error,
                    )
                };
                self.set_status(&msg);
                self.toasts.push(msg, kind);
                self.maintenance_view.set_move_loading(true);
                self.pending_maint_scan = Some(PendingMaintScan::SoftwareMove);
            }
        }
    }

    fn activate_demo_button(&mut self, index: usize) {
        match index {
            0 => {
                self.set_status("主要按钮 (Primary) 验收通过 · Toast 轻提示已弹出");
                self.toasts
                    .push("Primary 按钮响应正常 · 硬件加速渲染就绪", ToastKind::Success);
            }
            1 => {
                self.modal_purpose = ModalPurpose::DemoDialog;
                self.modal.show(
                    "模块 0 玻璃弹窗验收",
                    "此 ModalState 渲染于顶层独立 Overlay 图层，绝不被 ScrollView 或卡片裁剪，支持 Esc 取消 / Enter 确认 / 遮罩关闭。",
                    "验收通过",
                    "关闭",
                    false,
                );
                self.set_status("已打开 Secondary 按钮演示玻璃弹窗");
            }
            2 => {
                self.set_status("幽灵按钮 (Ghost) 验收通过");
                self.toasts
                    .push("Ghost 幽灵按钮 · 轻量化提示测试", ToastKind::Info);
            }
            3 => {
                self.set_status("胶囊强调 (PillAccent) 验收通过");
                self.toasts
                    .push("PillAccent 胶囊强调 · 警告样式预览", ToastKind::Warning);
            }
            4 => {
                self.set_status("危险按钮 (Danger) 验收通过");
                self.toasts
                    .push("Danger 危险按钮 · 高亮警示预览", ToastKind::Error);
            }
            _ => {}
        }
    }

    fn sync_widget_studio_ai_status(&mut self) {
        let ai = ai_store::load_ai_config(&self.config_store);
        let configured =
            !ai_store::requires_api_key(&ai.base_url) || !ai.api_key_plain.trim().is_empty();
        self.widget_studio_view.set_ai_key_configured(configured);
    }

    fn sync_ai_views_from_config(&mut self, include_translate: bool) {
        if include_translate {
            self.ai_translate_view.sync_from_config(&self.config_store);
        }
        self.autowatch_view.sync_from_config(&self.config_store);
        self.sync_widget_studio_ai_status();
        self.settings_view.sync_from_store(&self.config_store);
    }

    fn handle_ai_translate_actions(&mut self, actions: Vec<AiTranslateAction>) {
        for act in actions {
            self.handle_ai_translate_action(act);
        }
    }

    pub fn handle_ai_translate_action(&mut self, action: AiTranslateAction) {
        match action {
            AiTranslateAction::SaveConfigAndMaybeRetranslate {
                ai,
                translate,
                retranslate,
            } => {
                if let Err(err) = ai_store::save_ai_config(&mut self.config_store, &ai) {
                    self.toasts
                        .push(format!("保存 AI 配置失败：{err}"), ToastKind::Error);
                    return;
                }
                ai_store::save_translate_config(&mut self.config_store, &translate);
                let _ = self.config_store.save_atomic();
                self.sync_ai_views_from_config(false);
                if retranslate {
                    let text = self.ai_translate_view.source_text().to_string();
                    if !text.trim().is_empty() {
                        let model = ai_store::resolve_translate_model(&ai, &translate.model_tier);
                        self.ai_translate_view.on_stream_started(model);
                        self.pending_translate_start = Some((text, ai, translate));
                    }
                }
            }
            AiTranslateAction::StartTranslate {
                text,
                ai,
                translate,
            } => {
                let model = ai_store::resolve_translate_model(&ai, &translate.model_tier);
                self.ai_translate_view.on_stream_started(model);
                self.pending_translate_start = Some((text, ai, translate));
                self.set_status("正在连接 DeepSeek 实时流式翻译...");
            }
            AiTranslateAction::StopTranslate => {
                self.cancel_translate = true;
                self.set_status("正在停止流式翻译...");
            }
            AiTranslateAction::TriggerScreenshotTranslate => {
                if ipc_client::trigger_screenshot_translate().is_none() {
                    self.toasts.push(
                        "常驻宿主未运行，无法唤起截屏翻译浮窗",
                        ToastKind::Warning,
                    );
                } else {
                    self.set_status("已唤起截屏 OCR & DeepSeek 翻译浮窗");
                }
            }
            AiTranslateAction::TestDeepSeekConnection(ai) => {
                self.pending_translate_test = Some(ai);
                self.set_status("正在测试 DeepSeek 接口连通性...");
            }
            AiTranslateAction::SaveTranslateSettingsModal { mut ai, translate } => {
                if !ai.api_key_plain.trim().is_empty() {
                    ai.enabled = true;
                }
                if let Err(err) = ai_store::save_ai_config(&mut self.config_store, &ai) {
                    self.toasts
                        .push(format!("保存 DeepSeek 配置失败：{err}"), ToastKind::Error);
                    return;
                }
                ai_store::save_translate_config(&mut self.config_store, &translate);
                let _ = self.config_store.save_atomic();
                let _ = ipc_client::sync_translate_hotkey();
                let _ = ipc_client::refresh_tray();
                self.pending_translate_hotkey_probe = true;
                self.sync_ai_views_from_config(false);
                self.set_status("DeepSeek 翻译配置已保存");
                self.toasts
                    .push("DeepSeek 翻译配置已保存", ToastKind::Success);
            }
            AiTranslateAction::CopyText(s) => {
                if ime_input::write_clipboard_text(self.owner_hwnd, &s) {
                    self.toasts.push("译文已复制到剪贴板", ToastKind::Success);
                } else {
                    self.toasts.push("写入剪贴板失败", ToastKind::Error);
                }
            }
            AiTranslateAction::ReadClipboardAndTranslate => {
                let clip = ime_input::read_clipboard_text(self.owner_hwnd).unwrap_or_default();
                if clip.trim().is_empty() {
                    self.toasts
                        .push("剪贴板为空，未读取到可翻译文本", ToastKind::Warning);
                } else if let Some(act) = self.ai_translate_view.set_source_and_trigger(clip) {
                    self.handle_ai_translate_action(act);
                }
            }
            AiTranslateAction::Toast { msg, kind } => {
                self.toasts.push(msg, kind);
            }
        }
    }

    fn handle_autowatch_actions(&mut self, actions: Vec<AutoWatchAction>) {
        for act in actions {
            self.handle_autowatch_action(act);
        }
    }

    pub fn handle_autowatch_action(&mut self, action: AutoWatchAction) {
        match action {
            AutoWatchAction::SaveAutoWatch {
                cfg,
                restart_daemon,
            } => {
                ai_store::save_autowatch_config(&mut self.config_store, &cfg);
                let _ = self.config_store.save_atomic();
                self.settings_view.sync_from_store(&self.config_store);
                if restart_daemon {
                    let _ = ipc_client::daemon_action("restart");
                }
                let _ = ipc_client::refresh_tray();
                self.pending_daemon_status_probe = true;
                let msg = if cfg.enabled {
                    "自动入区守护配置已保存并生效"
                } else {
                    "自动入区守护已关闭"
                };
                self.set_status(msg);
                self.toasts.push(msg, ToastKind::Success);
            }
            AutoWatchAction::UpdateCooldownOnly(secs) => {
                self.config_store
                    .set_i32(("AutoWatch", "CooldownSeconds"), secs);
                let _ = self.config_store.save_atomic();
                self.settings_view.sync_from_store(&self.config_store);
                let _ = ipc_client::daemon_action("cooldown");
                let msg = format!("守护防抖冷静期已更新为 {secs} 秒");
                self.set_status(msg.clone());
                self.toasts.push(msg, ToastKind::Success);
            }
            AutoWatchAction::TriggerDaemonNow => {
                let resp = ipc_client::daemon_action("trigger");
                self.pending_daemon_status_probe = true;
                match resp {
                    Some(r) if r.ok => {
                        let raw = r.message.trim();
                        let msg = if !raw.is_empty() && !is_terse_ipc_token(raw) {
                            raw.to_string()
                        } else {
                            "已触发后台守护立即整理".to_string()
                        };
                        self.set_status(msg.clone());
                        self.toasts.push(msg, ToastKind::Success);
                        self.queue_bg_reload(BgReloadKind::DesktopOnly);
                    }
                    Some(r) => {
                        let msg = if !r.message.trim().is_empty() {
                            r.message.trim().to_string()
                        } else {
                            "后台守护立即整理执行失败".to_string()
                        };
                        self.set_status(msg.clone());
                        self.toasts.push(msg, ToastKind::Warning);
                    }
                    None => {
                        self.toasts
                            .push("常驻宿主未运行，无法触发后台守护", ToastKind::Warning);
                    }
                }
            }
            AutoWatchAction::RefreshDaemonStatus => {
                self.pending_daemon_status_probe = true;
            }
            AutoWatchAction::OpenDiagLogDir => {
                let dir = ai_store::diag_log_dir();
                let _ = std::fs::create_dir_all(&dir);
                let dir_str = dir.to_string_lossy().into_owned();
                if !desktop_scan::open_path(&dir_str) {
                    self.toasts.push(
                        format!("无法打开诊断日志目录：{dir_str}"),
                        ToastKind::Error,
                    );
                }
            }
            AutoWatchAction::SaveAiConfig(ai) => {
                if let Err(err) = ai_store::save_ai_config(&mut self.config_store, &ai) {
                    self.toasts
                        .push(format!("保存 AI 配置失败：{err}"), ToastKind::Error);
                    return;
                }
                let _ = self.config_store.save_atomic();
                let _ = ipc_client::sync_translate_hotkey();
                self.sync_ai_views_from_config(true);
                self.set_status("AI 接口配置已加密保存");
                self.toasts
                    .push("AI 接口配置已加密保存", ToastKind::Success);
            }
            AutoWatchAction::RunAiDesktopDiagnostics(ai) => {
                if let Err(err) = ai_store::save_ai_config(&mut self.config_store, &ai) {
                    self.toasts
                        .push(format!("保存 AI 配置失败：{err}"), ToastKind::Error);
                    return;
                }
                let _ = self.config_store.save_atomic();
                let _ = ipc_client::sync_translate_hotkey();
                self.sync_ai_views_from_config(true);
                self.autowatch_view.set_ai_busy(true);
                self.pending_ai_diag = Some(ai);
                self.set_status("正在请求 AI 智能分区建议...");
            }
            AutoWatchAction::AdoptAiSuggestion {
                full_path,
                suggested_zone_id,
                item_name,
                zone_name,
            } => {
                let zone_exists = self
                    .config_store
                    .zones()
                    .iter()
                    .any(|z| z.id.eq_ignore_ascii_case(&suggested_zone_id));
                if !zone_exists {
                    self.toasts
                        .push("目标分区已不存在，无法采纳建议", ToastKind::Warning);
                    return;
                }
                self.config_store
                    .set_manual_zone_override(&full_path, &suggested_zone_id);
                let _ = self.config_store.save_atomic();
                let _ = ipc_client::sync_zones();
                self.autowatch_view.mark_suggestion_adopted(&full_path);
                self.queue_bg_reload(BgReloadKind::DesktopOnly);
                let msg = format!("已采纳：{item_name} → {zone_name}");
                self.set_status(msg.clone());
                self.toasts.push(msg, ToastKind::Success);
            }
            AutoWatchAction::Toast { msg, kind } => {
                self.toasts.push(msg, kind);
            }
        }
    }

    fn handle_widget_studio_actions(&mut self, hwnd: HWND, actions: Vec<WidgetStudioAction>) {
        for act in actions {
            self.handle_widget_studio_action(hwnd, act);
        }
    }

    pub fn handle_widget_studio_action(&mut self, hwnd: HWND, action: WidgetStudioAction) {
        match action {
            WidgetStudioAction::GenerateWithAi { prompt } => {
                let ai = ai_store::load_ai_config(&self.config_store);
                self.widget_studio_view.on_generate_started();
                self.pending_widget_generate = Some((prompt, ai));
                self.set_status("正在调用 AI 生成液态玻璃小工具...");
            }
            WidgetStudioAction::CancelGenerate => {
                self.cancel_widget_generate = true;
                self.set_status("正在取消 AI 小工具生成...");
            }
            WidgetStudioAction::OpenAiSettings => {
                self.select_tab(ConsoleTab::Settings);
                self.settings_view.set_section("autowatch");
            }
            WidgetStudioAction::CopyWebPrompt(prompt) => {
                let full = widget_studio_store::build_web_ai_user_prompt(&prompt);
                if ime_input::write_clipboard_text(hwnd, &full) {
                    self.toasts.push(
                        "已复制完整 Prompt 到剪贴板，可粘贴到网页 AI 对话框",
                        ToastKind::Success,
                    );
                } else {
                    self.toasts.push("写入剪贴板失败", ToastKind::Error);
                }
            }
            WidgetStudioAction::ImportFromClipboard => {
                let raw = ime_input::read_clipboard_text(hwnd).unwrap_or_default();
                if raw.trim().is_empty() {
                    self.toasts.push(
                        "剪贴板为空，请先复制 AI 返回的组件代码",
                        ToastKind::Warning,
                    );
                    return;
                }
                let res = widget_studio_store::try_parse_ai_generated_bundle(&raw)
                    .and_then(|(m, l)| widget_studio_store::validate_and_dry_run(&m, &l));
                let ok = res.is_ok();
                self.widget_studio_view.apply_imported_bundle(res, "剪贴板");
                if ok {
                    self.toasts.push(
                        "已从剪贴板导入并通过 QuickJS 试运行",
                        ToastKind::Success,
                    );
                } else {
                    self.toasts.push(
                        "剪贴板组件校验失败，请展开代码区查看错误提示",
                        ToastKind::Error,
                    );
                }
            }
            WidgetStudioAction::ImportDpWidgetFile => {
                #[cfg(not(test))]
                {
                    if let Some(path) = pick_dpwidget_open_dialog(hwnd) {
                        let res = widget_studio_store::import_dpwidget_zip(&path);
                        let ok = res.is_ok();
                        self.widget_studio_view
                            .apply_imported_bundle(res, ".dpwidget 文件");
                        if ok {
                            self.toasts.push(
                                format!("已导入组件包：{}", path.display()),
                                ToastKind::Success,
                            );
                        } else {
                            self.toasts
                                .push("导入 .dpwidget 失败，请检查文件完整性", ToastKind::Error);
                        }
                    }
                }
                #[cfg(test)]
                let _ = hwnd;
            }
            WidgetStudioAction::ExportDpWidgetFile(pkg) => {
                #[cfg(not(test))]
                {
                    let def_name = format!("{}.dpwidget", pkg.id);
                    if let Some(dest) = save_dpwidget_dialog(hwnd, &def_name) {
                        match widget_studio_store::export_dpwidget_zip(&pkg, &dest) {
                            Ok(()) => {
                                self.toasts.push(
                                    format!("已导出组件包：{}", dest.display()),
                                    ToastKind::Success,
                                );
                            }
                            Err(err) => {
                                self.toasts
                                    .push(format!("导出 .dpwidget 失败：{err}"), ToastKind::Error);
                            }
                        }
                    }
                }
                #[cfg(test)]
                let _ = (hwnd, pkg);
            }
            WidgetStudioAction::SavePackage {
                manifest_json,
                logic_js,
                mut meta,
                enable_on_desktop,
            } => {
                meta.enabled = enable_on_desktop;
                match widget_studio_store::save_package(&manifest_json, &logic_js, &meta) {
                    Ok(pkg) => {
                        let name = pkg.manifest.name.clone();
                        widget_studio_store::sync_host_custom_widgets();
                        self.widget_studio_view.on_package_saved(pkg);
                        self.pending_widget_packages_scan = true;
                        self.queue_bg_reload(BgReloadKind::CustomWidgetsOnly);
                        let msg = if enable_on_desktop {
                            format!("已保存并上架桌面：{name}")
                        } else {
                            format!("已保存到组件库：{name}")
                        };
                        self.set_status(msg.clone());
                        self.toasts.push(msg, ToastKind::Success);
                    }
                    Err(err) => {
                        self.toasts
                            .push(format!("保存小工具失败：{err}"), ToastKind::Error);
                    }
                }
            }
            WidgetStudioAction::TogglePackageEnabled { id, enabled } => {
                let dir = widget_studio_store::custom_widgets_root().join(&id);
                match beauty_view::set_custom_widget_enabled(&dir, enabled) {
                    Ok(()) => {
                        widget_studio_store::sync_host_custom_widgets();
                        self.pending_widget_packages_scan = true;
                        self.queue_bg_reload(BgReloadKind::CustomWidgetsOnly);
                        let msg = if enabled {
                            format!("已启用桌面小工具：{id}")
                        } else {
                            format!("已停用桌面小工具：{id}")
                        };
                        self.set_status(msg.clone());
                        self.toasts.push(msg, ToastKind::Success);
                    }
                    Err(err) => {
                        self.toasts
                            .push(format!("切换组件状态失败：{err}"), ToastKind::Error);
                    }
                }
            }
            WidgetStudioAction::DeletePackage(id) => {
                match widget_studio_store::delete_package(&id) {
                    Ok(()) => {
                        widget_studio_store::sync_host_custom_widgets();
                        self.widget_studio_view.on_package_deleted(&id);
                        self.pending_widget_packages_scan = true;
                        self.queue_bg_reload(BgReloadKind::CustomWidgetsOnly);
                        let msg = format!("已删除自定义小工具：{id}");
                        self.set_status(msg.clone());
                        self.toasts.push(msg, ToastKind::Success);
                    }
                    Err(err) => {
                        self.toasts
                            .push(format!("删除小工具失败：{err}"), ToastKind::Error);
                    }
                }
            }
            WidgetStudioAction::GoToBeautyWidgets => {
                self.select_tab(ConsoleTab::Beauty);
                self.beauty_view.set_subpage(BeautySubPage::Widgets);
                self.queue_bg_reload(BgReloadKind::CustomWidgetsOnly);
            }
            WidgetStudioAction::Toast { msg, kind } => {
                self.toasts.push(msg, kind);
            }
        }
    }

    fn handle_dropdown_event(&mut self, ev: DropdownEvent) {
        if let DropdownEvent::Selected(idx) = ev {
            match idx {
                0 => self.set_theme(ThemeMode::LumeDark),
                1 => self.set_theme(ThemeMode::LumeGlass),
                2 => self.set_theme(ThemeMode::LumeLight),
                _ => {
                    let chosen = self.skin_dropdown.selected_label().to_string();
                    self.set_status(format!("光学皮肤下拉选择: {}", chosen));
                    self.toasts
                        .push(format!("已选择预设 · {}", chosen), ToastKind::Success);
                }
            }
        }
    }

    fn handle_modal_action(&mut self, action: ModalAction) -> (bool, ShellCommand) {
        match action {
            ModalAction::None => (false, ShellCommand::None),
            ModalAction::Confirmed => {
                let purpose = std::mem::take(&mut self.modal_purpose);
                match purpose {
                    ModalPurpose::ConfirmExit => (true, ShellCommand::ExitAll),
                    ModalPurpose::DemoDialog => {
                        self.set_status("模块 0 玻璃弹窗验收已确认");
                        self.toasts
                            .push("ModalState 交互验收通过", ToastKind::Success);
                        (true, ShellCommand::None)
                    }
                    ModalPurpose::None => (true, ShellCommand::None),
                }
            }
            ModalAction::Cancelled => {
                self.modal_purpose = ModalPurpose::None;
                self.set_status("弹窗已关闭");
                (true, ShellCommand::None)
            }
        }
    }

    // -----------------------------------------------------------------------
    // Complete 1:1 Direct2D Frame Rendering
    // -----------------------------------------------------------------------

    /// Paints the entire 5-row frameless shell, Module 0 workbench, and top-most overlays.
    pub fn paint(&mut self, painter: &mut FramePainter<'_>) {
        let palette = self.theme.palette();
        let layout = self.layout.clone();

        // 1. Frameless rounded shell backdrop + ambient shadow
        self.paint_shell_chrome(painter, &layout, &palette);

        // 2. Row 0: 36px frameless titlebar (brand DP badge + stats + 6 crisp vector buttons)
        self.paint_titlebar(painter, &layout, &palette);

        // 3. Row 1: Centered 7-pill navigation bar + right 210×38 search box
        self.paint_nav_row(painter, &layout, &palette);

        // 4. Row 2: Contextual slim sub-navigation bar (auto-collapsed on single-view groups)
        self.paint_subnav_row(painter, &layout, &palette);

        // 5. Row 3: Active module view clipped strictly inside `layout.content_rect`
        painter.push_clip(layout.content_rect);
        match self.active_tab {
            ConsoleTab::ZonesMap => {
                self.zones_view.paint(
                    painter,
                    layout.content_rect,
                    &palette,
                    &self.config_store,
                    &self.desktop_entries,
                    self.wallpaper_bmp.as_ref(),
                );
            }
            ConsoleTab::StorageMap => {
                self.storage_view.paint(
                    painter,
                    layout.content_rect,
                    &self.desktop_entries,
                    self.theme,
                    &palette,
                );
            }
            ConsoleTab::Settings => {
                self.settings_view.paint(
                    painter,
                    layout.content_rect,
                    &palette,
                    &self.config_store,
                    &self.desktop_entries,
                );
            }
            ConsoleTab::Beauty => {
                self.beauty_view.paint(
                    painter,
                    layout.content_rect,
                    &palette,
                    &self.config_store,
                );
            }
            ConsoleTab::Wallpapers if self.is_my_wallpapers_active() => {
                self.wallpapers_view.paint(
                    painter,
                    layout.content_rect,
                    &palette,
                    &self.config_store,
                    &mut self.cover_cache,
                );
            }
            ConsoleTab::Wallpapers if self.is_workshop_active() => {
                self.workshop_view.paint(
                    painter,
                    layout.content_rect,
                    self.theme,
                    &palette,
                    &mut self.workshop_cover_cache,
                );
            }
            ConsoleTab::CleanupRadar => {
                self.cleanup_radar_view.paint(
                    painter,
                    layout.content_rect,
                    self.theme,
                    &palette,
                );
            }
            ConsoleTab::LooseFiles => {
                self.loose_files_view.paint(
                    painter,
                    layout.content_rect,
                    self.theme,
                    &palette,
                );
            }
            ConsoleTab::Maintenance => {
                self.maintenance_view.paint(
                    painter,
                    layout.content_rect,
                    self.theme,
                    &palette,
                );
            }
            ConsoleTab::AiTranslate => {
                self.ai_translate_view.paint(
                    painter,
                    layout.content_rect,
                    self.theme,
                    &palette,
                );
            }
            ConsoleTab::AutoWatchAi => {
                self.autowatch_view.paint(
                    painter,
                    layout.content_rect,
                    self.theme,
                    &palette,
                );
            }
            ConsoleTab::WidgetStudio => {
                self.widget_studio_view.paint(
                    painter,
                    layout.content_rect,
                    self.theme,
                    &palette,
                );
            }
            _ => {
                self.paint_content_workbench(painter, &layout, &palette);
            }
        }
        painter.pop_clip();

        // 6. Row 4: Whisper-quiet 24px bottom status log bar
        self.paint_statusbar(painter, &layout, &palette);

        // 7. Unclipped Top-Level Overlay Pass (strictly Dropdown -> Modal -> Toast)
        if self.active_tab == ConsoleTab::ZonesMap {
            self.zones_view.paint_overlays(painter, &palette);
        } else if self.active_tab == ConsoleTab::Settings {
            self.settings_view.paint_overlays(painter, &palette);
        } else if self.is_my_wallpapers_active() {
            self.wallpapers_view
                .paint_overlays(painter, layout.window_rect, &palette);
        } else if self.is_workshop_active() {
            self.workshop_view.paint_overlay(
                painter,
                layout.shell_rect,
                self.theme,
                &palette,
                &mut self.workshop_cover_cache,
            );
        } else if self.active_tab == ConsoleTab::Maintenance {
            self.maintenance_view.paint_overlay(
                painter,
                layout.shell_rect,
                self.theme,
                &palette,
            );
        } else if self.active_tab == ConsoleTab::AiTranslate {
            self.ai_translate_view.paint_overlay(
                painter,
                layout.shell_rect,
                self.theme,
                &palette,
            );
        } else if self.active_tab == ConsoleTab::WidgetStudio {
            self.widget_studio_view.paint_overlay(
                painter,
                layout.shell_rect,
                self.theme,
                &palette,
            );
        } else {
            self.skin_dropdown
                .paint_overlay(painter, layout.shell_rect, self.theme, &palette);
        }

        if self.modal.open {
            if layout.shell_radius > 0.5 {
                painter.push_rounded_clip(layout.shell_rect, layout.shell_radius);
                self.modal
                    .paint(painter, layout.shell_rect, self.theme, &palette);
                painter.pop_layer();
            } else {
                self.modal
                    .paint(painter, layout.shell_rect, self.theme, &palette);
            }
        }

        self.toasts
            .paint(painter, layout.shell_rect, self.theme, &palette);

        // Top-most floating tooltip for the 6 titlebar chrome icons
        self.paint_titlebar_tooltip(painter, &layout, &palette);
    }

    fn paint_shell_chrome(
        &self,
        painter: &mut FramePainter<'_>,
        layout: &ShellLayout,
        palette: &ThemePalette,
    ) {
        let shell = layout.shell_rect;
        let radius = layout.shell_radius;

        // Soft ambient multi-layer drop shadow inside 16px margin (never blurs interior text).
        if !layout.maximized {
            painter.draw_soft_shadow(shell, radius, palette.shadow_color, 15.0, 4.0);
        }

        match self.theme {
            ThemeMode::LumeDark => {
                painter.fill_rounded_rect(shell, radius, palette.shell_wash);
                painter.draw_top_specular_line(shell, radius, Color::WHITE.with_alpha(0.14));
                let rim = ThemePalette::glass_rim_stops(self.theme);
                painter.stroke_rounded_rect_diag_gradient(shell, radius, &rim, 1.0);
            }
            ThemeMode::LumeGlass => {
                let stops = palette.shell_gradient_stops();
                painter.fill_rounded_rect_vgradient(shell, radius, &stops);
                let sheen = ThemePalette::top_dome_sheen_stops(self.theme);
                painter.fill_rounded_rect_vgradient(shell, radius, &sheen);
                painter.draw_top_specular_line(shell, radius, Color::WHITE.with_alpha(0.28));
                let rim = ThemePalette::glass_rim_stops(self.theme);
                painter.stroke_rounded_rect_diag_gradient(shell, radius, &rim, 1.0);
            }
            ThemeMode::LumeLight => {
                painter.fill_rounded_rect(shell, radius, palette.shell_wash);
                painter.stroke_rounded_rect(shell, radius, palette.glass_rim_highlight, 1.0);
            }
        }
    }

    fn paint_titlebar(
        &self,
        painter: &mut FramePainter<'_>,
        layout: &ShellLayout,
        palette: &ThemePalette,
    ) {
        // Left: 18×18 refined DP brand badge + "DeskPilot" + subtle theme dot
        let badge_size = 18.0;
        let badge_rect = Rect::new(
            layout.brand_rect.x,
            layout.brand_rect.center_y() - badge_size * 0.5,
            badge_size,
            badge_size,
        );
        let badge_stops = [
            (0.0, palette.accent.lerp(Color::WHITE, 0.14)),
            (1.0, palette.accent.lerp(Color::BLACK, 0.12)),
        ];
        painter.fill_rounded_rect_vgradient(badge_rect, 5.5, &badge_stops);
        painter.stroke_rounded_rect(badge_rect, 5.5, Color::WHITE.with_alpha(0.26), 0.75);
        painter.draw_text(
            "DP",
            badge_rect,
            TextStyle::new(9.0)
                .with_weight(FontWeight::Bold)
                .with_align(TextAlign::Center)
                .with_valign(VerticalAlign::Center)
                .with_ellipsis(false),
            Color::WHITE,
        );

        let brand_text_rect = Rect::new(
            badge_rect.right() + 8.0,
            layout.brand_rect.y,
            72.0,
            layout.brand_rect.h,
        );
        painter.draw_text(
            "DeskPilot",
            brand_text_rect,
            TextStyle::new(13.0)
                .with_weight(FontWeight::SemiBold)
                .with_align(TextAlign::Leading)
                .with_valign(VerticalAlign::Center)
                .with_ellipsis(false),
            palette.fg_primary,
        );

        // Subtle product theme indicator dot + short mode label (zero debug wording)
        let dot_cx = brand_text_rect.right() + 6.0;
        let dot_cy = layout.brand_rect.center_y();
        if dot_cx + 76.0 < layout.titlebar_buttons.theme.x - 10.0 {
            painter.fill_circle(dot_cx, dot_cy, 2.8, palette.accent);
            let mode_rect = Rect::new(
                dot_cx + 7.0,
                layout.brand_rect.y,
                72.0,
                layout.brand_rect.h,
            );
            painter.draw_text(
                theme_short_name(self.theme),
                mode_rect,
                TextStyle::new(11.0)
                    .with_weight(FontWeight::Regular)
                    .with_align(TextAlign::Leading)
                    .with_valign(VerticalAlign::Center)
                    .with_ellipsis(false),
                palette.fg_muted,
            );
        }

        // Right: 6 crisp 12×12 vector buttons (1.35px stroke, round caps) + soft vertical divider
        let btns = &layout.titlebar_buttons;
        let divider_col = if self.theme.is_light() {
            palette.divider
        } else {
            Color::WHITE.with_alpha(0.18)
        };
        painter.fill_rect(btns.divider, divider_col);

        for (btn, rect) in TitlebarBtn::ALL
            .into_iter()
            .zip(btns.interactive_rects())
        {
            let hovered = self.hovered_titlebar_btn == Some(btn);
            let pressed = self.pressed == Some(PressedTarget::Titlebar(btn));
            // Only the full-exit power icon uses warning red hover so it is visually distinct from
            // `×` (hide to system tray) and prevents accidental full exit.
            let is_exit_danger = matches!(btn, TitlebarBtn::Exit);
            let is_light = self.theme.is_light();

            if hovered || pressed {
                if is_exit_danger {
                    let bg = if is_light {
                        Color::from_rgb(220, 38, 38).with_alpha(if pressed { 0.20 } else { 0.13 })
                    } else {
                        Color::from_rgb(220, 62, 62).with_alpha(if pressed { 0.36 } else { 0.24 })
                    };
                    painter.fill_rounded_rect(rect, 6.0, bg);
                } else {
                    let bg = if pressed {
                        palette.control_hover_bg
                    } else {
                        palette.control_hover_bg.with_alpha(if is_light { 0.90 } else { 0.78 })
                    };
                    painter.fill_rounded_rect(rect, 6.0, bg);
                }
            }

            let icon_color = if is_exit_danger && (hovered || pressed) {
                if is_light {
                    Color::from_rgb(0xB9, 0x1C, 0x1C)
                } else {
                    Color::from_rgb(0xFE, 0xCA, 0xCA)
                }
            } else if hovered || pressed {
                palette.fg_primary
            } else {
                palette.fg_secondary
            };

            let cx = rect.center_x();
            let cy = rect.center_y();
            let stroke = 1.35;

            match btn {
                TitlebarBtn::Theme => draw_theme_icon(painter, cx, cy, self.theme, icon_color, stroke),
                TitlebarBtn::Refresh => draw_refresh_icon(painter, cx, cy, icon_color, stroke),
                TitlebarBtn::Exit => draw_power_icon(painter, cx, cy, icon_color, stroke),
                TitlebarBtn::Minimize => {
                    painter.draw_line(cx - 5.0, cy, cx + 5.0, cy, icon_color, stroke);
                }
                TitlebarBtn::Maximize => {
                    draw_maximize_icon(painter, cx, cy, self.maximized, icon_color, stroke);
                }
                TitlebarBtn::Hide => {
                    let d = 4.2;
                    painter.draw_line(cx - d, cy - d, cx + d, cy + d, icon_color, stroke);
                    painter.draw_line(cx + d, cy - d, cx - d, cy + d, icon_color, stroke);
                }
            }
        }
    }

    fn paint_titlebar_tooltip(
        &self,
        painter: &mut FramePainter<'_>,
        layout: &ShellLayout,
        palette: &ThemePalette,
    ) {
        let Some(btn) = self.hovered_titlebar_btn else {
            return;
        };
        if self.modal.open {
            return;
        }
        let btn_rect = layout.titlebar_buttons.interactive_rects()[btn as usize];
        let label = btn.tooltip_label(self.maximized);
        let style = TextStyle::new(11.0)
            .with_weight(FontWeight::Medium)
            .with_align(TextAlign::Center)
            .with_valign(VerticalAlign::Center)
            .with_ellipsis(false);
        let measured = painter.measure_text(label, style, 220.0, 22.0);
        let tip_w = (measured.width + 18.0).clamp(56.0, 200.0);
        let tip_h = 24.0;
        let min_x = layout.shell_rect.x + 8.0;
        let max_x = (layout.shell_rect.right() - tip_w - 8.0).max(min_x);
        let tip_x = (btn_rect.center_x() - tip_w * 0.5).clamp(min_x, max_x);
        let tip_y = btn_rect.bottom() + 6.0;
        let tip_rect = Rect::new(tip_x, tip_y, tip_w, tip_h);

        let is_light = self.theme.is_light();
        let bg = if is_light {
            Color::from_rgba(0x0F, 0x17, 0x2A, 236)
        } else {
            Color::from_rgba(0x1E, 0x24, 0x33, 246)
        };
        let border = if matches!(btn, TitlebarBtn::Exit) {
            Color::from_rgb(239, 98, 98).with_alpha(0.55)
        } else if is_light {
            Color::WHITE.with_alpha(0.14)
        } else {
            Color::WHITE.with_alpha(0.20)
        };
        let fg = Color::from_rgb(0xF8, 0xFA, 0xFC);

        painter.draw_card_shadow(tip_rect, 7.0, palette.shadow_color.with_alpha(0.28));
        painter.fill_rounded_rect(tip_rect, 7.0, bg);
        painter.stroke_rounded_rect(tip_rect, 7.0, border, 1.0);
        painter.draw_text(label, tip_rect, style, fg);
    }

    fn paint_nav_row(
        &mut self,
        painter: &mut FramePainter<'_>,
        layout: &ShellLayout,
        palette: &ThemePalette,
    ) {
        // Centered 7-pill floating navigation bar
        painter.fill_rounded_rect(layout.pill_nav_rect, PILL_NAV_RADIUS, palette.pill_nav_bg);
        if !self.theme.is_light() {
            painter.draw_top_specular_line(
                layout.pill_nav_rect,
                PILL_NAV_RADIUS,
                Color::WHITE.with_alpha(0.16),
            );
        }
        painter.stroke_rounded_rect(
            layout.pill_nav_rect,
            PILL_NAV_RADIUS,
            palette.pill_nav_border,
            1.0,
        );

        let is_light = self.theme.is_light();
        for (i, pill) in layout.pill_tabs.iter().enumerate() {
            let active = pill.group == self.active_group;
            let hovered = self.hovered_pill_tab == Some(i);

            if active {
                if is_light {
                    painter.draw_card_shadow(
                        pill.rect,
                        PILL_TAB_RADIUS,
                        palette.shadow_color.with_alpha(0.12),
                    );
                }
                painter.fill_rounded_rect(pill.rect, PILL_TAB_RADIUS, palette.pill_active_bg);
                let active_rim = if is_light {
                    palette.card_rim
                } else {
                    Color::WHITE.with_alpha(0.20)
                };
                painter.stroke_rounded_rect(pill.rect, PILL_TAB_RADIUS, active_rim, 1.0);
                if !is_light {
                    painter.draw_top_specular_line(
                        pill.rect,
                        PILL_TAB_RADIUS,
                        Color::WHITE.with_alpha(0.22),
                    );
                }
                // Refined accent indicator bar anchored gently at the bottom of the active pill
                let ind_w = (pill.rect.w * 0.28).clamp(14.0, 24.0);
                let ind_h = 2.5;
                let ind_rect = Rect::new(
                    pill.rect.center_x() - ind_w * 0.5,
                    pill.rect.bottom() - ind_h - 2.0,
                    ind_w,
                    ind_h,
                );
                painter.fill_rounded_rect(ind_rect, ind_h * 0.5, palette.accent);
            } else if hovered {
                let hover_tint = if is_light {
                    Color::from_rgb(15, 23, 42).with_alpha(0.06)
                } else {
                    Color::WHITE.with_alpha(0.09)
                };
                painter.fill_rounded_rect(pill.rect, PILL_TAB_RADIUS, hover_tint);
            }

            let (fg, weight) = if active {
                (palette.pill_active_fg, FontWeight::SemiBold)
            } else if hovered {
                (palette.pill_inactive_hover_fg, FontWeight::Medium)
            } else {
                (palette.pill_inactive_fg, FontWeight::Medium)
            };

            painter.draw_text(
                pill.label,
                pill.rect,
                TextStyle::new(13.0)
                    .with_weight(weight)
                    .with_align(TextAlign::Center)
                    .with_valign(VerticalAlign::Center)
                    .with_ellipsis(false),
                fg,
            );
        }

        // Right 210×38 Pill Search Box
        let sr = layout.search_rect;
        let search_bg = if self.hovered_search && !self.search_input.focused {
            palette.search_bg.lerp(palette.control_hover_bg, 0.28)
        } else {
            palette.search_bg
        };
        let (search_border, border_w) = if self.search_input.focused {
            (palette.input_focus_border, 1.5)
        } else if self.hovered_search {
            (palette.fg_muted.with_alpha(0.50), 1.0)
        } else {
            (palette.search_border, 1.0)
        };
        painter.fill_rounded_rect(sr, SEARCH_RADIUS, search_bg);
        painter.stroke_rounded_rect(sr, SEARCH_RADIUS, search_border, border_w);

        // Left magnifying glass vector icon
        let mag_cx = sr.x + 16.0;
        let mag_cy = sr.center_y() - 0.5;
        let mag_color = if self.search_input.focused {
            palette.accent_fg
        } else {
            palette.fg_muted
        };
        painter.stroke_circle(mag_cx, mag_cy, 4.2, mag_color, 1.35);
        painter.draw_line(
            mag_cx + 3.1,
            mag_cy + 3.1,
            mag_cx + 6.0,
            mag_cy + 6.0,
            mag_color,
            1.35,
        );

        // Inner native Chinese IME TextInputState (uses palette accent selection/caret, transparent chrome)
        let mut inner_pal = *palette;
        inner_pal.input_bg = Color::TRANSPARENT;
        inner_pal.control_hover_bg = Color::TRANSPARENT;
        inner_pal.search_border = Color::TRANSPARENT;
        inner_pal.input_focus_border = Color::TRANSPARENT;
        let text_rect = self.search_text_rect();
        self.search_input
            .paint_with_radius(painter, text_rect, &inner_pal, 12.5, false, 0.0);

        // Right 18×18 circular clear button `✕` when non-empty
        let has_clear =
            !self.search_input.text.is_empty() || !self.search_input.ime_preedit.is_empty();
        if has_clear {
            let cr = layout.search_clear_rect;
            let cbg = if self.hovered_search_clear {
                palette.control_hover_bg
            } else {
                palette.control_bg
            };
            painter.fill_circle(cr.center_x(), cr.center_y(), cr.w * 0.5, cbg);
            let xcol = if self.hovered_search_clear {
                palette.fg_primary
            } else {
                palette.fg_secondary
            };
            let d = 3.0;
            painter.draw_line(
                cr.center_x() - d,
                cr.center_y() - d,
                cr.center_x() + d,
                cr.center_y() + d,
                xcol,
                1.3,
            );
            painter.draw_line(
                cr.center_x() + d,
                cr.center_y() - d,
                cr.center_x() - d,
                cr.center_y() + d,
                xcol,
                1.3,
            );
        }
    }

    fn paint_subnav_row(
        &self,
        painter: &mut FramePainter<'_>,
        layout: &ShellLayout,
        palette: &ThemePalette,
    ) {
        if layout.subnav_rect.is_empty() {
            return;
        }

        let is_light = self.theme.is_light();
        for (i, sub) in layout.subnav_tabs.iter().enumerate() {
            let active = sub.tab == self.active_tab;
            let hovered = self.hovered_subtab == Some(i);

            if active {
                let (bg, rim) = if is_light {
                    (
                        Color::from_rgb(0xE3, 0xE5, 0xEA),
                        Color::from_rgb(0xD2, 0xD5, 0xDC),
                    )
                } else {
                    (
                        Color::WHITE.with_alpha(0.13),
                        Color::WHITE.with_alpha(0.18),
                    )
                };
                painter.fill_rounded_rect(sub.rect, SUBNAV_PILL_RADIUS, bg);
                painter.stroke_rounded_rect(sub.rect, SUBNAV_PILL_RADIUS, rim, 1.0);
            } else if hovered {
                painter.fill_rounded_rect(
                    sub.rect,
                    SUBNAV_PILL_RADIUS,
                    palette.control_bg.with_alpha(0.75),
                );
            }

            let (fg, weight) = if active {
                let active_fg = if is_light {
                    Color::from_rgb(0x18, 0x19, 0x1D)
                } else {
                    Color::from_rgb(0xF8, 0xFA, 0xFC)
                };
                (active_fg, FontWeight::SemiBold)
            } else if hovered {
                (palette.fg_primary, FontWeight::Medium)
            } else {
                (palette.fg_secondary, FontWeight::Medium)
            };

            painter.draw_text(
                sub.label,
                sub.rect,
                TextStyle::new(12.0)
                    .with_weight(weight)
                    .with_align(TextAlign::Center)
                    .with_valign(VerticalAlign::Center)
                    .with_ellipsis(false),
                fg,
            );
        }

        for (i, act) in layout.subnav_actions.iter().enumerate() {
            let variant = if act.accent {
                ButtonVariant::Primary
            } else {
                ButtonVariant::Secondary
            };
            let state = ButtonState {
                hovered: self.hovered_quick_action == Some(i),
                pressed: self.pressed == Some(PressedTarget::QuickAction(i)),
                disabled: false,
            };
            LumeButton::paint_with_font(
                painter, act.rect, act.label, variant, true, state, palette, 11.5,
            );
        }
    }

    fn paint_content_workbench(
        &mut self,
        painter: &mut FramePainter<'_>,
        layout: &ShellLayout,
        palette: &ThemePalette,
    ) {
        let content_rect = layout.content_rect;
        if content_rect.is_empty() {
            return;
        }

        let demo = DemoContentLayout::compute(content_rect, self.content_scroll.scroll_y);
        self.content_scroll
            .set_bounds(content_rect.h, demo.total_height);
        self.list_scroll.set_bounds(
            demo.list_viewport.h,
            VirtualList::total_height(LIST_ROW_H, self.filtered_indices.len()),
        );

        painter.push_clip(content_rect);

        // Compact Page Header
        if demo.header_rect.overlaps(content_rect) {
            let title = tab_display_title(self.active_group, self.active_tab);
            let title_rect = Rect::new(
                demo.header_rect.x,
                demo.header_rect.y,
                (demo.header_rect.w - 150.0).max(120.0),
                26.0,
            );
            painter.draw_text(
                title,
                title_rect,
                TextStyle::new(18.0)
                    .with_weight(FontWeight::Bold)
                    .with_align(TextAlign::Leading)
                    .with_valign(VerticalAlign::Center),
                palette.fg_primary,
            );
            let sub_rect = Rect::new(
                demo.header_rect.x,
                title_rect.bottom() + 2.0,
                (demo.header_rect.w - 150.0).max(120.0),
                20.0,
            );
            painter.draw_text(
                "模块 0 纯 Rust 渲染底座与 Lume 基础控件实机验收台 · 后续业务模块将按此规范逐一迁入",
                sub_rect,
                TextStyle::new(12.0)
                    .with_weight(FontWeight::Regular)
                    .with_align(TextAlign::Leading)
                    .with_valign(VerticalAlign::Center),
                palette.fg_muted,
            );

            // Right readiness badge (restrained monochrome pill + desaturated sage mist green)
            let badge = Rect::new(
                demo.header_rect.right() - 134.0,
                demo.header_rect.y + 10.0,
                134.0,
                28.0,
            );
            let (badge_bg, badge_rim, badge_fg) = if self.theme.is_light() {
                (
                    Color::from_rgba(24, 25, 29, 10),
                    Color::from_rgba(24, 25, 29, 28),
                    Color::from_rgb(0x2F, 0x7A, 0x4D),
                )
            } else {
                (
                    Color::WHITE.with_alpha(0.05),
                    Color::WHITE.with_alpha(0.12),
                    Color::from_rgb(0x6B, 0xBF, 0x8A),
                )
            };
            painter.fill_rounded_rect(badge, 14.0, badge_bg);
            painter.stroke_rounded_rect(badge, 14.0, badge_rim, 1.0);
            painter.draw_text(
                "● 模块 0 已就绪",
                badge,
                TextStyle::new(11.5)
                    .with_weight(FontWeight::Medium)
                    .with_align(TextAlign::Center)
                    .with_valign(VerticalAlign::Center),
                badge_fg,
            );
        }

        // Card A: Shell & Theme Real-time Metrics
        if demo.card_a.overlaps(content_rect) {
            self.paint_card_a(painter, &demo, palette);
        }

        // Card B: Core Interactive Widgets
        if demo.card_b.overlaps(content_rect) {
            self.paint_card_b(painter, &demo, palette);
        }

        // Card C: Native Chinese IME Input
        if demo.card_c.overlaps(content_rect) {
            self.paint_card_c(painter, &demo, palette);
        }

        // Card D: 10,000-item VirtualList Benchmark
        if demo.card_d.overlaps(content_rect) {
            self.paint_card_d(painter, &demo, palette);
        }

        // Outer 6px rounded scrollbar
        self.content_scroll
            .paint_scrollbar(painter, content_rect, palette);

        painter.pop_clip();
    }

    fn paint_card_a(
        &self,
        painter: &mut FramePainter<'_>,
        demo: &DemoContentLayout,
        palette: &ThemePalette,
    ) {
        LumeCard::paint(painter, demo.card_a, self.theme, palette, CardLevel::Outer, false);

        let title_r = Rect::new(
            demo.card_a.x + CARD_PAD,
            demo.card_a.y + 12.0,
            demo.card_a.w - CARD_PAD * 2.0,
            24.0,
        );
        painter.draw_text(
            "外壳与主题实时指标",
            title_r,
            TextStyle::new(14.0).with_weight(FontWeight::SemiBold),
            palette.fg_primary,
        );
        painter.draw_text(
            self.theme.display_name(),
            title_r,
            TextStyle::new(12.0)
                .with_weight(FontWeight::Medium)
                .with_align(TextAlign::Trailing),
            if self.theme.is_light() {
                Color::from_rgb(0x3F, 0x42, 0x4A)
            } else {
                Color::from_rgb(0xDC, 0xE0, 0xE8)
            },
        );

        const THEME_SPECS: [(ThemeMode, &str); 3] = [
            (ThemeMode::LumeDark, "🌙 深空哑光"),
            (ThemeMode::LumeGlass, "✦ 液态深玻"),
            (ThemeMode::LumeLight, "☀ 浅蓝极简"),
        ];
        for (i, &(mode, label)) in THEME_SPECS.iter().enumerate() {
            let active = self.theme == mode;
            let variant = if active {
                ButtonVariant::Primary
            } else {
                ButtonVariant::Secondary
            };
            let state = ButtonState {
                hovered: self.hovered_theme_pill == Some(i),
                pressed: self.pressed == Some(PressedTarget::ThemePill(i)),
                disabled: false,
            };
            LumeButton::paint_with_font(
                painter,
                demo.theme_pills[i],
                label,
                variant,
                true,
                state,
                palette,
                12.0,
            );
        }

        let metrics_data = [
            ("专用内存", format!("{:.1} MB", self.metrics.memory_mb)),
            (
                "DPI 缩放比",
                format!(
                    "{:.0}% ({:.0} DPI)",
                    self.metrics.dpi / 96.0 * 100.0,
                    self.metrics.dpi
                ),
            ),
            (
                "窗口逻辑尺寸",
                format!("{:.0} × {:.0} DIP", self.metrics.win_w, self.metrics.win_h),
            ),
            (
                "D3D11 渲染后端",
                if self.metrics.is_warp {
                    "WARP (软件)".to_string()
                } else {
                    "HARDWARE (GPU)".to_string()
                },
            ),
        ];

        for (tile, (k, v)) in demo.metric_tiles.iter().zip(metrics_data.iter()) {
            LumeCard::paint(painter, *tile, self.theme, palette, CardLevel::Inner, false);
            let k_rect = Rect::new(tile.x + 12.0, tile.y + 6.0, (tile.w - 24.0).max(0.0), 16.0);
            let v_rect = Rect::new(tile.x + 12.0, tile.y + 23.0, (tile.w - 24.0).max(0.0), 20.0);
            painter.draw_text(k, k_rect, TextStyle::new(11.0), palette.fg_muted);
            painter.draw_text(
                v,
                v_rect,
                TextStyle::new(13.0).with_weight(FontWeight::SemiBold),
                palette.fg_primary,
            );
        }
    }

    fn paint_card_b(
        &mut self,
        painter: &mut FramePainter<'_>,
        demo: &DemoContentLayout,
        palette: &ThemePalette,
    ) {
        LumeCard::paint(painter, demo.card_b, self.theme, palette, CardLevel::Outer, false);

        let header = Rect::new(
            demo.card_b.x + CARD_PAD,
            demo.card_b.y + 12.0,
            demo.card_b.w - CARD_PAD * 2.0,
            24.0,
        );
        painter.draw_text(
            "核心交互控件验收",
            header,
            TextStyle::new(14.0).with_weight(FontWeight::SemiBold),
            palette.fg_primary,
        );
        painter.draw_text(
            "38×20 LumeSwitch · LumeSlider · 顶层 Dropdown · 5 种语义 LumeButton",
            header,
            TextStyle::new(11.5).with_align(TextAlign::Trailing),
            palette.fg_muted,
        );

        // Left column: 3 elastic LumeSwitch rows
        const SWITCH_COPY: [(&str, &str); 3] = [
            ("液态玻璃折射高光", "控制 LumeGlass 顶部穹顶高光渲染层"),
            ("惯性平滑滚动", "60Hz 指数阻尼并在静止后 0% CPU 休眠"),
            ("后台守护自动入区", "实时检测桌面新增图标并按规则归位"),
        ];
        for (i, (title, sub)) in SWITCH_COPY.iter().enumerate() {
            let row = demo.switch_rows[i];
            let hovered = self.hovered_switch == Some(i);
            if hovered {
                painter.fill_rounded_rect(row, 8.0, palette.control_bg.with_alpha(0.45));
            }
            let text_w = (row.w - LumeSwitch::WIDTH - 20.0).max(60.0);
            painter.draw_text(
                title,
                Rect::new(row.x + 8.0, row.y + 4.0, text_w, 18.0),
                TextStyle::new(12.5).with_weight(FontWeight::Medium),
                palette.fg_primary,
            );
            painter.draw_text(
                sub,
                Rect::new(row.x + 8.0, row.y + 21.0, text_w, 16.0),
                TextStyle::new(11.0),
                palette.fg_muted,
            );
            let sw = demo.switch_rects[i];
            self.switches[i].paint(painter, sw.x, sw.y, palette, hovered);
        }

        // Left column bottom: Dropdown trigger (overlay drawn in top-most pass!)
        let dd_label = Rect::new(
            demo.card_b.x + CARD_PAD + 8.0,
            demo.dropdown_rect.y,
            96.0,
            demo.dropdown_rect.h,
        );
        painter.draw_text(
            "光学皮肤下拉",
            dd_label,
            TextStyle::new(12.5).with_weight(FontWeight::Medium),
            palette.fg_secondary,
        );
        self.skin_dropdown
            .paint_trigger(painter, demo.dropdown_rect, palette);

        // Right column: 2 LumeSliders + real-time preview capsule
        let readout_col = if self.theme.is_light() {
            Color::from_rgb(0x18, 0x19, 0x1D)
        } else {
            Color::from_rgb(0xDC, 0xE0, 0xE8)
        };
        let s1 = demo.slider_rects[0];
        let s1_hdr = Rect::new(s1.x, s1.y - 20.0, s1.w, 18.0);
        painter.draw_text(
            "预览圆角 (4~28px)",
            s1_hdr,
            TextStyle::new(12.0).with_weight(FontWeight::Medium),
            palette.fg_secondary,
        );
        painter.draw_text(
            &format!("{:.0} px", self.radius_slider.value),
            s1_hdr,
            TextStyle::new(12.0)
                .with_weight(FontWeight::SemiBold)
                .with_align(TextAlign::Trailing),
            readout_col,
        );
        self.radius_slider.paint(painter, s1, palette);

        let s2 = demo.slider_rects[1];
        let s2_hdr = Rect::new(s2.x, s2.y - 20.0, s2.w, 18.0);
        painter.draw_text(
            "预览透明度 (40%~100%)",
            s2_hdr,
            TextStyle::new(12.0).with_weight(FontWeight::Medium),
            palette.fg_secondary,
        );
        painter.draw_text(
            &format!("{:.0}%", self.opacity_slider.value),
            s2_hdr,
            TextStyle::new(12.0)
                .with_weight(FontWeight::SemiBold)
                .with_align(TextAlign::Trailing),
            readout_col,
        );
        self.opacity_slider.paint(painter, s2, palette);

        // Live preview capsule driven by both sliders (monochrome obsidian / silver glass)
        let preview_r = self.radius_slider.value.clamp(4.0, 28.0);
        let preview_alpha = (self.opacity_slider.value / 100.0).clamp(0.4, 1.0);
        let pb = demo.preview_box;
        if self.theme.is_light() {
            painter.fill_rounded_rect(
                pb,
                preview_r,
                Color::from_rgb(24, 25, 29).with_alpha(0.05 * preview_alpha),
            );
            painter.stroke_rounded_rect(
                pb,
                preview_r,
                Color::from_rgb(24, 25, 29).with_alpha(0.24 * preview_alpha),
                1.0,
            );
        } else {
            painter.fill_rounded_rect(
                pb,
                preview_r,
                Color::WHITE.with_alpha(0.06 * preview_alpha),
            );
            painter.stroke_rounded_rect(
                pb,
                preview_r,
                Color::WHITE.with_alpha(0.34 * preview_alpha),
                1.0,
            );
        }
        let preview_text = format!(
            "实时参数预览 · 圆角 {:.0}px · 透明度 {:.0}%",
            preview_r, self.opacity_slider.value
        );
        painter.draw_text(
            &preview_text,
            pb.inset(10.0, 4.0),
            TextStyle::new(12.5)
                .with_weight(FontWeight::SemiBold)
                .with_align(TextAlign::Center),
            palette.fg_primary.with_alpha(preview_alpha),
        );

        // Bottom row: 5 semantic LumeButtons
        const DEMO_BTNS: [(&str, ButtonVariant, bool); 5] = [
            ("主要 · Toast", ButtonVariant::Primary, false),
            ("次要 · 玻璃弹窗", ButtonVariant::Secondary, false),
            ("幽灵 · 信息提示", ButtonVariant::Ghost, false),
            ("胶囊强调 · 警告", ButtonVariant::PillAccent, true),
            ("危险 · 警示提示", ButtonVariant::Danger, false),
        ];
        for (i, &(label, variant, pill)) in DEMO_BTNS.iter().enumerate() {
            let state = ButtonState {
                hovered: self.hovered_demo_btn == Some(i),
                pressed: self.pressed == Some(PressedTarget::DemoButton(i)),
                disabled: false,
            };
            LumeButton::paint_with_font(
                painter,
                demo.demo_buttons[i],
                label,
                variant,
                pill,
                state,
                palette,
                12.0,
            );
        }
    }

    fn paint_card_c(
        &mut self,
        painter: &mut FramePainter<'_>,
        demo: &DemoContentLayout,
        palette: &ThemePalette,
    ) {
        LumeCard::paint(painter, demo.card_c, self.theme, palette, CardLevel::Outer, false);

        let hdr = Rect::new(
            demo.card_c.x + CARD_PAD,
            demo.card_c.y + 12.0,
            demo.card_c.w - CARD_PAD * 2.0,
            24.0,
        );
        painter.draw_text(
            "原生中文 IME 输入框验收",
            hdr,
            TextStyle::new(14.0).with_weight(FontWeight::SemiBold),
            palette.fg_primary,
        );

        let char_count = self.demo_input.text.chars().count();
        let byte_count = self.demo_input.text.len();
        let badge_text = if self.demo_input.ime_composing {
            format!("IME 组字中 · {} 字符", char_count)
        } else {
            format!("{} 字符 · {} 字节", char_count, byte_count)
        };
        painter.draw_text(
            &badge_text,
            hdr,
            TextStyle::new(11.5)
                .with_weight(FontWeight::Medium)
                .with_align(TextAlign::Trailing),
            if self.demo_input.ime_composing {
                palette.fg_primary
            } else {
                palette.fg_muted
            },
        );

        let sub = Rect::new(
            demo.card_c.x + CARD_PAD,
            demo.card_c.y + 40.0,
            demo.card_c.w - CARD_PAD * 2.0,
            20.0,
        );
        painter.draw_text(
            "支持微软拼音/搜狗等中文输入法候选框紧跟光标、鼠标拖拽选区、Ctrl+A/C/V/X/Z 32 步撤销",
            sub,
            TextStyle::new(11.5),
            palette.fg_muted,
        );

        let mut input_pal = *palette;
        if self.theme.is_light() {
            input_pal.accent = Color::from_rgb(0x64, 0x6A, 0x76);
            input_pal.accent_fg = Color::from_rgb(0x18, 0x19, 0x1D);
        } else {
            input_pal.accent = Color::from_rgb(0x9A, 0xA0, 0xAC);
            input_pal.accent_fg = Color::from_rgb(0xE4, 0xE7, 0xEC);
        }
        self.demo_input.paint(
            painter,
            demo.demo_ime_rect,
            &input_pal,
            13.0,
            self.hovered_demo_ime,
        );

        LumeButton::paint_with_font(
            painter,
            demo.demo_ime_sample_btn,
            "填入示例",
            ButtonVariant::Secondary,
            false,
            ButtonState {
                hovered: self.hovered_demo_ime_sample,
                pressed: self.pressed == Some(PressedTarget::DemoImeSample),
                disabled: false,
            },
            palette,
            12.0,
        );
        LumeButton::paint_with_font(
            painter,
            demo.demo_ime_clear_btn,
            "清空",
            ButtonVariant::Ghost,
            false,
            ButtonState {
                hovered: self.hovered_demo_ime_clear,
                pressed: self.pressed == Some(PressedTarget::DemoImeClear),
                disabled: self.demo_input.text.is_empty(),
            },
            palette,
            12.0,
        );
    }

    fn paint_card_d(
        &self,
        painter: &mut FramePainter<'_>,
        demo: &DemoContentLayout,
        palette: &ThemePalette,
    ) {
        LumeCard::paint(painter, demo.card_d, self.theme, palette, CardLevel::Outer, false);

        let hdr = Rect::new(
            demo.card_d.x + CARD_PAD,
            demo.card_d.y + 12.0,
            demo.card_d.w - CARD_PAD * 2.0,
            24.0,
        );
        painter.draw_text(
            "10,000 项 VirtualList 性能实测",
            hdr,
            TextStyle::new(14.0).with_weight(FontWeight::SemiBold),
            palette.fg_primary,
        );

        let query = self.search_input.text.trim();
        let vis = VirtualList::visible_range(
            self.list_scroll.scroll_y,
            demo.list_viewport.h,
            LIST_ROW_H,
            self.filtered_indices.len(),
            1,
        );
        let stats_text = if query.is_empty() {
            format!(
                "共 10,000 条 · 当前仅渲染 {} 行 · 顶部搜索框可实时过滤",
                vis.len()
            )
        } else {
            format!(
                "匹配 {} / 10,000 条（关键字: \"{}\"）· 渲染 {} 行",
                self.filtered_indices.len(),
                query,
                vis.len()
            )
        };
        painter.draw_text(
            &stats_text,
            hdr,
            TextStyle::new(11.5)
                .with_weight(FontWeight::Medium)
                .with_align(TextAlign::Trailing),
            if query.is_empty() {
                palette.fg_muted
            } else {
                palette.fg_primary
            },
        );

        // Inner fixed-height 260px virtual list container
        let vp = demo.list_viewport;
        LumeCard::paint(painter, vp, self.theme, palette, CardLevel::Inner, false);
        painter.push_clip(vp.inset(2.0, 2.0));

        if self.filtered_indices.is_empty() {
            painter.draw_text(
                "未找到匹配条目，请尝试修改或清空顶部搜索关键字",
                vp,
                TextStyle::new(13.0)
                    .with_align(TextAlign::Center)
                    .with_valign(VerticalAlign::Center),
                palette.fg_muted,
            );
        } else {
            // Subtle desaturated architectural monochrome-slate tags
            let (cat_bg, cat_fg) = if self.theme.is_light() {
                (
                    Color::from_rgba(24, 25, 29, 14),
                    Color::from_rgb(0x3F, 0x42, 0x4A),
                )
            } else {
                (
                    Color::WHITE.with_alpha(0.07),
                    Color::from_rgb(0xC8, 0xCD, 0xD8),
                )
            };

            for vis_idx in vis {
                let item_idx = self.filtered_indices[vis_idx];
                let item = &self.demo_items[item_idx];
                let row = VirtualList::item_rect(vp, self.list_scroll.scroll_y, LIST_ROW_H, vis_idx);
                let row_inner = Rect::new(row.x + 6.0, row.y + 2.0, (row.w - 20.0).max(0.0), row.h - 4.0);

                let selected = self.selected_list_item == Some(item_idx);
                let hovered = self.hovered_list_row == Some(vis_idx);
                if selected {
                    let (sel_bg, sel_rim) = if self.theme.is_light() {
                        (
                            Color::from_rgba(24, 25, 29, 16),
                            Color::from_rgba(24, 25, 29, 46),
                        )
                    } else {
                        (
                            Color::WHITE.with_alpha(0.09),
                            Color::WHITE.with_alpha(0.22),
                        )
                    };
                    painter.fill_rounded_rect(row_inner, 8.0, sel_bg);
                    painter.stroke_rounded_rect(row_inner, 8.0, sel_rim, 1.0);
                } else if hovered {
                    painter.fill_rounded_rect(row_inner, 8.0, palette.control_hover_bg.with_alpha(0.65));
                } else if vis_idx % 2 == 1 {
                    let stripe = if self.theme.is_light() {
                        Color::BLACK.with_alpha(0.025)
                    } else {
                        Color::WHITE.with_alpha(0.02)
                    };
                    painter.fill_rounded_rect(row_inner, 8.0, stripe);
                }

                // Index badge
                let idx_rect = Rect::new(row_inner.x + 10.0, row_inner.y, 54.0, row_inner.h);
                painter.draw_text(
                    &format!("#{:05}", item.id),
                    idx_rect,
                    TextStyle::new(11.0).with_weight(FontWeight::Medium),
                    palette.fg_muted,
                );

                // Category subtle monochrome pill
                let cat_rect = Rect::new(idx_rect.right() + 4.0, row_inner.y + 5.0, 68.0, 20.0);
                painter.fill_rounded_rect(cat_rect, 10.0, cat_bg);
                painter.draw_text(
                    item.category,
                    cat_rect,
                    TextStyle::new(10.5)
                        .with_weight(FontWeight::Medium)
                        .with_align(TextAlign::Center),
                    cat_fg,
                );

                // Title
                let title_x = cat_rect.right() + 12.0;
                let title_w = 190.0_f32.min((row_inner.right() - title_x - 90.0).max(80.0));
                let title_rect = Rect::new(title_x, row_inner.y, title_w, row_inner.h);
                painter.draw_text(
                    &item.title,
                    title_rect,
                    TextStyle::new(12.5).with_weight(FontWeight::Medium),
                    palette.fg_primary,
                );

                // Right tag pill
                let tag_rect = Rect::new(row_inner.right() - 78.0, row_inner.y + 6.0, 68.0, 18.0);
                painter.fill_rounded_rect(tag_rect, 9.0, palette.control_bg);
                painter.draw_text(
                    item.tag,
                    tag_rect,
                    TextStyle::new(10.0)
                        .with_weight(FontWeight::Medium)
                        .with_align(TextAlign::Center),
                    palette.fg_secondary,
                );

                // Detail text between title and tag
                let detail_x = title_rect.right() + 10.0;
                let detail_w = (tag_rect.x - 10.0 - detail_x).max(0.0);
                if detail_w > 30.0 {
                    painter.draw_text(
                        &item.detail,
                        Rect::new(detail_x, row_inner.y, detail_w, row_inner.h),
                        TextStyle::new(11.5),
                        palette.fg_muted,
                    );
                }
            }
        }

        self.list_scroll.paint_scrollbar(painter, vp, palette);
        painter.pop_clip();
    }

    fn paint_statusbar(
        &self,
        painter: &mut FramePainter<'_>,
        layout: &ShellLayout,
        palette: &ThemePalette,
    ) {
        let line = format!("[{}] {}", self.status_time, self.status_text);
        painter.draw_text(
            &line,
            layout.statusbar_rect,
            TextStyle::new(10.5)
                .with_weight(FontWeight::Regular)
                .with_align(TextAlign::Leading)
                .with_valign(VerticalAlign::Center),
            palette.fg_muted,
        );
    }
}

// ---------------------------------------------------------------------------
// Crisp 12×12 Vector Chrome Icons (1.35px Stroke, Rounded Caps)
// ---------------------------------------------------------------------------

fn draw_theme_icon(
    painter: &mut FramePainter<'_>,
    cx: f32,
    cy: f32,
    mode: ThemeMode,
    color: Color,
    stroke: f32,
) {
    match mode {
        ThemeMode::LumeLight => {
            // Sun: center circle + 8 radial rays
            painter.stroke_circle(cx, cy, 2.5, color, stroke);
            for i in 0..8 {
                let angle = (i as f32) * (TAU / 8.0);
                let (s, c) = angle.sin_cos();
                painter.draw_line(
                    cx + c * 4.1,
                    cy + s * 4.1,
                    cx + c * 5.7,
                    cy + s * 5.7,
                    color,
                    stroke,
                );
            }
        }
        ThemeMode::LumeGlass => {
            // 4-point sparkle star
            let outer = 5.6;
            let inner = 1.65;
            let pts = [
                (cx, cy - outer),
                (cx + inner, cy - inner),
                (cx + outer, cy),
                (cx + inner, cy + inner),
                (cx, cy + outer),
                (cx - inner, cy + inner),
                (cx - outer, cy),
                (cx - inner, cy - inner),
            ];
            painter.draw_polyline(&pts, true, color, stroke);
        }
        ThemeMode::LumeDark => {
            // Crisp Lucide-style geometric crescent moon:
            // - Sharp top horn at 12 o'clock (-90°) & right horn at 3 o'clock (0°), opening top-right
            // - Outer 270° circular arc around bottom-left + inner 180° concave semicircle passing through (cx, cy)
            let r_outer = 5.0_f32;
            let icx = cx + r_outer * 0.5;
            let icy = cy - r_outer * 0.5;
            let r_inner = r_outer * core::f32::consts::FRAC_1_SQRT_2;

            let mut pts = Vec::with_capacity(28);
            // Outer arc counter-clockwise: -90° (top horn) -> -180° (left) -> -270° (bottom) -> -360° (right horn)
            let outer_start = -90.0_f32.to_radians();
            let outer_end = -360.0_f32.to_radians();
            let n_outer = 16;
            for i in 0..=n_outer {
                let t = i as f32 / n_outer as f32;
                let a = outer_start + (outer_end - outer_start) * t;
                pts.push((cx + r_outer * a.cos(), cy + r_outer * a.sin()));
            }
            // Inner concave cutout arc clockwise: +45° (right horn) -> +135° (center) -> +225° (top horn)
            let inner_start = 45.0_f32.to_radians();
            let inner_end = 225.0_f32.to_radians();
            let n_inner = 10;
            for i in 1..n_inner {
                let t = i as f32 / n_inner as f32;
                let a = inner_start + (inner_end - inner_start) * t;
                pts.push((icx + r_inner * a.cos(), icy + r_inner * a.sin()));
            }
            painter.draw_polyline(&pts, true, color, stroke);
        }
    }
}

fn draw_refresh_icon(
    painter: &mut FramePainter<'_>,
    cx: f32,
    cy: f32,
    color: Color,
    stroke: f32,
) {
    let r = 4.6;
    let start = -20.0_f32.to_radians();
    let sweep = 295.0_f32.to_radians();
    painter.draw_arc(cx, cy, r, start, sweep, color, stroke);

    // Arrowhead at the arc end tip
    let end = start + sweep;
    let tip_x = cx + r * end.cos();
    let tip_y = cy + r * end.sin();
    let arrow = [
        (tip_x - 2.6, tip_y - 0.5),
        (tip_x, tip_y),
        (tip_x - 0.4, tip_y + 2.7),
    ];
    painter.draw_polyline(&arrow, false, color, stroke);
}

fn draw_power_icon(
    painter: &mut FramePainter<'_>,
    cx: f32,
    cy: f32,
    color: Color,
    stroke: f32,
) {
    let r = 4.6;
    let start = -52.0_f32.to_radians();
    let sweep = 284.0_f32.to_radians();
    painter.draw_arc(cx, cy + 0.4, r, start, sweep, color, stroke);
    painter.draw_line(cx, cy - 5.4, cx, cy - 0.6, color, stroke);
}

fn draw_maximize_icon(
    painter: &mut FramePainter<'_>,
    cx: f32,
    cy: f32,
    maximized: bool,
    color: Color,
    stroke: f32,
) {
    if !maximized {
        let s = 9.4;
        painter.stroke_rounded_rect(
            Rect::new(cx - s * 0.5, cy - s * 0.5, s, s),
            1.6,
            color,
            stroke,
        );
    } else {
        // Classic restore double-window icon
        let front = Rect::new(cx - 4.8, cy - 2.8, 7.6, 7.6);
        painter.stroke_rounded_rect(front, 1.4, color, stroke);
        let back_pts = [
            (front.x + 2.2, front.y),
            (front.x + 2.2, front.y - 2.2),
            (front.right() + 2.2, front.y - 2.2),
            (front.right() + 2.2, front.bottom() - 2.2),
            (front.right(), front.bottom() - 2.2),
        ];
        painter.draw_polyline(&back_pts, false, color, stroke);
    }
}

/// Returns `true` for terse machine-style ASCII IPC acknowledgement tokens (e.g. `"ok"`,
/// `"synced"`, `"queued"`) that should be replaced with friendly Chinese UI feedback.
fn is_terse_ipc_token(raw: &str) -> bool {
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "ok" | "synced"
            | "queued"
            | "accepted"
            | "done"
            | "triggered"
            | "arranged"
            | "restored"
            | "toggled"
            | "refreshed"
            | "success"
    )
}

/// Spawns a single detached background thread to execute a batch of Settings IPC requests
/// in strict FIFO order without ever blocking the Win32 UI thread.
#[cfg_attr(test, allow(dead_code))]
fn spawn_settings_ipc_batch(batch: Vec<SettingsAction>) {
    std::thread::spawn(move || {
        for act in batch {
            match act {
                SettingsAction::IpcSyncZones => {
                    let _ = ipc_client::sync_zones();
                }
                SettingsAction::IpcSyncBeauty => {
                    let _ = ipc_client::sync_beauty();
                }
                SettingsAction::IpcRefreshGlass => {
                    let _ = ipc_client::refresh_glass();
                }
                SettingsAction::IpcRefreshTray => {
                    let _ = ipc_client::refresh_tray();
                }
                SettingsAction::IpcTaskbarAction(a) => {
                    let _ = ipc_client::taskbar_action(a);
                }
                SettingsAction::IpcDaemonAction(a) => {
                    let _ = ipc_client::daemon_action(a);
                }
                SettingsAction::IpcSyncTranslateHotkey => {
                    let _ = ipc_client::sync_translate_hotkey();
                }
                SettingsAction::IpcLiveDock(action, val) => match action {
                    "tilt" => {
                        let _ = ipc_client::live_dock_tilt(val);
                    }
                    "reposition" => {
                        let _ = ipc_client::live_dock_reposition();
                    }
                    _ => {
                        let _ = ipc_client::live_dock_refresh();
                    }
                },
                SettingsAction::IpcLiveTopBar(action, val) => match action {
                    "tilt" => {
                        let _ = ipc_client::live_topbar_tilt(val);
                    }
                    "reposition" => {
                        let _ = ipc_client::live_topbar_reposition();
                    }
                    _ => {
                        let _ = ipc_client::live_topbar_refresh();
                    }
                },
                SettingsAction::IpcLiveSpatial(action, arg0, val) => {
                    let val_str = if arg0.is_empty() {
                        format!("{val}")
                    } else {
                        arg0
                    };
                    let _ = ipc_client::live_spatial(action, &val_str);
                }
                SettingsAction::IpcTriggerLaunchpad => {
                    let _ = ipc_client::trigger_launchpad();
                }
                SettingsAction::IpcTriggerRadialMenu => {
                    let _ = ipc_client::trigger_radial_menu();
                }
                SettingsAction::IpcOpenClipboard => {
                    let _ = ipc_client::open_clipboard();
                }
                SettingsAction::IpcClearClipboard(all) => {
                    let _ = ipc_client::clear_clipboard_history(all);
                }
                SettingsAction::IpcOpenQuickSearch => {
                    let _ = ipc_client::open_quick_search();
                }
                _ => {}
            }
        }
    });
}

/// Spawns a single detached background thread to execute a batch of Beauty IPC requests
/// in strict FIFO order without ever blocking the Win32 UI thread.
#[cfg_attr(test, allow(dead_code))]
fn spawn_beauty_ipc_batch(batch: Vec<BeautyAction>) {
    std::thread::spawn(move || {
        for act in batch {
            match act {
                BeautyAction::IpcSyncBeauty => {
                    let _ = ipc_client::sync_beauty();
                }
                BeautyAction::IpcSyncZones => {
                    let _ = ipc_client::sync_zones();
                }
                BeautyAction::IpcRefreshGlass => {
                    let _ = ipc_client::refresh_glass();
                }
                BeautyAction::IpcRefreshTray => {
                    let _ = ipc_client::refresh_tray();
                }
                BeautyAction::IpcTriggerLaunchpad => {
                    let _ = ipc_client::trigger_launchpad();
                }
                _ => {}
            }
        }
    });
}

fn normalize_wp_path(raw: &str) -> String {
    raw.trim()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase()
}

fn entry_matches_active(entry: &WallpaperEntry, active_norm: &str) -> bool {
    if active_norm.is_empty() {
        return false;
    }
    if let Some(ref proj) = entry.project_json_path {
        if normalize_wp_path(&proj.to_string_lossy()) == active_norm {
            return true;
        }
    }
    if let Some(ref content) = entry.content_path {
        if normalize_wp_path(&content.to_string_lossy()) == active_norm {
            return true;
        }
    }
    normalize_wp_path(&entry.dir.to_string_lossy()) == active_norm
}

#[cfg_attr(test, allow(dead_code))]
enum WallpaperBgTask {
    OpenFolder(PathBuf),
    ApplyLibrary {
        entry: WallpaperEntry,
        store: ConfigStore,
        engine: EngineSettings,
        muted: bool,
    },
    ApplyNativePack {
        pack: NativePackInfo,
        store: ConfigStore,
    },
    ApplyNativeShader,
    StopActive {
        store: ConfigStore,
    },
    PauseOrResumeNative {
        pause: bool,
    },
    DeleteEntries(Vec<(WallpaperEntry, bool)>),
}

/// Spawns a single detached background thread to execute Wallpaper Center process launch,
/// host IPC, folder open, and Recycle Bin deletion tasks in strict FIFO order without ever
/// blocking the Win32 UI thread.
#[cfg_attr(test, allow(dead_code))]
fn spawn_wallpapers_bg_batch(tasks: Vec<WallpaperBgTask>) {
    std::thread::spawn(move || {
        for task in tasks {
            match task {
                WallpaperBgTask::OpenFolder(path) => {
                    let _ = crate::desktop_scan::open_path(&path.to_string_lossy());
                }
                WallpaperBgTask::ApplyLibrary {
                    entry,
                    mut store,
                    engine,
                    muted,
                } => {
                    let _ = crate::wallpaper_store::apply_library_wallpaper(
                        &entry, &mut store, &engine, muted,
                    );
                }
                WallpaperBgTask::ApplyNativePack { pack, mut store } => {
                    let _ = crate::wallpaper_store::apply_native_pack(&pack, &mut store);
                }
                WallpaperBgTask::ApplyNativeShader => {
                    let _ = ipc_client::native_wallpaper_action("apply");
                    let _ = ipc_client::refresh_glass();
                }
                WallpaperBgTask::StopActive { mut store } => {
                    crate::wallpaper_store::stop_active_wallpaper(&mut store);
                }
                WallpaperBgTask::PauseOrResumeNative { pause } => {
                    let _ = ipc_client::native_wallpaper_action(if pause {
                        "pause"
                    } else {
                        "resume"
                    });
                }
                WallpaperBgTask::DeleteEntries(items) => {
                    for (entry, is_active) in items {
                        let _ = crate::wallpaper_store::delete_wallpaper_entry(&entry, is_active);
                    }
                }
            }
        }
    });
}

#[cfg(not(test))]
struct ComDialogInitGuard(bool);

#[cfg(not(test))]
impl ComDialogInitGuard {
    fn init() -> Self {
        use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        Self(hr.is_ok())
    }
}

#[cfg(not(test))]
impl Drop for ComDialogInitGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe {
                windows::Win32::System::Com::CoUninitialize();
            }
        }
    }
}

#[cfg(not(test))]
struct CoTaskMemPwstr(windows::core::PWSTR);

#[cfg(not(test))]
impl Drop for CoTaskMemPwstr {
    fn drop(&mut self) {
        if !self.0.0.is_null() {
            unsafe {
                windows::Win32::System::Com::CoTaskMemFree(Some(self.0.0 as *const _));
            }
            self.0 = windows::core::PWSTR::null();
        }
    }
}

#[cfg(not(test))]
fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// Native Windows COM `IFileOpenDialog` folder picker (`FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM`).
#[cfg(not(test))]
fn pick_folder_dialog(owner: HWND, title: &str, initial_dir: &std::path::Path) -> Option<PathBuf> {
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
    use windows::Win32::UI::Shell::{
        FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog, IShellItem,
        SHCreateItemFromParsingName, SIGDN_FILESYSPATH,
    };
    use windows::core::PCWSTR;

    let _com = ComDialogInitGuard::init();
    unsafe {
        let dlg: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let opts = dlg.GetOptions().ok()?;
        dlg.SetOptions(opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM)
            .ok()?;
        let title_w = to_wide_null(title);
        let _ = dlg.SetTitle(PCWSTR(title_w.as_ptr()));
        if initial_dir.is_dir() {
            let init_w = to_wide_null(&initial_dir.to_string_lossy());
            if let Ok(item) =
                SHCreateItemFromParsingName::<_, _, IShellItem>(PCWSTR(init_w.as_ptr()), None)
            {
                let _ = dlg.SetFolder(&item);
            }
        }
        let parent = (!owner.0.is_null()).then_some(owner);
        if dlg.Show(parent).is_err() {
            return None;
        }
        let item = dlg.GetResult().ok()?;
        let pwstr = CoTaskMemPwstr(item.GetDisplayName(SIGDN_FILESYSPATH).ok()?);
        let raw = pwstr.0.to_string().ok()?;
        let trimmed = raw.trim();
        (!trimmed.is_empty()).then(|| PathBuf::from(trimmed))
    }
}

/// Native Windows COM `IFileOpenDialog` file picker filtered to `*.exe` (`FOS_FILEMUSTEXIST`).
#[cfg(not(test))]
fn pick_exe_file_dialog(
    owner: HWND,
    title: &str,
    initial_dir: &std::path::Path,
) -> Option<PathBuf> {
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{
        FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST, FileOpenDialog, IFileOpenDialog,
        IShellItem, SHCreateItemFromParsingName, SIGDN_FILESYSPATH,
    };
    use windows::core::{PCWSTR, w};

    let _com = ComDialogInitGuard::init();
    unsafe {
        let dlg: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let opts = dlg.GetOptions().ok()?;
        dlg.SetOptions(opts | FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST | FOS_PATHMUSTEXIST)
            .ok()?;
        let title_w = to_wide_null(title);
        let _ = dlg.SetTitle(PCWSTR(title_w.as_ptr()));
        let filters = [COMDLG_FILTERSPEC {
            pszName: w!("SteamCMD 可执行文件 (*.exe)"),
            pszSpec: w!("*.exe"),
        }];
        let _ = dlg.SetFileTypes(&filters);
        let _ = dlg.SetDefaultExtension(w!("exe"));
        if initial_dir.is_dir() {
            let init_w = to_wide_null(&initial_dir.to_string_lossy());
            if let Ok(item) =
                SHCreateItemFromParsingName::<_, _, IShellItem>(PCWSTR(init_w.as_ptr()), None)
            {
                let _ = dlg.SetFolder(&item);
            }
        }
        let parent = (!owner.0.is_null()).then_some(owner);
        if dlg.Show(parent).is_err() {
            return None;
        }
        let item = dlg.GetResult().ok()?;
        let pwstr = CoTaskMemPwstr(item.GetDisplayName(SIGDN_FILESYSPATH).ok()?);
        let raw = pwstr.0.to_string().ok()?;
        let trimmed = raw.trim();
        (!trimmed.is_empty()).then(|| PathBuf::from(trimmed))
    }
}

/// Native Windows COM `IFileOpenDialog` file picker filtered to `*.dpwidget;*.zip`.
#[cfg(not(test))]
fn pick_dpwidget_open_dialog(owner: HWND) -> Option<PathBuf> {
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{
        FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST, FileOpenDialog, IFileOpenDialog,
        SIGDN_FILESYSPATH,
    };
    use windows::core::{PCWSTR, w};

    let _com = ComDialogInitGuard::init();
    unsafe {
        let dlg: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let opts = dlg.GetOptions().ok()?;
        dlg.SetOptions(opts | FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST | FOS_PATHMUSTEXIST)
            .ok()?;
        let title_w = to_wide_null("导入 DeskPilot 自定义小工具包 (.dpwidget)");
        let _ = dlg.SetTitle(PCWSTR(title_w.as_ptr()));
        let filters = [COMDLG_FILTERSPEC {
            pszName: w!("DeskPilot 小工具包 (*.dpwidget;*.zip)"),
            pszSpec: w!("*.dpwidget;*.zip"),
        }];
        let _ = dlg.SetFileTypes(&filters);
        let _ = dlg.SetDefaultExtension(w!("dpwidget"));
        let parent = (!owner.0.is_null()).then_some(owner);
        if dlg.Show(parent).is_err() {
            return None;
        }
        let item = dlg.GetResult().ok()?;
        let pwstr = CoTaskMemPwstr(item.GetDisplayName(SIGDN_FILESYSPATH).ok()?);
        let raw = pwstr.0.to_string().ok()?;
        let trimmed = raw.trim();
        (!trimmed.is_empty()).then(|| PathBuf::from(trimmed))
    }
}

/// Native Windows COM `IFileSaveDialog` file saver filtered to `*.dpwidget`.
#[cfg(not(test))]
fn save_dpwidget_dialog(owner: HWND, default_name: &str) -> Option<PathBuf> {
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{
        FOS_FORCEFILESYSTEM, FOS_OVERWRITEPROMPT, FOS_PATHMUSTEXIST, FileSaveDialog,
        IFileSaveDialog, SIGDN_FILESYSPATH,
    };
    use windows::core::{PCWSTR, w};

    let _com = ComDialogInitGuard::init();
    unsafe {
        let dlg: IFileSaveDialog =
            CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let opts = dlg.GetOptions().ok()?;
        dlg.SetOptions(opts | FOS_FORCEFILESYSTEM | FOS_OVERWRITEPROMPT | FOS_PATHMUSTEXIST)
            .ok()?;
        let title_w = to_wide_null("导出 DeskPilot 自定义小工具包 (.dpwidget)");
        let _ = dlg.SetTitle(PCWSTR(title_w.as_ptr()));
        let filters = [COMDLG_FILTERSPEC {
            pszName: w!("DeskPilot 小工具包 (*.dpwidget)"),
            pszSpec: w!("*.dpwidget"),
        }];
        let _ = dlg.SetFileTypes(&filters);
        let _ = dlg.SetDefaultExtension(w!("dpwidget"));
        let def_w = to_wide_null(default_name);
        let _ = dlg.SetFileName(PCWSTR(def_w.as_ptr()));
        let parent = (!owner.0.is_null()).then_some(owner);
        if dlg.Show(parent).is_err() {
            return None;
        }
        let item = dlg.GetResult().ok()?;
        let pwstr = CoTaskMemPwstr(item.GetDisplayName(SIGDN_FILESYSPATH).ok()?);
        let raw = pwstr.0.to_string().ok()?;
        let trimmed = raw.trim();
        (!trimmed.is_empty()).then(|| PathBuf::from(trimmed))
    }
}

// ---------------------------------------------------------------------------
// Headless Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use windows::Win32::UI::Input::KeyboardAndMouse::{VK_DOWN, VK_RETURN};

    static TEST_STORE_SEQ: AtomicU64 = AtomicU64::new(0);

    fn isolated_store(tag: &str) -> ConfigStore {
        let seq = TEST_STORE_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "deskpilot_shell_{tag}_{}_{seq}.json",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        ConfigStore {
            path,
            root: serde_json::Map::new(),
        }
    }

    fn test_shell(theme: ThemeMode, tab: ConsoleTab, tag: &str) -> ConsoleShell {
        ConsoleShell::with_store(Some(theme), tab, isolated_store(tag))
    }

    #[test]
    fn theme_cycle_and_direct_pills_update_shell_and_dropdown() {
        let mut shell = test_shell(ThemeMode::LumeDark, ConsoleTab::ZonesMap, "theme_cycle");
        let cfg_path = shell.config_store.path.clone();
        assert_eq!(shell.theme, ThemeMode::LumeDark);
        assert_eq!(shell.skin_dropdown.selected, 0);

        // Click titlebar theme button 3 times -> full cycle + persists PanelGlassMode
        let theme_btn = shell.layout.titlebar_buttons.theme;
        let (dirty, cmd) =
            shell.on_pointer_down(None, theme_btn.center_x(), theme_btn.center_y(), false);
        assert!(dirty);
        assert_eq!(cmd, ShellCommand::None);
        assert_eq!(shell.theme, ThemeMode::LumeGlass);
        assert_eq!(shell.skin_dropdown.selected, 1);
        assert_eq!(shell.config_store.get_str("PanelGlassMode", ""), "lume_glass");

        shell.cycle_theme();
        assert_eq!(shell.theme, ThemeMode::LumeLight);
        assert_eq!(shell.skin_dropdown.selected, 2);
        assert_eq!(shell.config_store.get_str("PanelGlassMode", ""), "lume_light");

        shell.cycle_theme();
        assert_eq!(shell.theme, ThemeMode::LumeDark);
        assert_eq!(shell.skin_dropdown.selected, 0);
        assert_eq!(shell.config_store.get_str("PanelGlassMode", ""), "lume_dark");
        assert!(!shell.toasts.is_empty());
        assert!(cfg_path.exists());
        let _ = std::fs::remove_file(cfg_path);
    }

    #[test]
    fn seven_nav_groups_and_contextual_subtabs_switch_cleanly() {
        let mut shell = test_shell(ThemeMode::LumeDark, ConsoleTab::ZonesMap, "nav_groups");
        assert_eq!(shell.active_group, NavGroup::DesktopSpace);
        assert!(!shell.layout.subnav_rect.is_empty());
        assert_eq!(shell.layout.subnav_tabs.len(), 2);
        assert_eq!(shell.layout.subnav_actions.len(), 3);

        // Switch to single-view MyWallpapers -> subnav collapses to 0px
        let wall_pill = shell.layout.pill_tabs[NavGroup::MyWallpapers.index()].rect;
        shell.on_pointer_down(None, wall_pill.center_x(), wall_pill.center_y(), false);
        assert_eq!(shell.active_group, NavGroup::MyWallpapers);
        assert_eq!(shell.active_tab, ConsoleTab::Wallpapers);
        assert!(shell.layout.subnav_rect.is_empty());

        // Switch to Cleanup -> 3 subtabs, click 3rd ("软件卸载 & 维护")
        let cleanup_pill = shell.layout.pill_tabs[NavGroup::Cleanup.index()].rect;
        shell.on_pointer_down(None, cleanup_pill.center_x(), cleanup_pill.center_y(), false);
        assert_eq!(shell.active_group, NavGroup::Cleanup);
        assert_eq!(shell.layout.subnav_tabs.len(), 3);
        let maint_rect = shell.layout.subnav_tabs[2].rect;
        shell.on_pointer_down(None, maint_rect.center_x(), maint_rect.center_y(), false);
        assert_eq!(shell.active_tab, ConsoleTab::Maintenance);

        // Switch to AiTools -> 3 subtabs, click 2nd ("✨ 一句话出工具")
        shell.select_nav_group(NavGroup::AiTools);
        assert_eq!(shell.layout.subnav_tabs.len(), 3);
        let studio_rect = shell.layout.subnav_tabs[1].rect;
        shell.on_pointer_down(None, studio_rect.center_x(), studio_rect.center_y(), false);
        assert_eq!(shell.active_tab, ConsoleTab::WidgetStudio);

        // Returning to Cleanup remembers Maintenance sub-tab
        shell.select_nav_group(NavGroup::Cleanup);
        assert_eq!(shell.active_tab, ConsoleTab::Maintenance);

        // Single-view Settings collapses subnav to 0px
        shell.select_nav_group(NavGroup::Settings);
        assert_eq!(shell.active_tab, ConsoleTab::Settings);
        assert!(shell.layout.subnav_rect.is_empty());
    }

    #[test]
    fn top_search_filters_10000_virtual_list_items_in_realtime() {
        let mut shell = test_shell(ThemeMode::LumeDark, ConsoleTab::ZonesMap, "top_search");
        // Production startup allocates zero demo items and displays product-ready status text.
        assert!(shell.demo_items.is_empty());
        assert!(shell.filtered_indices.is_empty());
        assert_eq!(shell.status_text, "DeskPilot 已就绪");

        // Populate 10,000 synthetic items explicitly to verify virtual-list filtering speed & accuracy.
        shell.demo_items = build_demo_list_items();
        shell.filtered_indices = (0..shell.demo_items.len()).collect();
        assert_eq!(shell.demo_items.len(), 10_000);
        assert_eq!(shell.filtered_indices.len(), 10_000);

        // Focus search box via click and type English keyword "radial"
        let sr = shell.layout.search_rect;
        shell.on_pointer_down(None, sr.x + 60.0, sr.center_y(), false);
        assert_eq!(shell.focused_input, FocusedInput::Search);
        for ch in "radial".chars() {
            assert!(shell.on_wm_char(ch as usize));
        }
        assert_eq!(shell.search_input.text, "radial");
        assert!(shell.filtered_indices.len() > 0 && shell.filtered_indices.len() < 10_000);
        assert!(shell
            .filtered_indices
            .iter()
            .all(|&idx| shell.demo_items[idx].tag.eq_ignore_ascii_case("Radial")));

        // Chinese keyword filtering
        shell.set_search_query("动态极光");
        assert!(!shell.filtered_indices.is_empty());
        assert!(shell
            .filtered_indices
            .iter()
            .all(|&idx| shell.demo_items[idx].title.contains("4K 动态极光壁纸")));

        // Specific ID match -> exactly 1 item
        shell.set_search_query("#09999");
        assert_eq!(shell.filtered_indices.len(), 1);
        assert_eq!(shell.demo_items[shell.filtered_indices[0]].id, 9999);

        // Click clear button `✕` -> restores all 10,000 items
        let clear_r = shell.layout.search_clear_rect;
        shell.on_pointer_down(None, clear_r.center_x(), clear_r.center_y(), false);
        assert!(shell.search_input.text.is_empty());
        assert_eq!(shell.filtered_indices.len(), 10_000);
    }

    #[test]
    fn dropdown_modal_toast_and_chrome_command_transitions() {
        let mut shell = test_shell(ThemeMode::LumeDark, ConsoleTab::ZonesMap, "dropdown_modal");
        let cfg_path = shell.config_store.path.clone();
        let null_hwnd = HWND::default();

        // 1. Dropdown keyboard select -> switches theme to LumeGlass
        shell.skin_dropdown.open = true;
        shell.on_key_down(VK_DOWN.0, false, false, null_hwnd);
        shell.on_key_down(VK_RETURN.0, false, false, null_hwnd);
        assert!(!shell.skin_dropdown.open);
        assert_eq!(shell.theme, ThemeMode::LumeGlass);

        // 2. Demo Modal open -> Esc cancels cleanly
        shell.activate_demo_button(1);
        assert!(shell.modal.open);
        let (_, cmd_esc) = shell.on_key_down(VK_ESCAPE.0, false, false, null_hwnd);
        assert_eq!(cmd_esc, ShellCommand::None);
        assert!(!shell.modal.open);

        // 3. Titlebar Exit button opens ConfirmExit Modal, Enter returns ShellCommand::ExitAll
        let exit_btn = shell.layout.titlebar_buttons.exit;
        let (_, cmd_open) =
            shell.on_pointer_down(None, exit_btn.center_x(), exit_btn.center_y(), false);
        assert_eq!(cmd_open, ShellCommand::None);
        assert!(shell.modal.open);
        let (_, cmd_confirm) = shell.on_key_down(VK_RETURN.0, false, false, null_hwnd);
        assert_eq!(cmd_confirm, ShellCommand::ExitAll);
        assert!(!shell.modal.open);

        // 4. Titlebar Close/Hide (`×`) returns ShellCommand::Close immediately
        let hide_btn = shell.layout.titlebar_buttons.hide;
        let (_, cmd_hide) =
            shell.on_pointer_down(None, hide_btn.center_x(), hide_btn.center_y(), false);
        assert_eq!(cmd_hide, ShellCommand::Close);

        // 5. Animations and Toasts converge completely to 0% idle CPU
        assert!(shell.has_active_animations());
        for _ in 0..300 {
            shell.step_animations(1.0 / 60.0);
        }
        assert!(!shell.has_active_animations());
        assert!(shell.toasts.is_empty());
        let _ = std::fs::remove_file(cfg_path);
    }

    #[test]
    fn ai_tools_group_routes_all_three_tabs_without_demo_fallback() {
        let mut shell = test_shell(ThemeMode::LumeDark, ConsoleTab::ZonesMap, "ai_tools_route");
        let cfg_path = shell.config_store.path.clone();

        // Enter NavGroup::AiTools -> defaults to AiTranslate and queues hotkey probe
        shell.select_nav_group(NavGroup::AiTools);
        assert_eq!(shell.active_tab, ConsoleTab::AiTranslate);
        assert!(shell.pending_translate_hotkey_probe);
        assert_eq!(shell.layout.subnav_tabs.len(), 3);

        // Clicking inside content area on AiTranslate must NOT open the Module 0 skin_dropdown
        let dd_rect = shell.demo_layout().dropdown_rect;
        shell.on_pointer_down(None, dd_rect.center_x(), dd_rect.center_y(), false);
        assert!(!shell.skin_dropdown.open);

        // Switch to WidgetStudio -> queues package scan and stays out of demo workbench
        let studio_rect = shell.layout.subnav_tabs[1].rect;
        shell.on_pointer_down(None, studio_rect.center_x(), studio_rect.center_y(), false);
        assert_eq!(shell.active_tab, ConsoleTab::WidgetStudio);
        assert!(shell.pending_widget_packages_scan);
        shell.on_pointer_down(None, dd_rect.center_x(), dd_rect.center_y(), false);
        assert!(!shell.skin_dropdown.open);

        // Switch to AutoWatchAi -> queues daemon status probe and stays out of demo workbench
        let watch_rect = shell.layout.subnav_tabs[2].rect;
        shell.on_pointer_down(None, watch_rect.center_x(), watch_rect.center_y(), false);
        assert_eq!(shell.active_tab, ConsoleTab::AutoWatchAi);
        assert!(shell.pending_daemon_status_probe);
        shell.on_pointer_down(None, dd_rect.center_x(), dd_rect.center_y(), false);
        assert!(!shell.skin_dropdown.open);

        // WidgetStudio OpenAiSettings action jumps cleanly to Settings -> autowatch section
        shell.handle_widget_studio_action(HWND::default(), WidgetStudioAction::OpenAiSettings);
        assert_eq!(shell.active_tab, ConsoleTab::Settings);

        // WidgetStudio GoToBeautyWidgets action jumps cleanly to Beauty -> Widgets subpage
        shell.handle_widget_studio_action(HWND::default(), WidgetStudioAction::GoToBeautyWidgets);
        assert_eq!(shell.active_tab, ConsoleTab::Beauty);

        let _ = std::fs::remove_file(cfg_path);
    }

    #[test]
    fn nc_hit_test_respects_titlebar_caption_buttons_and_resize_edges() {
        let shell = test_shell(ThemeMode::LumeDark, ConsoleTab::ZonesMap, "nc_hit");
        // Blank titlebar stats area -> HTCAPTION (2)
        assert_eq!(
            shell.hit_test_nc(
                shell.layout.stats_rect.center_x(),
                shell.layout.stats_rect.center_y()
            ),
            2
        );
        // Titlebar hide button -> HTCLIENT (1)
        assert_eq!(
            shell.hit_test_nc(
                shell.layout.titlebar_buttons.hide.center_x(),
                shell.layout.titlebar_buttons.hide.center_y()
            ),
            1
        );
        // Top-left shell corner -> HTTOPLEFT (13)
        assert_eq!(
            shell.hit_test_nc(shell.layout.shell_rect.x + 2.0, shell.layout.shell_rect.y + 2.0),
            13
        );
    }

    #[test]
    fn module1_bg_load_cursor_mapping_and_zones_rename_idle_contract() {
        // 1. All 8 ZonesCursor variants map 1:1 to ShellCursor.
        assert_eq!(ShellCursor::from(ZonesCursor::Arrow), ShellCursor::Arrow);
        assert_eq!(ShellCursor::from(ZonesCursor::Hand), ShellCursor::Hand);
        assert_eq!(ShellCursor::from(ZonesCursor::IBeam), ShellCursor::IBeam);
        assert_eq!(ShellCursor::from(ZonesCursor::SizeAll), ShellCursor::SizeAll);
        assert_eq!(ShellCursor::from(ZonesCursor::SizeNS), ShellCursor::SizeNS);
        assert_eq!(ShellCursor::from(ZonesCursor::SizeWE), ShellCursor::SizeWE);
        assert_eq!(ShellCursor::from(ZonesCursor::SizeNWSE), ShellCursor::SizeNWSE);
        assert_eq!(ShellCursor::from(ZonesCursor::SizeNESW), ShellCursor::SizeNESW);

        // 2. BgReloadKind merges DesktopOnly + WallpaperOnly into Full.
        let mut shell = test_shell(ThemeMode::LumeDark, ConsoleTab::ZonesMap, "mod1_bg");
        assert_eq!(shell.take_pending_bg_reload(), None);
        shell.queue_bg_reload(BgReloadKind::DesktopOnly);
        shell.queue_bg_reload(BgReloadKind::WallpaperOnly);
        assert_eq!(shell.take_pending_bg_reload(), Some(BgReloadKind::Full));
        assert_eq!(shell.take_pending_bg_reload(), None);

        // 3. apply_bg_load populates desktop_entries, StorageView top ranking, and respects search filter.
        let entries = vec![
            DesktopEntry {
                name: "BigVideo.mp4".to_string(),
                full_path: r"C:\Desktop\BigVideo.mp4".to_string(),
                is_dir: false,
                extension: ".mp4".to_string(),
                size_bytes: 500_000,
                size_approx: false,
                file_count: 1,
                days_since_modified: 1,
                zone_id: "media".to_string(),
                is_loose_file: true,
                is_protected: false,
            },
            DesktopEntry {
                name: "Notes.txt".to_string(),
                full_path: r"C:\Desktop\Notes.txt".to_string(),
                is_dir: false,
                extension: ".txt".to_string(),
                size_bytes: 1_200,
                size_approx: false,
                file_count: 1,
                days_since_modified: 0,
                zone_id: "docs".to_string(),
                is_loose_file: true,
                is_protected: false,
            },
        ];
        shell.set_search_query("BigVideo");
        shell.apply_bg_load(Some(entries), None, None, None);
        assert_eq!(shell.desktop_entries.len(), 2);
        assert_eq!(shell.storage_view.top_indices, vec![0, 1]);
        assert_eq!(shell.storage_view.filtered_ranks, vec![0]);

        // 4. Focused ZonesRename requests 500ms caret blink ONLY, never 60Hz TIMER_ANIM.
        for _ in 0..300 {
            shell.step_animations(1.0 / 60.0);
        }
        assert!(!shell.has_active_animations());
        shell.zones_view.name_input.focused = true;
        shell.zones_view.name_input_rect = Rect::new(100.0, 100.0, 200.0, 32.0);
        shell.set_focus(FocusedInput::ZonesRename);
        assert!(shell.needs_caret_blink());
        assert!(!shell.has_active_animations());
        assert!(shell.on_wm_char('X' as usize));
        let null_hwnd = HWND::default();
        let (dirty_esc, _) = shell.on_key_down(VK_ESCAPE.0, false, false, null_hwnd);
        assert!(dirty_esc);
        assert_eq!(shell.focused_input, FocusedInput::None);
        assert!(!shell.needs_caret_blink());
    }

    #[test]
    fn module2_settings_tab_search_theme_and_ime_idle_contract() {
        // 1. PanelGlassMode maps cleanly when initializing ConsoleShell from ConfigStore.
        let mut store_light = isolated_store("mod2_light");
        store_light.set_str("PanelGlassMode", "day");
        let shell_light = ConsoleShell::with_store(None, ConsoleTab::Settings, store_light);
        assert_eq!(shell_light.theme, ThemeMode::LumeLight);

        let mut store_glass = isolated_store("mod2_glass");
        store_glass.set_str("PanelGlassMode", "crystal");
        let shell_glass = ConsoleShell::with_store(None, ConsoleTab::Settings, store_glass);
        assert_eq!(shell_glass.theme, ThemeMode::LumeGlass);

        // 2. Tab 9 runtime refresh flag starts true, drains cleanly, and re-arms on tab switch.
        let store = isolated_store("mod2_main");
        let cfg_path = store.path.clone();
        let mut shell = ConsoleShell::with_store(None, ConsoleTab::ZonesMap, store);
        assert_eq!(shell.theme, ThemeMode::LumeDark);
        assert!(shell.take_pending_settings_runtime_refresh());
        assert!(!shell.take_pending_settings_runtime_refresh());

        shell.select_tab(ConsoleTab::Settings);
        assert_eq!(shell.active_tab, ConsoleTab::Settings);
        assert!(shell.take_pending_settings_runtime_refresh());

        // 3. Top search box forwards query to SettingsView and triggers search results view.
        shell.set_search_query("everything");
        assert_eq!(shell.settings_view.search_query, "everything");
        assert!(shell.settings_view.shows_search_results());
        shell.set_search_query("");
        assert!(!shell.settings_view.shows_search_results());

        // 4. ThemeChanged action updates shell theme & dropdown, chrome cycle persists PanelGlassMode.
        shell.handle_settings_actions(vec![SettingsAction::ThemeChanged(ThemeMode::LumeGlass)]);
        assert_eq!(shell.theme, ThemeMode::LumeGlass);
        assert_eq!(shell.skin_dropdown.selected, 1);
        shell.cycle_theme();
        assert_eq!(shell.theme, ThemeMode::LumeLight);
        assert_eq!(shell.config_store.get_str("PanelGlassMode", ""), "lume_light");

        // 5. Focused SettingsField requests 500ms caret blink ONLY, never 60Hz TIMER_ANIM,
        //    accepts WM_CHAR, commits on Enter, and blurs cleanly on Escape.
        for _ in 0..300 {
            shell.step_animations(1.0 / 60.0);
        }
        assert!(!shell.has_active_animations());
        shell.settings_view.set_section("widgets");
        shell.settings_view.focus_field_at(
            crate::settings_view::FIELD_WEATHER_CITY,
            Rect::new(320.0, 220.0, 220.0, 32.0),
        );
        shell.set_focus(FocusedInput::SettingsField);
        assert!(shell.needs_caret_blink());
        assert!(!shell.has_active_animations());
        assert!(shell.on_wm_char('S' as usize));
        assert!(shell.on_wm_char('H' as usize));
        assert_eq!(
            shell.settings_view.text_value(crate::settings_view::FIELD_WEATHER_CITY),
            "SH"
        );

        let null_hwnd = HWND::default();
        let (dirty_enter, _) = shell.on_key_down(VK_RETURN.0, false, false, null_hwnd);
        assert!(dirty_enter);
        assert_eq!(shell.config_store.get_str(("Widgets", "WeatherCity"), ""), "SH");

        let (dirty_esc, _) = shell.on_key_down(VK_ESCAPE.0, false, false, null_hwnd);
        assert!(dirty_esc);
        assert_eq!(shell.focused_input, FocusedInput::None);
        assert!(!shell.needs_caret_blink());

        let _ = std::fs::remove_file(cfg_path);
    }

    #[test]
    fn module3_beauty_bidirectional_nav_search_and_runtime_sync() {
        let store = isolated_store("mod3_beauty");
        let cfg_path = store.path.clone();
        let mut shell = ConsoleShell::with_store(None, ConsoleTab::Beauty, store);
        assert_eq!(shell.active_tab, ConsoleTab::Beauty);
        assert_eq!(shell.beauty_view.subpage, BeautySubPage::Catalog);
        let _ = shell.take_pending_settings_runtime_refresh();

        // 1. BeautyAction::OpenSettingsSection("dock") switches to Settings on "dock" and arms runtime refresh.
        shell.handle_beauty_actions(vec![BeautyAction::OpenSettingsSection("dock")]);
        assert_eq!(shell.active_tab, ConsoleTab::Settings);
        assert_eq!(shell.settings_view.active_section, "dock");
        assert!(shell.take_pending_settings_runtime_refresh());

        // 2. SettingsAction::NavigateTab(ConsoleTab::Beauty) opens Beauty directly on Widgets subpage.
        shell.handle_settings_actions(vec![SettingsAction::NavigateTab(ConsoleTab::Beauty)]);
        assert_eq!(shell.active_tab, ConsoleTab::Beauty);
        assert_eq!(shell.active_group, NavGroup::Beauty);
        assert_eq!(shell.beauty_view.subpage, BeautySubPage::Widgets);
        assert!(shell.take_pending_settings_runtime_refresh());
        assert_eq!(
            shell.take_pending_bg_reload(),
            Some(BgReloadKind::CustomWidgetsOnly)
        );

        // 3. Clicking top nav pill NavGroup::Beauty resets BeautySubPage back to Catalog.
        let beauty_pill = shell
            .layout
            .pill_tabs
            .iter()
            .find(|p| p.group == NavGroup::Beauty)
            .expect("NavGroup::Beauty pill must exist")
            .rect;
        let (dirty, cmd) = shell.on_pointer_down(
            None,
            beauty_pill.center_x(),
            beauty_pill.center_y(),
            false,
        );
        assert!(dirty);
        assert_eq!(cmd, ShellCommand::None);
        assert_eq!(shell.active_tab, ConsoleTab::Beauty);
        assert_eq!(shell.beauty_view.subpage, BeautySubPage::Catalog);
        assert!(shell.take_pending_settings_runtime_refresh());
        assert_eq!(
            shell.take_pending_bg_reload(),
            Some(BgReloadKind::CustomWidgetsOnly)
        );

        // 4. apply_settings_runtime_status syncs radial_registered to beauty_view.
        assert_eq!(shell.beauty_view.radial_registered, None);
        let mut hk = crate::ipc_client::HotkeyStatusSnapshot::default();
        hk.radial_registered = true;
        shell.apply_settings_runtime_status(SettingsRuntimeStatus {
            hotkeys: Some(hk),
            ..SettingsRuntimeStatus::default()
        });
        assert_eq!(shell.beauty_view.radial_registered, Some(true));

        shell.apply_settings_runtime_status(SettingsRuntimeStatus::default());
        assert_eq!(shell.beauty_view.radial_registered, None);

        // 5. Search query sync & ClearSearchQuery action + apply_custom_widgets delivery.
        shell.set_search_query("轮盘");
        assert_eq!(shell.beauty_view.search_query, "轮盘");
        shell.handle_beauty_actions(vec![BeautyAction::ClearSearchQuery]);
        assert!(shell.search_input.text.is_empty());
        assert!(shell.beauty_view.search_query.is_empty());

        shell.apply_custom_widgets(vec![CustomWidgetCard {
            id: "ai_clock".to_string(),
            name: "极简时钟".to_string(),
            description: "测试组件".to_string(),
            enabled: true,
            dir: std::path::PathBuf::new(),
        }]);
        assert_eq!(shell.beauty_view.custom_widgets.len(), 1);
        assert_eq!(shell.beauty_view.custom_widgets[0].id, "ai_clock");

        let _ = std::fs::remove_file(cfg_path);
    }

    #[test]
    fn module4_my_wallpapers_vs_workshop_routing_and_gpu_cleanup() {
        use crate::wallpaper_store::{WallpaperKind, WallpaperSource};

        let store = isolated_store("mod4_wallpapers");
        let cfg_path = store.path.clone();
        let mut shell = ConsoleShell::with_store(None, ConsoleTab::Wallpapers, store);

        // 1. Starts in NavGroup::MyWallpapers with pending_wallpaper_scan = true.
        assert_eq!(shell.active_tab, ConsoleTab::Wallpapers);
        assert_eq!(shell.active_group, NavGroup::MyWallpapers);
        assert!(shell.is_my_wallpapers_active());
        assert!(shell.take_pending_wallpaper_scan());
        assert!(!shell.take_pending_wallpaper_scan());

        // 2. Switching to NavGroup::Workshop keeps ConsoleTab::Wallpapers cleanly separated for Module 5.
        shell.select_nav_group(NavGroup::Workshop);
        assert_eq!(shell.active_group, NavGroup::Workshop);
        assert_eq!(shell.active_tab, ConsoleTab::Wallpapers);
        assert!(!shell.is_my_wallpapers_active());
        assert!(!shell.take_pending_wallpaper_scan());

        // 3. Switching back to NavGroup::MyWallpapers re-arms wallpaper scan.
        shell.select_nav_group(NavGroup::MyWallpapers);
        assert!(shell.is_my_wallpapers_active());
        assert!(shell.take_pending_wallpaper_scan());
        assert!(!shell.take_pending_wallpaper_scan());

        // 4. apply_wallpapers_scan populates entries & native_packs and syncs top search filter.
        let entry_a = WallpaperEntry {
            id: "wp_a".to_string(),
            title: "Cyber Rain Scene".to_string(),
            kind: WallpaperKind::Scene,
            source: WallpaperSource::Imported,
            dir: PathBuf::from(r"C:\Wallpapers\cyber_rain"),
            project_json_path: Some(PathBuf::from(r"C:\Wallpapers\cyber_rain\project.json")),
            content_path: Some(PathBuf::from(r"C:\Wallpapers\cyber_rain\scene.pkg")),
            preview_path: Some(PathBuf::from(r"C:\Wallpapers\cyber_rain\preview.jpg")),
            size_bytes: 12_345,
            modified_epoch_secs: 1_700_000_000,
            is_pkg: true,
            pkg_version: Some(2),
            effect_count: 3,
        };
        let entry_b = WallpaperEntry {
            id: "wp_b".to_string(),
            title: "Quiet Forest Video".to_string(),
            kind: WallpaperKind::Video,
            source: WallpaperSource::Workshop,
            dir: PathBuf::from(r"C:\Wallpapers\quiet_forest"),
            project_json_path: Some(PathBuf::from(r"C:\Wallpapers\quiet_forest\project.json")),
            content_path: Some(PathBuf::from(r"C:\Wallpapers\quiet_forest\forest.mp4")),
            preview_path: Some(PathBuf::from(r"C:\Wallpapers\quiet_forest\preview.jpg")),
            size_bytes: 98_765,
            modified_epoch_secs: 1_700_000_100,
            is_pkg: false,
            pkg_version: None,
            effect_count: 0,
        };
        let native_pack = NativePackInfo {
            id: "aurora_4k".to_string(),
            title: "极光 4K".to_string(),
            description: "原生 OpenGL 4K 极光".to_string(),
            dir: PathBuf::from(r"C:\NativePacks\aurora_4k"),
            bg_path: None,
            preview_path: None,
        };

        shell.apply_wallpapers_scan(
            vec![entry_a.clone(), entry_b.clone()],
            vec![native_pack],
            None,
            EngineSettings::default(),
            None,
        );
        assert_eq!(shell.wallpapers_view.entries.len(), 2);
        assert_eq!(shell.wallpapers_view.filtered_indices.len(), 2);
        assert_eq!(shell.wallpapers_view.native_packs.len(), 1);

        shell.set_search_query("Cyber");
        assert_eq!(shell.wallpapers_view.search_query, "Cyber");
        assert_eq!(shell.wallpapers_view.filtered_indices.len(), 1);

        shell.handle_wallpapers_actions(vec![WallpapersAction::ClearSearchQuery]);
        assert!(shell.search_input.text.is_empty());
        assert!(shell.wallpapers_view.search_query.is_empty());
        assert_eq!(shell.wallpapers_view.filtered_indices.len(), 2);

        // 5. ApplyLibraryEntry, StopActiveWallpaper, DeleteEntries update active_library_file & scan flags cleanly.
        shell.handle_wallpapers_actions(vec![WallpapersAction::ApplyLibraryEntry(entry_a.clone())]);
        assert_eq!(
            shell.wallpapers_view.active_library_file.as_deref(),
            Some(r"C:\Wallpapers\cyber_rain\project.json")
        );

        shell.handle_wallpapers_actions(vec![WallpapersAction::DeleteEntries(vec![entry_a])]);
        assert_eq!(shell.wallpapers_view.active_library_file, None);
        assert_eq!(shell.wallpapers_view.entries.len(), 1);
        assert!(shell.take_pending_wallpaper_scan());

        shell.handle_wallpapers_actions(vec![WallpapersAction::StopActiveWallpaper]);
        assert_eq!(shell.wallpapers_view.active_library_file, None);
        assert!(!shell.config_store.get_bool(("NativeWallpaper", "Enabled"), true));

        // 6. Open modal overlay forces HTCLIENT over titlebar and closes cleanly on Escape.
        shell
            .wallpapers_view
            .modal
            .open_engine(EngineSettings::default());
        assert!(shell.wallpapers_view.has_open_overlay());
        assert_eq!(
            shell.hit_test_nc(
                shell.layout.stats_rect.center_x(),
                shell.layout.stats_rect.center_y()
            ),
            1
        );
        let null_hwnd = HWND::default();
        let (dirty_esc, cmd_esc) = shell.on_key_down(VK_ESCAPE.0, false, false, null_hwnd);
        assert!(dirty_esc);
        assert_eq!(cmd_esc, ShellCommand::None);
        assert!(!shell.wallpapers_view.has_open_overlay());

        // 7. clear_gpu_resources deterministically clears bitmaps, cover cache, and cover request queue.
        let bounds = shell.layout.content_rect;
        shell
            .wallpapers_view
            .queue_visible_covers(bounds, &shell.config_store, &shell.cover_cache);
        let queued = shell.take_pending_cover_requests(8);
        assert_eq!(queued.len(), 1);
        assert_eq!(queued[0], PathBuf::from(r"C:\Wallpapers\quiet_forest\preview.jpg"));

        // Re-queueing same path before clear_gpu_resources is deduplicated.
        shell
            .wallpapers_view
            .queue_visible_covers(bounds, &shell.config_store, &shell.cover_cache);
        assert!(shell.take_pending_cover_requests(8).is_empty());

        // clear_gpu_resources resets deduplication history & GPU caches cleanly.
        shell.clear_gpu_resources();
        assert!(shell.wallpaper_bmp.is_none());
        assert!(shell.cover_cache.is_empty());
        assert!(shell.take_pending_cover_requests(8).is_empty());
        shell
            .wallpapers_view
            .queue_visible_covers(bounds, &shell.config_store, &shell.cover_cache);
        assert_eq!(shell.take_pending_cover_requests(8).len(), 1);

        let _ = std::fs::remove_file(cfg_path);
    }

    #[test]
    fn workshop_shell_wiring_queue_guard_retry_and_idle_trim() {
        let mut shell = test_shell(ThemeMode::LumeDark, ConsoleTab::ZonesMap, "workshop_wire");
        let cfg_path = shell.config_store.path.clone();
        let null_hwnd = HWND::default();

        // 1. Switching to Workshop triggers initial browse fetch + junk probe and uses 12 MiB cache.
        assert_eq!(
            shell.workshop_cover_cache.budget_bytes(),
            WORKSHOP_COVER_CACHE_BUDGET_BYTES
        );
        assert!(!shell.is_workshop_active());
        shell.select_nav_group(NavGroup::Workshop);
        assert!(shell.is_workshop_active());
        assert!(!shell.is_my_wallpapers_active());
        assert!(shell.pending_workshop_browse.take().is_some());
        assert!(std::mem::replace(&mut shell.pending_workshop_junk_probe, false));

        // 2. apply_wallpapers_scan syncs downloaded_ids into WorkshopView.
        let wp_entry = WallpaperEntry {
            id: "2987654321".to_string(),
            title: "Obsidian Waves".to_string(),
            kind: crate::wallpaper_store::WallpaperKind::Scene,
            source: crate::wallpaper_store::WallpaperSource::Workshop,
            dir: PathBuf::from(r"C:\Workshop\2987654321"),
            project_json_path: Some(PathBuf::from(r"C:\Workshop\2987654321\project.json")),
            content_path: None,
            preview_path: None,
            size_bytes: 12_345,
            modified_epoch_secs: 1_700_000_000,
            is_pkg: false,
            pkg_version: None,
            effect_count: 0,
        };
        shell.apply_wallpapers_scan(
            vec![wp_entry],
            Vec::new(),
            None,
            EngineSettings::default(),
            None,
        );
        assert!(shell.workshop_view.downloaded_ids.contains("2987654321"));

        // 3. DownloadItem without Steam username opens Settings modal & focuses Workshop input.
        shell.workshop_view.config.steam_username.clear();
        shell.handle_workshop_action(
            null_hwnd,
            WorkshopAction::DownloadItem {
                id: "111222333".to_string(),
                title: "Neon Rain".to_string(),
                expected_bytes: 1024,
            },
        );
        assert!(shell.workshop_view.has_open_overlay());
        assert_eq!(shell.focused_input, FocusedInput::Workshop);
        assert!(shell.pending_workshop_op.is_none());

        // Escape closes Settings modal and clears Workshop focus cleanly.
        let (dirty_esc, cmd_esc) = shell.on_key_down(VK_ESCAPE.0, false, false, null_hwnd);
        assert!(dirty_esc);
        assert_eq!(cmd_esc, ShellCommand::None);
        assert!(!shell.workshop_view.has_open_overlay());
        assert_eq!(shell.focused_input, FocusedInput::None);

        // 4. DownloadItem with username queues DownloadSingle; second item enqueues; completion
        //    auto-drains queue into DownloadBatch.
        shell.workshop_view.config.steam_username = "tester_steam".to_string();
        shell.handle_workshop_action(
            null_hwnd,
            WorkshopAction::DownloadItem {
                id: "111222333".to_string(),
                title: "Neon Rain".to_string(),
                expected_bytes: 2048,
            },
        );
        assert!(matches!(
            shell.pending_workshop_op.take(),
            Some(PendingWorkshopOp::DownloadSingle { ref id, .. }) if id == "111222333"
        ));
        assert!(shell.workshop_view.is_downloading());

        shell.handle_workshop_action(
            null_hwnd,
            WorkshopAction::DownloadItem {
                id: "444555666".to_string(),
                title: "Alpine Mist".to_string(),
                expected_bytes: 4096,
            },
        );
        assert_eq!(shell.workshop_view.download_queue.len(), 1);

        shell.on_workshop_op_done(WorkshopOpDone::Download {
            result: WorkshopRunResult {
                success: true,
                message: "ok".to_string(),
                ..Default::default()
            },
            is_batch: false,
        });
        assert!(shell.workshop_view.downloaded_ids.contains("111222333"));
        assert!(shell.take_pending_wallpaper_scan());
        assert!(matches!(
            shell.pending_workshop_op.take(),
            Some(PendingWorkshopOp::DownloadBatch { ref items, .. }) if items.len() == 1 && items[0].0 == "444555666"
        ));

        // 5. VerifyLogin dynamic Guard retry caps at 3 attempts.
        shell.handle_workshop_action(
            null_hwnd,
            WorkshopAction::VerifyLogin {
                username: "tester_steam".to_string(),
                password: "secret".to_string(),
                remember: false,
                download_dir: String::new(),
                steamcmd_path: String::new(),
                guard_code: String::new(),
            },
        );
        assert!(matches!(
            shell.pending_workshop_op.take(),
            Some(PendingWorkshopOp::VerifyLogin { .. })
        ));

        for attempt in 1..=3 {
            shell.on_workshop_op_done(WorkshopOpDone::VerifyLogin(WorkshopRunResult {
                needs_guard_code: true,
                message: "guard needed".to_string(),
                ..Default::default()
            }));
            assert!(
                matches!(
                    shell.workshop_view.modal.active,
                    Some(crate::workshop_view::WorkshopModal::GuardCode(_))
                ),
                "attempt {attempt} should open GuardCode modal"
            );
            shell.handle_workshop_action(
                null_hwnd,
                WorkshopAction::SubmitGuardCode(format!("CODE{attempt}")),
            );
            assert!(matches!(
                shell.pending_workshop_op.take(),
                Some(PendingWorkshopOp::VerifyLogin { ref guard_code, .. }) if guard_code == &format!("CODE{attempt}")
            ));
        }

        // 4th guard failure must stop retrying instead of opening Guard dialog forever.
        shell.on_workshop_op_done(WorkshopOpDone::VerifyLogin(WorkshopRunResult {
            needs_guard_code: true,
            message: "guard exhausted".to_string(),
            ..Default::default()
        }));
        assert!(!matches!(
            shell.workshop_view.modal.active,
            Some(crate::workshop_view::WorkshopModal::GuardCode(_))
        ));

        // 6. Idle trim & clear_gpu_resources reset metrics cleanly.
        shell.workshop_view.set_cache_metrics(4096, 8192);
        shell.trim_workshop_idle_cache();
        assert_eq!(shell.workshop_view.cover_cache_bytes, 0);
        assert_eq!(shell.workshop_view.transient_junk_bytes, 8192);
        assert!(shell.take_pending_workshop_thumb_requests(6).is_empty());

        shell.clear_gpu_resources();
        assert!(shell.workshop_cover_cache.is_empty());

        let _ = std::fs::remove_file(cfg_path);
    }

    #[test]
    fn idle_cache_trim_guard_blocks_during_cleanup_and_maintenance_transactions() {
        let mut shell = test_shell(ThemeMode::LumeDark, ConsoleTab::Maintenance, "idle_guard");
        let cfg_path = shell.config_store.path.clone();

        // Initial Maintenance tab triggers Apps scan and permits idle trim when idle.
        assert!(matches!(
            shell.pending_maint_scan,
            Some(PendingMaintScan::Apps { .. })
        ));
        assert!(shell.can_trim_idle_caches());

        // Populate workshop metrics and verify cleanup_op_in_flight blocks idle trim.
        shell.workshop_view.set_cache_metrics(4096, 0);
        shell.cleanup_op_in_flight = true;
        assert!(!shell.can_trim_idle_caches());
        shell.trim_all_idle_caches();
        assert_eq!(shell.workshop_view.cover_cache_bytes, 4096);
        shell.cleanup_op_in_flight = false;

        // Verify active Maintenance transaction also blocks idle trim.
        shell
            .maintenance_view
            .set_busy_transaction(true, Some("搬家中".to_string()));
        assert!(!shell.can_trim_idle_caches());
        shell.trim_all_idle_caches();
        assert_eq!(shell.workshop_view.cover_cache_bytes, 4096);

        // Leaving Maintenance sets cancel_maint_scan = true without touching busy_transaction.
        shell.select_tab(ConsoleTab::CleanupRadar);
        assert!(shell.cancel_maint_scan);
        assert!(shell.pending_cleanup_scan);
        assert!(shell.maintenance_view.is_busy_transaction());

        // Once transaction finishes, idle trim is allowed and clears caches cleanly.
        shell.maintenance_view.set_busy_transaction(false, None);
        assert!(shell.can_trim_idle_caches());
        shell.trim_all_idle_caches();
        assert_eq!(shell.workshop_view.cover_cache_bytes, 0);

        let _ = std::fs::remove_file(cfg_path);
    }

    #[test]
    fn chrome_tooltips_contextual_search_and_cross_module_sync_work() {
        let mut shell = test_shell(ThemeMode::LumeDark, ConsoleTab::ZonesMap, "wave_a_sync");
        let cfg_path = shell.config_store.path.clone();

        // 1. Six titlebar chrome icon tooltips
        assert_eq!(TitlebarBtn::Theme.tooltip_label(false), "切换主题");
        assert_eq!(TitlebarBtn::Refresh.tooltip_label(false), "刷新数据");
        assert_eq!(
            TitlebarBtn::Exit.tooltip_label(false),
            "彻底退出 DeskPilot"
        );
        assert_eq!(TitlebarBtn::Minimize.tooltip_label(false), "最小化");
        assert_eq!(TitlebarBtn::Maximize.tooltip_label(false), "最大化");
        assert_eq!(TitlebarBtn::Maximize.tooltip_label(true), "还原");
        assert_eq!(TitlebarBtn::Hide.tooltip_label(false), "隐藏到托盘");

        // 2. Contextual search placeholder switches with active NavGroup
        assert_eq!(shell.search_input.placeholder, "搜索分区或桌面图标...");
        shell.select_nav_group(NavGroup::MyWallpapers);
        assert_eq!(shell.search_input.placeholder, "搜索壁纸名称或标签...");
        shell.select_nav_group(NavGroup::Workshop);
        assert_eq!(shell.search_input.placeholder, "搜索创意工坊壁纸...");
        shell.select_nav_group(NavGroup::Beauty);
        assert_eq!(shell.search_input.placeholder, "搜索美化功能或组件...");
        shell.select_nav_group(NavGroup::Cleanup);
        assert_eq!(shell.search_input.placeholder, "搜索清理项或软件...");
        shell.select_nav_group(NavGroup::AiTools);
        assert_eq!(shell.search_input.placeholder, "搜索 AI 功能或组件...");
        shell.select_nav_group(NavGroup::Settings);
        assert_eq!(shell.search_input.placeholder, "搜索设置项...");

        // 3. Bug 1: reload_from_host_notification resets cleanup radar scan state
        shell.cleanup_scanned_once = true;
        shell.pending_cleanup_scan = false;
        shell.reload_from_host_notification(Some(ConsoleTab::ZonesMap));
        assert!(!shell.cleanup_scanned_once);
        assert!(shell.pending_cleanup_scan);
        let _ = shell.take_pending_bg_reload();

        // 4. Bug 4: wallpaper apply/stop and apply_wallpaper_op_done schedule WallpaperOnly resample
        shell.handle_wallpapers_actions(vec![WallpapersAction::StopActiveWallpaper]);
        assert_eq!(
            shell.take_pending_bg_reload(),
            Some(BgReloadKind::WallpaperOnly)
        );
        // Switching back to ZonesMap while wallpaper_dirty_for_canvas is set triggers another resample
        shell.select_tab(ConsoleTab::ZonesMap);
        assert_eq!(
            shell.take_pending_bg_reload(),
            Some(BgReloadKind::WallpaperOnly)
        );
        shell.apply_wallpaper_op_done();
        assert_eq!(
            shell.take_pending_bg_reload(),
            Some(BgReloadKind::WallpaperOnly)
        );

        let _ = std::fs::remove_file(cfg_path);
    }

    #[test]
    fn host_refresh_notifications_and_desktop_quick_actions_wire_snapshot_and_toast_feedback() {
        let mut shell = test_shell(ThemeMode::LumeDark, ConsoleTab::ZonesMap, "fix3_to_9");
        let cfg_path = shell.config_store.path.clone();

        // 1. RefreshTab(Beauty) must refresh both desktop layout snapshot AND custom widgets
        let _ = shell.take_pending_bg_reload();
        shell.reload_from_host_notification(Some(ConsoleTab::Beauty));
        assert_eq!(
            shell.take_pending_bg_reload(),
            Some(BgReloadKind::DesktopAndCustomWidgets)
        );

        // 2. RefreshTab(Settings) while ZonesMap is active must still refresh DesktopOnly snapshot
        shell.reload_from_host_notification(Some(ConsoleTab::Settings));
        assert_eq!(
            shell.take_pending_bg_reload(),
            Some(BgReloadKind::DesktopOnly)
        );

        // 3. Three desktop quick actions queue typed HostIpcOpKind with delayed snapshot reload
        //    (without premature synchronous DesktopOnly polling).
        shell.activate_quick_action(DesktopQuickAction::OrganizeAndArrange, "收散落并排布");
        shell.activate_quick_action(DesktopQuickAction::ArrangeOnly, "仅排布图标");
        shell.activate_quick_action(DesktopQuickAction::RestoreIconLayout, "还原位置");
        assert_eq!(shell.take_pending_bg_reload(), None);
        let ops = shell.take_pending_host_ipc_ops();
        assert_eq!(ops.len(), 3);
        assert_eq!(ops[0].kind, HostIpcOpKind::DaemonTrigger);
        assert_eq!(ops[1].kind, HostIpcOpKind::SyncZonesArrangeOnly);
        assert_eq!(ops[2].kind, HostIpcOpKind::RestoreIconLayout);
        assert!(ops.iter().all(|o| o.reload_desktop_after_ms.is_some() && o.toast_on_success));

        // 4. ZonesAction::ConfigSavedSyncZonesWithToast & RequestToggleSpatialEdit queue delayed IPC ops
        shell.handle_zones_action(ZonesAction::ConfigSavedSyncZonesWithToast(
            "已执行双翼一键整理，正在同步桌面布局".to_string(),
            ToastKind::Success,
        ));
        shell.handle_zones_action(ZonesAction::RequestToggleSpatialEdit);
        let z_ops = shell.take_pending_host_ipc_ops();
        assert_eq!(z_ops.len(), 2);
        assert_eq!(z_ops[0].kind, HostIpcOpKind::SyncZones);
        assert!(z_ops[0].reload_desktop_after_ms.is_some());
        assert_eq!(z_ops[1].kind, HostIpcOpKind::ToggleSpatialEdit);
        assert!(z_ops[1].toast_on_success);

        // 5. on_host_ipc_result surfaces real host responses (ok, error message, and offline)
        shell.on_host_ipc_result(HostIpcOpResult {
            kind: HostIpcOpKind::RestoreIconLayout,
            response: Some(ipc_client::IpcResponse {
                ok: false,
                message: "暂无可还原的桌面图标位置快照".to_string(),
                payload_json: String::new(),
            }),
            toast_on_success: true,
            custom_success_msg: None,
        });
        assert_eq!(shell.status_text, "暂无可还原的桌面图标位置快照");

        shell.on_host_ipc_result(HostIpcOpResult {
            kind: HostIpcOpKind::DaemonTrigger,
            response: Some(ipc_client::IpcResponse {
                ok: true,
                message: "ok".to_string(),
                payload_json: String::new(),
            }),
            toast_on_success: true,
            custom_success_msg: None,
        });
        assert_eq!(shell.status_text, "已完成「收散落并排布」");

        shell.on_host_ipc_result(HostIpcOpResult {
            kind: HostIpcOpKind::ToggleSpatialEdit,
            response: None,
            toast_on_success: true,
            custom_success_msg: None,
        });
        assert!(shell.status_text.contains("常驻宿主未运行或连接超时"));

        let _ = std::fs::remove_file(cfg_path);
    }
}
