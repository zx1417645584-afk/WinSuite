//! Tab 3 (`ConsoleTab::StorageMap`) — Desktop Disk Space Top-35 Ranking View.
//!
//! Displays the top 35 largest desktop files & folders sorted descending by size,
//! with real-time search filtering, stepped Monochrome Obsidian / rose-amber-silver
//! proportion bars, inertial `ScrollView` + `VirtualList`, and direct Shell actions
//! (`打开`, `定位`, `回收站`).

use crate::desktop_scan::{
    DesktopEntry, format_bytes, open_path, recycle_path, reveal_in_explorer,
};
use crate::layout::Rect;
use crate::renderer::{FontWeight, FramePainter, TextAlign, TextStyle, VerticalAlign};
use crate::shell::ShellCursor;
use crate::theme::{Color, ThemeMode, ThemePalette};
use crate::widgets::{
    ButtonState, ButtonVariant, CardLevel, LumeButton, LumeCard, ScrollView, ToastKind, VirtualList,
};

pub const STORAGE_TOP_LIMIT: usize = 35;
const HEADER_H: f32 = 42.0;
const ROW_H: f32 = 72.0;
const ROW_GAP: f32 = 8.0;
const ROW_STRIDE: f32 = ROW_H + ROW_GAP;
const SCROLLBAR_PAD: f32 = 12.0;

/// Action emitted by [`StorageView`] back to [`crate::shell::ConsoleShell`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StorageAction {
    None,
    Notify {
        status: String,
        toast: Option<(String, ToastKind)>,
        rescan_desktop: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RowBtnKind {
    Open,
    Reveal,
    Recycle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RowBtnTarget {
    vis_idx: usize,
    kind: RowBtnKind,
}

#[derive(Debug, Clone, Copy)]
struct RowButtonRects {
    open: Rect,
    reveal: Rect,
    recycle: Option<Rect>,
    content_right: f32,
}

/// Stateful controller & renderer for Tab 3 (`空间排行`).
#[derive(Debug, Clone)]
pub struct StorageView {
    /// Ranked indices into the desktop entries slice (top 35 sorted descending by `size_bytes`).
    pub top_indices: Vec<usize>,
    /// Indices into `top_indices` matching the active search filter.
    pub filtered_ranks: Vec<usize>,
    pub total_bytes: u64,
    pub total_item_count: usize,
    pub search_query: String,
    pub scroll: ScrollView,
    hovered_row: Option<usize>,
    hovered_btn: Option<RowBtnTarget>,
    pressed_btn: Option<RowBtnTarget>,
    last_viewport: Rect,
}

impl Default for StorageView {
    fn default() -> Self {
        Self::new()
    }
}

impl StorageView {
    pub fn new() -> Self {
        Self {
            top_indices: Vec::new(),
            filtered_ranks: Vec::new(),
            total_bytes: 0,
            total_item_count: 0,
            search_query: String::new(),
            scroll: ScrollView::new(),
            hovered_row: None,
            hovered_btn: None,
            pressed_btn: None,
            last_viewport: Rect::ZERO,
        }
    }

    /// Recomputes the Top-35 descending size ranking and reapplies the current search filter.
    pub fn rebuild(&mut self, entries: &[DesktopEntry]) {
        self.total_item_count = entries.len();
        self.total_bytes = entries
            .iter()
            .fold(0u64, |acc, e| acc.saturating_add(e.size_bytes));

        let mut ranked: Vec<usize> = (0..entries.len()).collect();
        ranked.sort_by(|&a, &b| {
            entries[b]
                .size_bytes
                .cmp(&entries[a].size_bytes)
                .then_with(|| {
                    entries[a]
                        .name
                        .to_ascii_lowercase()
                        .cmp(&entries[b].name.to_ascii_lowercase())
                })
        });
        ranked.truncate(STORAGE_TOP_LIMIT);
        self.top_indices = ranked;
        self.apply_filter(entries);
    }

    /// Updates the search filter string and refreshes visible rows immediately.
    pub fn set_search_query(&mut self, query: &str, entries: &[DesktopEntry]) {
        if self.search_query == query {
            return;
        }
        self.search_query = query.to_string();
        self.apply_filter(entries);
        self.scroll.jump_to(0.0);
    }

    fn apply_filter(&mut self, entries: &[DesktopEntry]) {
        let needle = self.search_query.trim().to_lowercase();
        self.filtered_ranks.clear();
        for (rank_pos, &entry_idx) in self.top_indices.iter().enumerate() {
            let Some(entry) = entries.get(entry_idx) else {
                continue;
            };
            if needle.is_empty()
                || entry.name.to_lowercase().contains(&needle)
                || entry.extension.to_lowercase().contains(&needle)
                || entry.zone_id.to_lowercase().contains(&needle)
            {
                self.filtered_ranks.push(rank_pos);
            }
        }
        self.sync_scroll_bounds(self.last_viewport);
    }

    #[inline]
    fn list_viewport(content_rect: Rect) -> Rect {
        Rect::new(
            content_rect.x,
            content_rect.y + HEADER_H,
            content_rect.w,
            (content_rect.h - HEADER_H).max(0.0),
        )
    }

    fn sync_scroll_bounds(&mut self, list_viewport: Rect) {
        self.last_viewport = list_viewport;
        let total_h = if self.filtered_ranks.is_empty() {
            0.0
        } else {
            VirtualList::total_height(ROW_STRIDE, self.filtered_ranks.len()) - ROW_GAP
        };
        self.scroll.set_bounds(list_viewport.h, total_h.max(0.0));
    }

    #[inline]
    pub fn has_active_animations(&self) -> bool {
        (self.scroll.target_y - self.scroll.scroll_y).abs() >= ScrollView::STOP_EPSILON_PX
    }

    pub fn step_animations(&mut self, dt_sec: f32) -> bool {
        self.scroll.step_animation(dt_sec)
    }

    pub fn is_dragging(&self) -> bool {
        self.scroll.dragging_thumb
    }

    fn row_button_rects(card: Rect, is_protected: bool) -> RowButtonRects {
        let btn_h = 26.0;
        let btn_y = card.center_y() - btn_h * 0.5;
        let gap = 6.0;
        let mut cursor_right = card.right() - 14.0;

        let recycle = if !is_protected {
            let w = 58.0;
            cursor_right -= w;
            let r = Rect::new(cursor_right, btn_y, w, btn_h);
            cursor_right -= gap;
            Some(r)
        } else {
            None
        };

        let reveal_w = 50.0;
        cursor_right -= reveal_w;
        let reveal = Rect::new(cursor_right, btn_y, reveal_w, btn_h);
        cursor_right -= gap;

        let open_w = 50.0;
        cursor_right -= open_w;
        let open = Rect::new(cursor_right, btn_y, open_w, btn_h);

        RowButtonRects {
            open,
            reveal,
            recycle,
            content_right: (open.x - 14.0).max(card.x + 60.0),
        }
    }

    fn hit_test_row_and_btn(
        &self,
        list_vp: Rect,
        entries: &[DesktopEntry],
        px: f32,
        py: f32,
    ) -> (Option<usize>, Option<RowBtnTarget>) {
        if !list_vp.contains(px, py) {
            return (None, None);
        }
        let local_y = py - list_vp.y + self.scroll.scroll_y;
        if local_y < 0.0 {
            return (None, None);
        }
        let vis_idx = (local_y / ROW_STRIDE).floor() as usize;
        if vis_idx >= self.filtered_ranks.len() {
            return (None, None);
        }
        let card_w = (list_vp.w - SCROLLBAR_PAD).max(120.0);
        let card = Rect::new(
            list_vp.x,
            list_vp.y + (vis_idx as f32) * ROW_STRIDE - self.scroll.scroll_y,
            card_w,
            ROW_H,
        );
        if !card.contains(px, py) {
            return (None, None);
        }
        let rank_pos = self.filtered_ranks[vis_idx];
        let Some(entry) = self.top_indices.get(rank_pos).and_then(|&i| entries.get(i)) else {
            return (Some(vis_idx), None);
        };
        let btns = Self::row_button_rects(card, entry.is_protected);
        if btns.open.contains(px, py) {
            return (
                Some(vis_idx),
                Some(RowBtnTarget {
                    vis_idx,
                    kind: RowBtnKind::Open,
                }),
            );
        }
        if btns.reveal.contains(px, py) {
            return (
                Some(vis_idx),
                Some(RowBtnTarget {
                    vis_idx,
                    kind: RowBtnKind::Reveal,
                }),
            );
        }
        if let Some(rec) = btns.recycle {
            if rec.contains(px, py) {
                return (
                    Some(vis_idx),
                    Some(RowBtnTarget {
                        vis_idx,
                        kind: RowBtnKind::Recycle,
                    }),
                );
            }
        }
        (Some(vis_idx), None)
    }

    pub fn cursor_at(
        &self,
        content_rect: Rect,
        entries: &[DesktopEntry],
        px: f32,
        py: f32,
    ) -> ShellCursor {
        if self.scroll.dragging_thumb || self.scroll.scrollbar_hovered {
            return ShellCursor::Hand;
        }
        let list_vp = Self::list_viewport(content_rect);
        let (_, btn) = self.hit_test_row_and_btn(list_vp, entries, px, py);
        if btn.is_some() {
            ShellCursor::Hand
        } else {
            ShellCursor::Arrow
        }
    }

    pub fn on_pointer_move(
        &mut self,
        content_rect: Rect,
        entries: &[DesktopEntry],
        px: f32,
        py: f32,
    ) -> bool {
        let list_vp = Self::list_viewport(content_rect);
        self.sync_scroll_bounds(list_vp);
        if self.scroll.dragging_thumb {
            return self.scroll.on_pointer_move(list_vp, px, py);
        }
        let mut dirty = self.scroll.on_pointer_move(list_vp, px, py);
        let (next_row, next_btn) = self.hit_test_row_and_btn(list_vp, entries, px, py);
        if next_row != self.hovered_row || next_btn != self.hovered_btn {
            self.hovered_row = next_row;
            self.hovered_btn = next_btn;
            dirty = true;
        }
        dirty
    }

    pub fn on_mouse_leave(&mut self) -> bool {
        let had = self.hovered_row.is_some() || self.hovered_btn.is_some();
        self.hovered_row = None;
        self.hovered_btn = None;
        self.scroll.scrollbar_hovered = self.scroll.dragging_thumb;
        had
    }

    pub fn on_pointer_down(
        &mut self,
        content_rect: Rect,
        entries: &[DesktopEntry],
        px: f32,
        py: f32,
    ) -> (bool, StorageAction) {
        let list_vp = Self::list_viewport(content_rect);
        self.sync_scroll_bounds(list_vp);
        self.pressed_btn = None;

        if self.scroll.on_pointer_down(list_vp, px, py) {
            return (true, StorageAction::None);
        }

        let (_, btn) = self.hit_test_row_and_btn(list_vp, entries, px, py);
        if let Some(target) = btn {
            self.pressed_btn = Some(target);
            let rank_pos = self.filtered_ranks[target.vis_idx];
            if let Some(entry) = self.top_indices.get(rank_pos).and_then(|&i| entries.get(i)) {
                return (true, Self::execute_row_action(entry, target.kind));
            }
        }

        (false, StorageAction::None)
    }

    pub fn on_pointer_up(&mut self) -> bool {
        let mut dirty = self.pressed_btn.take().is_some();
        if self.scroll.dragging_thumb {
            self.scroll.on_pointer_up();
            dirty = true;
        }
        dirty
    }

    pub fn on_wheel(&mut self, content_rect: Rect, delta_lines: f32, px: f32, py: f32) -> bool {
        let list_vp = Self::list_viewport(content_rect);
        self.sync_scroll_bounds(list_vp);
        if !content_rect.contains(px, py) || !self.scroll.is_scrollable() {
            return false;
        }
        self.scroll.on_wheel(delta_lines);
        true
    }

    fn execute_row_action(entry: &DesktopEntry, kind: RowBtnKind) -> StorageAction {
        match kind {
            RowBtnKind::Open => {
                let ok = open_path(&entry.full_path);
                let msg = if ok {
                    format!("已打开「{}」", entry.name)
                } else {
                    format!("无法打开「{}」", entry.name)
                };
                StorageAction::Notify {
                    status: msg.clone(),
                    toast: Some((msg, if ok { ToastKind::Info } else { ToastKind::Warning })),
                    rescan_desktop: false,
                }
            }
            RowBtnKind::Reveal => {
                let ok = reveal_in_explorer(&entry.full_path);
                let msg = if ok {
                    format!("已在资源管理器中定位「{}」", entry.name)
                } else {
                    format!("定位失败「{}」", entry.name)
                };
                StorageAction::Notify {
                    status: msg.clone(),
                    toast: Some((msg, if ok { ToastKind::Info } else { ToastKind::Warning })),
                    rescan_desktop: false,
                }
            }
            RowBtnKind::Recycle => {
                if entry.is_protected {
                    return StorageAction::Notify {
                        status: format!("「{}」受保护，禁止移入回收站", entry.name),
                        toast: Some((
                            "受保护项禁止删除".to_string(),
                            ToastKind::Warning,
                        )),
                        rescan_desktop: false,
                    };
                }
                match recycle_path(&entry.full_path) {
                    Ok(()) => {
                        let msg = format!("已将「{}」移入回收站，正在刷新排行...", entry.name);
                        StorageAction::Notify {
                            status: msg.clone(),
                            toast: Some((
                                format!("已移入回收站 · {}", entry.name),
                                ToastKind::Success,
                            )),
                            rescan_desktop: true,
                        }
                    }
                    Err(err) => StorageAction::Notify {
                        status: format!("移入回收站失败: {err}"),
                        toast: Some(("移入回收站失败".to_string(), ToastKind::Error)),
                        rescan_desktop: false,
                    },
                }
            }
        }
    }

    /// Renders the complete Storage Top-35 ranking page inside `content_rect`.
    pub fn paint(
        &mut self,
        painter: &mut FramePainter<'_>,
        content_rect: Rect,
        entries: &[DesktopEntry],
        mode: ThemeMode,
        palette: &ThemePalette,
    ) {
        if content_rect.is_empty() {
            return;
        }

        // 1. Header row
        let header_rect = Rect::new(content_rect.x, content_rect.y, content_rect.w, HEADER_H - 6.0);
        let top_n = self.top_indices.len();
        let title = format!(
            "桌面磁盘空间占用 Top {}（总计 {}）",
            top_n,
            format_bytes(self.total_bytes)
        );
        painter.draw_text(
            &title,
            header_rect,
            TextStyle::new(15.0)
                .with_weight(FontWeight::SemiBold)
                .with_align(TextAlign::Leading)
                .with_valign(VerticalAlign::Center),
            palette.fg_primary,
        );

        let right_summary = if self.search_query.trim().is_empty() {
            format!("共扫描 {} 项 · 按占用降序", self.total_item_count)
        } else {
            format!(
                "搜索过滤「{}」· 匹配 {} / {} 项",
                self.search_query.trim(),
                self.filtered_ranks.len(),
                top_n
            )
        };
        painter.draw_text(
            &right_summary,
            header_rect,
            TextStyle::new(11.5)
                .with_weight(FontWeight::Regular)
                .with_align(TextAlign::Trailing)
                .with_valign(VerticalAlign::Center),
            palette.fg_muted,
        );

        // 2. Virtualized Top-35 list
        let list_vp = Self::list_viewport(content_rect);
        self.sync_scroll_bounds(list_vp);
        if list_vp.is_empty() {
            return;
        }

        painter.push_clip(list_vp);

        if self.filtered_ranks.is_empty() {
            let empty_msg = if self.total_item_count == 0 {
                "正在扫描桌面文件体积，或当前桌面为空..."
            } else {
                "未找到匹配当前搜索关键词的桌面文件或文件夹"
            };
            painter.draw_text(
                empty_msg,
                list_vp,
                TextStyle::new(13.0)
                    .with_align(TextAlign::Center)
                    .with_valign(VerticalAlign::Center),
                palette.fg_muted,
            );
            painter.pop_clip();
            return;
        }

        let max_bytes = self
            .top_indices
            .first()
            .and_then(|&i| entries.get(i))
            .map(|e| e.size_bytes)
            .unwrap_or(0)
            .max(1);
        let total_denom = self.total_bytes.max(1) as f64;
        let is_light = mode.is_light();
        let card_w = (list_vp.w - SCROLLBAR_PAD).max(120.0);

        let visible = VirtualList::visible_range(
            self.scroll.scroll_y,
            list_vp.h,
            ROW_STRIDE,
            self.filtered_ranks.len(),
            2,
        );

        for vis_idx in visible {
            let rank_pos = self.filtered_ranks[vis_idx];
            let Some(entry) = self.top_indices.get(rank_pos).and_then(|&i| entries.get(i)) else {
                continue;
            };
            let card = Rect::new(
                list_vp.x,
                list_vp.y + (vis_idx as f32) * ROW_STRIDE - self.scroll.scroll_y,
                card_w,
                ROW_H,
            );
            let row_hovered = self.hovered_row == Some(vis_idx);
            LumeCard::paint(painter, card, mode, palette, CardLevel::Inner, row_hovered);

            let btns = Self::row_button_rects(card, entry.is_protected);

            // Rank & File/Folder badge
            let badge_size = 34.0;
            let badge_rect = Rect::new(
                card.x + 12.0,
                card.center_y() - badge_size * 0.5,
                badge_size,
                badge_size,
            );
            let tier_color = rank_tier_color(rank_pos, is_light);
            let badge_bg = if is_light {
                tier_color.with_alpha(0.11)
            } else {
                tier_color.with_alpha(0.14)
            };
            painter.fill_rounded_rect(badge_rect, 9.0, badge_bg);
            painter.stroke_rounded_rect(badge_rect, 9.0, tier_color.with_alpha(0.28), 1.0);

            let badge_glyph = if entry.is_dir { "📁" } else { "📄" };
            painter.draw_text(
                badge_glyph,
                Rect::new(badge_rect.x, badge_rect.y + 1.0, badge_rect.w, 20.0),
                TextStyle::new(12.0)
                    .with_align(TextAlign::Center)
                    .with_valign(VerticalAlign::Center)
                    .with_ellipsis(false),
                palette.fg_primary,
            );
            painter.draw_text(
                &format!("#{}", rank_pos + 1),
                Rect::new(badge_rect.x, badge_rect.y + 18.0, badge_rect.w, 14.0),
                TextStyle::new(9.0)
                    .with_weight(FontWeight::SemiBold)
                    .with_align(TextAlign::Center)
                    .with_valign(VerticalAlign::Center)
                    .with_ellipsis(false),
                tier_color,
            );

            // Middle content column
            let body_x = badge_rect.right() + 12.0;
            let body_w = (btns.content_right - body_x).max(80.0);

            // Row top: Name (left) + Size (right)
            let size_text = if entry.size_approx {
                format!("{}+", format_bytes(entry.size_bytes))
            } else {
                format_bytes(entry.size_bytes)
            };
            let size_w = 88.0_f32.min(body_w * 0.4);
            let name_rect = Rect::new(body_x, card.y + 9.0, (body_w - size_w - 8.0).max(40.0), 20.0);
            let size_rect = Rect::new(body_x + body_w - size_w, card.y + 9.0, size_w, 20.0);

            painter.draw_text(
                &entry.name,
                name_rect,
                TextStyle::new(13.0)
                    .with_weight(FontWeight::SemiBold)
                    .with_align(TextAlign::Leading)
                    .with_valign(VerticalAlign::Center),
                palette.fg_primary,
            );
            painter.draw_text(
                &size_text,
                size_rect,
                TextStyle::new(12.5)
                    .with_weight(FontWeight::SemiBold)
                    .with_align(TextAlign::Trailing)
                    .with_valign(VerticalAlign::Center),
                tier_color,
            );

            // Stepped proportion bar (rank 1-3 soft rose, 4-8 soft amber, 9+ cool silver-white)
            let bar_y = card.y + 34.0;
            let bar_h = 6.0;
            let bar_track = Rect::new(body_x, bar_y, body_w, bar_h);
            let track_bg = if is_light {
                Color::from_rgb(0xE5, 0xE7, 0xEE)
            } else {
                Color::WHITE.with_alpha(0.08)
            };
            painter.fill_rounded_rect(bar_track, bar_h * 0.5, track_bg);

            if entry.size_bytes > 0 {
                let rel_ratio = (entry.size_bytes as f64 / max_bytes as f64) as f32;
                let fill_w = (body_w * rel_ratio.clamp(0.025, 1.0)).max(6.0).min(body_w);
                painter.fill_rounded_rect(
                    Rect::new(body_x, bar_y, fill_w, bar_h),
                    bar_h * 0.5,
                    tier_color,
                );
            }

            // Meta line: 占比 X% · 文件数/扩展名 · 距上次修改 N 天
            let share_pct = (entry.size_bytes as f64 / total_denom) * 100.0;
            let kind_desc = if entry.is_dir {
                format!("文件夹 · {} 个文件", entry.file_count)
            } else if entry.extension.is_empty() {
                "文件".to_string()
            } else {
                format!("{} 文件", entry.extension.to_ascii_uppercase())
            };
            let protected_tag = if entry.is_protected { " · 受保护" } else { "" };
            let meta = format!(
                "占比 {:.1}% · {} · 距上次修改 {} 天{}",
                share_pct, kind_desc, entry.days_since_modified, protected_tag
            );
            let meta_rect = Rect::new(body_x, card.y + 45.0, body_w, 18.0);
            painter.draw_text(
                &meta,
                meta_rect,
                TextStyle::new(11.0)
                    .with_weight(FontWeight::Regular)
                    .with_align(TextAlign::Leading)
                    .with_valign(VerticalAlign::Center),
                palette.fg_muted,
            );

            // Right action buttons
            let open_state = ButtonState {
                hovered: self.hovered_btn
                    == Some(RowBtnTarget {
                        vis_idx,
                        kind: RowBtnKind::Open,
                    }),
                pressed: self.pressed_btn
                    == Some(RowBtnTarget {
                        vis_idx,
                        kind: RowBtnKind::Open,
                    }),
                disabled: false,
            };
            LumeButton::paint_with_font(
                painter,
                btns.open,
                "打开",
                ButtonVariant::Secondary,
                false,
                open_state,
                palette,
                11.5,
            );

            let reveal_state = ButtonState {
                hovered: self.hovered_btn
                    == Some(RowBtnTarget {
                        vis_idx,
                        kind: RowBtnKind::Reveal,
                    }),
                pressed: self.pressed_btn
                    == Some(RowBtnTarget {
                        vis_idx,
                        kind: RowBtnKind::Reveal,
                    }),
                disabled: false,
            };
            LumeButton::paint_with_font(
                painter,
                btns.reveal,
                "定位",
                ButtonVariant::Secondary,
                false,
                reveal_state,
                palette,
                11.5,
            );

            if let Some(rec_rect) = btns.recycle {
                let rec_state = ButtonState {
                    hovered: self.hovered_btn
                        == Some(RowBtnTarget {
                            vis_idx,
                            kind: RowBtnKind::Recycle,
                        }),
                    pressed: self.pressed_btn
                        == Some(RowBtnTarget {
                            vis_idx,
                            kind: RowBtnKind::Recycle,
                        }),
                    disabled: false,
                };
                LumeButton::paint_with_font(
                    painter,
                    rec_rect,
                    "回收站",
                    ButtonVariant::Danger,
                    false,
                    rec_state,
                    palette,
                    11.5,
                );
            }
        }

        self.scroll.paint_scrollbar(painter, list_vp, palette);
        painter.pop_clip();
    }
}

/// Stepped Monochrome-aligned tier palette:
/// - Rank 1–3 (`0..3`): soft rose
/// - Rank 4–8 (`3..8`): soft amber
/// - Rank 9+ (`8..`): cool silver-white (charcoal-silver in light mode)
pub fn rank_tier_color(rank_idx: usize, is_light: bool) -> Color {
    if rank_idx < 3 {
        if is_light {
            Color::from_rgb(0xC2, 0x4E, 0x62)
        } else {
            Color::from_rgb(0xDF, 0x83, 0x93)
        }
    } else if rank_idx < 8 {
        if is_light {
            Color::from_rgb(0xB3, 0x7A, 0x2B)
        } else {
            Color::from_rgb(0xD9, 0xAD, 0x6A)
        }
    } else if is_light {
        Color::from_rgb(0x52, 0x5A, 0x68)
    } else {
        Color::from_rgb(0xC9, 0xD1, 0xDD)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_entry(idx: usize, size_bytes: u64, is_dir: bool, is_protected: bool) -> DesktopEntry {
        DesktopEntry {
            name: format!("Item_{idx:02}.dat"),
            full_path: format!(r"C:\Users\Demo\Desktop\Item_{idx:02}.dat"),
            is_dir,
            extension: if is_dir {
                String::new()
            } else {
                ".dat".to_string()
            },
            size_bytes,
            size_approx: is_dir,
            file_count: if is_dir { 12 } else { 1 },
            days_since_modified: (idx % 30) as i32,
            zone_id: "tools".to_string(),
            is_loose_file: !is_dir,
            is_protected,
        }
    }

    #[test]
    fn storage_view_ranks_top_35_descending_and_filters_by_search() {
        let mut entries = Vec::new();
        for i in 0..50 {
            // Deliberately unsorted sizes
            let sz = ((i * 37) % 50 + 1) as u64 * 1024 * 1024;
            entries.push(sample_entry(i, sz, i % 5 == 0, i == 0));
        }

        let mut view = StorageView::new();
        view.rebuild(&entries);

        assert_eq!(view.top_indices.len(), STORAGE_TOP_LIMIT);
        assert_eq!(view.filtered_ranks.len(), STORAGE_TOP_LIMIT);
        assert_eq!(view.total_item_count, 50);

        // Strictly non-increasing by size_bytes
        for w in view.top_indices.windows(2) {
            assert!(entries[w[0]].size_bytes >= entries[w[1]].size_bytes);
        }

        // Top item must have the maximum size (50 MB)
        assert_eq!(entries[view.top_indices[0]].size_bytes, 50 * 1024 * 1024);

        // Search filtering matches specific item name
        let top_name = entries[view.top_indices[0]].name.clone();
        view.set_search_query(&top_name, &entries);
        assert_eq!(view.filtered_ranks.len(), 1);
        assert_eq!(view.filtered_ranks[0], 0);

        // Clearing search restores all 35 ranked rows
        view.set_search_query("", &entries);
        assert_eq!(view.filtered_ranks.len(), STORAGE_TOP_LIMIT);
    }

    #[test]
    fn rank_tier_colors_follow_three_stepped_tiers() {
        let rose = rank_tier_color(0, false);
        let amber = rank_tier_color(3, false);
        let silver = rank_tier_color(8, false);
        assert_eq!(rose, rank_tier_color(2, false));
        assert_eq!(amber, rank_tier_color(7, false));
        assert_eq!(silver, rank_tier_color(34, false));
        assert_ne!(rose, amber);
        assert_ne!(amber, silver);
    }
}
