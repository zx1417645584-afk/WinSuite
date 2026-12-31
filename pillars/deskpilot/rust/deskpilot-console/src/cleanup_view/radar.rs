//! Tab 1 (`ConsoleTab::CleanupRadar`) — Desktop Health & Cleanup Radar View.
//!
//! 1:1 functional parity with `MainWindow.Cleanup.cs` (`BuildCleanupRadarView`) rendered in
//! DeskPilot's **Monochrome Obsidian** aesthetic:
//! - Strict **0-Auto-Check Redline**: `selected_paths` is cleared on every fresh scan.
//! - `CleanupSafeAction::SecureMove` items NEVER display a recycle checkbox.
//! - Quick-select buttons (`仅选 必清`, `选 必清 + 建议`) ONLY select `SafeAction::Recycle` items.
//! - O(1) virtualized visible-only rendering via [`VirtualList`] + inertial [`ScrollView`].

use std::collections::HashSet;

use crate::cleanup_store::{CleanupFinding, CleanupSafeAction, CleanupSeverity, CleanupSummary};
use crate::desktop_scan::{format_bytes, normalize_path_key};
use crate::layout::Rect;
use crate::renderer::{FontWeight, FramePainter, TextAlign, TextStyle, VerticalAlign};
use crate::shell::ShellCursor;
use crate::theme::{Color, ThemeMode, ThemePalette};
use crate::widgets::{
    ButtonState, ButtonVariant, CardLevel, LumeButton, LumeCard, ScrollView, VirtualList,
};

use super::{
    CleanupAction, finding_badge_meta, health_score_color, paint_badge, paint_checkbox,
    paint_shield_icon, reclaim_size_color, severity_badge_colors, severity_pill_short_label,
};

const HEADER_H: f32 = 84.0;
const HEADER_GAP: f32 = 10.0;
const PILLS_H: f32 = 30.0;
const PILLS_GAP: f32 = 8.0;
const FOOTER_H: f32 = 54.0;
const FOOTER_GAP: f32 = 10.0;

const CARD_H: f32 = 104.0;
const CARD_GAP: f32 = 8.0;
const CARD_STRIDE: f32 = CARD_H + CARD_GAP;
const SCROLLBAR_PAD: f32 = 12.0;

const FILTER_ORDER: [Option<CleanupSeverity>; 6] = [
    None,
    Some(CleanupSeverity::Critical),
    Some(CleanupSeverity::Security),
    Some(CleanupSeverity::Recommended),
    Some(CleanupSeverity::Review),
    Some(CleanupSeverity::Optimize),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RadarHitTarget {
    QuickSelectCritical,
    QuickSelectCriticalAndRec,
    Refresh,
    FilterPill(Option<CleanupSeverity>),
    CardCheckbox(usize),
    CardReveal(usize),
    CardIgnore(usize),
    FooterClear,
    FooterRecycle,
}

#[derive(Debug, Clone, Copy)]
struct RadarSections {
    header: Rect,
    pills: Rect,
    list_vp: Rect,
    footer: Rect,
}

#[derive(Debug, Clone, Copy)]
struct HeaderButtons {
    critical: Rect,
    crit_and_rec: Rect,
    refresh: Rect,
    text_right: f32,
}

#[derive(Debug, Clone, Copy)]
struct CardRects {
    checkbox_hit: Option<Rect>,
    checkbox_box: Option<Rect>,
    shield_rect: Option<Rect>,
    body_x: f32,
    row1_right: f32,
    summary_right: f32,
    reveal_btn: Rect,
    ignore_btn: Rect,
}

#[derive(Debug, Clone, Copy)]
struct FooterButtons {
    clear_btn: Option<Rect>,
    recycle_btn: Rect,
    text_right: f32,
}

/// Stateful controller & renderer for Tab 1 (`ConsoleTab::CleanupRadar`).
#[derive(Debug, Clone)]
pub struct CleanupRadarView {
    pub summary: Option<CleanupSummary>,
    /// Selected unique file paths. Strictly starts empty on every fresh scan (0-auto-check redline).
    pub selected_paths: HashSet<String>,
    /// Active severity filter (`None` = 全部).
    pub severity_filter: Option<CleanupSeverity>,
    pub search_query: String,
    pub loading: bool,
    pub busy_recycling: bool,
    pub scroll: ScrollView,
    viewport_bounds: Rect,
    /// Indices into `summary.findings` matching `severity_filter` and `search_query`.
    filtered_indices: Vec<usize>,
    hovered: Option<RadarHitTarget>,
    pressed: Option<RadarHitTarget>,
    hovered_card: Option<usize>,
}

impl Default for CleanupRadarView {
    fn default() -> Self {
        Self::new()
    }
}

impl CleanupRadarView {
    pub fn new() -> Self {
        Self {
            summary: None,
            selected_paths: HashSet::new(),
            severity_filter: None,
            search_query: String::new(),
            loading: false,
            busy_recycling: false,
            scroll: ScrollView::new(),
            viewport_bounds: Rect::ZERO,
            filtered_indices: Vec::new(),
            hovered: None,
            pressed: None,
            hovered_card: None,
        }
    }

    pub fn set_loading(&mut self, loading: bool) {
        self.loading = loading;
    }

    pub fn set_busy_recycling(&mut self, busy: bool) {
        self.busy_recycling = busy;
    }

    pub fn set_search_query(&mut self, query: &str) {
        if self.search_query == query {
            return;
        }
        self.search_query = query.to_string();
        self.rebuild_filtered();
        self.scroll.jump_to(0.0);
    }

    pub fn set_severity_filter(&mut self, filter: Option<CleanupSeverity>) {
        if self.severity_filter == filter {
            return;
        }
        self.severity_filter = filter;
        self.rebuild_filtered();
        self.scroll.jump_to(0.0);
    }

    /// Applies a fresh scan result. Enforces the **0-Auto-Check Redline**: `selected_paths`
    /// is always cleared so no item is ever automatically selected for deletion.
    pub fn apply_scan_result(&mut self, summary: CleanupSummary) {
        self.summary = Some(summary);
        self.selected_paths.clear();
        self.loading = false;
        self.hovered = None;
        self.pressed = None;
        self.hovered_card = None;
        self.rebuild_filtered();
        self.scroll.jump_to(0.0);
    }

    /// Returns the number of currently filtered findings displayed in the list.
    #[inline]
    pub fn filtered_len(&self) -> usize {
        self.filtered_indices.len()
    }

    /// Returns `true` if `full_path` is currently selected (Windows case-insensitive match).
    pub fn is_path_selected(&self, full_path: &str) -> bool {
        let needle = normalize_path_key(full_path);
        self.selected_paths
            .iter()
            .any(|p| normalize_path_key(p) == needle)
    }

    fn select_path(&mut self, full_path: &str) {
        if !self.is_path_selected(full_path) {
            self.selected_paths.insert(full_path.to_string());
        }
    }

    fn deselect_path(&mut self, full_path: &str) {
        let needle = normalize_path_key(full_path);
        self.selected_paths
            .retain(|p| normalize_path_key(p) != needle);
    }

    fn toggle_path(&mut self, full_path: &str) {
        if self.is_path_selected(full_path) {
            self.deselect_path(full_path);
        } else {
            self.select_path(full_path);
        }
    }

    /// Selects ONLY `Critical && safe_action == Recycle` findings (never `SecureMove`/`Inspect`/`Archive`).
    pub fn quick_select_critical(&mut self) {
        self.selected_paths.clear();
        if let Some(summary) = &self.summary {
            let paths: Vec<String> = summary
                .findings
                .iter()
                .filter(|f| {
                    f.severity == CleanupSeverity::Critical
                        && f.safe_action == CleanupSafeAction::Recycle
                })
                .map(|f| f.full_path.clone())
                .collect();
            for p in paths {
                self.select_path(&p);
            }
        }
    }

    /// Selects ONLY `(Critical | Recommended) && safe_action == Recycle` findings.
    pub fn quick_select_critical_and_recommended(&mut self) {
        self.selected_paths.clear();
        if let Some(summary) = &self.summary {
            let paths: Vec<String> = summary
                .findings
                .iter()
                .filter(|f| {
                    matches!(
                        f.severity,
                        CleanupSeverity::Critical | CleanupSeverity::Recommended
                    ) && f.safe_action == CleanupSafeAction::Recycle
                })
                .map(|f| f.full_path.clone())
                .collect();
            for p in paths {
                self.select_path(&p);
            }
        }
    }

    /// Number of unique selected files.
    #[inline]
    pub fn selected_count(&self) -> usize {
        self.selected_paths.len()
    }

    /// Total reclaimable bytes for selected files, deduplicated by `item_id` / normalized path.
    pub fn selected_reclaim_bytes(&self) -> u64 {
        let Some(summary) = &self.summary else {
            return 0;
        };
        if self.selected_paths.is_empty() {
            return 0;
        }
        let mut seen_items: HashSet<String> = HashSet::new();
        let mut total = 0u64;
        for f in &summary.findings {
            if !self.is_path_selected(&f.full_path) {
                continue;
            }
            let dedupe_key = if f.item_id.is_empty() {
                normalize_path_key(&f.full_path)
            } else {
                f.item_id.clone()
            };
            if seen_items.insert(dedupe_key) {
                total = total.saturating_add(f.reclaim_bytes);
            }
        }
        total
    }

    /// Returns unique selected `full_path` list in deterministic finding order.
    pub fn selected_paths_vec(&self) -> Vec<String> {
        let mut out = Vec::with_capacity(self.selected_paths.len());
        let mut seen: HashSet<String> = HashSet::new();
        if let Some(summary) = &self.summary {
            for f in &summary.findings {
                if self.is_path_selected(&f.full_path) {
                    let key = normalize_path_key(&f.full_path);
                    if seen.insert(key) {
                        out.push(f.full_path.clone());
                    }
                }
            }
        }
        for p in &self.selected_paths {
            let key = normalize_path_key(p);
            if seen.insert(key) {
                out.push(p.clone());
            }
        }
        out
    }

    /// Count of `Critical && Recycle` unique findings (for quick-select badge).
    fn critical_recyclable_count(&self) -> usize {
        self.summary.as_ref().map_or(0, |s| {
            s.findings
                .iter()
                .filter(|f| {
                    f.severity == CleanupSeverity::Critical
                        && f.safe_action == CleanupSafeAction::Recycle
                })
                .count()
        })
    }

    /// Count of `(Critical | Recommended) && Recycle` findings (for quick-select badge).
    fn crit_and_rec_recyclable_count(&self) -> usize {
        self.summary.as_ref().map_or(0, |s| {
            s.findings
                .iter()
                .filter(|f| {
                    matches!(
                        f.severity,
                        CleanupSeverity::Critical | CleanupSeverity::Recommended
                    ) && f.safe_action == CleanupSafeAction::Recycle
                })
                .count()
        })
    }

    fn rebuild_filtered(&mut self) {
        self.filtered_indices.clear();
        if let Some(summary) = &self.summary {
            let needle = self.search_query.trim().to_lowercase();
            for (idx, f) in summary.findings.iter().enumerate() {
                if let Some(sev) = self.severity_filter {
                    if f.severity != sev {
                        continue;
                    }
                }
                if !needle.is_empty()
                    && !f.item_name.to_lowercase().contains(&needle)
                    && !f.title.to_lowercase().contains(&needle)
                {
                    continue;
                }
                self.filtered_indices.push(idx);
            }
        }
        let sections = Self::layout_sections(self.viewport_bounds);
        self.sync_scroll_bounds(sections.list_vp);
    }

    fn layout_sections(bounds: Rect) -> RadarSections {
        let header = Rect::new(bounds.x, bounds.y, bounds.w, HEADER_H.min(bounds.h));
        let pills_y = header.bottom() + HEADER_GAP;
        let pills = Rect::new(bounds.x, pills_y, bounds.w, PILLS_H);
        let footer = Rect::new(
            bounds.x,
            (bounds.bottom() - FOOTER_H).max(pills.bottom() + PILLS_GAP),
            bounds.w,
            FOOTER_H.min(bounds.h),
        );
        let list_y = pills.bottom() + PILLS_GAP;
        let list_h = (footer.y - FOOTER_GAP - list_y).max(0.0);
        let list_vp = Rect::new(bounds.x, list_y, bounds.w, list_h);
        RadarSections {
            header,
            pills,
            list_vp,
            footer,
        }
    }

    fn header_buttons(&self, header: Rect) -> HeaderButtons {
        let btn_h = 32.0;
        let btn_y = header.center_y() - btn_h * 0.5;
        let gap = 8.0;
        let mut cursor_right = header.right() - 16.0;

        let refresh_w = 60.0;
        cursor_right -= refresh_w;
        let refresh = Rect::new(cursor_right, btn_y, refresh_w, btn_h);
        cursor_right -= gap;

        let crit_rec_w = 136.0;
        cursor_right -= crit_rec_w;
        let crit_and_rec = Rect::new(cursor_right, btn_y, crit_rec_w, btn_h);
        cursor_right -= gap;

        let crit_w = 108.0;
        cursor_right -= crit_w;
        let critical = Rect::new(cursor_right, btn_y, crit_w, btn_h);

        HeaderButtons {
            critical,
            crit_and_rec,
            refresh,
            text_right: (critical.x - 14.0).max(header.x + 120.0),
        }
    }

    fn filter_pill_rects(&self, pills_row: Rect) -> [(Option<CleanupSeverity>, Rect); 6] {
        let mut out = [(None, Rect::ZERO); 6];
        let mut x = pills_row.x;
        let gap = 8.0;
        for (i, sev_opt) in FILTER_ORDER.iter().copied().enumerate() {
            let count = self.count_for_filter(sev_opt);
            let label = match sev_opt {
                None => format!("全部 ({count})"),
                Some(s) => format!("{} ({count})", severity_pill_short_label(s)),
            };
            // Deterministic width estimation (accurate for CJK + ASCII counts)
            let est_w = estimate_pill_width(&label).max(78.0);
            let rect = Rect::new(x, pills_row.y, est_w, pills_row.h);
            out[i] = (sev_opt, rect);
            x += est_w + gap;
        }
        out
    }

    fn count_for_filter(&self, filter: Option<CleanupSeverity>) -> usize {
        let Some(summary) = &self.summary else {
            return 0;
        };
        match filter {
            None => summary.findings.len(),
            Some(sev) => summary.counts[sev.rank()],
        }
    }

    fn card_rects(card: Rect, allow_checkbox: bool) -> CardRects {
        let btn_w = 54.0;
        let btn_h = 26.0;
        let btn_gap = 6.0;
        let row1_y = card.y + 12.0;
        let ignore_x = (card.right() - 14.0 - btn_w).max(card.x + 180.0);
        let reveal_x = (ignore_x - btn_gap - btn_w).max(card.x + 120.0);
        let reveal_btn = Rect::new(reveal_x, row1_y, btn_w, btn_h);
        let ignore_btn = Rect::new(ignore_x, row1_y, btn_w, btn_h);

        let (checkbox_hit, checkbox_box, shield_rect, body_x) = if allow_checkbox {
            let box_rect = Rect::new(card.x + 15.0, row1_y + 4.0, 18.0, 18.0);
            let hit_rect = Rect::new(card.x + 6.0, card.y + 6.0, 36.0, 36.0);
            (Some(hit_rect), Some(box_rect), None, card.x + 44.0)
        } else {
            let shield = Rect::new(card.x + 15.0, row1_y + 4.0, 18.0, 18.0);
            (None, None, Some(shield), card.x + 44.0)
        };

        CardRects {
            checkbox_hit,
            checkbox_box,
            shield_rect,
            body_x,
            row1_right: (reveal_x - 10.0).max(body_x + 40.0),
            summary_right: (card.right() - 16.0).max(body_x + 60.0),
            reveal_btn,
            ignore_btn,
        }
    }

    fn footer_buttons(&self, footer: Rect) -> FooterButtons {
        let btn_h = 36.0;
        let btn_y = footer.center_y() - btn_h * 0.5;
        let gap = 10.0;
        let mut cursor_right = footer.right() - 16.0;

        let recycle_w = 188.0;
        cursor_right -= recycle_w;
        let recycle_btn = Rect::new(cursor_right, btn_y, recycle_w, btn_h);

        let clear_btn = if self.selected_count() > 0 {
            let clear_w = 88.0;
            cursor_right -= gap + clear_w;
            Some(Rect::new(cursor_right, btn_y, clear_w, btn_h))
        } else {
            None
        };

        let left_bound = clear_btn.map_or(recycle_btn.x, |r| r.x);
        FooterButtons {
            clear_btn,
            recycle_btn,
            text_right: (left_bound - 14.0).max(footer.x + 80.0),
        }
    }

    fn sync_scroll_bounds(&mut self, list_vp: Rect) {
        let total_h = if self.filtered_indices.is_empty() {
            0.0
        } else {
            VirtualList::total_height(CARD_STRIDE, self.filtered_indices.len()) - CARD_GAP
        };
        self.scroll.set_bounds(list_vp.h, total_h.max(0.0));
    }

    fn finding_at_vis(&self, vis_idx: usize) -> Option<&CleanupFinding> {
        let summary = self.summary.as_ref()?;
        let &finding_idx = self.filtered_indices.get(vis_idx)?;
        summary.findings.get(finding_idx)
    }

    fn hit_test(&self, bounds: Rect, px: f32, py: f32) -> (Option<RadarHitTarget>, Option<usize>) {
        if bounds.is_empty() || !bounds.contains(px, py) {
            return (None, None);
        }
        let sections = Self::layout_sections(bounds);

        // Row 0: Header buttons
        if sections.header.contains(px, py) {
            let btns = self.header_buttons(sections.header);
            if btns.critical.contains(px, py) {
                return (Some(RadarHitTarget::QuickSelectCritical), None);
            }
            if btns.crit_and_rec.contains(px, py) {
                return (Some(RadarHitTarget::QuickSelectCriticalAndRec), None);
            }
            if btns.refresh.contains(px, py) {
                return (Some(RadarHitTarget::Refresh), None);
            }
            return (None, None);
        }

        // Row 1: Severity filter pills
        if sections.pills.contains(px, py) {
            for (sev_opt, rect) in self.filter_pill_rects(sections.pills) {
                if rect.contains(px, py) {
                    return (Some(RadarHitTarget::FilterPill(sev_opt)), None);
                }
            }
            return (None, None);
        }

        // Row 3: Sticky footer
        if sections.footer.contains(px, py) {
            let btns = self.footer_buttons(sections.footer);
            if let Some(clear_r) = btns.clear_btn {
                if clear_r.contains(px, py) {
                    return (Some(RadarHitTarget::FooterClear), None);
                }
            }
            if btns.recycle_btn.contains(px, py) {
                return (Some(RadarHitTarget::FooterRecycle), None);
            }
            return (None, None);
        }

        // Row 2: Scrollable finding cards
        if sections.list_vp.contains(px, py) && !self.filtered_indices.is_empty() {
            let local_y = py - sections.list_vp.y + self.scroll.scroll_y;
            if local_y >= 0.0 {
                let vis_idx = (local_y / CARD_STRIDE).floor() as usize;
                if let Some(finding) = self.finding_at_vis(vis_idx) {
                    let card_w = (sections.list_vp.w - SCROLLBAR_PAD).max(160.0);
                    let card = Rect::new(
                        sections.list_vp.x,
                        sections.list_vp.y + (vis_idx as f32) * CARD_STRIDE - self.scroll.scroll_y,
                        card_w,
                        CARD_H,
                    );
                    if card.contains(px, py) {
                        let allow_cb = finding.safe_action != CleanupSafeAction::SecureMove;
                        let rects = Self::card_rects(card, allow_cb);
                        if let Some(cb_hit) = rects.checkbox_hit {
                            if cb_hit.contains(px, py) {
                                return (Some(RadarHitTarget::CardCheckbox(vis_idx)), Some(vis_idx));
                            }
                        }
                        if rects.reveal_btn.contains(px, py) {
                            return (Some(RadarHitTarget::CardReveal(vis_idx)), Some(vis_idx));
                        }
                        if rects.ignore_btn.contains(px, py) {
                            return (Some(RadarHitTarget::CardIgnore(vis_idx)), Some(vis_idx));
                        }
                        return (None, Some(vis_idx));
                    }
                }
            }
        }

        (None, None)
    }

    fn is_target_disabled(&self, target: RadarHitTarget) -> bool {
        match target {
            RadarHitTarget::QuickSelectCritical => self.critical_recyclable_count() == 0,
            RadarHitTarget::QuickSelectCriticalAndRec => self.crit_and_rec_recyclable_count() == 0,
            RadarHitTarget::Refresh => self.loading,
            RadarHitTarget::FooterRecycle => self.selected_count() == 0 || self.busy_recycling,
            _ => false,
        }
    }

    #[inline]
    pub fn has_active_animations(&self) -> bool {
        (self.scroll.target_y - self.scroll.scroll_y).abs() >= ScrollView::STOP_EPSILON_PX
    }

    pub fn step_animations(&mut self, dt_sec: f32) -> bool {
        self.scroll.step_animation(dt_sec)
    }

    #[inline]
    pub fn is_dragging(&self) -> bool {
        self.scroll.dragging_thumb
    }

    pub fn cursor_at(&self, bounds: Rect, px: f32, py: f32) -> ShellCursor {
        if self.scroll.dragging_thumb || self.scroll.scrollbar_hovered {
            return ShellCursor::Hand;
        }
        let (hit, _) = self.hit_test(bounds, px, py);
        match hit {
            Some(target) if !self.is_target_disabled(target) => ShellCursor::Hand,
            _ => ShellCursor::Arrow,
        }
    }

    pub fn on_pointer_move(&mut self, bounds: Rect, px: f32, py: f32) -> bool {
        self.viewport_bounds = bounds;
        let sections = Self::layout_sections(bounds);
        self.sync_scroll_bounds(sections.list_vp);

        if self.scroll.dragging_thumb {
            return self.scroll.on_pointer_move(sections.list_vp, px, py);
        }

        let mut dirty = self.scroll.on_pointer_move(sections.list_vp, px, py);
        let (next_hit, next_card) = self.hit_test(bounds, px, py);
        if next_hit != self.hovered || next_card != self.hovered_card {
            self.hovered = next_hit;
            self.hovered_card = next_card;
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
        let sections = Self::layout_sections(bounds);
        self.sync_scroll_bounds(sections.list_vp);
        self.pressed = None;

        if self.scroll.on_pointer_down(sections.list_vp, px, py) {
            return (true, None);
        }

        let (hit, card) = self.hit_test(bounds, px, py);
        self.hovered = hit;
        self.hovered_card = card;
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
        if self.scroll.dragging_thumb {
            self.scroll.on_pointer_up();
            dirty = true;
        }
        dirty
    }

    pub fn on_mouse_leave(&mut self) -> bool {
        let had = self.hovered.is_some()
            || self.hovered_card.is_some()
            || self.pressed.is_some()
            || self.scroll.scrollbar_hovered;
        self.hovered = None;
        self.hovered_card = None;
        self.pressed = None;
        self.scroll.scrollbar_hovered = self.scroll.dragging_thumb;
        had
    }

    pub fn on_wheel(&mut self, bounds: Rect, delta_lines: f32, px: f32, py: f32) -> bool {
        self.viewport_bounds = bounds;
        let sections = Self::layout_sections(bounds);
        self.sync_scroll_bounds(sections.list_vp);
        if !sections.list_vp.contains(px, py) || !self.scroll.is_scrollable() {
            return false;
        }
        self.scroll.on_wheel(delta_lines);
        true
    }

    fn dispatch_target(&mut self, target: RadarHitTarget) -> Option<CleanupAction> {
        match target {
            RadarHitTarget::QuickSelectCritical => {
                self.quick_select_critical();
                None
            }
            RadarHitTarget::QuickSelectCriticalAndRec => {
                self.quick_select_critical_and_recommended();
                None
            }
            RadarHitTarget::Refresh => Some(CleanupAction::RescanCleanupRadar),
            RadarHitTarget::FilterPill(sev_opt) => {
                self.set_severity_filter(sev_opt);
                None
            }
            RadarHitTarget::CardCheckbox(vis_idx) => {
                let finding = self.finding_at_vis(vis_idx)?;
                if finding.safe_action == CleanupSafeAction::SecureMove {
                    return None;
                }
                let path = finding.full_path.clone();
                self.toggle_path(&path);
                None
            }
            RadarHitTarget::CardReveal(vis_idx) => {
                let finding = self.finding_at_vis(vis_idx)?;
                let target = if !finding.reveal_path.trim().is_empty() {
                    finding.reveal_path.clone()
                } else {
                    finding.full_path.clone()
                };
                Some(CleanupAction::RevealInExplorer(target))
            }
            RadarHitTarget::CardIgnore(vis_idx) => {
                let path = self.finding_at_vis(vis_idx)?.full_path.clone();
                self.deselect_path(&path);
                Some(CleanupAction::IgnoreAndProtect(path))
            }
            RadarHitTarget::FooterClear => {
                self.selected_paths.clear();
                None
            }
            RadarHitTarget::FooterRecycle => {
                if self.busy_recycling || self.selected_paths.is_empty() {
                    return None;
                }
                Some(CleanupAction::RecycleSelected(self.selected_paths_vec()))
            }
        }
    }

    fn btn_state(&self, target: RadarHitTarget) -> ButtonState {
        let disabled = self.is_target_disabled(target);
        ButtonState {
            hovered: !disabled && self.hovered == Some(target),
            pressed: !disabled && self.pressed == Some(target),
            disabled,
        }
    }

    /// Renders Tab 1 (`CleanupRadarView`) inside `bounds`.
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
        let sections = Self::layout_sections(bounds);
        self.sync_scroll_bounds(sections.list_vp);

        self.paint_header(painter, sections.header, mode, palette);
        self.paint_filter_pills(painter, sections.pills, palette);
        self.paint_list(painter, sections.list_vp, mode, palette);
        self.paint_footer(painter, sections.footer, mode, palette);
    }

    fn paint_header(
        &self,
        painter: &mut FramePainter<'_>,
        header: Rect,
        mode: ThemeMode,
        palette: &ThemePalette,
    ) {
        LumeCard::paint(painter, header, mode, palette, CardLevel::Outer, false);
        let is_light = palette.is_light();
        let btns = self.header_buttons(header);

        // Left: Health Score Badge with progress bar (Emerald >=90, Amber 70-89, Coral <70)
        let badge_w = 64.0;
        let badge_h = (header.h - 20.0).clamp(48.0, 62.0);
        let badge_rect = Rect::new(header.x + 14.0, header.center_y() - badge_h * 0.5, badge_w, badge_h);

        let (score_opt, total_count, reclaim_bytes, optimize_bytes) = match &self.summary {
            Some(s) => (
                Some(s.health_score),
                s.findings.len(),
                s.total_reclaim_bytes,
                s.optimize_total_bytes,
            ),
            None => (None, 0, 0, 0),
        };
        let score_accent = score_opt
            .map(|sc| health_score_color(sc, is_light))
            .unwrap_or(palette.fg_muted);

        painter.fill_rounded_rect(
            badge_rect,
            12.0,
            score_accent.with_alpha(if is_light { 0.10 } else { 0.14 }),
        );
        painter.stroke_rounded_rect(
            badge_rect,
            12.0,
            score_accent.with_alpha(if is_light { 0.30 } else { 0.34 }),
            1.0,
        );

        let score_text = score_opt
            .map(|sc| sc.to_string())
            .unwrap_or_else(|| if self.loading { "…" } else { "--" }.to_string());
        painter.draw_text(
            &score_text,
            Rect::new(badge_rect.x, badge_rect.y + 4.0, badge_rect.w, 28.0),
            TextStyle::new(21.0)
                .with_weight(FontWeight::Bold)
                .with_align(TextAlign::Center)
                .with_valign(VerticalAlign::Center),
            score_accent,
        );
        painter.draw_text(
            "健康分",
            Rect::new(badge_rect.x, badge_rect.y + 30.0, badge_rect.w, 14.0),
            TextStyle::new(9.5)
                .with_weight(FontWeight::Medium)
                .with_align(TextAlign::Center)
                .with_valign(VerticalAlign::Center),
            palette.fg_secondary,
        );

        // Progress track along the bottom of the score badge
        let bar_margin = 9.0;
        let bar_w = (badge_rect.w - bar_margin * 2.0).max(8.0);
        let bar_rect = Rect::new(badge_rect.x + bar_margin, badge_rect.bottom() - 9.0, bar_w, 4.0);
        let track_col = if is_light {
            Color::from_rgba(24, 25, 29, 24)
        } else {
            Color::from_rgba(255, 255, 255, 26)
        };
        painter.fill_rounded_rect(bar_rect, 2.0, track_col);
        if let Some(sc) = score_opt {
            let frac = (sc as f32 / 100.0).clamp(0.0, 1.0);
            let fill_w = (bar_w * frac).max(if sc > 0 { 4.0 } else { 0.0 });
            painter.fill_rounded_rect(
                Rect::new(bar_rect.x, bar_rect.y, fill_w, bar_rect.h),
                2.0,
                score_accent,
            );
        }

        // Middle: Title + Metric Chips
        let text_x = badge_rect.right() + 14.0;
        let text_w = (btns.text_right - text_x).max(60.0);

        let title = match &self.summary {
            Some(_) => format!("桌面与系统体检雷达 · 检出 {total_count} 项"),
            None if self.loading => "桌面与系统体检雷达 · 正在全量体检…".to_string(),
            None => "桌面与系统体检雷达 · 等待体检".to_string(),
        };
        painter.draw_text(
            &title,
            Rect::new(text_x, header.y + 13.0, text_w, 24.0),
            TextStyle::new(15.0)
                .with_weight(FontWeight::Bold)
                .with_align(TextAlign::Leading)
                .with_valign(VerticalAlign::Center)
                .with_ellipsis(true),
            palette.fg_primary,
        );

        // Two crisp semantic metric chips: "安全可释放 X" + "大体积占用 Y"
        let chip_y = header.y + 44.0;
        let chip_h = 24.0;
        let mut cx = text_x;

        let reclaim_label = format!("安全可释放 {}", format_bytes(reclaim_bytes));
        let reclaim_fg = if reclaim_bytes > 0 {
            if is_light {
                Color::from_rgb(0x02, 0x84, 0xC7)
            } else {
                Color::from_rgb(0x38, 0xBD, 0xF8)
            }
        } else {
            palette.fg_secondary
        };
        let reclaim_w = estimate_chip_width(&reclaim_label).min((btns.text_right - cx).max(0.0));
        if reclaim_w >= 48.0 {
            paint_metric_chip(
                painter,
                Rect::new(cx, chip_y, reclaim_w, chip_h),
                &reclaim_label,
                reclaim_fg,
                is_light,
            );
            cx += reclaim_w + 8.0;
        }

        let opt_label = format!("大体积占用 {}", format_bytes(optimize_bytes));
        let opt_fg = if optimize_bytes > 0 {
            if is_light {
                Color::from_rgb(0x6D, 0x28, 0xD9)
            } else {
                Color::from_rgb(0xA7, 0x8B, 0xFA)
            }
        } else {
            palette.fg_secondary
        };
        let opt_w = estimate_chip_width(&opt_label).min((btns.text_right - cx).max(0.0));
        if opt_w >= 48.0 {
            paint_metric_chip(
                painter,
                Rect::new(cx, chip_y, opt_w, chip_h),
                &opt_label,
                opt_fg,
                is_light,
            );
            cx += opt_w + 10.0;
        }

        let hint_w = (btns.text_right - cx).max(0.0);
        if hint_w >= 96.0 {
            painter.draw_text(
                "默认 0 自动勾选",
                Rect::new(cx, chip_y, hint_w, chip_h),
                TextStyle::new(11.0)
                    .with_weight(FontWeight::Regular)
                    .with_align(TextAlign::Leading)
                    .with_valign(VerticalAlign::Center)
                    .with_ellipsis(true),
                palette.fg_muted,
            );
        }

        // Right: Hierarchical high-frequency action buttons
        let n_crit = self.critical_recyclable_count();
        let n_crit_rec = self.crit_and_rec_recyclable_count();
        let crit_label = format!("仅选 必清 ({n_crit})");
        let crit_rec_label = format!("选 必清+建议 ({n_crit_rec})");

        LumeButton::paint_with_font(
            painter,
            btns.critical,
            &crit_label,
            ButtonVariant::Secondary,
            false,
            self.btn_state(RadarHitTarget::QuickSelectCritical),
            palette,
            11.5,
        );
        LumeButton::paint_with_font(
            painter,
            btns.crit_and_rec,
            &crit_rec_label,
            if n_crit_rec > 0 {
                ButtonVariant::Primary
            } else {
                ButtonVariant::Secondary
            },
            false,
            self.btn_state(RadarHitTarget::QuickSelectCriticalAndRec),
            palette,
            11.5,
        );
        LumeButton::paint_with_font(
            painter,
            btns.refresh,
            if self.loading { "…" } else { "刷新" },
            ButtonVariant::Secondary,
            false,
            self.btn_state(RadarHitTarget::Refresh),
            palette,
            11.5,
        );
    }

    fn paint_filter_pills(
        &self,
        painter: &mut FramePainter<'_>,
        pills_row: Rect,
        palette: &ThemePalette,
    ) {
        let is_light = palette.is_light();
        for (sev_opt, rect) in self.filter_pill_rects(pills_row) {
            if rect.right() > pills_row.right() + 1.0 {
                break;
            }
            let active = self.severity_filter == sev_opt;
            let target = RadarHitTarget::FilterPill(sev_opt);
            let hovered = self.hovered == Some(target);
            let pressed = self.pressed == Some(target);
            let count = self.count_for_filter(sev_opt);
            let label = match sev_opt {
                None => format!("全部 ({count})"),
                Some(s) => format!("{} ({count})", severity_pill_short_label(s)),
            };

            let radius = rect.h * 0.5;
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
            } else {
                let fill = if pressed {
                    palette.control_bg
                } else if hovered {
                    palette.control_hover_bg
                } else if is_light {
                    Color::WHITE
                } else {
                    palette.inner_card_bg
                };
                let rim = if hovered {
                    palette.input_focus_border
                } else {
                    palette.card_rim
                };
                let text = if hovered {
                    palette.fg_primary
                } else {
                    palette.fg_secondary
                };
                (fill, rim, text, FontWeight::Medium)
            };

            painter.fill_rounded_rect(rect, radius, bg);
            if border.a > 0.0 {
                painter.stroke_rounded_rect(rect, radius, border, 1.0);
            }

            // Optional tiny muted semantic dot on inactive severity pills
            let mut text_rect = rect.inset(8.0, 0.0);
            if !active {
                if let Some(sev) = sev_opt {
                    let (dot_fg, _, _) = severity_badge_colors(sev, is_light);
                    painter.fill_circle(rect.x + 12.0, rect.center_y(), 3.0, dot_fg.with_alpha(0.85));
                    text_rect = Rect::new(rect.x + 19.0, rect.y, (rect.w - 25.0).max(0.0), rect.h);
                }
            }

            painter.draw_text(
                &label,
                text_rect,
                TextStyle::new(11.5)
                    .with_weight(weight)
                    .with_align(TextAlign::Center)
                    .with_valign(VerticalAlign::Center)
                    .with_ellipsis(true),
                fg,
            );
        }
    }

    fn paint_list(
        &self,
        painter: &mut FramePainter<'_>,
        list_vp: Rect,
        mode: ThemeMode,
        palette: &ThemePalette,
    ) {
        if list_vp.is_empty() {
            return;
        }
        painter.push_clip(list_vp);

        if self.filtered_indices.is_empty() {
            let (msg, color) = if self.loading && self.summary.is_none() {
                ("正在运行 6 大桌面体检引擎，请稍候…", palette.fg_secondary)
            } else if self
                .summary
                .as_ref()
                .is_some_and(|s| s.findings.is_empty())
            {
                (
                    "桌面非常健康！未检出需要关注的残留项或风险文件。",
                    palette.fg_success,
                )
            } else if self.summary.is_none() {
                ("点击右上角「刷新」立即扫描当前桌面健康状态。", palette.fg_muted)
            } else {
                ("当前筛选分类或搜索关键词下暂无匹配项。", palette.fg_muted)
            };
            painter.draw_text(
                msg,
                Rect::new(list_vp.x + 16.0, list_vp.y + 36.0, (list_vp.w - 32.0).max(0.0), 32.0),
                TextStyle::new(13.0)
                    .with_weight(FontWeight::Medium)
                    .with_align(TextAlign::Center)
                    .with_valign(VerticalAlign::Center),
                color,
            );
            painter.pop_clip();
            return;
        }

        let range = VirtualList::visible_range(
            self.scroll.scroll_y,
            list_vp.h,
            CARD_STRIDE,
            self.filtered_indices.len(),
            1,
        );
        let card_w = (list_vp.w - SCROLLBAR_PAD).max(160.0);

        for vis_idx in range {
            let Some(finding) = self.finding_at_vis(vis_idx) else {
                continue;
            };
            let card = Rect::new(
                list_vp.x,
                list_vp.y + (vis_idx as f32) * CARD_STRIDE - self.scroll.scroll_y,
                card_w,
                CARD_H,
            );
            self.paint_finding_card(painter, card, vis_idx, finding, mode, palette);
        }

        self.scroll.paint_scrollbar(painter, list_vp, palette);
        painter.pop_clip();
    }

    fn paint_finding_card(
        &self,
        painter: &mut FramePainter<'_>,
        card: Rect,
        vis_idx: usize,
        finding: &CleanupFinding,
        mode: ThemeMode,
        palette: &ThemePalette,
    ) {
        let is_light = palette.is_light();
        let selected = self.is_path_selected(&finding.full_path);
        let card_hovered = self.hovered_card == Some(vis_idx);
        let allow_cb = finding.safe_action != CleanupSafeAction::SecureMove;
        let (badge_label, sev_fg, sev_bg, sev_border) = finding_badge_meta(finding, is_light);

        // Card container: restrained semantic tint when selected; crisp LumeCard otherwise
        if selected {
            let fill = if is_light {
                Color::from_rgb(0xF0, 0xF7, 0xFF)
            } else {
                palette.card_bg.lerp(sev_fg, 0.14)
            };
            let rim = sev_fg.with_alpha(if is_light { 0.45 } else { 0.52 });
            painter.fill_rounded_rect(card, LumeCard::INNER_RADIUS, fill);
            painter.stroke_rounded_rect(card, LumeCard::INNER_RADIUS, rim, 1.1);
        } else {
            LumeCard::paint(painter, card, mode, palette, CardLevel::Inner, card_hovered);
        }

        // Crisp 3px semantic left accent bar
        let accent_bar = Rect::new(card.x + 1.5, card.y + 12.0, 3.0, (card.h - 24.0).max(0.0));
        painter.fill_rounded_rect(
            accent_bar,
            1.5,
            sev_fg.with_alpha(if selected { 0.95 } else { 0.68 }),
        );

        let rects = Self::card_rects(card, allow_cb);

        // Left checkbox (omitted for SecureMove) OR non-interactive shield icon
        if let Some(cb_box) = rects.checkbox_box {
            let cb_hovered = self.hovered == Some(RadarHitTarget::CardCheckbox(vis_idx));
            paint_checkbox(painter, cb_box, selected, cb_hovered, false, palette);
        } else if let Some(shield) = rects.shield_rect {
            paint_shield_icon(painter, shield, sev_fg.with_alpha(0.90));
        }

        // Row 1: Semantic badge + bold prominent item_name + semantic-colored size + inline 定位 / 忽略
        let row1_y = card.y + 12.0;
        let badge_w = estimate_badge_width(badge_label).max(46.0);
        let badge_rect = Rect::new(rects.body_x, row1_y + 2.5, badge_w, 21.0);
        paint_badge(painter, badge_rect, badge_label, sev_fg, sev_bg, sev_border);

        let size_str = if finding.reclaim_bytes > 0 {
            format_bytes(finding.reclaim_bytes)
        } else {
            String::new()
        };
        let size_w = if size_str.is_empty() {
            0.0
        } else {
            estimate_pill_width(&size_str).min(96.0)
        };

        let name_x = badge_rect.right() + 9.0;
        let name_w = (rects.row1_right - name_x - size_w - 8.0).max(40.0);
        painter.draw_text(
            &finding.item_name,
            Rect::new(name_x, row1_y, name_w, 26.0),
            TextStyle::new(13.5)
                .with_weight(FontWeight::Bold)
                .with_align(TextAlign::Leading)
                .with_valign(VerticalAlign::Center)
                .with_ellipsis(true),
            palette.fg_primary,
        );

        if !size_str.is_empty() {
            let sz_col = reclaim_size_color(finding, is_light, palette);
            painter.draw_text(
                &size_str,
                Rect::new(rects.row1_right - size_w, row1_y, size_w, 26.0),
                TextStyle::new(12.5)
                    .with_weight(FontWeight::SemiBold)
                    .with_align(TextAlign::Trailing)
                    .with_valign(VerticalAlign::Center)
                    .with_ellipsis(true),
                sz_col,
            );
        }

        // Inline compact action buttons on Row 1 right
        LumeButton::paint_with_font(
            painter,
            rects.reveal_btn,
            "定位",
            ButtonVariant::Secondary,
            false,
            self.btn_state(RadarHitTarget::CardReveal(vis_idx)),
            palette,
            11.5,
        );
        LumeButton::paint_with_font(
            painter,
            rects.ignore_btn,
            "忽略",
            ButtonVariant::Secondary,
            false,
            self.btn_state(RadarHitTarget::CardIgnore(vis_idx)),
            palette,
            11.5,
        );

        // Row 2: Compact high-readability 2-line summary (12.0px fg_secondary, full width)
        let summary_w = (rects.summary_right - rects.body_x).max(60.0);
        let compact_summary = build_compact_summary(finding);
        painter.draw_text(
            &compact_summary,
            Rect::new(rects.body_x, card.y + 44.0, summary_w, 48.0),
            TextStyle::new(12.0)
                .with_weight(FontWeight::Regular)
                .with_align(TextAlign::Leading)
                .with_valign(VerticalAlign::Top)
                .with_wrap(true)
                .with_ellipsis(true),
            palette.fg_secondary,
        );
    }

    fn paint_footer(
        &self,
        painter: &mut FramePainter<'_>,
        footer: Rect,
        mode: ThemeMode,
        palette: &ThemePalette,
    ) {
        LumeCard::paint(painter, footer, mode, palette, CardLevel::Inner, false);
        let is_light = palette.is_light();
        let btns = self.footer_buttons(footer);

        let count = self.selected_count();
        let bytes = self.selected_reclaim_bytes();
        let text_x = footer.x + 16.0;
        let text_w = (btns.text_right - text_x).max(60.0);

        if count == 0 {
            painter.draw_text(
                "尚未勾选项目 · 点击左侧复选框或使用上方快捷选择",
                Rect::new(text_x, footer.y, text_w, footer.h),
                TextStyle::new(12.0)
                    .with_weight(FontWeight::Regular)
                    .with_align(TextAlign::Leading)
                    .with_valign(VerticalAlign::Center)
                    .with_ellipsis(true),
                palette.fg_secondary,
            );
        } else {
            let count_text = format!("已勾选 {count} 项");
            let count_w = estimate_pill_width(&count_text).min(text_w);
            painter.draw_text(
                &count_text,
                Rect::new(text_x, footer.y, count_w, footer.h),
                TextStyle::new(13.0)
                    .with_weight(FontWeight::Bold)
                    .with_align(TextAlign::Leading)
                    .with_valign(VerticalAlign::Center)
                    .with_ellipsis(true),
                palette.fg_primary,
            );

            let chip_x = text_x + count_w + 6.0;
            let rel_label = format!("预计释放 {}", format_bytes(bytes));
            let rel_w = estimate_chip_width(&rel_label).min((btns.text_right - chip_x).max(0.0));
            if rel_w >= 48.0 {
                let chip_col = if is_light {
                    Color::from_rgb(0x05, 0x96, 0x69)
                } else {
                    Color::from_rgb(0x34, 0xD3, 0x99)
                };
                paint_metric_chip(
                    painter,
                    Rect::new(chip_x, footer.center_y() - 12.0, rel_w, 24.0),
                    &rel_label,
                    chip_col,
                    is_light,
                );
            }
        }

        if let Some(clear_rect) = btns.clear_btn {
            LumeButton::paint_with_font(
                painter,
                clear_rect,
                "清空勾选",
                ButtonVariant::Secondary,
                false,
                self.btn_state(RadarHitTarget::FooterClear),
                palette,
                12.0,
            );
        }

        let recycle_label = if self.busy_recycling {
            "正在安全清理…".to_string()
        } else if count > 0 {
            format!("安全清理选中项 ({count})")
        } else {
            "安全清理选中项".to_string()
        };
        let cta_variant = if count > 0 && !self.busy_recycling {
            ButtonVariant::Primary
        } else {
            ButtonVariant::Secondary
        };
        LumeButton::paint_with_font(
            painter,
            btns.recycle_btn,
            &recycle_label,
            cta_variant,
            false,
            self.btn_state(RadarHitTarget::FooterRecycle),
            palette,
            12.5,
        );
    }

    #[cfg(test)]
    pub(crate) fn debug_header_btn_centers(&self, bounds: Rect) -> ((f32, f32), (f32, f32), (f32, f32)) {
        let s = Self::layout_sections(bounds);
        let b = self.header_buttons(s.header);
        (
            (b.critical.center_x(), b.critical.center_y()),
            (b.crit_and_rec.center_x(), b.crit_and_rec.center_y()),
            (b.refresh.center_x(), b.refresh.center_y()),
        )
    }

    #[cfg(test)]
    pub(crate) fn debug_footer_recycle_center(&self, bounds: Rect) -> (f32, f32) {
        let s = Self::layout_sections(bounds);
        let b = self.footer_buttons(s.footer);
        (b.recycle_btn.center_x(), b.recycle_btn.center_y())
    }

    #[cfg(test)]
    pub(crate) fn debug_card_checkbox_center(&self, bounds: Rect, vis_idx: usize) -> Option<(f32, f32)> {
        let finding = self.finding_at_vis(vis_idx)?;
        let allow_cb = finding.safe_action != CleanupSafeAction::SecureMove;
        let s = Self::layout_sections(bounds);
        let card_w = (s.list_vp.w - SCROLLBAR_PAD).max(160.0);
        let card = Rect::new(
            s.list_vp.x,
            s.list_vp.y + (vis_idx as f32) * CARD_STRIDE - self.scroll.scroll_y,
            card_w,
            CARD_H,
        );
        let rects = Self::card_rects(card, allow_cb);
        rects.checkbox_hit.map(|r| (r.center_x(), r.center_y()))
    }
}

fn estimate_pill_width(text: &str) -> f32 {
    let mut w = 26.0_f32;
    for ch in text.chars() {
        w += if ch.is_ascii() { 6.8 } else { 12.2 };
    }
    w.ceil()
}

fn estimate_badge_width(text: &str) -> f32 {
    let mut w = 14.0_f32;
    for ch in text.chars() {
        w += if ch.is_ascii() { 6.2 } else { 11.2 };
    }
    w.ceil()
}

fn estimate_chip_width(text: &str) -> f32 {
    let mut w = 20.0_f32;
    for ch in text.chars() {
        w += if ch.is_ascii() { 6.5 } else { 11.6 };
    }
    w.ceil()
}

fn paint_metric_chip(
    painter: &mut FramePainter<'_>,
    rect: Rect,
    label: &str,
    fg: Color,
    is_light: bool,
) {
    if rect.is_empty() || label.is_empty() {
        return;
    }
    let radius = 7.0_f32.min(rect.h * 0.5);
    painter.fill_rounded_rect(rect, radius, fg.with_alpha(if is_light { 0.10 } else { 0.13 }));
    painter.stroke_rounded_rect(
        rect,
        radius,
        fg.with_alpha(if is_light { 0.24 } else { 0.28 }),
        1.0,
    );
    painter.draw_text(
        label,
        rect.inset(8.0, 0.0),
        TextStyle::new(11.5)
            .with_weight(FontWeight::SemiBold)
            .with_align(TextAlign::Center)
            .with_valign(VerticalAlign::Center)
            .with_ellipsis(true),
        fg,
    );
}

fn build_compact_summary(finding: &CleanupFinding) -> String {
    let mut parts = Vec::with_capacity(3);
    let title = finding.title.trim().trim_end_matches('。');
    if !title.is_empty() {
        parts.push(title);
    }
    let why = finding.why_cleanable.trim().trim_end_matches('。');
    if !why.is_empty() {
        parts.push(why);
    }
    let impact = finding.impact.trim().trim_end_matches('。');
    if !impact.is_empty() {
        parts.push(impact);
    }
    if parts.is_empty() {
        finding.what_is_it.clone()
    } else {
        parts.join(" · ")
    }
}
