//! Right Scrollable Selected Zone Property Inspector of [`ZonesView`].
//!
//! Renders & handles (inside a clipped whole-column `ScrollView`):
//! - Parameter header + restrained Obsidian `删除区域` danger action
//! - Chinese IMM32-ready zone rename input (`TextInputState`)
//! - `自动尺寸` capsule switch (`LumeSwitch`)
//! - `2×2` grid steppers (`宽`, `高`, `起始列`, `起始行`, `≥26px` buttons)
//! - Per-box icon size slider (`22..52px`) + 4 quick presets (`跟随`, `小 28`, `中 36`, `大 44`)
//! - Title bar 3-mode selector (`跟随`, `显示`, `隐藏`)
//! - Live capacity summary line
//! - Virtualized, searchable member list with unclipped cross-zone migration dropdown
//!   (`ManualZoneOverrides`) and double-click `open_path`.

use crate::config_store::{ConfigStore, ZoneModel, normalize_bento_header_mode};
use crate::desktop_scan::{DesktopEntry, open_path};
use crate::layout::Rect;
use crate::renderer::{FontWeight, FramePainter, TextAlign, TextStyle, VerticalAlign};
use crate::theme::{Color, ThemePalette};
use crate::widgets::{
    ButtonState, ButtonVariant, CardLevel, DropdownEvent, LumeButton, LumeCard, LumeSwitch,
    ToastKind,
};

use super::{
    InspectorBtn, MemberRowHit, StepperField, ZonesAction, ZonesCursor, ZonesView,
    apply_inspector_stepper, infer_theme_mode,
};

const PAD_X: f32 = 12.0;
const MEMBER_ROW_H: f32 = 34.0;
const EMPTY_MEMBERS_H: f32 = 48.0;
const PARAMS_FIXED_H: f32 = 442.0;
const BOTTOM_PAD: f32 = 10.0;
const ICON_PRESETS: [(i32, &str); 4] = [(0, "跟随"), (28, "小 28"), (36, "中 36"), (44, "大 44")];
const HEADER_MODES: [(u8, &str, &str); 3] = [
    (0, "inherit", "跟随"),
    (1, "show", "显示"),
    (2, "hide", "隐藏"),
];

impl ZonesView {
    // -----------------------------------------------------------------------
    // Painting: Right Scrollable Inspector
    // -----------------------------------------------------------------------

    pub(crate) fn paint_inspector_panel(
        &mut self,
        painter: &mut FramePainter<'_>,
        panel: Rect,
        palette: &ThemePalette,
        _store: &ConfigStore,
        entries: &[DesktopEntry],
    ) {
        self.inspector_btn_rects.clear();
        self.visible_members.clear();

        let mode = infer_theme_mode(palette);
        LumeCard::paint(painter, panel, mode, palette, CardLevel::Outer, false);

        let vp = panel.inset(2.0, 4.0);
        self.inspector_viewport = vp;
        if vp.w < 60.0 || vp.h < 60.0 {
            self.name_input_rect = Rect::ZERO;
            self.auto_size_rect = Rect::ZERO;
            self.icon_slider_rect = Rect::ZERO;
            self.inspector_scroll.set_bounds(0.0, 0.0);
            return;
        }

        let Some(zone) = self.selected_zone().cloned() else {
            self.name_input_rect = Rect::ZERO;
            self.auto_size_rect = Rect::ZERO;
            self.icon_slider_rect = Rect::ZERO;
            self.inspector_scroll.set_bounds(vp.h, 0.0);
            painter.push_clip(vp);
            let st = TextStyle::new(12.5).with_align(TextAlign::Center);
            painter.draw_text("请先在左侧画布选择一个分区", vp.inset(PAD_X, 8.0), st, palette.fg_muted);
            painter.pop_clip();
            return;
        };

        let all_members: Vec<usize> = entries
            .iter()
            .enumerate()
            .filter(|(_, e)| e.zone_id.eq_ignore_ascii_case(&zone.id))
            .map(|(idx, _)| idx)
            .collect();
        let q = self.search_query.to_ascii_lowercase();
        let filtered: Vec<usize> = all_members
            .iter()
            .copied()
            .filter(|&idx| {
                if q.is_empty() {
                    return true;
                }
                let e = &entries[idx];
                e.name.to_ascii_lowercase().contains(&q)
                    || e.extension.to_ascii_lowercase().contains(&q)
            })
            .collect();

        let members_h = if filtered.is_empty() {
            EMPTY_MEMBERS_H
        } else {
            (filtered.len() as f32) * MEMBER_ROW_H
        };
        let estimated_total_h = PARAMS_FIXED_H + members_h + BOTTOM_PAD;
        self.inspector_scroll.set_bounds(vp.h, estimated_total_h);

        let scroll_pad = if self.inspector_scroll.is_scrollable() {
            10.0
        } else {
            0.0
        };
        let content_x = panel.x + PAD_X;
        let content_w = (panel.w - PAD_X * 2.0 - scroll_pad).max(100.0);
        let content_right = content_x + content_w;

        painter.push_clip(vp);

        let start_y = vp.y + 8.0 - self.inspector_scroll.scroll_y;
        let mut y = start_y;

        // 1. Header + Delete Zone (Danger)
        let del_w = 72.0;
        let del_rect = Rect::new(content_right - del_w, y, del_w, 26.0);
        let is_system = zone.id.eq_ignore_ascii_case("system");
        LumeButton::paint_with_font(
            painter,
            del_rect,
            "删除区域",
            ButtonVariant::Danger,
            false,
            ButtonState {
                hovered: self.hovered_inspector == Some(InspectorBtn::DeleteZone),
                pressed: false,
                disabled: is_system,
            },
            palette,
            11.0,
        );
        self.inspector_btn_rects.push((InspectorBtn::DeleteZone, del_rect));

        let head_rect = Rect::new(content_x, y, (content_w - del_w - 8.0).max(0.0), 26.0);
        let head_style = TextStyle::new(13.5)
            .with_weight(FontWeight::SemiBold)
            .with_align(TextAlign::Leading);
        painter.draw_text("分区参数", head_rect, head_style, palette.fg_primary);
        y += 34.0;

        // 2. Zone Name Chinese IME Input
        painter.draw_text(
            "分区名称",
            Rect::new(content_x, y, content_w, 16.0),
            TextStyle::new(11.0).with_weight(FontWeight::Medium),
            palette.fg_secondary,
        );
        y += 20.0;
        self.name_input_rect = Rect::new(content_x, y, content_w, 30.0);
        self.name_input
            .paint(painter, self.name_input_rect, palette, 12.5, self.name_hovered);
        y += 40.0;

        // 3. Auto-Size Capsule Switch
        let sw_x = content_right - LumeSwitch::WIDTH;
        let sw_y = y + 3.0;
        self.auto_size_rect = self
            .auto_size_switch
            .paint(painter, sw_x, sw_y, palette, self.auto_size_hovered);
        painter.draw_text(
            "自动尺寸（随图标自适应）",
            Rect::new(content_x, y, (sw_x - content_x - 8.0).max(0.0), 26.0),
            TextStyle::new(11.5)
                .with_weight(FontWeight::Medium)
                .with_ellipsis(true),
            palette.fg_primary,
        );
        y += 32.0;

        // 4. 2x2 Grid Steppers (Cols, Rows, StartCol, StartRow)
        y = self.paint_steppers_2x2(painter, content_x, y, content_w, &zone, palette);
        y += 10.0;

        // 5. Per-Box Icon Size Slider + 4 Quick Presets
        let icon_label = if zone.bento_icon_size <= 0 {
            "跟随全局".to_string()
        } else {
            format!("{}px", zone.bento_icon_size)
        };
        painter.draw_text(
            "单盒图标大小",
            Rect::new(content_x, y, content_w * 0.6, 16.0),
            TextStyle::new(11.0).with_weight(FontWeight::Medium),
            palette.fg_secondary,
        );
        painter.draw_text(
            &icon_label,
            Rect::new(content_x + content_w * 0.5, y, content_w * 0.5, 16.0),
            TextStyle::new(11.0)
                .with_weight(FontWeight::SemiBold)
                .with_align(TextAlign::Trailing),
            palette.fg_primary,
        );
        y += 20.0;

        self.icon_slider_rect = Rect::new(content_x, y, content_w, 20.0);
        self.icon_slider.paint(painter, self.icon_slider_rect, palette);
        y += 24.0;

        let preset_gap = if content_w < 210.0 { 4.0 } else { 6.0 };
        let preset_w = (content_w - preset_gap * 3.0) / 4.0;
        for (i, &(sz, lbl)) in ICON_PRESETS.iter().enumerate() {
            let pr = Rect::new(content_x + (i as f32) * (preset_w + preset_gap), y, preset_w, 24.0);
            let active = zone.bento_icon_size == sz;
            let btn = InspectorBtn::IconPreset(sz);
            LumeButton::paint_with_font(
                painter,
                pr,
                lbl,
                if active { ButtonVariant::Primary } else { ButtonVariant::Secondary },
                false,
                ButtonState {
                    hovered: self.hovered_inspector == Some(btn),
                    ..Default::default()
                },
                palette,
                10.5,
            );
            self.inspector_btn_rects.push((btn, pr));
        }
        y += 34.0;

        // 6. Title Bar 3-Mode Selector
        painter.draw_text(
            "标题栏显示",
            Rect::new(content_x, y, content_w, 16.0),
            TextStyle::new(11.0).with_weight(FontWeight::Medium),
            palette.fg_secondary,
        );
        y += 20.0;
        let cur_mode = normalize_bento_header_mode(&zone.bento_header_mode);
        let seg_gap = 6.0;
        let seg_w = (content_w - seg_gap * 2.0) / 3.0;
        for (i, &(code, key, lbl)) in HEADER_MODES.iter().enumerate() {
            let sr = Rect::new(content_x + (i as f32) * (seg_w + seg_gap), y, seg_w, 26.0);
            let active = cur_mode == key;
            let btn = InspectorBtn::HeaderMode(code);
            LumeButton::paint_with_font(
                painter,
                sr,
                lbl,
                if active { ButtonVariant::Primary } else { ButtonVariant::Secondary },
                false,
                ButtonState {
                    hovered: self.hovered_inspector == Some(btn),
                    ..Default::default()
                },
                palette,
                11.0,
            );
            self.inspector_btn_rects.push((btn, sr));
        }
        y += 36.0;

        // 7. Capacity Summary Pill
        let cap = (zone.cols.max(1) * zone.rows.max(1)) as usize;
        let over_cap = !zone.auto_size && all_members.len() > cap;
        let cap_text = if zone.auto_size {
            format!("成员 {} 项 · 自动容量（基准 {} 格）", all_members.len(), cap)
        } else {
            format!("成员 {} 项 · 网格容量 {} 格", all_members.len(), cap)
        };
        let cap_rect = Rect::new(content_x, y, content_w, 24.0);
        painter.fill_rounded_rect(cap_rect, 7.0, palette.inner_card_bg);
        painter.stroke_rounded_rect(cap_rect, 7.0, palette.card_rim.with_alpha(0.65), 1.0);
        let cap_col = if over_cap {
            Color::from_rgb(0xF5, 0x9E, 0x0B)
        } else {
            palette.fg_secondary
        };
        painter.draw_text(
            &cap_text,
            cap_rect.inset(8.0, 0.0),
            TextStyle::new(10.5)
                .with_weight(FontWeight::Medium)
                .with_ellipsis(true),
            cap_col,
        );
        y += 32.0;

        // 8. Divider + Member List Header
        painter.draw_line(content_x, y, content_right, y, palette.divider, 1.0);
        y += 8.0;

        let list_title = if q.is_empty() {
            format!("分区成员 ({}) · 双击打开", filtered.len())
        } else {
            format!("筛选成员 ({}) · \"{}\"", filtered.len(), self.search_query)
        };
        painter.draw_text(
            &list_title,
            Rect::new(content_x, y, content_w, 16.0),
            TextStyle::new(10.5)
                .with_weight(FontWeight::Medium)
                .with_ellipsis(true),
            palette.fg_muted,
        );
        y += 22.0;

        // 9. Virtualized Member Rows inside Unified Inspector ScrollView
        let members_top_y = y;
        if filtered.is_empty() {
            let empty_msg = if q.is_empty() {
                "此分区暂无桌面项目"
            } else {
                "无匹配成员"
            };
            let empty_r = Rect::new(content_x, members_top_y, content_w, EMPTY_MEMBERS_H);
            painter.fill_rounded_rect(empty_r, 8.0, palette.inner_card_bg.with_alpha(0.55));
            painter.draw_text(
                empty_msg,
                empty_r,
                TextStyle::new(11.5).with_align(TextAlign::Center),
                palette.fg_muted,
            );
            y += EMPTY_MEMBERS_H;
        } else {
            let list_scroll = (vp.y - members_top_y).max(0.0);
            let visible_h = (vp.bottom() - members_top_y.max(vp.y)).max(0.0);
            if visible_h > 0.0 {
                let first = (list_scroll / MEMBER_ROW_H).floor() as usize;
                let last = (((list_scroll + visible_h) / MEMBER_ROW_H).ceil() as usize)
                    .saturating_add(1)
                    .min(filtered.len());
                let start_i = first.saturating_sub(1).min(filtered.len());

                let move_w = 56.0;
                for vis_i in start_i..last {
                    let entry_idx = filtered[vis_i];
                    let entry = &entries[entry_idx];
                    let row_y = members_top_y + (vis_i as f32) * MEMBER_ROW_H;
                    let card = Rect::new(content_x, row_y + 2.0, content_w, MEMBER_ROW_H - 4.0);
                    if card.bottom() < vp.y || card.y > vp.bottom() {
                        continue;
                    }
                    let row_hov = self.hovered_member_row == Some(entry_idx);
                    let bg = if row_hov {
                        palette.control_hover_bg.with_alpha(0.82)
                    } else {
                        palette.inner_card_bg.with_alpha(0.76)
                    };
                    let rim = if row_hov {
                        palette.card_rim.lerp(palette.accent, 0.35)
                    } else {
                        palette.card_rim.with_alpha(0.55)
                    };
                    painter.fill_rounded_rect(card, 7.0, bg);
                    painter.stroke_rounded_rect(card, 7.0, rim, 0.85);

                    // Kind indicator dot
                    let dot_col = if entry.is_dir {
                        Color::from_rgb(0xE5, 0xB8, 0x69)
                    } else {
                        palette.fg_muted
                    };
                    painter.fill_circle(card.x + 10.0, card.center_y(), 3.0, dot_col);

                    // Migration dropdown trigger button on right
                    let move_r = Rect::new(
                        card.right() - move_w - 4.0,
                        card.y + 3.0,
                        move_w,
                        (card.h - 6.0).max(18.0),
                    );
                    let move_hov = self.hovered_member_move == Some(entry_idx);
                    LumeButton::paint_with_font(
                        painter,
                        move_r,
                        "迁移 ▾",
                        ButtonVariant::Secondary,
                        false,
                        ButtonState {
                            hovered: move_hov,
                            ..Default::default()
                        },
                        palette,
                        10.5,
                    );

                    // Entry name
                    let name_r = Rect::new(
                        card.x + 20.0,
                        card.y,
                        (move_r.x - card.x - 26.0).max(10.0),
                        card.h,
                    );
                    let name_style = TextStyle::new(11.5)
                        .with_weight(FontWeight::Regular)
                        .with_align(TextAlign::Leading)
                        .with_valign(VerticalAlign::Center)
                        .with_ellipsis(true);
                    painter.draw_text(&entry.name, name_r, name_style, palette.fg_primary);

                    self.visible_members.push(MemberRowHit {
                        entry_index: entry_idx,
                        row_rect: card,
                        move_btn_rect: move_r,
                    });
                }
            }
            y += (filtered.len() as f32) * MEMBER_ROW_H;
        }

        painter.pop_clip();

        let actual_content_h = (y - start_y) + 8.0 + BOTTOM_PAD;
        self.inspector_scroll.set_bounds(vp.h, actual_content_h);
        self.inspector_scroll.paint_scrollbar(painter, vp, palette);
    }

    fn paint_steppers_2x2(
        &mut self,
        painter: &mut FramePainter<'_>,
        x: f32,
        y: f32,
        w: f32,
        zone: &ZoneModel,
        palette: &ThemePalette,
    ) -> f32 {
        let gap = 8.0;
        let row_gap = 6.0;
        let cell_w = (w - gap) * 0.5;
        let cell_h = 48.0;
        let items = [
            (0, 0, "宽 (列)", StepperField::Cols, zone.cols),
            (1, 0, "高 (行)", StepperField::Rows, zone.rows),
            (0, 1, "起始列", StepperField::StartCol, zone.start_col),
            (1, 1, "起始行", StepperField::StartRow, zone.start_row),
        ];

        let bw = if cell_w >= 110.0 { 28.0 } else { 26.0 };
        let bh = 22.0;

        for (cx, cy, label, field, val) in items {
            let rx = x + (cx as f32) * (cell_w + gap);
            let ry = y + (cy as f32) * (cell_h + row_gap);
            let box_r = Rect::new(rx, ry, cell_w, cell_h);
            painter.fill_rounded_rect(box_r, 8.0, palette.inner_card_bg);
            painter.stroke_rounded_rect(box_r, 8.0, palette.card_rim, 1.0);

            painter.draw_text(
                label,
                Rect::new(rx + 6.0, ry + 3.0, (cell_w - 12.0).max(0.0), 15.0),
                TextStyle::new(10.0).with_align(TextAlign::Center),
                palette.fg_muted,
            );

            let by = ry + 21.0;
            let inset_x = 4.0;
            let minus_r = Rect::new(rx + inset_x, by, bw, bh);
            let plus_r = Rect::new(rx + cell_w - bw - inset_x, by, bw, bh);
            let val_r = Rect::new(
                minus_r.right() + 2.0,
                by,
                (plus_r.x - minus_r.right() - 4.0).max(16.0),
                bh,
            );

            let minus_btn = InspectorBtn::Stepper(field, -1);
            let plus_btn = InspectorBtn::Stepper(field, 1);
            LumeButton::paint_with_font(
                painter,
                minus_r,
                "−",
                ButtonVariant::Secondary,
                false,
                ButtonState { hovered: self.hovered_inspector == Some(minus_btn), ..Default::default() },
                palette,
                12.0,
            );
            LumeButton::paint_with_font(
                painter,
                plus_r,
                "+",
                ButtonVariant::Secondary,
                false,
                ButtonState { hovered: self.hovered_inspector == Some(plus_btn), ..Default::default() },
                palette,
                12.0,
            );
            painter.draw_text(
                &format!("{val}"),
                val_r,
                TextStyle::new(12.5)
                    .with_weight(FontWeight::SemiBold)
                    .with_align(TextAlign::Center),
                palette.fg_primary,
            );
            self.inspector_btn_rects.push((minus_btn, minus_r));
            self.inspector_btn_rects.push((plus_btn, plus_r));
        }

        y + cell_h * 2.0 + row_gap
    }

    // -----------------------------------------------------------------------
    // Pointer Interaction: Right 290px Inspector
    // -----------------------------------------------------------------------

    pub(crate) fn handle_member_dropdown_down(
        &mut self,
        x: f32,
        y: f32,
        store: &mut ConfigStore,
    ) -> ZonesAction {
        match self
            .member_move_dropdown
            .on_pointer_down(self.last_bounds, x, y)
        {
            DropdownEvent::Selected(idx) => {
                let target_id = self.member_move_zone_ids.get(idx).cloned();
                let entry_path = self.member_move_entry_path.take();
                if let (Some(path), Some(zid)) = (entry_path, target_id) {
                    store.set_manual_zone_override(&path, &zid);
                    let _ = store.save_atomic();
                    return ZonesAction::ConfigSavedSyncZones;
                }
                ZonesAction::None
            }
            DropdownEvent::Closed => {
                self.member_move_entry_path = None;
                ZonesAction::None
            }
            _ => ZonesAction::None,
        }
    }

    pub(crate) fn on_inspector_pointer_move(
        &mut self,
        x: f32,
        y: f32,
        _store: &mut ConfigStore,
    ) -> (ZonesCursor, ZonesAction) {
        if self.name_input.dragging_select {
            self.name_input
                .on_pointer_move(None, self.name_input_rect, 12.5, x, y);
            return (ZonesCursor::IBeam, ZonesAction::None);
        }
        if self.icon_slider.dragging {
            self.icon_slider.on_pointer_move(self.icon_slider_rect, x, y);
            return (ZonesCursor::Hand, ZonesAction::None);
        }
        if self.inspector_scroll.dragging_thumb {
            self.inspector_scroll
                .on_pointer_move(self.inspector_viewport, x, y);
            return (ZonesCursor::Hand, ZonesAction::None);
        }

        self.inspector_scroll
            .on_pointer_move(self.inspector_viewport, x, y);
        if self.inspector_scroll.scrollbar_hovered {
            self.name_hovered = false;
            self.auto_size_hovered = false;
            self.hovered_inspector = None;
            self.hovered_member_row = None;
            self.hovered_member_move = None;
            self.icon_slider.hovered = false;
            return (ZonesCursor::Hand, ZonesAction::None);
        }

        let in_vp = self.inspector_viewport.contains(x, y);
        self.name_hovered = in_vp && self.name_input_rect.contains(x, y);
        self.auto_size_hovered = in_vp && self.auto_size_rect.contains(x, y);
        if in_vp {
            self.icon_slider.on_pointer_move(self.icon_slider_rect, x, y);
        } else {
            self.icon_slider.hovered = false;
        }

        self.hovered_inspector = if in_vp {
            self.inspector_btn_rects
                .iter()
                .find(|(_, r)| r.contains(x, y))
                .map(|(b, _)| *b)
        } else {
            None
        };

        self.hovered_member_row = None;
        self.hovered_member_move = None;
        if in_vp {
            for hit in &self.visible_members {
                if hit.row_rect.contains(x, y) {
                    self.hovered_member_row = Some(hit.entry_index);
                    if hit.move_btn_rect.contains(x, y) {
                        self.hovered_member_move = Some(hit.entry_index);
                    }
                    break;
                }
            }
        }

        if self.name_hovered {
            (ZonesCursor::IBeam, ZonesAction::None)
        } else if self.auto_size_hovered
            || self.icon_slider.hovered
            || self.hovered_inspector.is_some()
            || self.hovered_member_move.is_some()
            || self.inspector_scroll.scrollbar_hovered
        {
            (ZonesCursor::Hand, ZonesAction::None)
        } else {
            (ZonesCursor::Arrow, ZonesAction::None)
        }
    }

    pub(crate) fn on_inspector_pointer_down(
        &mut self,
        x: f32,
        y: f32,
        double_click: bool,
        store: &mut ConfigStore,
        entries: &[DesktopEntry],
    ) -> ZonesAction {
        if !self.inspector_viewport.contains(x, y) {
            return ZonesAction::None;
        }

        // 0. Inspector scrollbar drag takes priority over underlying rows/buttons
        if self
            .inspector_scroll
            .on_pointer_down(self.inspector_viewport, x, y)
        {
            return ZonesAction::None;
        }

        // 1. Zone Name Chinese IME Input
        if self.name_input_rect.contains(x, y) {
            self.name_input
                .on_pointer_down(None, self.name_input_rect, 12.5, x, y, false);
            return ZonesAction::None;
        }

        // 2. Auto-size switch
        if self.auto_size_rect.contains(x, y) {
            if let Some(mut z) = self.selected_zone().cloned() {
                z.auto_size = self.auto_size_switch.toggle();
                store.upsert_zone(&z);
                let _ = store.save_atomic();
                self.zones = store.zones();
                return ZonesAction::ConfigSavedSyncZones;
            }
            return ZonesAction::None;
        }

        // 3. Per-box icon size slider
        if self.icon_slider.on_pointer_down(self.icon_slider_rect, x, y) {
            return ZonesAction::None;
        }

        // 4. Inspector buttons (Delete, 2x2 Steppers, 4 Icon Presets, 3 Header Modes)
        if let Some((btn, _)) = self
            .inspector_btn_rects
            .iter()
            .find(|(_, r)| r.contains(x, y))
            .copied()
        {
            return self.exec_inspector_btn(btn, store);
        }

        // 5. Member list rows (migration dropdown trigger OR double-click open)
        let hit = self
            .visible_members
            .iter()
            .find(|h| h.row_rect.contains(x, y))
            .cloned();
        if let Some(h) = hit {
            if let Some(entry) = entries.get(h.entry_index) {
                if h.move_btn_rect.contains(x, y) {
                    self.open_member_migration_dropdown(entry, h.move_btn_rect);
                    return ZonesAction::None;
                }
                if double_click {
                    if open_path(&entry.full_path) {
                        return ZonesAction::SetStatus(format!("已打开：{}", entry.name));
                    }
                    return ZonesAction::ShowToast(
                        format!("无法打开：{}", entry.name),
                        ToastKind::Warning,
                    );
                }
            }
        }

        ZonesAction::None
    }

    fn open_member_migration_dropdown(&mut self, entry: &DesktopEntry, anchor: Rect) {
        let mut labels = Vec::with_capacity(self.zones.len());
        let mut ids = Vec::with_capacity(self.zones.len());
        let mut selected_idx = 0usize;
        for (i, z) in self.zones.iter().enumerate() {
            labels.push(z.name.clone());
            ids.push(z.id.clone());
            if z.id.eq_ignore_ascii_case(&entry.zone_id) {
                selected_idx = i;
            }
        }
        self.member_move_zone_ids = ids;
        self.member_move_entry_path = Some(entry.full_path.clone());
        self.member_move_dropdown.options = labels;
        self.member_move_dropdown.selected = selected_idx;
        self.member_move_dropdown.trigger_rect = anchor;
        self.member_move_dropdown.open = !self.member_move_dropdown.options.is_empty();
        self.member_move_dropdown.hovered_index = Some(selected_idx);
    }

    fn exec_inspector_btn(&mut self, btn: InspectorBtn, store: &mut ConfigStore) -> ZonesAction {
        let Some(mut zone) = self.selected_zone().cloned() else {
            return ZonesAction::None;
        };
        match btn {
            InspectorBtn::DeleteZone => {
                if zone.id.eq_ignore_ascii_case("system") {
                    return ZonesAction::ShowToast(
                        "系统原生分区不可删除".to_string(),
                        ToastKind::Warning,
                    );
                }
                if store.delete_zone(&zone.id) {
                    let _ = store.save_atomic();
                    self.selected_zone_id = None;
                    self.sync_from_store(store, None, &[]);
                    return ZonesAction::ConfigSavedSyncZones;
                }
                ZonesAction::None
            }
            InspectorBtn::Stepper(field, delta) => {
                if apply_inspector_stepper(&mut zone, field, delta) {
                    store.upsert_zone(&zone);
                    let _ = store.save_atomic();
                    self.zones = store.zones();
                    self.sync_inspector_widgets(store);
                    return ZonesAction::ConfigSavedSyncZones;
                }
                ZonesAction::None
            }
            InspectorBtn::IconPreset(sz) => {
                zone.bento_icon_size = sz;
                store.upsert_zone(&zone);
                let _ = store.save_atomic();
                self.zones = store.zones();
                self.sync_inspector_widgets(store);
                ZonesAction::ConfigSavedSyncZones
            }
            InspectorBtn::HeaderMode(code) => {
                if let Some(&(_, key, _)) = HEADER_MODES.iter().find(|&&(c, _, _)| c == code) {
                    zone.bento_header_mode = key.to_string();
                    store.upsert_zone(&zone);
                    let _ = store.save_atomic();
                    self.zones = store.zones();
                    return ZonesAction::ConfigSavedSyncZones;
                }
                ZonesAction::None
            }
        }
    }

    pub(crate) fn commit_inspector_icon_size(&mut self, store: &mut ConfigStore) -> ZonesAction {
        if let Some(mut zone) = self.selected_zone().cloned() {
            let next_sz = (self.icon_slider.value.round() as i32).clamp(22, 52);
            if zone.bento_icon_size != next_sz {
                zone.bento_icon_size = next_sz;
                store.upsert_zone(&zone);
                let _ = store.save_atomic();
                self.zones = store.zones();
                return ZonesAction::ConfigSavedSyncZones;
            }
        }
        ZonesAction::None
    }
}
