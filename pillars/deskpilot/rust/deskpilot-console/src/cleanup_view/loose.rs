//! Tab 2 (`ConsoleTab::LooseFiles`) — Smart Loose-File Organizer & Transaction Undo Stack.
//!
//! 1:1 functional parity with `MainWindow.Cleanup.cs` (`BuildLooseFilesAndUndoView`) rendered in
//! DeskPilot's **Monochrome Obsidian** aesthetic:
//! - 2-column split layout (`1.2 : 0.85`, 14px gap).
//! - Left column: redline header, visible-only virtualized loose-file plan with checkboxes,
//!   and sticky Primary action footer (`确认归类选中的 N 个散落文件` / `重新扫描散落文件`).
//! - Right column: `操作日志 & 后悔药撤销栈` with per-transaction `一键撤销`, `已撤销`, or
//!   non-undoable `回收站还原` badge for `"cleanup"` transactions.

use crate::cleanup_store::{LooseFilePlanItem, TransactionRecord};
use crate::desktop_scan::format_bytes;
use crate::layout::Rect;
use crate::renderer::{FontWeight, FramePainter, TextAlign, TextStyle, VerticalAlign};
use crate::shell::ShellCursor;
use crate::theme::{Color, ThemeMode, ThemePalette};
use crate::widgets::{
    ButtonState, ButtonVariant, CardLevel, LumeButton, LumeCard, ScrollView, VirtualList,
};

use super::{CleanupAction, loose_type_badge_colors, paint_badge, paint_checkbox};

const COL_GAP: f32 = 14.0;
const LEFT_WEIGHT: f32 = 1.2;
const RIGHT_WEIGHT: f32 = 0.85;

const LEFT_HEADER_H: f32 = 68.0;
const LEFT_HEADER_GAP: f32 = 10.0;
const LEFT_FOOTER_H: f32 = 52.0;
const LEFT_FOOTER_GAP: f32 = 10.0;

const PLAN_ROW_H: f32 = 58.0;
const PLAN_ROW_GAP: f32 = 6.0;
const PLAN_ROW_STRIDE: f32 = PLAN_ROW_H + PLAN_ROW_GAP;

const RIGHT_CARD_PAD: f32 = 14.0;
const RIGHT_HEADER_H: f32 = 34.0;
const TX_ROW_H: f32 = 56.0;
const TX_ROW_GAP: f32 = 8.0;
const TX_ROW_STRIDE: f32 = TX_ROW_H + TX_ROW_GAP;

const SCROLLBAR_PAD: f32 = 12.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LooseHitTarget {
    PlanRow(usize),
    FooterRun,
    UndoTx(usize),
}

#[derive(Debug, Clone, Copy)]
struct LooseSections {
    left_col: Rect,
    left_header: Rect,
    left_list_vp: Rect,
    left_footer: Rect,
    right_col: Rect,
    right_header: Rect,
    right_list_vp: Rect,
}

/// Stateful controller & renderer for Tab 2 (`ConsoleTab::LooseFiles`).
#[derive(Debug, Clone)]
pub struct LooseFilesView {
    pub plan: Vec<LooseFilePlanItem>,
    pub transactions: Vec<TransactionRecord>,
    pub search_query: String,
    pub loading: bool,
    pub busy_moving: bool,
    pub busy_undoing_id: Option<String>,
    pub left_scroll: ScrollView,
    pub right_scroll: ScrollView,
    viewport_bounds: Rect,
    /// Indices into `self.plan` matching `search_query`.
    filtered_plan_indices: Vec<usize>,
    hovered: Option<LooseHitTarget>,
    pressed: Option<LooseHitTarget>,
}

impl Default for LooseFilesView {
    fn default() -> Self {
        Self::new()
    }
}

impl LooseFilesView {
    pub fn new() -> Self {
        Self {
            plan: Vec::new(),
            transactions: Vec::new(),
            search_query: String::new(),
            loading: false,
            busy_moving: false,
            busy_undoing_id: None,
            left_scroll: ScrollView::new(),
            right_scroll: ScrollView::new(),
            viewport_bounds: Rect::ZERO,
            filtered_plan_indices: Vec::new(),
            hovered: None,
            pressed: None,
        }
    }

    pub fn set_loading(&mut self, loading: bool) {
        self.loading = loading;
    }

    pub fn set_busy_moving(&mut self, busy: bool) {
        self.busy_moving = busy;
    }

    pub fn set_busy_undoing(&mut self, tx_id: Option<String>) {
        self.busy_undoing_id = tx_id;
    }

    pub fn set_search_query(&mut self, query: &str) {
        if self.search_query == query {
            return;
        }
        self.search_query = query.to_string();
        self.rebuild_filtered_plan();
        self.left_scroll.jump_to(0.0);
    }

    /// Replaces the loose-file plan and transaction history after a scan or operation completes.
    pub fn apply_data(
        &mut self,
        plan: Vec<LooseFilePlanItem>,
        transactions: Vec<TransactionRecord>,
    ) {
        self.plan = plan;
        self.transactions = transactions;
        self.loading = false;
        self.hovered = None;
        self.pressed = None;
        self.rebuild_filtered_plan();
        self.left_scroll.jump_to(0.0);
        self.right_scroll.jump_to(0.0);
    }

    /// Number of currently checked plan items.
    pub fn selected_count(&self) -> usize {
        self.plan.iter().filter(|item| item.selected).count()
    }

    /// Number of plan items matching the active search filter.
    #[inline]
    pub fn filtered_plan_len(&self) -> usize {
        self.filtered_plan_indices.len()
    }

    /// Returns a cloned list of all currently selected `LooseFilePlanItem`s.
    pub fn selected_items(&self) -> Vec<LooseFilePlanItem> {
        self.plan
            .iter()
            .filter(|item| item.selected)
            .cloned()
            .collect()
    }

    /// Toggles selection state of plan item at `plan_idx`.
    pub fn toggle_plan_index(&mut self, plan_idx: usize) -> bool {
        if let Some(item) = self.plan.get_mut(plan_idx) {
            item.selected = !item.selected;
            true
        } else {
            false
        }
    }

    fn rebuild_filtered_plan(&mut self) {
        self.filtered_plan_indices.clear();
        let needle = self.search_query.trim().to_lowercase();
        for (idx, item) in self.plan.iter().enumerate() {
            if needle.is_empty()
                || item.item_name.to_lowercase().contains(&needle)
                || item.target_folder_name.to_lowercase().contains(&needle)
                || item.file_type_label.to_lowercase().contains(&needle)
            {
                self.filtered_plan_indices.push(idx);
            }
        }
        let sections = Self::layout_sections(self.viewport_bounds);
        self.sync_scroll_bounds(sections);
    }

    fn layout_sections(bounds: Rect) -> LooseSections {
        let usable_w = (bounds.w - COL_GAP).max(0.0);
        let left_w = (usable_w * (LEFT_WEIGHT / (LEFT_WEIGHT + RIGHT_WEIGHT))).floor();
        let right_w = (usable_w - left_w).max(0.0);

        let left_col = Rect::new(bounds.x, bounds.y, left_w, bounds.h);
        let left_header = Rect::new(
            left_col.x,
            left_col.y,
            left_col.w,
            LEFT_HEADER_H.min(left_col.h),
        );
        let left_footer = Rect::new(
            left_col.x,
            (left_col.bottom() - LEFT_FOOTER_H).max(left_header.bottom() + LEFT_HEADER_GAP),
            left_col.w,
            LEFT_FOOTER_H.min(left_col.h),
        );
        let left_list_y = left_header.bottom() + LEFT_HEADER_GAP;
        let left_list_h = (left_footer.y - LEFT_FOOTER_GAP - left_list_y).max(0.0);
        let left_list_vp = Rect::new(left_col.x, left_list_y, left_col.w, left_list_h);

        let right_col = Rect::new(bounds.x + left_w + COL_GAP, bounds.y, right_w, bounds.h);
        let right_inner_w = (right_col.w - RIGHT_CARD_PAD * 2.0).max(0.0);
        let right_header = Rect::new(
            right_col.x + RIGHT_CARD_PAD,
            right_col.y + RIGHT_CARD_PAD,
            right_inner_w,
            RIGHT_HEADER_H,
        );
        let right_list_y = right_header.bottom() + 6.0;
        let right_list_h = (right_col.bottom() - RIGHT_CARD_PAD - right_list_y).max(0.0);
        let right_list_vp = Rect::new(
            right_col.x + RIGHT_CARD_PAD,
            right_list_y,
            right_inner_w,
            right_list_h,
        );

        LooseSections {
            left_col,
            left_header,
            left_list_vp,
            left_footer,
            right_col,
            right_header,
            right_list_vp,
        }
    }

    fn footer_run_rect(&self, footer: Rect) -> Rect {
        let btn_h = 34.0;
        let btn_w = if self.selected_count() > 0 {
            218.0
        } else {
            148.0
        };
        Rect::new(
            (footer.right() - 12.0 - btn_w).max(footer.x + 12.0),
            footer.center_y() - btn_h * 0.5,
            btn_w.min((footer.w - 24.0).max(80.0)),
            btn_h,
        )
    }

    fn tx_undo_btn_rect(card: Rect) -> Rect {
        let btn_w = 78.0;
        let btn_h = 26.0;
        Rect::new(
            (card.right() - 10.0 - btn_w).max(card.x + 60.0),
            card.center_y() - btn_h * 0.5,
            btn_w,
            btn_h,
        )
    }

    fn sync_scroll_bounds(&mut self, sections: LooseSections) {
        let left_h = if self.filtered_plan_indices.is_empty() {
            0.0
        } else {
            VirtualList::total_height(PLAN_ROW_STRIDE, self.filtered_plan_indices.len())
                - PLAN_ROW_GAP
        };
        self.left_scroll
            .set_bounds(sections.left_list_vp.h, left_h.max(0.0));

        let right_h = if self.transactions.is_empty() {
            0.0
        } else {
            VirtualList::total_height(TX_ROW_STRIDE, self.transactions.len()) - TX_ROW_GAP
        };
        self.right_scroll
            .set_bounds(sections.right_list_vp.h, right_h.max(0.0));
    }

    fn can_undo_tx(rec: &TransactionRecord) -> bool {
        !rec.undone && rec.tx_type != "cleanup"
    }

    fn is_target_disabled(&self, target: LooseHitTarget) -> bool {
        match target {
            LooseHitTarget::PlanRow(_) => self.busy_moving,
            LooseHitTarget::FooterRun => self.busy_moving || self.loading,
            LooseHitTarget::UndoTx(idx) => {
                self.busy_moving
                    || self.busy_undoing_id.is_some()
                    || !self.transactions.get(idx).is_some_and(Self::can_undo_tx)
            }
        }
    }

    fn hit_test(&self, bounds: Rect, px: f32, py: f32) -> Option<LooseHitTarget> {
        if bounds.is_empty() || !bounds.contains(px, py) {
            return None;
        }
        let s = Self::layout_sections(bounds);

        // Left footer button
        if s.left_footer.contains(px, py) {
            let run_r = self.footer_run_rect(s.left_footer);
            if run_r.contains(px, py) {
                return Some(LooseHitTarget::FooterRun);
            }
            return None;
        }

        // Left plan rows
        if s.left_list_vp.contains(px, py) && !self.filtered_plan_indices.is_empty() {
            let local_y = py - s.left_list_vp.y + self.left_scroll.scroll_y;
            if local_y >= 0.0 {
                let vis_idx = (local_y / PLAN_ROW_STRIDE).floor() as usize;
                if vis_idx < self.filtered_plan_indices.len() {
                    let row_w = (s.left_list_vp.w - SCROLLBAR_PAD).max(120.0);
                    let row = Rect::new(
                        s.left_list_vp.x,
                        s.left_list_vp.y + (vis_idx as f32) * PLAN_ROW_STRIDE
                            - self.left_scroll.scroll_y,
                        row_w,
                        PLAN_ROW_H,
                    );
                    if row.contains(px, py) {
                        return Some(LooseHitTarget::PlanRow(vis_idx));
                    }
                }
            }
            return None;
        }

        // Right column transaction undo buttons
        if s.right_list_vp.contains(px, py) && !self.transactions.is_empty() {
            let local_y = py - s.right_list_vp.y + self.right_scroll.scroll_y;
            if local_y >= 0.0 {
                let tx_idx = (local_y / TX_ROW_STRIDE).floor() as usize;
                if let Some(rec) = self.transactions.get(tx_idx) {
                    if Self::can_undo_tx(rec) {
                        let card_w = (s.right_list_vp.w - SCROLLBAR_PAD).max(100.0);
                        let card = Rect::new(
                            s.right_list_vp.x,
                            s.right_list_vp.y + (tx_idx as f32) * TX_ROW_STRIDE
                                - self.right_scroll.scroll_y,
                            card_w,
                            TX_ROW_H,
                        );
                        if Self::tx_undo_btn_rect(card).contains(px, py) {
                            return Some(LooseHitTarget::UndoTx(tx_idx));
                        }
                    }
                }
            }
        }

        None
    }

    #[inline]
    pub fn has_active_animations(&self) -> bool {
        (self.left_scroll.target_y - self.left_scroll.scroll_y).abs() >= ScrollView::STOP_EPSILON_PX
            || (self.right_scroll.target_y - self.right_scroll.scroll_y).abs()
                >= ScrollView::STOP_EPSILON_PX
    }

    pub fn step_animations(&mut self, dt_sec: f32) -> bool {
        let a = self.left_scroll.step_animation(dt_sec);
        let b = self.right_scroll.step_animation(dt_sec);
        a || b
    }

    #[inline]
    pub fn is_dragging(&self) -> bool {
        self.left_scroll.dragging_thumb || self.right_scroll.dragging_thumb
    }

    pub fn cursor_at(&self, bounds: Rect, px: f32, py: f32) -> ShellCursor {
        if self.left_scroll.dragging_thumb
            || self.left_scroll.scrollbar_hovered
            || self.right_scroll.dragging_thumb
            || self.right_scroll.scrollbar_hovered
        {
            return ShellCursor::Hand;
        }
        match self.hit_test(bounds, px, py) {
            Some(target) if !self.is_target_disabled(target) => ShellCursor::Hand,
            _ => ShellCursor::Arrow,
        }
    }

    pub fn on_pointer_move(&mut self, bounds: Rect, px: f32, py: f32) -> bool {
        self.viewport_bounds = bounds;
        let s = Self::layout_sections(bounds);
        self.sync_scroll_bounds(s);

        if self.left_scroll.dragging_thumb {
            return self.left_scroll.on_pointer_move(s.left_list_vp, px, py);
        }
        if self.right_scroll.dragging_thumb {
            return self.right_scroll.on_pointer_move(s.right_list_vp, px, py);
        }

        let mut dirty = self.left_scroll.on_pointer_move(s.left_list_vp, px, py);
        dirty |= self.right_scroll.on_pointer_move(s.right_list_vp, px, py);

        let next_hit = self.hit_test(bounds, px, py);
        if next_hit != self.hovered {
            self.hovered = next_hit;
            dirty = true;
        }
        dirty
    }

    pub fn on_pointer_down(
        &mut self,
        bounds: Rect,
        px: f32,
        py: f32,
    ) -> (bool, Option<CleanupAction>) {
        self.viewport_bounds = bounds;
        let s = Self::layout_sections(bounds);
        self.sync_scroll_bounds(s);
        self.pressed = None;

        if self.left_scroll.on_pointer_down(s.left_list_vp, px, py) {
            return (true, None);
        }
        if self.right_scroll.on_pointer_down(s.right_list_vp, px, py) {
            return (true, None);
        }

        let hit = self.hit_test(bounds, px, py);
        self.hovered = hit;
        let Some(target) = hit else {
            return (false, None);
        };
        if self.is_target_disabled(target) {
            return (false, None);
        }

        self.pressed = Some(target);
        let action = self.dispatch_target(target);
        (true, action)
    }

    pub fn on_pointer_up(&mut self) -> bool {
        let mut dirty = self.pressed.take().is_some();
        if self.left_scroll.dragging_thumb {
            self.left_scroll.on_pointer_up();
            dirty = true;
        }
        if self.right_scroll.dragging_thumb {
            self.right_scroll.on_pointer_up();
            dirty = true;
        }
        dirty
    }

    pub fn on_mouse_leave(&mut self) -> bool {
        let had = self.hovered.is_some()
            || self.pressed.is_some()
            || self.left_scroll.scrollbar_hovered
            || self.right_scroll.scrollbar_hovered;
        self.hovered = None;
        self.pressed = None;
        self.left_scroll.scrollbar_hovered = self.left_scroll.dragging_thumb;
        self.right_scroll.scrollbar_hovered = self.right_scroll.dragging_thumb;
        had
    }

    pub fn on_wheel(&mut self, bounds: Rect, delta_lines: f32, px: f32, py: f32) -> bool {
        self.viewport_bounds = bounds;
        let s = Self::layout_sections(bounds);
        self.sync_scroll_bounds(s);

        if s.left_col.contains(px, py) {
            if !self.left_scroll.is_scrollable() {
                return false;
            }
            self.left_scroll.on_wheel(delta_lines);
            return true;
        }
        if s.right_col.contains(px, py) {
            if !self.right_scroll.is_scrollable() {
                return false;
            }
            self.right_scroll.on_wheel(delta_lines);
            return true;
        }
        false
    }

    fn dispatch_target(&mut self, target: LooseHitTarget) -> Option<CleanupAction> {
        match target {
            LooseHitTarget::PlanRow(vis_idx) => {
                let &plan_idx = self.filtered_plan_indices.get(vis_idx)?;
                self.toggle_plan_index(plan_idx);
                None
            }
            LooseHitTarget::FooterRun => {
                if self.busy_moving {
                    return None;
                }
                let chosen = self.selected_items();
                if chosen.is_empty() {
                    Some(CleanupAction::RescanLooseFiles)
                } else {
                    Some(CleanupAction::ExecuteLooseMoves(chosen))
                }
            }
            LooseHitTarget::UndoTx(tx_idx) => {
                let rec = self.transactions.get(tx_idx)?;
                if !Self::can_undo_tx(rec) {
                    return None;
                }
                Some(CleanupAction::UndoTransaction(rec.id.clone()))
            }
        }
    }

    fn btn_state(&self, target: LooseHitTarget) -> ButtonState {
        let disabled = self.is_target_disabled(target);
        ButtonState {
            hovered: !disabled && self.hovered == Some(target),
            pressed: !disabled && self.pressed == Some(target),
            disabled,
        }
    }

    /// Renders Tab 2 (`LooseFilesView`) inside `bounds`.
    pub fn paint(
        &mut self,
        painter: &mut FramePainter<'_>,
        bounds: Rect,
        mode: ThemeMode,
        palette: &ThemePalette,
    ) {
        self.viewport_bounds = bounds;
        if bounds.is_empty() {
            return;
        }
        let s = Self::layout_sections(bounds);
        self.sync_scroll_bounds(s);

        self.paint_left_column(painter, s, mode, palette);
        self.paint_right_column(painter, s, mode, palette);
    }

    fn paint_left_column(
        &self,
        painter: &mut FramePainter<'_>,
        s: LooseSections,
        mode: ThemeMode,
        palette: &ThemePalette,
    ) {
        // Left header card
        LumeCard::paint(painter, s.left_header, mode, palette, CardLevel::Outer, false);
        let text_x = s.left_header.x + 14.0;
        let text_w = (s.left_header.w - 28.0).max(40.0);
        painter.draw_text(
            "仅归类散落文件（图片 / 表格文档 / 压缩包 / 抓包）",
            Rect::new(text_x, s.left_header.y + 10.0, text_w, 22.0),
            TextStyle::new(13.5)
                .with_weight(FontWeight::Bold)
                .with_align(TextAlign::Leading)
                .with_valign(VerticalAlign::Center)
                .with_ellipsis(true),
            palette.fg_primary,
        );
        painter.draw_text(
            "快捷方式 .lnk/.url、可执行程序、代码脚本与已有项目文件夹一律保留在原生桌面",
            Rect::new(text_x, s.left_header.y + 34.0, text_w, 24.0),
            TextStyle::new(11.0)
                .with_weight(FontWeight::Regular)
                .with_align(TextAlign::Leading)
                .with_valign(VerticalAlign::Top)
                .with_wrap(true)
                .with_ellipsis(true),
            palette.fg_muted,
        );

        // Left scrollable plan list
        if !s.left_list_vp.is_empty() {
            painter.push_clip(s.left_list_vp);
            if self.filtered_plan_indices.is_empty() {
                let (msg, col) = if self.loading && self.plan.is_empty() {
                    ("正在扫描桌面散落文件…", palette.fg_secondary)
                } else if self.plan.is_empty() {
                    (
                        "太干净了！桌面上目前没有散落的图片/文档/压缩包。",
                        palette.fg_success,
                    )
                } else {
                    ("当前搜索关键词下没有匹配的散落文件。", palette.fg_muted)
                };
                painter.draw_text(
                    msg,
                    Rect::new(
                        s.left_list_vp.x + 12.0,
                        s.left_list_vp.y + 30.0,
                        (s.left_list_vp.w - 24.0).max(0.0),
                        32.0,
                    ),
                    TextStyle::new(13.0)
                        .with_weight(FontWeight::Medium)
                        .with_align(TextAlign::Center)
                        .with_valign(VerticalAlign::Center),
                    col,
                );
            } else {
                let range = VirtualList::visible_range(
                    self.left_scroll.scroll_y,
                    s.left_list_vp.h,
                    PLAN_ROW_STRIDE,
                    self.filtered_plan_indices.len(),
                    1,
                );
                let row_w = (s.left_list_vp.w - SCROLLBAR_PAD).max(120.0);
                for vis_idx in range {
                    let Some(&plan_idx) = self.filtered_plan_indices.get(vis_idx) else {
                        continue;
                    };
                    let Some(item) = self.plan.get(plan_idx) else {
                        continue;
                    };
                    let row = Rect::new(
                        s.left_list_vp.x,
                        s.left_list_vp.y + (vis_idx as f32) * PLAN_ROW_STRIDE
                            - self.left_scroll.scroll_y,
                        row_w,
                        PLAN_ROW_H,
                    );
                    self.paint_plan_row(painter, row, vis_idx, item, mode, palette);
                }
                self.left_scroll
                    .paint_scrollbar(painter, s.left_list_vp, palette);
            }
            painter.pop_clip();
        }

        // Left sticky footer
        LumeCard::paint(painter, s.left_footer, mode, palette, CardLevel::Inner, false);
        let run_rect = self.footer_run_rect(s.left_footer);
        let hint_x = s.left_footer.x + 12.0;
        let hint_w = (run_rect.x - 12.0 - hint_x).max(0.0);
        if hint_w > 40.0 {
            painter.draw_text(
                "整理完可直接回「桌面分区画布」应用排齐原生图标",
                Rect::new(hint_x, s.left_footer.y, hint_w, s.left_footer.h),
                TextStyle::new(11.0)
                    .with_weight(FontWeight::Regular)
                    .with_align(TextAlign::Leading)
                    .with_valign(VerticalAlign::Center)
                    .with_ellipsis(true),
                palette.fg_muted,
            );
        }

        let sel_count = self.selected_count();
        let run_label = if self.busy_moving {
            "正在归类散落文件…".to_string()
        } else if sel_count > 0 {
            format!("确认归类选中的 {sel_count} 个散落文件")
        } else {
            "重新扫描散落文件".to_string()
        };
        LumeButton::paint_with_font(
            painter,
            run_rect,
            &run_label,
            ButtonVariant::Primary,
            false,
            self.btn_state(LooseHitTarget::FooterRun),
            palette,
            12.0,
        );
    }

    fn paint_plan_row(
        &self,
        painter: &mut FramePainter<'_>,
        row: Rect,
        vis_idx: usize,
        item: &LooseFilePlanItem,
        mode: ThemeMode,
        palette: &ThemePalette,
    ) {
        let is_light = palette.is_light();
        let hovered = self.hovered == Some(LooseHitTarget::PlanRow(vis_idx));

        // Monochrome Obsidian row surface: crisp frosted-slate elevation when selected
        if item.selected {
            let base = if is_light {
                Color::from_rgb(0xF0, 0xF2, 0xF6)
            } else {
                palette.inner_card_bg.lerp(Color::WHITE, 0.055)
            };
            let fill = if hovered {
                if is_light {
                    base.lerp(Color::BLACK, 0.025)
                } else {
                    base.lerp(Color::WHITE, 0.035)
                }
            } else {
                base
            };
            let rim = if is_light {
                Color::from_rgba(24, 25, 29, 58)
            } else {
                Color::WHITE.with_alpha(if hovered { 0.28 } else { 0.18 })
            };
            painter.fill_rounded_rect(row, 10.0, fill);
            painter.stroke_rounded_rect(row, 10.0, rim, 1.0);
        } else {
            LumeCard::paint(painter, row, mode, palette, CardLevel::Inner, hovered);
        }

        // Left checkbox
        let cb_rect = Rect::new(row.x + 12.0, row.center_y() - 9.0, 18.0, 18.0);
        paint_checkbox(
            painter,
            cb_rect,
            item.selected,
            hovered,
            self.busy_moving,
            palette,
        );

        // Right formatted size
        let size_text = format_bytes(item.size_bytes);
        let size_w = 72.0;
        let size_rect = Rect::new(row.right() - 12.0 - size_w, row.y, size_w, row.h);
        painter.draw_text(
            &size_text,
            size_rect,
            TextStyle::new(11.0)
                .with_weight(FontWeight::Regular)
                .with_align(TextAlign::Trailing)
                .with_valign(VerticalAlign::Center)
                .with_ellipsis(true),
            palette.fg_muted,
        );

        // Middle line 1: Type badge + item_name
        let body_x = cb_rect.right() + 10.0;
        let body_right = (size_rect.x - 10.0).max(body_x + 40.0);
        let type_label = if item.file_type_label.trim().is_empty() {
            "其他文件"
        } else {
            item.file_type_label.as_str()
        };
        let (badge_fg, badge_bg, badge_border) =
            loose_type_badge_colors(&item.file_type_group, type_label, is_light);
        let badge_w = estimate_badge_width(type_label).max(52.0);
        let badge_rect = Rect::new(body_x, row.y + 9.0, badge_w, 19.0);
        paint_badge(painter, badge_rect, type_label, badge_fg, badge_bg, badge_border);

        let name_x = badge_rect.right() + 8.0;
        let name_w = (body_right - name_x).max(30.0);
        painter.draw_text(
            &item.item_name,
            Rect::new(name_x, row.y + 8.0, name_w, 21.0),
            TextStyle::new(12.0)
                .with_weight(FontWeight::SemiBold)
                .with_align(TextAlign::Leading)
                .with_valign(VerticalAlign::Center)
                .with_ellipsis(true),
            palette.fg_primary,
        );

        // Middle line 2: destination arrow preview
        let dest_text = format!("→  桌面\\{}\\{}", item.target_folder_name, item.item_name);
        painter.draw_text(
            &dest_text,
            Rect::new(body_x, row.y + 32.0, (body_right - body_x).max(30.0), 18.0),
            TextStyle::new(10.5)
                .with_weight(FontWeight::Regular)
                .with_align(TextAlign::Leading)
                .with_valign(VerticalAlign::Center)
                .with_ellipsis(true),
            palette.fg_secondary,
        );
    }

    fn paint_right_column(
        &self,
        painter: &mut FramePainter<'_>,
        s: LooseSections,
        mode: ThemeMode,
        palette: &ThemePalette,
    ) {
        LumeCard::paint(painter, s.right_col, mode, palette, CardLevel::Outer, false);

        // Header inside right column
        painter.draw_text(
            "操作日志 & 后悔药撤销栈",
            Rect::new(
                s.right_header.x,
                s.right_header.y,
                (s.right_header.w - 64.0).max(40.0),
                s.right_header.h,
            ),
            TextStyle::new(13.5)
                .with_weight(FontWeight::Bold)
                .with_align(TextAlign::Leading)
                .with_valign(VerticalAlign::Center)
                .with_ellipsis(true),
            palette.fg_primary,
        );

        let count_text = format!("{} 条", self.transactions.len());
        painter.draw_text(
            &count_text,
            Rect::new(
                s.right_header.right() - 60.0,
                s.right_header.y,
                60.0,
                s.right_header.h,
            ),
            TextStyle::new(11.0)
                .with_weight(FontWeight::Regular)
                .with_align(TextAlign::Trailing)
                .with_valign(VerticalAlign::Center),
            palette.fg_muted,
        );

        // Divider hairline under right header
        painter.draw_line(
            s.right_header.x,
            s.right_header.bottom(),
            s.right_header.right(),
            s.right_header.bottom(),
            palette.divider,
            1.0,
        );

        if s.right_list_vp.is_empty() {
            return;
        }
        painter.push_clip(s.right_list_vp);

        if self.transactions.is_empty() {
            painter.draw_text(
                "暂无操作记录，后续所有归类与清理都会自动记录在此，随时可撤销。",
                Rect::new(
                    s.right_list_vp.x + 8.0,
                    s.right_list_vp.y + 24.0,
                    (s.right_list_vp.w - 16.0).max(0.0),
                    48.0,
                ),
                TextStyle::new(11.5)
                    .with_weight(FontWeight::Regular)
                    .with_align(TextAlign::Leading)
                    .with_valign(VerticalAlign::Top)
                    .with_wrap(true),
                palette.fg_muted,
            );
            painter.pop_clip();
            return;
        }

        let range = VirtualList::visible_range(
            self.right_scroll.scroll_y,
            s.right_list_vp.h,
            TX_ROW_STRIDE,
            self.transactions.len(),
            1,
        );
        let card_w = (s.right_list_vp.w - SCROLLBAR_PAD).max(100.0);

        for tx_idx in range {
            let Some(rec) = self.transactions.get(tx_idx) else {
                continue;
            };
            let card = Rect::new(
                s.right_list_vp.x,
                s.right_list_vp.y + (tx_idx as f32) * TX_ROW_STRIDE - self.right_scroll.scroll_y,
                card_w,
                TX_ROW_H,
            );
            self.paint_tx_card(painter, card, tx_idx, rec, mode, palette);
        }

        self.right_scroll
            .paint_scrollbar(painter, s.right_list_vp, palette);
        painter.pop_clip();
    }

    fn paint_tx_card(
        &self,
        painter: &mut FramePainter<'_>,
        card: Rect,
        tx_idx: usize,
        rec: &TransactionRecord,
        mode: ThemeMode,
        palette: &ThemePalette,
    ) {
        let is_light = palette.is_light();
        LumeCard::paint(painter, card, mode, palette, CardLevel::Inner, false);

        // Right-hand status badge or compact undo button
        let right_reserved = if rec.undone {
            let badge_w = 54.0;
            let badge = Rect::new(
                card.right() - 10.0 - badge_w,
                card.center_y() - 11.0,
                badge_w,
                22.0,
            );
            let fg = palette.fg_success;
            paint_badge(
                painter,
                badge,
                "已撤销",
                fg,
                fg.with_alpha(if is_light { 0.12 } else { 0.14 }),
                fg.with_alpha(0.30),
            );
            badge.x - 10.0
        } else if rec.tx_type != "cleanup" {
            let btn_rect = Self::tx_undo_btn_rect(card);
            let is_this_undoing = self.busy_undoing_id.as_deref() == Some(rec.id.as_str());
            let label = if is_this_undoing {
                "撤销中…"
            } else {
                "一键撤销"
            };
            LumeButton::paint_with_font(
                painter,
                btn_rect,
                label,
                ButtonVariant::Secondary,
                false,
                self.btn_state(LooseHitTarget::UndoTx(tx_idx)),
                palette,
                11.0,
            );
            btn_rect.x - 10.0
        } else {
            let badge_w = 72.0;
            let badge = Rect::new(
                card.right() - 10.0 - badge_w,
                card.center_y() - 11.0,
                badge_w,
                22.0,
            );
            let fg = palette.fg_muted;
            paint_badge(
                painter,
                badge,
                "回收站还原",
                fg,
                fg.with_alpha(if is_light { 0.10 } else { 0.12 }),
                palette.card_rim,
            );
            badge.x - 10.0
        };

        // Left text: title (single-line ellipsis) + timestamp
        let text_x = card.x + 12.0;
        let text_w = (right_reserved - text_x).max(30.0);
        painter.draw_text(
            &rec.title,
            Rect::new(text_x, card.y + 8.0, text_w, 20.0),
            TextStyle::new(12.0)
                .with_weight(FontWeight::SemiBold)
                .with_align(TextAlign::Leading)
                .with_valign(VerticalAlign::Center)
                .with_ellipsis(true),
            if rec.undone {
                palette.fg_secondary
            } else {
                palette.fg_primary
            },
        );
        painter.draw_text(
            &rec.timestamp,
            Rect::new(text_x, card.y + 30.0, text_w, 18.0),
            TextStyle::new(10.5)
                .with_weight(FontWeight::Regular)
                .with_align(TextAlign::Leading)
                .with_valign(VerticalAlign::Center)
                .with_ellipsis(true),
            palette.fg_muted,
        );
    }

    #[cfg(test)]
    pub(crate) fn debug_plan_row_center(&self, bounds: Rect, vis_idx: usize) -> Option<(f32, f32)> {
        if vis_idx >= self.filtered_plan_indices.len() {
            return None;
        }
        let s = Self::layout_sections(bounds);
        let row_w = (s.left_list_vp.w - SCROLLBAR_PAD).max(120.0);
        let row = Rect::new(
            s.left_list_vp.x,
            s.left_list_vp.y + (vis_idx as f32) * PLAN_ROW_STRIDE - self.left_scroll.scroll_y,
            row_w,
            PLAN_ROW_H,
        );
        Some((row.center_x(), row.center_y()))
    }

    #[cfg(test)]
    pub(crate) fn debug_footer_run_center(&self, bounds: Rect) -> (f32, f32) {
        let s = Self::layout_sections(bounds);
        let r = self.footer_run_rect(s.left_footer);
        (r.center_x(), r.center_y())
    }

    #[cfg(test)]
    pub(crate) fn debug_tx_undo_center(&self, bounds: Rect, tx_idx: usize) -> (f32, f32) {
        let s = Self::layout_sections(bounds);
        let card_w = (s.right_list_vp.w - SCROLLBAR_PAD).max(100.0);
        let card = Rect::new(
            s.right_list_vp.x,
            s.right_list_vp.y + (tx_idx as f32) * TX_ROW_STRIDE - self.right_scroll.scroll_y,
            card_w,
            TX_ROW_H,
        );
        let btn = Self::tx_undo_btn_rect(card);
        (btn.center_x(), btn.center_y())
    }
}

fn estimate_badge_width(text: &str) -> f32 {
    let mut w = 14.0_f32;
    for ch in text.chars() {
        w += if ch.is_ascii() { 6.0 } else { 10.8 };
    }
    w.ceil()
}
