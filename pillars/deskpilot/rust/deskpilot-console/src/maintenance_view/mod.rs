//! System Maintenance (Tab 6) pure-Rust Direct2D view shell & Monochrome Obsidian primitives.
//!
//! Hosts 4 monochrome sub-tabs:
//! - [`MaintenanceSubTab::Apps`] — Software Uninstaller & Deep Leftover Review (`apps.rs`)
//! - [`MaintenanceSubTab::Startup`] — Startup Items & DeskPilot Autostart (`startup_junk.rs`)
//! - [`MaintenanceSubTab::SystemJunk`] — Deep Junk & Orphan App Cleanup (`startup_junk.rs`)
//! - [`MaintenanceSubTab::SoftwareMove`] — NTFS Junction Software Migration (`move_view.rs`)

pub mod apps;
pub mod move_view;
pub mod startup_junk;

use windows::Win32::UI::Input::KeyboardAndMouse::{VK_ESCAPE, VK_RETURN};

use crate::layout::Rect;
use crate::maintenance_store::{
    InstalledAppInfo, JunkCategoryInfo, LeftoverItem, MovableAppInfo, MoveDriveInfo,
    SoftwareMoveProgress, SoftwareMoveRecord, StartupEntryInfo,
};
use crate::renderer::{FontWeight, FramePainter, TextAlign, TextStyle, VerticalAlign};
use crate::shell::ShellCursor;
use crate::theme::{Color, ThemeMode, ThemePalette};
use crate::widgets::{ButtonState, ButtonVariant, CardLevel, LumeButton, LumeCard, ToastKind};

// ============================================================================
// Public Enums & Confirmation Overlay
// ============================================================================

/// Four sub-tabs inside the System Maintenance console page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum MaintenanceSubTab {
    #[default]
    Apps,
    Startup,
    SystemJunk,
    SoftwareMove,
}

impl MaintenanceSubTab {
    pub const ALL: [Self; 4] = [
        Self::Apps,
        Self::Startup,
        Self::SystemJunk,
        Self::SoftwareMove,
    ];

    #[inline]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Apps => "软件卸载 & 残留",
            Self::Startup => "开机自启",
            Self::SystemJunk => "大头垃圾",
            Self::SoftwareMove => "软件搬家",
        }
    }
}

/// Actions emitted by [`MaintenanceView`] up to `ConsoleShell`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MaintenanceAction {
    ScanApps {
        include_uwp: bool,
    },
    RemoveAllGhosts(Vec<InstalledAppInfo>),
    RemoveSingleGhost(InstalledAppInfo),
    UninstallApp {
        app: InstalledAppInfo,
        silent: bool,
    },
    ScanLeftovers {
        app: InstalledAppInfo,
        force_mode: bool,
    },
    CleanSelectedLeftovers {
        app: InstalledAppInfo,
        items: Vec<LeftoverItem>,
        force_mode: bool,
    },
    ScanStartup,
    ToggleDeskPilotAutostart(bool),
    RemoveStartupEntry(StartupEntryInfo),
    ScanSystemJunk,
    CleanSelectedJunk(Vec<JunkCategoryInfo>),
    ScanSoftwareMove,
    ExecuteSoftwareMove {
        app: MovableAppInfo,
        target_drive: char,
    },
    ExecuteSoftwareUndo(SoftwareMoveRecord),
    OpenFolder(String),
    RevealInExplorer(String),
    Toast {
        msg: String,
        kind: ToastKind,
    },
}

/// Monochrome Obsidian in-window confirmation dialog rendered in [`MaintenanceView::paint_overlay`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ConfirmOverlay {
    pub title: String,
    pub body: String,
    pub confirm_label: String,
    pub is_danger: bool,
    pub pending_action: MaintenanceAction,
}

/// Internal result emitted by a sub-tab click handler.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SubViewOutcome {
    None,
    Action(MaintenanceAction),
    Confirm(ConfirmOverlay),
}

// ============================================================================
// Shared Monochrome Obsidian Primitives
// ============================================================================

/// Formats byte sizes concisely (`0 B`, `KB`, `MB`, `GB`, `TB`).
pub(crate) fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    const TB: f64 = GB * 1024.0;
    let b = bytes as f64;
    if bytes == 0 {
        "—".to_string()
    } else if b >= TB {
        format!("{:.2} TB", b / TB)
    } else if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

/// Muted danger `(fg, bg, border)` tones harmonized with `#121212` obsidian surfaces.
pub(crate) fn muted_danger_colors(is_light: bool) -> (Color, Color, Color) {
    let fg = if is_light {
        Color::from_rgb(0xB4, 0x35, 0x35)
    } else {
        Color::from_rgb(0xE0, 0x8A, 0x8A)
    };
    (
        fg,
        fg.with_alpha(if is_light { 0.11 } else { 0.14 }),
        fg.with_alpha(if is_light { 0.28 } else { 0.30 }),
    )
}

/// Muted amber warning `(fg, bg, border)` tones harmonized with obsidian surfaces.
pub(crate) fn muted_warn_colors(is_light: bool) -> (Color, Color, Color) {
    let fg = if is_light {
        Color::from_rgb(0x9A, 0x5B, 0x0A)
    } else {
        Color::from_rgb(0xDF, 0xB4, 0x73)
    };
    (
        fg,
        fg.with_alpha(if is_light { 0.11 } else { 0.14 }),
        fg.with_alpha(if is_light { 0.28 } else { 0.30 }),
    )
}

/// Muted slate/cool info `(fg, bg, border)` tones harmonized with obsidian surfaces.
pub(crate) fn muted_info_colors(is_light: bool) -> (Color, Color, Color) {
    let fg = if is_light {
        Color::from_rgb(0x36, 0x54, 0x78)
    } else {
        Color::from_rgb(0xAE, 0xBB, 0xD0)
    };
    (
        fg,
        fg.with_alpha(if is_light { 0.11 } else { 0.14 }),
        fg.with_alpha(if is_light { 0.26 } else { 0.28 }),
    )
}

/// Paints a crisp Monochrome Obsidian checkbox (`18×18` recommended).
pub(crate) fn paint_checkbox(
    painter: &mut FramePainter<'_>,
    rect: Rect,
    checked: bool,
    hovered: bool,
    disabled: bool,
    palette: &ThemePalette,
) {
    if rect.is_empty() {
        return;
    }
    let is_light = palette.is_light();
    let radius = 5.0_f32.min(rect.h * 0.35);
    let alpha_scale = if disabled { 0.45 } else { 1.0 };

    let (mut bg, mut border, mut check_col) = if checked {
        if is_light {
            (
                Color::from_rgb(0x18, 0x19, 0x1D),
                Color::TRANSPARENT,
                Color::WHITE,
            )
        } else {
            (
                Color::from_rgb(0xEF, 0xEF, 0xF2),
                Color::TRANSPARENT,
                Color::from_rgb(0x12, 0x13, 0x16),
            )
        }
    } else if is_light {
        (
            Color::WHITE,
            if hovered && !disabled {
                Color::from_rgb(0x52, 0x56, 0x62)
            } else {
                Color::from_rgb(0xC2, 0xC6, 0xD0)
            },
            Color::TRANSPARENT,
        )
    } else {
        (
            Color::from_rgb(0x1B, 0x1D, 0x22),
            Color::WHITE.with_alpha(if hovered && !disabled { 0.44 } else { 0.22 }),
            Color::TRANSPARENT,
        )
    };

    bg = bg.with_alpha(bg.a * alpha_scale);
    border = border.with_alpha(border.a * alpha_scale);
    check_col = check_col.with_alpha(check_col.a * alpha_scale);

    painter.fill_rounded_rect(rect, radius, bg);
    if border.a > 0.0 {
        painter.stroke_rounded_rect(rect, radius, border, 1.2);
    }

    if checked && check_col.a > 0.0 {
        let cx = rect.center_x();
        let cy = rect.center_y();
        let pts = [
            (cx - 4.0, cy + 0.2),
            (cx - 1.2, cy + 3.1),
            (cx + 4.3, cy - 3.0),
        ];
        painter.draw_polyline(&pts, false, check_col, 1.8);
    }
}

/// Paints a compact rounded semantic badge with translucent fill and hairline rim.
pub(crate) fn paint_badge(
    painter: &mut FramePainter<'_>,
    rect: Rect,
    label: &str,
    fg: Color,
    bg: Color,
    border: Color,
) {
    if rect.is_empty() || label.is_empty() {
        return;
    }
    let radius = 5.0_f32.min(rect.h * 0.5);
    painter.fill_rounded_rect(rect, radius, bg);
    if border.a > 0.0 {
        painter.stroke_rounded_rect(rect, radius, border, 1.0);
    }
    painter.draw_text(
        label,
        rect.inset(4.0, 0.0),
        TextStyle::new(10.5)
            .with_weight(FontWeight::SemiBold)
            .with_align(TextAlign::Center)
            .with_valign(VerticalAlign::Center)
            .with_ellipsis(true),
        fg,
    );
}

/// Paints a Monochrome Obsidian pill button (sub-tabs, filter pills, sort chips).
pub(crate) fn paint_pill_chip(
    painter: &mut FramePainter<'_>,
    rect: Rect,
    label: &str,
    active: bool,
    hovered: bool,
    disabled: bool,
    palette: &ThemePalette,
) {
    if rect.is_empty() {
        return;
    }
    let radius = rect.h * 0.5;
    let alpha = if disabled { 0.45 } else { 1.0 };
    let (bg, border, fg, weight) = if active {
        (
            palette.pill_active_bg.with_alpha(palette.pill_active_bg.a * alpha),
            Color::TRANSPARENT,
            palette.pill_active_fg.with_alpha(palette.pill_active_fg.a * alpha),
            FontWeight::SemiBold,
        )
    } else if hovered && !disabled {
        (
            palette.control_hover_bg,
            palette.divider,
            palette.pill_inactive_hover_fg,
            FontWeight::Medium,
        )
    } else {
        (
            palette.control_bg.with_alpha(palette.control_bg.a * alpha),
            palette.divider.with_alpha(palette.divider.a * 0.8),
            palette.pill_inactive_fg.with_alpha(palette.pill_inactive_fg.a * alpha),
            FontWeight::Regular,
        )
    };

    if bg.a > 0.0 {
        painter.fill_rounded_rect(rect, radius, bg);
    }
    if border.a > 0.0 {
        painter.stroke_rounded_rect(rect, radius, border, 1.0);
    }
    painter.draw_text(
        label,
        rect.inset(8.0, 0.0),
        TextStyle::new(12.0)
            .with_weight(weight)
            .with_align(TextAlign::Center)
            .with_valign(VerticalAlign::Center)
            .with_ellipsis(true),
        fg,
    );
}

// ============================================================================
// MaintenanceView Shell State Machine
// ============================================================================

/// Top-level Direct2D view for System Maintenance (Tab 6).
pub struct MaintenanceView {
    sub_tab: MaintenanceSubTab,
    hovered_sub_tab: Option<MaintenanceSubTab>,
    search_query: String,
    busy_transaction: bool,
    busy_status: Option<String>,
    confirm: Option<ConfirmOverlay>,
    confirm_hover_cancel: bool,
    confirm_hover_ok: bool,
    last_overlay_viewport: Rect,

    pub(crate) apps_state: apps::AppsSubView,
    pub(crate) startup_state: startup_junk::StartupSubView,
    pub(crate) junk_state: startup_junk::JunkSubView,
    pub(crate) move_state: move_view::MoveSubView,

    // Shared state holders for Startup / SystemJunk / SoftwareMove sub-tabs.
    pub(crate) deskpilot_autostart: bool,
    pub(crate) startup_entries: Vec<StartupEntryInfo>,
    pub(crate) startup_loading: bool,
    pub(crate) junk_categories: Vec<JunkCategoryInfo>,
    pub(crate) junk_loading: bool,
    pub(crate) move_drives: Vec<MoveDriveInfo>,
    pub(crate) move_records: Vec<SoftwareMoveRecord>,
    pub(crate) movable_apps: Vec<MovableAppInfo>,
    pub(crate) move_loading: bool,
    pub(crate) move_progress: Option<SoftwareMoveProgress>,
    pub(crate) selected_target_drive: Option<char>,
}

impl Default for MaintenanceView {
    fn default() -> Self {
        Self::new()
    }
}

impl MaintenanceView {
    const SUB_TAB_BAR_H: f32 = 40.0;
    const SUB_TAB_GAP: f32 = 8.0;

    pub fn new() -> Self {
        Self {
            sub_tab: MaintenanceSubTab::Apps,
            hovered_sub_tab: None,
            search_query: String::new(),
            busy_transaction: false,
            busy_status: None,
            confirm: None,
            confirm_hover_cancel: false,
            confirm_hover_ok: false,
            last_overlay_viewport: Rect::ZERO,
            apps_state: apps::AppsSubView::new(),
            startup_state: startup_junk::StartupSubView::new(),
            junk_state: startup_junk::JunkSubView::new(),
            move_state: move_view::MoveSubView::new(),
            deskpilot_autostart: false,
            startup_entries: Vec::new(),
            startup_loading: false,
            junk_categories: Vec::new(),
            junk_loading: false,
            move_drives: Vec::new(),
            move_records: Vec::new(),
            movable_apps: Vec::new(),
            move_loading: false,
            move_progress: None,
            selected_target_drive: None,
        }
    }

    #[inline]
    pub fn active_sub_tab(&self) -> MaintenanceSubTab {
        self.sub_tab
    }

    pub fn set_sub_tab(&mut self, tab: MaintenanceSubTab) {
        if self.sub_tab != tab {
            self.sub_tab = tab;
        }
    }

    pub fn set_search_query(&mut self, query: &str) {
        if self.search_query != query {
            self.search_query = query.to_string();
            self.apps_state.on_search_changed(&self.search_query);
            self.startup_state.on_search_changed();
            self.move_state.on_search_changed();
        }
    }

    #[inline]
    pub fn is_busy_transaction(&self) -> bool {
        self.busy_transaction
    }

    #[inline]
    pub fn has_open_overlay(&self) -> bool {
        self.confirm.is_some()
    }

    /// Releases cached scan lists during 45s tray idle trim.
    /// Strict safety guardrail: NO-OP while a transaction (`busy_transaction`) is active.
    pub fn clear_lists_for_idle(&mut self) {
        if self.busy_transaction {
            return;
        }
        self.confirm = None;
        self.apps_state.clear_for_idle();
        self.startup_state.clear_for_idle();
        self.junk_state.clear_for_idle();
        self.move_state.clear_for_idle();
        self.startup_entries.clear();
        self.junk_categories.clear();
        self.move_drives.clear();
        self.move_records.clear();
        self.movable_apps.clear();
        self.move_progress = None;
    }

    pub fn set_apps_loading(&mut self, loading: bool) {
        self.apps_state.set_loading(loading);
    }

    pub fn apply_apps_scan(&mut self, apps: Vec<InstalledAppInfo>) {
        self.apps_state.apply_apps_scan(apps, &self.search_query);
    }

    pub fn set_leftovers_loading(&mut self, app: InstalledAppInfo, force_mode: bool) {
        self.apps_state.set_leftovers_loading(app, force_mode);
    }

    pub fn apply_leftovers_scan(
        &mut self,
        app: InstalledAppInfo,
        items: Vec<LeftoverItem>,
        force_mode: bool,
        still_present: bool,
    ) {
        self.apps_state
            .apply_leftovers_scan(app, items, force_mode, still_present);
    }

    pub fn set_startup_loading(&mut self, loading: bool) {
        self.startup_loading = loading;
    }

    pub fn apply_startup_scan(
        &mut self,
        deskpilot_autostart: bool,
        entries: Vec<StartupEntryInfo>,
    ) {
        self.deskpilot_autostart = deskpilot_autostart;
        self.startup_state.sync_autostart(deskpilot_autostart);
        self.startup_entries = entries;
        self.startup_loading = false;
    }

    pub fn set_junk_loading(&mut self, loading: bool) {
        self.junk_loading = loading;
    }

    pub fn apply_junk_scan(&mut self, categories: Vec<JunkCategoryInfo>) {
        self.junk_categories = categories;
        self.junk_loading = false;
    }

    pub fn set_move_loading(&mut self, loading: bool) {
        self.move_loading = loading;
    }

    pub fn apply_move_scan(
        &mut self,
        drives: Vec<MoveDriveInfo>,
        records: Vec<SoftwareMoveRecord>,
        apps: Vec<MovableAppInfo>,
    ) {
        let keep_selected = self
            .selected_target_drive
            .filter(|ch| drives.iter().any(|d| d.letter == *ch && d.is_ntfs && !d.is_system));
        self.selected_target_drive = keep_selected.or_else(|| {
            drives
                .iter()
                .find(|d| d.is_ntfs && !d.is_system)
                .map(|d| d.letter)
        });
        self.move_drives = drives;
        self.move_records = records;
        self.movable_apps = apps;
        self.move_loading = false;
    }

    pub fn set_move_progress(&mut self, progress: Option<SoftwareMoveProgress>) {
        self.move_progress = progress;
    }

    pub fn set_busy_transaction(&mut self, busy: bool, status: Option<String>) {
        self.busy_transaction = busy;
        self.busy_status = if busy { status } else { None };
    }

    pub fn has_active_animations(&self) -> bool {
        self.apps_state.has_active_animations()
            || self.startup_state.has_active_animations()
            || self.junk_state.has_active_animations()
            || self
                .move_state
                .has_active_animations(self.move_progress.as_ref())
    }

    pub fn step_animations(&mut self, dt_sec: f32) -> bool {
        let mut active = false;
        active |= self.apps_state.step_animations(dt_sec);
        active |= self.startup_state.step_animations(dt_sec);
        active |= self.junk_state.step_animations(dt_sec);
        active |= self
            .move_state
            .step_animations(dt_sec, self.move_progress.as_ref());
        active
    }

    pub fn is_dragging(&self) -> bool {
        self.apps_state.is_dragging()
            || self.startup_state.is_dragging()
            || self.junk_state.is_dragging()
            || self.move_state.is_dragging()
    }

    // ------------------------------------------------------------------------
    // Layout Helpers
    // ------------------------------------------------------------------------

    fn split_bounds(bounds: Rect) -> (Rect, Rect) {
        let header = Rect::new(bounds.x, bounds.y, bounds.w, Self::SUB_TAB_BAR_H);
        let body_y = bounds.y + Self::SUB_TAB_BAR_H + Self::SUB_TAB_GAP;
        let body = Rect::new(bounds.x, body_y, bounds.w, (bounds.bottom() - body_y).max(0.0));
        (header, body)
    }

    fn sub_tab_rects(header: Rect) -> [(MaintenanceSubTab, Rect); 4] {
        let pill_h = 30.0_f32.min(header.h - 8.0).max(22.0);
        let pill_y = header.y + (header.h - pill_h) * 0.5;
        let widths = [126.0_f32, 84.0, 84.0, 84.0];
        let mut x = header.x + 5.0;
        let mut out = [(MaintenanceSubTab::Apps, Rect::ZERO); 4];
        for (i, tab) in MaintenanceSubTab::ALL.iter().enumerate() {
            let w = widths[i];
            out[i] = (*tab, Rect::new(x, pill_y, w, pill_h));
            x += w + 4.0;
        }
        out
    }

    fn confirm_rects(viewport: Rect) -> (Rect, Rect, Rect) {
        let card_w = 430.0_f32.min((viewport.w - 32.0).max(260.0));
        let card_h = 204.0_f32.min((viewport.h - 32.0).max(160.0));
        let card = Rect::new(
            viewport.center_x() - card_w * 0.5,
            viewport.center_y() - card_h * 0.5,
            card_w,
            card_h,
        );
        let btn_h = 34.0;
        let btn_y = card.bottom() - 20.0 - btn_h;
        let confirm_w = 136.0;
        let cancel_w = 88.0;
        let confirm_btn = Rect::new(card.right() - 22.0 - confirm_w, btn_y, confirm_w, btn_h);
        let cancel_btn = Rect::new(confirm_btn.x - 10.0 - cancel_w, btn_y, cancel_w, btn_h);
        (card, cancel_btn, confirm_btn)
    }

    fn overlay_viewport(&self, fallback: Rect) -> Rect {
        if self.last_overlay_viewport.is_empty() {
            fallback
        } else {
            self.last_overlay_viewport
        }
    }

    // ------------------------------------------------------------------------
    // Input Routing
    // ------------------------------------------------------------------------

    pub fn cursor_at(&self, bounds: Rect, px: f32, py: f32) -> ShellCursor {
        if self.confirm.is_some() {
            let (_, cancel_btn, ok_btn) = Self::confirm_rects(self.overlay_viewport(bounds));
            return if cancel_btn.contains(px, py) || ok_btn.contains(px, py) {
                ShellCursor::Hand
            } else {
                ShellCursor::Arrow
            };
        }

        let (header, body) = Self::split_bounds(bounds);
        for (_, r) in Self::sub_tab_rects(header) {
            if r.contains(px, py) {
                return ShellCursor::Hand;
            }
        }
        match self.sub_tab {
            MaintenanceSubTab::Apps => self.apps_state.cursor_at(body, px, py, self.busy_transaction),
            MaintenanceSubTab::Startup => self.startup_state.cursor_at(
                body,
                &self.startup_entries,
                &self.search_query,
                px,
                py,
                self.busy_transaction,
                self.startup_loading,
            ),
            MaintenanceSubTab::SystemJunk => self.junk_state.cursor_at(
                body,
                &self.junk_categories,
                px,
                py,
                self.busy_transaction,
                self.junk_loading,
            ),
            MaintenanceSubTab::SoftwareMove => self.move_state.cursor_at(
                body,
                &self.move_drives,
                &self.move_records,
                &self.movable_apps,
                self.selected_target_drive,
                self.move_progress.is_some(),
                &self.search_query,
                px,
                py,
                self.busy_transaction,
                self.move_loading,
            ),
        }
    }

    pub fn on_pointer_move(&mut self, bounds: Rect, px: f32, py: f32) -> bool {
        if self.confirm.is_some() {
            let (_, cancel_btn, ok_btn) = Self::confirm_rects(self.overlay_viewport(bounds));
            let hc = cancel_btn.contains(px, py);
            let ho = ok_btn.contains(px, py);
            let dirty = hc != self.confirm_hover_cancel || ho != self.confirm_hover_ok;
            self.confirm_hover_cancel = hc;
            self.confirm_hover_ok = ho;
            return dirty;
        }

        let (header, body) = Self::split_bounds(bounds);
        let next_tab = Self::sub_tab_rects(header)
            .into_iter()
            .find(|(_, r)| r.contains(px, py))
            .map(|(t, _)| t);
        let mut dirty = next_tab != self.hovered_sub_tab;
        self.hovered_sub_tab = next_tab;

        match self.sub_tab {
            MaintenanceSubTab::Apps => {
                dirty |= self
                    .apps_state
                    .on_pointer_move(body, px, py, self.busy_transaction);
            }
            MaintenanceSubTab::Startup => {
                dirty |= self.startup_state.on_pointer_move(
                    body,
                    &self.startup_entries,
                    &self.search_query,
                    px,
                    py,
                    self.busy_transaction,
                    self.startup_loading,
                );
            }
            MaintenanceSubTab::SystemJunk => {
                dirty |= self.junk_state.on_pointer_move(
                    body,
                    &self.junk_categories,
                    px,
                    py,
                    self.busy_transaction,
                    self.junk_loading,
                );
            }
            MaintenanceSubTab::SoftwareMove => {
                dirty |= self.move_state.on_pointer_move(
                    body,
                    &self.move_drives,
                    &self.move_records,
                    &self.movable_apps,
                    self.selected_target_drive,
                    self.move_progress.is_some(),
                    &self.search_query,
                    px,
                    py,
                    self.busy_transaction,
                    self.move_loading,
                );
            }
        }
        dirty
    }

    fn apply_sub_outcome(
        &mut self,
        dirty: bool,
        outcome: SubViewOutcome,
    ) -> (bool, Option<MaintenanceAction>) {
        match outcome {
            SubViewOutcome::None => (dirty, None),
            SubViewOutcome::Action(act) => (true, Some(act)),
            SubViewOutcome::Confirm(overlay) => {
                self.confirm = Some(overlay);
                self.confirm_hover_cancel = false;
                self.confirm_hover_ok = false;
                (true, None)
            }
        }
    }

    pub fn on_pointer_down(
        &mut self,
        bounds: Rect,
        px: f32,
        py: f32,
    ) -> (bool, Option<MaintenanceAction>) {
        if self.confirm.is_some() {
            let (card, cancel_btn, ok_btn) = Self::confirm_rects(self.overlay_viewport(bounds));
            if ok_btn.contains(px, py) {
                let action = self.confirm.take().map(|c| c.pending_action);
                self.confirm_hover_cancel = false;
                self.confirm_hover_ok = false;
                return (true, action);
            }
            if cancel_btn.contains(px, py) || !card.contains(px, py) {
                self.confirm = None;
                self.confirm_hover_cancel = false;
                self.confirm_hover_ok = false;
                return (true, None);
            }
            return (false, None);
        }

        let (header, body) = Self::split_bounds(bounds);
        for (tab, r) in Self::sub_tab_rects(header) {
            if r.contains(px, py) {
                if self.sub_tab != tab {
                    self.sub_tab = tab;
                    return (true, None);
                }
                return (false, None);
            }
        }

        let (dirty, outcome) = match self.sub_tab {
            MaintenanceSubTab::Apps => self.apps_state.on_pointer_down(
                body,
                px,
                py,
                &self.search_query,
                self.busy_transaction,
            ),
            MaintenanceSubTab::Startup => self.startup_state.on_pointer_down(
                body,
                self.deskpilot_autostart,
                &self.startup_entries,
                &self.search_query,
                px,
                py,
                self.busy_transaction,
                self.startup_loading,
            ),
            MaintenanceSubTab::SystemJunk => self.junk_state.on_pointer_down(
                body,
                &mut self.junk_categories,
                px,
                py,
                self.busy_transaction,
                self.junk_loading,
            ),
            MaintenanceSubTab::SoftwareMove => self.move_state.on_pointer_down(
                body,
                &self.move_drives,
                &self.move_records,
                &self.movable_apps,
                &mut self.selected_target_drive,
                self.move_progress.is_some(),
                &self.search_query,
                px,
                py,
                self.busy_transaction,
                self.move_loading,
            ),
        };
        self.apply_sub_outcome(dirty, outcome)
    }

    pub fn on_pointer_up(&mut self) -> bool {
        let mut dirty = false;
        dirty |= self.apps_state.on_pointer_up();
        dirty |= self.startup_state.on_pointer_up();
        dirty |= self.junk_state.on_pointer_up();
        dirty |= self.move_state.on_pointer_up();
        dirty
    }

    pub fn on_mouse_leave(&mut self) -> bool {
        let mut dirty = self.hovered_sub_tab.take().is_some();
        dirty |= self.confirm_hover_cancel || self.confirm_hover_ok;
        self.confirm_hover_cancel = false;
        self.confirm_hover_ok = false;
        dirty |= self.apps_state.on_mouse_leave();
        dirty |= self.startup_state.on_mouse_leave();
        dirty |= self.junk_state.on_mouse_leave();
        dirty |= self.move_state.on_mouse_leave();
        dirty
    }

    pub fn on_wheel(&mut self, bounds: Rect, delta_lines: f32, px: f32, py: f32) -> bool {
        if self.confirm.is_some() {
            return true;
        }
        let (_, body) = Self::split_bounds(bounds);
        match self.sub_tab {
            MaintenanceSubTab::Apps => self.apps_state.on_wheel(body, delta_lines, px, py),
            MaintenanceSubTab::Startup => self.startup_state.on_wheel(
                body,
                &self.startup_entries,
                &self.search_query,
                delta_lines,
                px,
                py,
            ),
            MaintenanceSubTab::SystemJunk => {
                self.junk_state
                    .on_wheel(body, &self.junk_categories, delta_lines, px, py)
            }
            MaintenanceSubTab::SoftwareMove => self.move_state.on_wheel(
                body,
                &self.move_drives,
                &self.move_records,
                &self.movable_apps,
                self.move_progress.is_some(),
                &self.search_query,
                delta_lines,
                px,
                py,
            ),
        }
    }

    pub fn on_key_down(&mut self, vk: u16) -> (bool, Option<MaintenanceAction>) {
        if self.confirm.is_some() {
            if vk == VK_RETURN.0 {
                let action = self.confirm.take().map(|c| c.pending_action);
                self.confirm_hover_cancel = false;
                self.confirm_hover_ok = false;
                return (true, action);
            }
            if vk == VK_ESCAPE.0 {
                self.confirm = None;
                self.confirm_hover_cancel = false;
                self.confirm_hover_ok = false;
                return (true, None);
            }
            return (false, None);
        }

        if vk == VK_ESCAPE.0 && self.sub_tab == MaintenanceSubTab::Apps {
            if self.apps_state.close_leftover_panel() {
                return (true, None);
            }
        }
        (false, None)
    }

    // ------------------------------------------------------------------------
    // Painting
    // ------------------------------------------------------------------------

    pub fn paint(
        &mut self,
        painter: &mut FramePainter<'_>,
        bounds: Rect,
        mode: ThemeMode,
        palette: &ThemePalette,
    ) {
        if bounds.is_empty() {
            return;
        }
        let (header, body) = Self::split_bounds(bounds);

        // Top 4-pill monochrome sub-tab strip container.
        let tabs = Self::sub_tab_rects(header);
        let strip_right = tabs[3].1.right() + 5.0;
        let strip_rect = Rect::new(
            header.x,
            header.y + 1.0,
            (strip_right - header.x).min(header.w),
            header.h - 2.0,
        );
        painter.fill_rounded_rect(strip_rect, strip_rect.h * 0.5, palette.pill_nav_bg);
        painter.stroke_rounded_rect(strip_rect, strip_rect.h * 0.5, palette.pill_nav_border, 1.0);

        for (tab, rect) in tabs {
            paint_pill_chip(
                painter,
                rect,
                tab.label(),
                self.sub_tab == tab,
                self.hovered_sub_tab == Some(tab),
                false,
                palette,
            );
        }

        // Optional busy transaction indicator along the right edge of the sub-tab bar.
        if self.busy_transaction {
            let status_text = self
                .busy_status
                .as_deref()
                .unwrap_or("正在执行维护操作...");
            let pill_x = (strip_rect.right() + 12.0).min(header.right());
            let avail_w = (header.right() - pill_x).max(0.0);
            if avail_w >= 96.0 {
                let (fg, bg, border) = muted_warn_colors(palette.is_light());
                let badge = Rect::new(header.right() - avail_w.min(260.0), header.y + 6.0, avail_w.min(260.0), 28.0);
                paint_badge(painter, badge, status_text, fg, bg, border);
            }
        }

        match self.sub_tab {
            MaintenanceSubTab::Apps => {
                self.apps_state.paint(
                    painter,
                    body,
                    mode,
                    palette,
                    &self.search_query,
                    self.busy_transaction,
                );
            }
            MaintenanceSubTab::Startup => {
                self.startup_state.paint(
                    painter,
                    body,
                    mode,
                    palette,
                    self.deskpilot_autostart,
                    &self.startup_entries,
                    &self.search_query,
                    self.busy_transaction,
                    self.startup_loading,
                );
            }
            MaintenanceSubTab::SystemJunk => {
                self.junk_state.paint(
                    painter,
                    body,
                    mode,
                    palette,
                    &self.junk_categories,
                    self.busy_transaction,
                    self.junk_loading,
                );
            }
            MaintenanceSubTab::SoftwareMove => {
                self.move_state.paint(
                    painter,
                    body,
                    mode,
                    palette,
                    &self.move_drives,
                    &self.move_records,
                    &self.movable_apps,
                    self.selected_target_drive,
                    self.move_progress.as_ref(),
                    &self.search_query,
                    self.busy_transaction,
                    self.move_loading,
                );
            }
        }
    }

    /// Paints the Monochrome Obsidian confirmation modal above the entire viewport.
    pub fn paint_overlay(
        &mut self,
        painter: &mut FramePainter<'_>,
        viewport: Rect,
        mode: ThemeMode,
        palette: &ThemePalette,
    ) {
        if viewport.is_empty() {
            return;
        }
        self.last_overlay_viewport = viewport;
        let Some(ref overlay) = self.confirm else {
            return;
        };

        painter.fill_rect(viewport, Color::BLACK.with_alpha(0.68));
        let (card, cancel_btn, ok_btn) = Self::confirm_rects(viewport);
        painter.draw_soft_shadow(card, LumeCard::OUTER_RADIUS, palette.shadow_color, 18.0, 8.0);
        LumeCard::paint(painter, card, mode, palette, CardLevel::Outer, false);

        let title_rect = Rect::new(card.x + 22.0, card.y + 20.0, (card.w - 44.0).max(0.0), 24.0);
        painter.draw_text(
            &overlay.title,
            title_rect,
            TextStyle::new(15.5)
                .with_weight(FontWeight::SemiBold)
                .with_valign(VerticalAlign::Center)
                .with_ellipsis(true),
            palette.fg_primary,
        );

        let body_rect = Rect::new(
            card.x + 22.0,
            title_rect.bottom() + 10.0,
            (card.w - 44.0).max(0.0),
            (cancel_btn.y - title_rect.bottom() - 20.0).max(20.0),
        );
        painter.draw_text(
            &overlay.body,
            body_rect,
            TextStyle::new(12.5)
                .with_wrap(true)
                .with_valign(VerticalAlign::Top),
            palette.fg_secondary,
        );

        LumeButton::paint(
            painter,
            cancel_btn,
            "取消",
            ButtonVariant::Secondary,
            false,
            ButtonState {
                hovered: self.confirm_hover_cancel,
                pressed: false,
                disabled: false,
            },
            palette,
        );
        LumeButton::paint(
            painter,
            ok_btn,
            &overlay.confirm_label,
            if overlay.is_danger {
                ButtonVariant::Danger
            } else {
                ButtonVariant::Primary
            },
            false,
            ButtonState {
                hovered: self.confirm_hover_ok,
                pressed: false,
                disabled: false,
            },
            palette,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::maintenance_store::JunkGroup;

    fn sample_junk(
        id: &str,
        group: JunkGroup,
        default_selected: bool,
        is_recycle_bin: bool,
        is_orphan_app: bool,
    ) -> JunkCategoryInfo {
        JunkCategoryInfo {
            id: id.to_string(),
            group,
            name: id.to_string(),
            description: "desc".to_string(),
            risk_badge: if is_orphan_app { "高风险" } else { "安全" }.to_string(),
            requires_admin: false,
            default_selected,
            selected: false,
            paths: vec![],
            file_patterns: vec![],
            size_bytes: 128 * 1024 * 1024,
            file_count: 42,
            truncated: false,
            is_recycle_bin,
            is_orphan_app,
            open_dir: String::new(),
        }
    }

    #[test]
    fn junk_select_all_and_recommended_never_select_orphan_apps() {
        let mut cats = vec![
            sample_junk("sys_temp", JunkGroup::System, true, false, false),
            sample_junk("browser_cache", JunkGroup::Browser, false, false, false),
            sample_junk("recycle_bin", JunkGroup::Recycle, false, true, false),
            sample_junk("orphan_old_app", JunkGroup::OrphanApps, true, false, true),
        ];

        startup_junk::apply_junk_recommended(&mut cats);
        assert!(cats[0].selected, "default safe category should be selected");
        assert!(!cats[1].selected, "non-default category should remain unselected");
        assert!(!cats[2].selected, "recycle bin must not be auto-selected");
        assert!(!cats[3].selected, "orphan app must NEVER be auto-selected");

        startup_junk::apply_junk_safe_select_all(&mut cats);
        assert!(cats[0].selected);
        assert!(cats[1].selected);
        assert!(!cats[2].selected, "select-all must skip recycle bin");
        assert!(!cats[3].selected, "select-all must skip orphan apps");
    }

    #[test]
    fn junk_orphan_clean_requires_confirmation_overlay() {
        let bounds = Rect::new(0.0, 0.0, 960.0, 680.0);
        let mut view = MaintenanceView::new();
        view.set_sub_tab(MaintenanceSubTab::SystemJunk);
        let mut safe = sample_junk("sys_temp", JunkGroup::System, true, false, false);
        safe.selected = true;
        let mut orphan = sample_junk("orphan_dir", JunkGroup::OrphanApps, false, false, true);
        orphan.selected = false;
        view.apply_junk_scan(vec![safe, orphan]);

        // Safe-only clean emits CleanSelectedJunk directly without overlay.
        let (_, act_safe) = view.on_pointer_down(bounds, 800.0, 653.0);
        assert!(matches!(act_safe, Some(MaintenanceAction::CleanSelectedJunk(_))));
        assert!(!view.has_open_overlay());

        // Selecting an orphan app forces a danger confirmation overlay.
        view.junk_categories[1].selected = true;
        let (dirty, act_orphan) = view.on_pointer_down(bounds, 800.0, 653.0);
        assert!(dirty);
        assert!(act_orphan.is_none());
        assert!(view.has_open_overlay());
        assert!(view.confirm.as_ref().is_some_and(|c| c.is_danger));

        // Pressing Enter confirms the pending CleanSelectedJunk action.
        let (_, confirmed) = view.on_key_down(VK_RETURN.0);
        assert!(matches!(confirmed, Some(MaintenanceAction::CleanSelectedJunk(items)) if items.len() == 2));
        assert!(!view.has_open_overlay());
    }

    #[test]
    fn move_view_drive_select_and_confirm_gate() {
        let bounds = Rect::new(0.0, 0.0, 960.0, 680.0);
        let mut view = MaintenanceView::new();
        view.set_sub_tab(MaintenanceSubTab::SoftwareMove);
        view.apply_move_scan(
            vec![
                MoveDriveInfo {
                    letter: 'C',
                    root_path: "C:\\".to_string(),
                    label: "System".to_string(),
                    is_system: true,
                    is_ntfs: true,
                    total_bytes: 500 * 1024 * 1024 * 1024,
                    free_bytes: 40 * 1024 * 1024 * 1024,
                },
                MoveDriveInfo {
                    letter: 'D',
                    root_path: "D:\\".to_string(),
                    label: "Data".to_string(),
                    is_system: false,
                    is_ntfs: true,
                    total_bytes: 1000 * 1024 * 1024 * 1024,
                    free_bytes: 300 * 1024 * 1024 * 1024,
                },
                MoveDriveInfo {
                    letter: 'E',
                    root_path: "E:\\".to_string(),
                    label: "Games".to_string(),
                    is_system: false,
                    is_ntfs: true,
                    total_bytes: 2000 * 1024 * 1024 * 1024,
                    free_bytes: 900 * 1024 * 1024 * 1024,
                },
            ],
            vec![],
            vec![MovableAppInfo {
                app_id: "app1".to_string(),
                display_name: "Big Studio".to_string(),
                publisher: "Vendor".to_string(),
                display_icon: String::new(),
                source_dir: "C:\\Program Files\\BigStudio".to_string(),
                size_bytes: 2 * 1024 * 1024 * 1024,
                file_count: 1500,
                requires_admin: true,
            }],
        );
        assert_eq!(view.selected_target_drive, Some('D'));

        // Click second NTFS target drive pill (E:) in hero card.
        let (dirty, act_drive) = view.on_pointer_down(bounds, 260.0, 110.0);
        assert!(dirty);
        assert!(act_drive.is_none());
        assert_eq!(view.selected_target_drive, Some('E'));

        // Click "搬家到 E:" on first movable app row -> opens confirmation overlay.
        let (dirty, act_move) = view.on_pointer_down(bounds, 870.0, 226.0);
        assert!(dirty);
        assert!(act_move.is_none());
        assert!(view.has_open_overlay());

        // Confirm via Enter -> emits ExecuteSoftwareMove targeting E:.
        let (_, confirmed) = view.on_key_down(VK_RETURN.0);
        assert!(matches!(
            confirmed,
            Some(MaintenanceAction::ExecuteSoftwareMove { target_drive: 'E', .. })
        ));
    }
}
