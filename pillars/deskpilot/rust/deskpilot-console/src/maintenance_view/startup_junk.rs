//! Sub-tab 1 (`StartupSubView` — 开机自启管理) & Sub-tab 2 (`JunkSubView` — 大头垃圾清理).
//!
//! Styled strictly in DeskPilot's Monochrome Obsidian aesthetic with O(visible) rendering,
//! smooth `ScrollView` inertial damping, `LumeSwitch` autostart toggle, and strict
//! confirmation / selection safety redlines for orphan apps and Recycle Bin.

use crate::layout::Rect;
use crate::maintenance_store::{JunkCategoryInfo, JunkGroup, StartupEntryInfo};
use crate::maintenance_view::{
    ConfirmOverlay, MaintenanceAction, SubViewOutcome, format_bytes, muted_danger_colors,
    muted_info_colors, muted_warn_colors, paint_badge, paint_checkbox,
};
use crate::renderer::{FontWeight, FramePainter, TextAlign, TextStyle, VerticalAlign};
use crate::shell::ShellCursor;
use crate::theme::{ThemeMode, ThemePalette};
use crate::widgets::{
    ButtonState, ButtonVariant, CardLevel, LumeButton, LumeCard, LumeSwitch, ScrollView,
};

const SECTION_GAP: f32 = 10.0;
const CARD_PAD: f32 = 12.0;

// ============================================================================
// Sub-tab 1: StartupSubView (开机自启管理)
// ============================================================================

const STARTUP_HERO_H: f32 = 72.0;
const STARTUP_ROW_H: f32 = 66.0;
const STARTUP_ROW_GAP: f32 = 6.0;
const STARTUP_ROW_STRIDE: f32 = STARTUP_ROW_H + STARTUP_ROW_GAP;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StartupHit {
    AutostartSwitch,
    Refresh,
    RowReveal(usize),
    RowRemove(usize),
}

struct StartupLayout {
    hero: Rect,
    switch_rect: Rect,
    refresh_btn: Rect,
    list_card: Rect,
    list_vp: Rect,
}

/// Pure-Rust Direct2D sub-view for DeskPilot autostart & 5-source Windows startup manager.
pub struct StartupSubView {
    autostart_switch: LumeSwitch,
    scroll: ScrollView,
    hovered: Option<StartupHit>,
}

impl Default for StartupSubView {
    fn default() -> Self {
        Self::new()
    }
}

impl StartupSubView {
    pub fn new() -> Self {
        Self {
            autostart_switch: LumeSwitch::new(false),
            scroll: ScrollView::new(),
            hovered: None,
        }
    }

    pub fn sync_autostart(&mut self, enabled: bool) {
        self.autostart_switch.set_checked(enabled);
    }

    pub fn on_search_changed(&mut self) {
        self.scroll.jump_to(0.0);
        self.hovered = None;
    }

    pub fn clear_for_idle(&mut self) {
        self.scroll.jump_to(0.0);
        self.hovered = None;
    }

    #[inline]
    pub fn is_dragging(&self) -> bool {
        self.scroll.dragging_thumb
    }

    pub fn has_active_animations(&self) -> bool {
        let target = if self.autostart_switch.checked {
            1.0
        } else {
            0.0
        };
        let sw_active = (target - self.autostart_switch.anim_t).abs() >= 0.004;
        let sc_active = (self.scroll.target_y - self.scroll.scroll_y).abs() >= ScrollView::STOP_EPSILON_PX;
        sw_active || sc_active
    }

    pub fn step_animations(&mut self, dt_sec: f32) -> bool {
        let mut active = false;
        active |= self.autostart_switch.step(dt_sec);
        active |= self.scroll.step_animation(dt_sec);
        active
    }

    fn compute_layout(bounds: Rect) -> StartupLayout {
        let hero = Rect::new(bounds.x, bounds.y, bounds.w, STARTUP_HERO_H.min(bounds.h));
        let refresh_w = 104.0;
        let refresh_h = 30.0;
        let refresh_btn = Rect::new(
            (hero.right() - 16.0 - refresh_w).max(hero.x + 12.0),
            hero.center_y() - refresh_h * 0.5,
            refresh_w,
            refresh_h,
        );
        let switch_x = (refresh_btn.x - 16.0 - LumeSwitch::WIDTH).max(hero.x + 12.0);
        let switch_rect = Rect::new(
            switch_x,
            hero.center_y() - LumeSwitch::HEIGHT * 0.5,
            LumeSwitch::WIDTH,
            LumeSwitch::HEIGHT,
        );
        let list_y = hero.bottom() + SECTION_GAP;
        let list_card = Rect::new(
            bounds.x,
            list_y,
            bounds.w,
            (bounds.bottom() - list_y).max(0.0),
        );
        let list_vp = list_card.inset(CARD_PAD, CARD_PAD);
        StartupLayout {
            hero,
            switch_rect,
            refresh_btn,
            list_card,
            list_vp,
        }
    }

    fn filtered_indices(entries: &[StartupEntryInfo], query: &str) -> Vec<usize> {
        let q = query.trim().to_ascii_lowercase();
        if q.is_empty() {
            return (0..entries.len()).collect();
        }
        entries
            .iter()
            .enumerate()
            .filter(|(_, e)| {
                e.name.to_ascii_lowercase().contains(&q)
                    || e.command.to_ascii_lowercase().contains(&q)
                    || e.resolved_target.to_ascii_lowercase().contains(&q)
            })
            .map(|(i, _)| i)
            .collect()
    }

    fn visible_range(scroll_y: f32, viewport_h: f32, total: usize) -> (usize, usize) {
        if total == 0 || viewport_h <= 0.0 {
            return (0, 0);
        }
        let first = (scroll_y / STARTUP_ROW_STRIDE).floor().max(0.0) as usize;
        let last = (((scroll_y + viewport_h) / STARTUP_ROW_STRIDE).ceil().max(0.0) as usize)
            .min(total);
        (first.min(total), last)
    }

    fn row_button_rects(row: Rect) -> (Rect, Rect) {
        let btn_h = 28.0;
        let btn_y = row.center_y() - btn_h * 0.5;
        let remove_w = 78.0;
        let reveal_w = 56.0;
        let remove_btn = Rect::new(row.right() - 12.0 - remove_w, btn_y, remove_w, btn_h);
        let reveal_btn = Rect::new(remove_btn.x - 8.0 - reveal_w, btn_y, reveal_w, btn_h);
        (reveal_btn, remove_btn)
    }

    fn hit_test(
        &self,
        bounds: Rect,
        entries: &[StartupEntryInfo],
        search_query: &str,
        px: f32,
        py: f32,
        busy: bool,
        loading: bool,
    ) -> Option<StartupHit> {
        let lo = Self::compute_layout(bounds);
        if !busy && lo.switch_rect.inset(-6.0, -6.0).contains(px, py) {
            return Some(StartupHit::AutostartSwitch);
        }
        if !busy && !loading && lo.refresh_btn.contains(px, py) {
            return Some(StartupHit::Refresh);
        }
        if loading || !lo.list_vp.contains(px, py) {
            return None;
        }
        let filtered = Self::filtered_indices(entries, search_query);
        let (first, last) = Self::visible_range(self.scroll.scroll_y, lo.list_vp.h, filtered.len());
        let row_w = (lo.list_vp.w - 14.0).max(0.0);
        for vis_i in first..last {
            let entry_idx = filtered[vis_i];
            let entry = &entries[entry_idx];
            let y = lo.list_vp.y + vis_i as f32 * STARTUP_ROW_STRIDE - self.scroll.scroll_y;
            let row = Rect::new(lo.list_vp.x, y, row_w, STARTUP_ROW_H);
            if !row.contains(px, py) {
                continue;
            }
            let (reveal_btn, remove_btn) = Self::row_button_rects(row);
            let can_reveal = !entry.resolved_target.is_empty() || !entry.location_path.is_empty();
            if can_reveal && reveal_btn.contains(px, py) {
                return Some(StartupHit::RowReveal(entry_idx));
            }
            if !busy && remove_btn.contains(px, py) {
                return Some(StartupHit::RowRemove(entry_idx));
            }
        }
        None
    }

    pub fn cursor_at(
        &self,
        bounds: Rect,
        entries: &[StartupEntryInfo],
        search_query: &str,
        px: f32,
        py: f32,
        busy: bool,
        loading: bool,
    ) -> ShellCursor {
        if self.scroll.dragging_thumb {
            return ShellCursor::Hand;
        }
        if self
            .hit_test(bounds, entries, search_query, px, py, busy, loading)
            .is_some()
        {
            ShellCursor::Hand
        } else {
            ShellCursor::Arrow
        }
    }

    pub fn on_pointer_move(
        &mut self,
        bounds: Rect,
        entries: &[StartupEntryInfo],
        search_query: &str,
        px: f32,
        py: f32,
        busy: bool,
        loading: bool,
    ) -> bool {
        let lo = Self::compute_layout(bounds);
        let mut dirty = self.scroll.on_pointer_move(lo.list_vp, px, py);
        let next = self.hit_test(bounds, entries, search_query, px, py, busy, loading);
        if next != self.hovered {
            self.hovered = next;
            dirty = true;
        }
        dirty
    }

    pub(crate) fn on_pointer_down(
        &mut self,
        bounds: Rect,
        deskpilot_autostart: bool,
        entries: &[StartupEntryInfo],
        search_query: &str,
        px: f32,
        py: f32,
        busy: bool,
        loading: bool,
    ) -> (bool, SubViewOutcome) {
        let lo = Self::compute_layout(bounds);
        let filtered = Self::filtered_indices(entries, search_query);
        let content_h = if filtered.is_empty() {
            0.0
        } else {
            filtered.len() as f32 * STARTUP_ROW_STRIDE - STARTUP_ROW_GAP
        };
        self.scroll.set_bounds(lo.list_vp.h, content_h);
        if self.scroll.on_pointer_down(lo.list_vp, px, py) {
            return (true, SubViewOutcome::None);
        }

        let Some(hit) = self.hit_test(bounds, entries, search_query, px, py, busy, loading) else {
            return (false, SubViewOutcome::None);
        };
        match hit {
            StartupHit::AutostartSwitch => {
                let next = !deskpilot_autostart;
                self.autostart_switch.set_checked(next);
                (
                    true,
                    SubViewOutcome::Action(MaintenanceAction::ToggleDeskPilotAutostart(next)),
                )
            }
            StartupHit::Refresh => (true, SubViewOutcome::Action(MaintenanceAction::ScanStartup)),
            StartupHit::RowReveal(idx) => {
                if let Some(entry) = entries.get(idx) {
                    let target = if !entry.resolved_target.is_empty() {
                        entry.resolved_target.clone()
                    } else {
                        entry.location_path.clone()
                    };
                    if !target.is_empty() {
                        return (
                            true,
                            SubViewOutcome::Action(MaintenanceAction::RevealInExplorer(target)),
                        );
                    }
                }
                (false, SubViewOutcome::None)
            }
            StartupHit::RowRemove(idx) => {
                if let Some(entry) = entries.get(idx) {
                    return (
                        true,
                        SubViewOutcome::Confirm(ConfirmOverlay {
                            title: "确认禁用并移除开机启动项？".to_string(),
                            body: format!(
                                "将从「{}」移除启动项「{}」。\n移除后该程序不会再随系统自动启动，不影响软件本体文件。",
                                entry.source_label, entry.name
                            ),
                            confirm_label: "确认移除".to_string(),
                            is_danger: true,
                            pending_action: MaintenanceAction::RemoveStartupEntry(entry.clone()),
                        }),
                    );
                }
                (false, SubViewOutcome::None)
            }
        }
    }

    pub fn on_pointer_up(&mut self) -> bool {
        let was = self.scroll.dragging_thumb;
        self.scroll.on_pointer_up();
        was
    }

    pub fn on_mouse_leave(&mut self) -> bool {
        let mut dirty = self.hovered.take().is_some();
        if self.scroll.scrollbar_hovered {
            self.scroll.scrollbar_hovered = false;
            dirty = true;
        }
        dirty
    }

    pub fn on_wheel(
        &mut self,
        bounds: Rect,
        entries: &[StartupEntryInfo],
        search_query: &str,
        delta_lines: f32,
        px: f32,
        py: f32,
    ) -> bool {
        let lo = Self::compute_layout(bounds);
        if !lo.list_card.contains(px, py) {
            return false;
        }
        let filtered_len = Self::filtered_indices(entries, search_query).len();
        let content_h = if filtered_len == 0 {
            0.0
        } else {
            filtered_len as f32 * STARTUP_ROW_STRIDE - STARTUP_ROW_GAP
        };
        self.scroll.set_bounds(lo.list_vp.h, content_h);
        if !self.scroll.is_scrollable() {
            return false;
        }
        self.scroll.on_wheel(delta_lines);
        true
    }

    #[allow(clippy::too_many_arguments)]
    pub fn paint(
        &mut self,
        painter: &mut FramePainter<'_>,
        bounds: Rect,
        mode: ThemeMode,
        palette: &ThemePalette,
        deskpilot_autostart: bool,
        entries: &[StartupEntryInfo],
        search_query: &str,
        busy: bool,
        loading: bool,
    ) {
        if bounds.is_empty() {
            return;
        }
        let lo = Self::compute_layout(bounds);
        let is_light = palette.is_light();

        // 1. Hero card: DeskPilot autostart switch + Refresh button.
        LumeCard::paint(painter, lo.hero, mode, palette, CardLevel::Outer, false);
        let text_w = (lo.switch_rect.x - lo.hero.x - 84.0).max(0.0);
        painter.draw_text(
            "DeskPilot 开机自启",
            Rect::new(lo.hero.x + 18.0, lo.hero.y + 13.0, text_w, 22.0),
            TextStyle::new(14.0)
                .with_weight(FontWeight::SemiBold)
                .with_valign(VerticalAlign::Center)
                .with_ellipsis(true),
            palette.fg_primary,
        );
        painter.draw_text(
            "登录后静默拉起桌面分区与常驻守护，不弹出控制台主窗口",
            Rect::new(lo.hero.x + 18.0, lo.hero.y + 37.0, text_w, 20.0),
            TextStyle::new(11.5)
                .with_valign(VerticalAlign::Center)
                .with_ellipsis(true),
            palette.fg_secondary,
        );

        let status_r = Rect::new(lo.switch_rect.x - 56.0, lo.hero.center_y() - 10.0, 48.0, 20.0);
        painter.draw_text(
            if deskpilot_autostart { "已开启" } else { "已关闭" },
            status_r,
            TextStyle::new(11.5)
                .with_align(TextAlign::Trailing)
                .with_valign(VerticalAlign::Center),
            if deskpilot_autostart {
                palette.fg_primary
            } else {
                palette.fg_secondary
            },
        );
        self.autostart_switch.paint(
            painter,
            lo.switch_rect.x,
            lo.switch_rect.y,
            palette,
            self.hovered == Some(StartupHit::AutostartSwitch) && !busy,
        );
        LumeButton::paint_with_font(
            painter,
            lo.refresh_btn,
            if loading { "扫描中..." } else { "刷新启动项" },
            ButtonVariant::Secondary,
            false,
            ButtonState {
                hovered: self.hovered == Some(StartupHit::Refresh),
                pressed: false,
                disabled: busy || loading,
            },
            palette,
            12.0,
        );

        // 2. Visible-only scrollable 5-source startup list.
        LumeCard::paint(painter, lo.list_card, mode, palette, CardLevel::Outer, false);
        if loading {
            painter.draw_text(
                "正在扫描 5 路 Windows 开机自启来源...",
                lo.list_vp,
                TextStyle::new(13.0)
                    .with_align(TextAlign::Center)
                    .with_valign(VerticalAlign::Center),
                palette.fg_secondary,
            );
            return;
        }

        let filtered = Self::filtered_indices(entries, search_query);
        let content_h = if filtered.is_empty() {
            0.0
        } else {
            filtered.len() as f32 * STARTUP_ROW_STRIDE - STARTUP_ROW_GAP
        };
        self.scroll.set_bounds(lo.list_vp.h, content_h);

        if filtered.is_empty() {
            let empty_msg = if entries.is_empty() {
                "当前未检测到第三方开机启动项（点击右上角「刷新启动项」扫描）"
            } else {
                "未找到匹配的开机启动项"
            };
            painter.draw_text(
                empty_msg,
                lo.list_vp,
                TextStyle::new(12.5)
                    .with_align(TextAlign::Center)
                    .with_valign(VerticalAlign::Center),
                palette.fg_secondary,
            );
            return;
        }

        let (first, last) = Self::visible_range(self.scroll.scroll_y, lo.list_vp.h, filtered.len());
        let row_w = (lo.list_vp.w - 14.0).max(0.0);
        let (info_fg, info_bg, info_bd) = muted_info_colors(is_light);
        let (warn_fg, warn_bg, warn_bd) = muted_warn_colors(is_light);

        painter.push_clip(lo.list_vp);
        for vis_i in first..last {
            let entry_idx = filtered[vis_i];
            let entry = &entries[entry_idx];
            let y = lo.list_vp.y + vis_i as f32 * STARTUP_ROW_STRIDE - self.scroll.scroll_y;
            let row = Rect::new(lo.list_vp.x, y, row_w, STARTUP_ROW_H);
            let row_hov = matches!(
                self.hovered,
                Some(StartupHit::RowReveal(i) | StartupHit::RowRemove(i)) if i == entry_idx
            );
            LumeCard::paint(painter, row, mode, palette, CardLevel::Inner, row_hov);

            let (reveal_btn, remove_btn) = Self::row_button_rects(row);
            let content_right = (reveal_btn.x - 12.0).max(row.x + 14.0);

            // Title + source badge + optional target_missing warning badge.
            let missing_w = if entry.target_missing { 76.0 } else { 0.0 };
            let src_w = 104.0;
            let badges_w = src_w + if entry.target_missing { missing_w + 6.0 } else { 0.0 };
            let name_w = (content_right - (row.x + 14.0) - badges_w - 8.0).max(60.0);

            painter.draw_text(
                &entry.name,
                Rect::new(row.x + 14.0, row.y + 10.0, name_w, 22.0),
                TextStyle::new(13.0)
                    .with_weight(FontWeight::SemiBold)
                    .with_valign(VerticalAlign::Center)
                    .with_ellipsis(true),
                palette.fg_primary,
            );

            let src_badge = Rect::new(row.x + 14.0 + name_w + 8.0, row.y + 11.0, src_w, 20.0);
            paint_badge(painter, src_badge, &entry.source_label, info_fg, info_bg, info_bd);

            if entry.target_missing {
                let warn_badge = Rect::new(src_badge.right() + 6.0, row.y + 11.0, missing_w, 20.0);
                paint_badge(painter, warn_badge, "目标已丢失", warn_fg, warn_bg, warn_bd);
            }

            let cmd_w = (content_right - (row.x + 14.0)).max(0.0);
            painter.draw_text(
                &entry.command,
                Rect::new(row.x + 14.0, row.y + 36.0, cmd_w, 20.0),
                TextStyle::new(11.5)
                    .with_valign(VerticalAlign::Center)
                    .with_ellipsis(true),
                palette.fg_secondary,
            );

            let can_reveal = !entry.resolved_target.is_empty() || !entry.location_path.is_empty();
            LumeButton::paint_with_font(
                painter,
                reveal_btn,
                "定位",
                ButtonVariant::Secondary,
                false,
                ButtonState {
                    hovered: self.hovered == Some(StartupHit::RowReveal(entry_idx)),
                    pressed: false,
                    disabled: !can_reveal,
                },
                palette,
                11.5,
            );
            LumeButton::paint_with_font(
                painter,
                remove_btn,
                "禁用移除",
                ButtonVariant::Danger,
                false,
                ButtonState {
                    hovered: self.hovered == Some(StartupHit::RowRemove(entry_idx)),
                    pressed: false,
                    disabled: busy,
                },
                palette,
                11.5,
            );
        }
        painter.pop_clip();
        self.scroll.paint_scrollbar(painter, lo.list_vp, palette);
    }
}

// ============================================================================
// Sub-tab 2: JunkSubView (大头垃圾清理)
// ============================================================================

const JUNK_HERO_H: f32 = 70.0;
const JUNK_FOOTER_H: f32 = 54.0;
const JUNK_GROUP_HEADER_H: f32 = 30.0;
const JUNK_ROW_H: f32 = 66.0;
const JUNK_ROW_GAP: f32 = 6.0;
const JUNK_GROUP_TOP_GAP: f32 = 10.0;

const JUNK_GROUPS_ORDER: [JunkGroup; 6] = [
    JunkGroup::System,
    JunkGroup::Gpu,
    JunkGroup::Browser,
    JunkGroup::App,
    JunkGroup::Recycle,
    JunkGroup::OrphanApps,
];

#[inline]
pub(crate) fn junk_group_header(group: JunkGroup) -> &'static str {
    match group {
        JunkGroup::System => "系统临时与更新缓存",
        JunkGroup::Gpu => "显卡着色器与驱动缓存",
        JunkGroup::Browser => "主流浏览器纯缓存",
        JunkGroup::App => "社交与开发工具缓存",
        JunkGroup::Recycle => "Windows 回收站",
        JunkGroup::OrphanApps => "未注册孤儿软件目录（谨慎确认）",
    }
}

/// Applies recommended selection: ONLY `default_selected && !is_orphan_app && !is_recycle_bin`.
pub(crate) fn apply_junk_recommended(categories: &mut [JunkCategoryInfo]) {
    for cat in categories {
        cat.selected = cat.default_selected && !cat.is_orphan_app && !cat.is_recycle_bin;
    }
}

/// Applies safe select-all: STRICT REDLINE — ONLY `!is_orphan_app && !is_recycle_bin`.
/// NEVER auto-selects `orphan_apps` or `recycle_bin`.
pub(crate) fn apply_junk_safe_select_all(categories: &mut [JunkCategoryInfo]) {
    for cat in categories {
        cat.selected = !cat.is_orphan_app && !cat.is_recycle_bin;
    }
}

/// Clears all junk selections.
pub(crate) fn clear_junk_selection(categories: &mut [JunkCategoryInfo]) {
    for cat in categories {
        cat.selected = false;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum JunkHit {
    Recommend,
    SelectAll,
    ClearAll,
    Rescan,
    RowToggle(usize),
    RowOpenDir(usize),
    CleanSelected,
}

#[derive(Debug, Clone, Copy)]
enum JunkDisplayRow {
    GroupHeader {
        group: JunkGroup,
        count: usize,
        bytes: u64,
        y: f32,
    },
    Category {
        index: usize,
        y: f32,
    },
}

struct JunkLayout {
    hero: Rect,
    recommend_btn: Rect,
    select_all_btn: Rect,
    clear_btn: Rect,
    rescan_btn: Rect,
    list_card: Rect,
    list_vp: Rect,
    footer: Rect,
    clean_btn: Rect,
}

/// Pure-Rust Direct2D sub-view for 6-group deep junk & orphan app cleanup.
pub struct JunkSubView {
    scroll: ScrollView,
    hovered: Option<JunkHit>,
}

impl Default for JunkSubView {
    fn default() -> Self {
        Self::new()
    }
}

impl JunkSubView {
    pub fn new() -> Self {
        Self {
            scroll: ScrollView::new(),
            hovered: None,
        }
    }

    pub fn clear_for_idle(&mut self) {
        self.scroll.jump_to(0.0);
        self.hovered = None;
    }

    #[inline]
    pub fn is_dragging(&self) -> bool {
        self.scroll.dragging_thumb
    }

    pub fn has_active_animations(&self) -> bool {
        (self.scroll.target_y - self.scroll.scroll_y).abs() >= ScrollView::STOP_EPSILON_PX
    }

    pub fn step_animations(&mut self, dt_sec: f32) -> bool {
        self.scroll.step_animation(dt_sec)
    }

    fn compute_layout(bounds: Rect) -> JunkLayout {
        let hero = Rect::new(bounds.x, bounds.y, bounds.w, JUNK_HERO_H.min(bounds.h));
        let btn_h = 28.0;
        let btn_y = hero.center_y() - btn_h * 0.5;
        let rescan_w = 88.0;
        let clear_w = 58.0;
        let all_w = 58.0;
        let rec_w = 78.0;
        let rescan_btn = Rect::new(hero.right() - 14.0 - rescan_w, btn_y, rescan_w, btn_h);
        let clear_btn = Rect::new(rescan_btn.x - 6.0 - clear_w, btn_y, clear_w, btn_h);
        let select_all_btn = Rect::new(clear_btn.x - 6.0 - all_w, btn_y, all_w, btn_h);
        let recommend_btn = Rect::new(select_all_btn.x - 6.0 - rec_w, btn_y, rec_w, btn_h);

        let footer_h = JUNK_FOOTER_H.min((bounds.bottom() - hero.bottom()).max(0.0));
        let footer = Rect::new(bounds.x, bounds.bottom() - footer_h, bounds.w, footer_h);
        let clean_w = 270.0_f32.min((footer.w - 32.0).max(120.0));
        let clean_h = 34.0;
        let clean_btn = Rect::new(
            footer.right() - 14.0 - clean_w,
            footer.center_y() - clean_h * 0.5,
            clean_w,
            clean_h,
        );

        let list_y = hero.bottom() + SECTION_GAP;
        let list_h = (footer.y - SECTION_GAP - list_y).max(0.0);
        let list_card = Rect::new(bounds.x, list_y, bounds.w, list_h);
        let list_vp = list_card.inset(CARD_PAD, CARD_PAD);

        JunkLayout {
            hero,
            recommend_btn,
            select_all_btn,
            clear_btn,
            rescan_btn,
            list_card,
            list_vp,
            footer,
            clean_btn,
        }
    }

    fn build_rows(categories: &[JunkCategoryInfo]) -> (Vec<JunkDisplayRow>, f32) {
        let mut rows = Vec::with_capacity(categories.len() + JUNK_GROUPS_ORDER.len());
        let mut y = 0.0_f32;
        for group in JUNK_GROUPS_ORDER {
            let mut count = 0usize;
            let mut bytes = 0u64;
            for cat in categories {
                if cat.group == group {
                    count += 1;
                    bytes = bytes.saturating_add(cat.size_bytes);
                }
            }
            if count == 0 {
                continue;
            }
            if !rows.is_empty() {
                y += JUNK_GROUP_TOP_GAP;
            }
            rows.push(JunkDisplayRow::GroupHeader {
                group,
                count,
                bytes,
                y,
            });
            y += JUNK_GROUP_HEADER_H + 4.0;
            for (idx, cat) in categories.iter().enumerate() {
                if cat.group == group {
                    rows.push(JunkDisplayRow::Category { index: idx, y });
                    y += JUNK_ROW_H + JUNK_ROW_GAP;
                }
            }
        }
        (rows, (y - JUNK_ROW_GAP).max(0.0))
    }

    fn row_controls(row: Rect) -> (Rect, Rect) {
        let cb = Rect::new(row.x + 12.0, row.center_y() - 9.0, 18.0, 18.0);
        let open_w = 76.0;
        let open_h = 26.0;
        let open_btn = Rect::new(
            row.right() - 12.0 - open_w,
            row.center_y() - open_h * 0.5,
            open_w,
            open_h,
        );
        (cb, open_btn)
    }

    fn hit_test(
        &self,
        bounds: Rect,
        categories: &[JunkCategoryInfo],
        px: f32,
        py: f32,
        busy: bool,
        loading: bool,
    ) -> Option<JunkHit> {
        let lo = Self::compute_layout(bounds);
        if !busy && !loading {
            if lo.recommend_btn.contains(px, py) {
                return Some(JunkHit::Recommend);
            }
            if lo.select_all_btn.contains(px, py) {
                return Some(JunkHit::SelectAll);
            }
            if lo.clear_btn.contains(px, py) {
                return Some(JunkHit::ClearAll);
            }
            if lo.rescan_btn.contains(px, py) {
                return Some(JunkHit::Rescan);
            }
            let has_sel = categories.iter().any(|c| c.selected);
            if has_sel && lo.clean_btn.contains(px, py) {
                return Some(JunkHit::CleanSelected);
            }
        }

        if loading || !lo.list_vp.contains(px, py) {
            return None;
        }
        let (rows, _) = Self::build_rows(categories);
        let row_w = (lo.list_vp.w - 14.0).max(0.0);
        for item in rows {
            let JunkDisplayRow::Category { index, y } = item else {
                continue;
            };
            let sy = lo.list_vp.y + y - self.scroll.scroll_y;
            if sy + JUNK_ROW_H < lo.list_vp.y || sy > lo.list_vp.bottom() {
                continue;
            }
            let row = Rect::new(lo.list_vp.x, sy, row_w, JUNK_ROW_H);
            if !row.contains(px, py) {
                continue;
            }
            let (_, open_btn) = Self::row_controls(row);
            let cat = &categories[index];
            if !cat.open_dir.is_empty() && open_btn.contains(px, py) {
                return Some(JunkHit::RowOpenDir(index));
            }
            if !busy {
                return Some(JunkHit::RowToggle(index));
            }
        }
        None
    }

    pub fn cursor_at(
        &self,
        bounds: Rect,
        categories: &[JunkCategoryInfo],
        px: f32,
        py: f32,
        busy: bool,
        loading: bool,
    ) -> ShellCursor {
        if self.scroll.dragging_thumb {
            return ShellCursor::Hand;
        }
        if self
            .hit_test(bounds, categories, px, py, busy, loading)
            .is_some()
        {
            ShellCursor::Hand
        } else {
            ShellCursor::Arrow
        }
    }

    pub fn on_pointer_move(
        &mut self,
        bounds: Rect,
        categories: &[JunkCategoryInfo],
        px: f32,
        py: f32,
        busy: bool,
        loading: bool,
    ) -> bool {
        let lo = Self::compute_layout(bounds);
        let mut dirty = self.scroll.on_pointer_move(lo.list_vp, px, py);
        let next = self.hit_test(bounds, categories, px, py, busy, loading);
        if next != self.hovered {
            self.hovered = next;
            dirty = true;
        }
        dirty
    }

    pub(crate) fn build_clean_outcome(categories: &[JunkCategoryInfo]) -> SubViewOutcome {
        let selected: Vec<JunkCategoryInfo> =
            categories.iter().filter(|c| c.selected).cloned().collect();
        if selected.is_empty() {
            return SubViewOutcome::None;
        }
        let has_orphan = selected.iter().any(|c| c.is_orphan_app);
        let has_recycle = selected.iter().any(|c| c.is_recycle_bin);
        if has_orphan || has_recycle {
            let total_bytes: u64 = selected
                .iter()
                .fold(0u64, |acc, c| acc.saturating_add(c.size_bytes));
            let risk_note = match (has_orphan, has_recycle) {
                (true, true) => "未注册孤儿软件目录与 Windows 回收站",
                (true, false) => "未注册孤儿软件目录",
                (false, true) => "Windows 回收站",
                (false, false) => "",
            };
            return SubViewOutcome::Confirm(ConfirmOverlay {
                title: "高风险清理二次确认".to_string(),
                body: format!(
                    "已勾选 {} 项（共 {}），其中包含「{}」。\n删除后数据无法恢复，请确认相关目录不再需要后继续。",
                    selected.len(),
                    format_bytes(total_bytes),
                    risk_note
                ),
                confirm_label: "确认永久清理".to_string(),
                is_danger: true,
                pending_action: MaintenanceAction::CleanSelectedJunk(selected),
            });
        }
        SubViewOutcome::Action(MaintenanceAction::CleanSelectedJunk(selected))
    }

    pub(crate) fn on_pointer_down(
        &mut self,
        bounds: Rect,
        categories: &mut [JunkCategoryInfo],
        px: f32,
        py: f32,
        busy: bool,
        loading: bool,
    ) -> (bool, SubViewOutcome) {
        let lo = Self::compute_layout(bounds);
        let (_, content_h) = Self::build_rows(categories);
        self.scroll.set_bounds(lo.list_vp.h, content_h);
        if self.scroll.on_pointer_down(lo.list_vp, px, py) {
            return (true, SubViewOutcome::None);
        }

        let Some(hit) = self.hit_test(bounds, categories, px, py, busy, loading) else {
            return (false, SubViewOutcome::None);
        };
        match hit {
            JunkHit::Recommend => {
                apply_junk_recommended(categories);
                (true, SubViewOutcome::None)
            }
            JunkHit::SelectAll => {
                apply_junk_safe_select_all(categories);
                (true, SubViewOutcome::None)
            }
            JunkHit::ClearAll => {
                clear_junk_selection(categories);
                (true, SubViewOutcome::None)
            }
            JunkHit::Rescan => (true, SubViewOutcome::Action(MaintenanceAction::ScanSystemJunk)),
            JunkHit::RowToggle(idx) => {
                if let Some(cat) = categories.get_mut(idx) {
                    cat.selected = !cat.selected;
                    return (true, SubViewOutcome::None);
                }
                (false, SubViewOutcome::None)
            }
            JunkHit::RowOpenDir(idx) => {
                if let Some(cat) = categories.get(idx) {
                    if !cat.open_dir.is_empty() {
                        return (
                            true,
                            SubViewOutcome::Action(MaintenanceAction::OpenFolder(
                                cat.open_dir.clone(),
                            )),
                        );
                    }
                }
                (false, SubViewOutcome::None)
            }
            JunkHit::CleanSelected => (true, Self::build_clean_outcome(categories)),
        }
    }

    pub fn on_pointer_up(&mut self) -> bool {
        let was = self.scroll.dragging_thumb;
        self.scroll.on_pointer_up();
        was
    }

    pub fn on_mouse_leave(&mut self) -> bool {
        let mut dirty = self.hovered.take().is_some();
        if self.scroll.scrollbar_hovered {
            self.scroll.scrollbar_hovered = false;
            dirty = true;
        }
        dirty
    }

    pub fn on_wheel(
        &mut self,
        bounds: Rect,
        categories: &[JunkCategoryInfo],
        delta_lines: f32,
        px: f32,
        py: f32,
    ) -> bool {
        let lo = Self::compute_layout(bounds);
        if !lo.list_card.contains(px, py) {
            return false;
        }
        let (_, content_h) = Self::build_rows(categories);
        self.scroll.set_bounds(lo.list_vp.h, content_h);
        if !self.scroll.is_scrollable() {
            return false;
        }
        self.scroll.on_wheel(delta_lines);
        true
    }

    #[allow(clippy::too_many_arguments)]
    pub fn paint(
        &mut self,
        painter: &mut FramePainter<'_>,
        bounds: Rect,
        mode: ThemeMode,
        palette: &ThemePalette,
        categories: &[JunkCategoryInfo],
        busy: bool,
        loading: bool,
    ) {
        if bounds.is_empty() {
            return;
        }
        let lo = Self::compute_layout(bounds);
        let is_light = palette.is_light();

        let total_bytes: u64 = categories
            .iter()
            .fold(0u64, |acc, c| acc.saturating_add(c.size_bytes));
        let mut selected_count = 0usize;
        let mut selected_bytes = 0u64;
        let mut has_risky_selected = false;
        for cat in categories {
            if cat.selected {
                selected_count += 1;
                selected_bytes = selected_bytes.saturating_add(cat.size_bytes);
                if cat.is_orphan_app || cat.is_recycle_bin {
                    has_risky_selected = true;
                }
            }
        }

        // 1. Hero card.
        LumeCard::paint(painter, lo.hero, mode, palette, CardLevel::Outer, false);
        let summary_w = (lo.recommend_btn.x - lo.hero.x - 24.0).max(0.0);
        painter.draw_text(
            &format!("发现可释放空间 {}", format_bytes(total_bytes)),
            Rect::new(lo.hero.x + 16.0, lo.hero.y + 12.0, summary_w, 22.0),
            TextStyle::new(14.0)
                .with_weight(FontWeight::SemiBold)
                .with_valign(VerticalAlign::Center)
                .with_ellipsis(true),
            palette.fg_primary,
        );
        painter.draw_text(
            &format!(
                "已勾选 {} 项（{}）·「全选」自动跳过回收站与孤儿软件目录",
                selected_count,
                format_bytes(selected_bytes)
            ),
            Rect::new(lo.hero.x + 16.0, lo.hero.y + 37.0, summary_w, 20.0),
            TextStyle::new(11.5)
                .with_valign(VerticalAlign::Center)
                .with_ellipsis(true),
            palette.fg_secondary,
        );

        let hero_disabled = busy || loading;
        LumeButton::paint_with_font(
            painter,
            lo.recommend_btn,
            "推荐勾选",
            ButtonVariant::Secondary,
            false,
            ButtonState {
                hovered: self.hovered == Some(JunkHit::Recommend),
                pressed: false,
                disabled: hero_disabled || categories.is_empty(),
            },
            palette,
            11.5,
        );
        LumeButton::paint_with_font(
            painter,
            lo.select_all_btn,
            "全选",
            ButtonVariant::Secondary,
            false,
            ButtonState {
                hovered: self.hovered == Some(JunkHit::SelectAll),
                pressed: false,
                disabled: hero_disabled || categories.is_empty(),
            },
            palette,
            11.5,
        );
        LumeButton::paint_with_font(
            painter,
            lo.clear_btn,
            "清空",
            ButtonVariant::Secondary,
            false,
            ButtonState {
                hovered: self.hovered == Some(JunkHit::ClearAll),
                pressed: false,
                disabled: hero_disabled || selected_count == 0,
            },
            palette,
            11.5,
        );
        LumeButton::paint_with_font(
            painter,
            lo.rescan_btn,
            if loading { "扫描中..." } else { "重新扫描" },
            ButtonVariant::Secondary,
            false,
            ButtonState {
                hovered: self.hovered == Some(JunkHit::Rescan),
                pressed: false,
                disabled: hero_disabled,
            },
            palette,
            11.5,
        );

        // 2. Grouped scrollable list (visible-only painting).
        LumeCard::paint(painter, lo.list_card, mode, palette, CardLevel::Outer, false);
        if loading {
            painter.draw_text(
                "正在并行扫描系统缓存、显卡着色器、浏览器与孤儿目录...",
                lo.list_vp,
                TextStyle::new(13.0)
                    .with_align(TextAlign::Center)
                    .with_valign(VerticalAlign::Center),
                palette.fg_secondary,
            );
        } else if categories.is_empty() {
            painter.draw_text(
                "暂无垃圾扫描结果，点击右上角「重新扫描」开始分析",
                lo.list_vp,
                TextStyle::new(12.5)
                    .with_align(TextAlign::Center)
                    .with_valign(VerticalAlign::Center),
                palette.fg_secondary,
            );
        } else {
            let (rows, content_h) = Self::build_rows(categories);
            self.scroll.set_bounds(lo.list_vp.h, content_h);
            let row_w = (lo.list_vp.w - 14.0).max(0.0);
            let (info_fg, info_bg, info_bd) = muted_info_colors(is_light);
            let (warn_fg, warn_bg, warn_bd) = muted_warn_colors(is_light);
            let (danger_fg, danger_bg, danger_bd) = muted_danger_colors(is_light);

            painter.push_clip(lo.list_vp);
            for item in rows {
                match item {
                    JunkDisplayRow::GroupHeader {
                        group,
                        count,
                        bytes,
                        y,
                    } => {
                        let sy = lo.list_vp.y + y - self.scroll.scroll_y;
                        if sy + JUNK_GROUP_HEADER_H < lo.list_vp.y || sy > lo.list_vp.bottom() {
                            continue;
                        }
                        let hdr = Rect::new(lo.list_vp.x + 2.0, sy, (row_w - 4.0).max(0.0), JUNK_GROUP_HEADER_H);
                        let title_col = if group == JunkGroup::OrphanApps {
                            danger_fg
                        } else {
                            palette.fg_primary
                        };
                        painter.draw_text(
                            junk_group_header(group),
                            Rect::new(hdr.x, hdr.y, (hdr.w - 140.0).max(0.0), hdr.h),
                            TextStyle::new(12.5)
                                .with_weight(FontWeight::SemiBold)
                                .with_valign(VerticalAlign::Center)
                                .with_ellipsis(true),
                            title_col,
                        );
                        painter.draw_text(
                            &format!("{} 项 · {}", count, format_bytes(bytes)),
                            Rect::new(hdr.right() - 136.0, hdr.y, 136.0, hdr.h),
                            TextStyle::new(11.5)
                                .with_align(TextAlign::Trailing)
                                .with_valign(VerticalAlign::Center),
                            palette.fg_secondary,
                        );
                    }
                    JunkDisplayRow::Category { index, y } => {
                        let sy = lo.list_vp.y + y - self.scroll.scroll_y;
                        if sy + JUNK_ROW_H < lo.list_vp.y || sy > lo.list_vp.bottom() {
                            continue;
                        }
                        let cat = &categories[index];
                        let row = Rect::new(lo.list_vp.x, sy, row_w, JUNK_ROW_H);
                        let row_hov = matches!(
                            self.hovered,
                            Some(JunkHit::RowToggle(i) | JunkHit::RowOpenDir(i)) if i == index
                        );
                        LumeCard::paint(painter, row, mode, palette, CardLevel::Inner, row_hov);

                        let (cb, open_btn) = Self::row_controls(row);
                        paint_checkbox(
                            painter,
                            cb,
                            cat.selected,
                            self.hovered == Some(JunkHit::RowToggle(index)),
                            busy,
                            palette,
                        );

                        let has_open = !cat.open_dir.is_empty();
                        let size_right = if has_open {
                            open_btn.x - 10.0
                        } else {
                            row.right() - 12.0
                        };
                        let size_w = 112.0;
                        let size_x = (size_right - size_w).max(cb.right() + 10.0);
                        let text_x = cb.right() + 12.0;
                        let text_w = (size_x - text_x - 8.0).max(0.0);

                        // Name + risk badge.
                        let badge_w = if cat.risk_badge.is_empty() { 0.0 } else { 78.0 };
                        let name_w = (text_w - if badge_w > 0.0 { badge_w + 8.0 } else { 0.0 }).max(40.0);
                        painter.draw_text(
                            &cat.name,
                            Rect::new(text_x, row.y + 10.0, name_w, 22.0),
                            TextStyle::new(13.0)
                                .with_weight(FontWeight::SemiBold)
                                .with_valign(VerticalAlign::Center)
                                .with_ellipsis(true),
                            palette.fg_primary,
                        );
                        if badge_w > 0.0 {
                            let (bfg, bbg, bbd) = if cat.is_orphan_app {
                                (danger_fg, danger_bg, danger_bd)
                            } else if cat.is_recycle_bin || cat.requires_admin {
                                (warn_fg, warn_bg, warn_bd)
                            } else {
                                (info_fg, info_bg, info_bd)
                            };
                            paint_badge(
                                painter,
                                Rect::new(text_x + name_w + 6.0, row.y + 11.0, badge_w, 20.0),
                                &cat.risk_badge,
                                bfg,
                                bbg,
                                bbd,
                            );
                        }

                        painter.draw_text(
                            &cat.description,
                            Rect::new(text_x, row.y + 36.0, text_w, 20.0),
                            TextStyle::new(11.5)
                                .with_valign(VerticalAlign::Center)
                                .with_ellipsis(true),
                            palette.fg_secondary,
                        );

                        // Size + file count column.
                        painter.draw_text(
                            &format_bytes(cat.size_bytes),
                            Rect::new(size_x, row.y + 12.0, size_w, 20.0),
                            TextStyle::new(12.5)
                                .with_weight(FontWeight::SemiBold)
                                .with_align(TextAlign::Trailing)
                                .with_valign(VerticalAlign::Center),
                            palette.fg_primary,
                        );
                        let count_label = if cat.truncated {
                            format!("{}+ 文件", cat.file_count)
                        } else {
                            format!("{} 文件", cat.file_count)
                        };
                        painter.draw_text(
                            &count_label,
                            Rect::new(size_x, row.y + 36.0, size_w, 18.0),
                            TextStyle::new(11.0)
                                .with_align(TextAlign::Trailing)
                                .with_valign(VerticalAlign::Center),
                            palette.fg_secondary,
                        );

                        if has_open {
                            LumeButton::paint_with_font(
                                painter,
                                open_btn,
                                "打开目录",
                                ButtonVariant::Secondary,
                                false,
                                ButtonState {
                                    hovered: self.hovered == Some(JunkHit::RowOpenDir(index)),
                                    pressed: false,
                                    disabled: false,
                                },
                                palette,
                                11.0,
                            );
                        }
                    }
                }
            }
            painter.pop_clip();
            self.scroll.paint_scrollbar(painter, lo.list_vp, palette);
        }

        // 3. Sticky bottom CTA bar.
        LumeCard::paint(painter, lo.footer, mode, palette, CardLevel::Outer, false);
        let note_w = (lo.clean_btn.x - lo.footer.x - 24.0).max(0.0);
        let note = if selected_count == 0 {
            "请勾选需要清理的缓存分类".to_string()
        } else if has_risky_selected {
            "已含高风险项（回收站或孤儿软件目录），清理前将弹出二次确认".to_string()
        } else {
            format!(
                "已选 {} 项安全缓存，预计可释放 {}",
                selected_count,
                format_bytes(selected_bytes)
            )
        };
        let note_col = if has_risky_selected {
            muted_warn_colors(is_light).0
        } else {
            palette.fg_secondary
        };
        painter.draw_text(
            &note,
            Rect::new(lo.footer.x + 16.0, lo.footer.y, note_w, lo.footer.h),
            TextStyle::new(12.0)
                .with_valign(VerticalAlign::Center)
                .with_ellipsis(true),
            note_col,
        );

        let cta_label = format!(
            "一键清理选中大头垃圾 ({} 项 · {})",
            selected_count,
            format_bytes(selected_bytes)
        );
        LumeButton::paint_with_font(
            painter,
            lo.clean_btn,
            &cta_label,
            if has_risky_selected {
                ButtonVariant::Danger
            } else {
                ButtonVariant::Primary
            },
            false,
            ButtonState {
                hovered: self.hovered == Some(JunkHit::CleanSelected),
                pressed: false,
                disabled: busy || loading || selected_count == 0,
            },
            palette,
            12.0,
        );
    }
}
