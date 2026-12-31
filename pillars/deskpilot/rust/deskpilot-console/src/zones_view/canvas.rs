//! Left `1*` workbench of [`ZonesView`]: top toolbar, 1:1 wallpaper mirror canvas with
//! draggable/8-way-resizable zones & floating desktop surfaces, outside context bar,
//! and bottom floating-bar quick adjuster.

use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct2D::ID2D1Bitmap1;

use crate::config_store::{ConfigStore, ZoneModel, normalize_bento_header_mode};
use crate::desktop_scan::DesktopEntry;
use crate::ipc_client;
use crate::layout::Rect;
use crate::renderer::{FontWeight, FramePainter, TextAlign, TextStyle};
use crate::theme::{Color, ThemePalette};
use crate::widgets::{
    ButtonState, ButtonVariant, CardLevel, DropdownEvent, LumeButton, LumeCard, ToastKind,
};

use super::{
    ActiveDrag, BORDER_STYLES, BUILTIN_WIDGETS, COLLISION_GAP_DIP, ContextBtn, DragKind,
    FloatingBarTarget, QuickBarBtn, ResizeEdge, SNAP_TOLERANCE_DIP, SnapGuide, ToolbarBtn,
    ZoneRectDip, ZonesAction, ZonesCursor, ZonesView, apply_resize_edge, compute_zone_rect_dip,
    find_snapshot_builtin_widget_rect, find_snapshot_system_rect, infer_theme_mode,
    resolve_drag_overlap, round_tenths, snap_rect_to_targets, snapshot_custom_widget_rects,
};

const TOOLBAR_H: f32 = 34.0;
const CONTEXT_BAR_H: f32 = 28.0;
const QUICK_BAR_H: f32 = 38.0;
const ROW_GAP: f32 = 6.0;
const HANDLE_HIT_R: f32 = 6.5;
const HANDLE_DRAW_HALF: f32 = 3.5;
const TILT_IPC_INTERVAL: Duration = Duration::from_millis(16);

impl ZonesView {
    // -----------------------------------------------------------------------
    // DIP <-> Canvas Stage Mapping
    // -----------------------------------------------------------------------

    #[inline]
    pub(crate) fn dip_to_stage(&self, r: ZoneRectDip) -> Rect {
        let s = self.canvas_stage_rect;
        if s.is_empty() || self.work_w <= 1.0 || self.work_h <= 1.0 {
            return Rect::ZERO;
        }
        let sx = s.w / (self.work_w as f32);
        let sy = s.h / (self.work_h as f32);
        Rect::new(
            s.x + (r.x as f32) * sx,
            s.y + (r.y as f32) * sy,
            ((r.w as f32) * sx).max(6.0),
            ((r.h as f32) * sy).max(6.0),
        )
    }

    #[inline]
    fn stage_delta_to_dip(&self, dx_px: f32, dy_px: f32) -> (f64, f64) {
        let s = self.canvas_stage_rect;
        if s.w <= 1.0 || s.h <= 1.0 {
            return (0.0, 0.0);
        }
        (
            (dx_px as f64) * (self.work_w / (s.w as f64)),
            (dy_px as f64) * (self.work_h / (s.h as f64)),
        )
    }

    fn handle_center(r: Rect, edge: ResizeEdge) -> (f32, f32) {
        match edge {
            ResizeEdge::NW => (r.x, r.y),
            ResizeEdge::N => (r.center_x(), r.y),
            ResizeEdge::NE => (r.right(), r.y),
            ResizeEdge::E => (r.right(), r.center_y()),
            ResizeEdge::SE => (r.right(), r.bottom()),
            ResizeEdge::S => (r.center_x(), r.bottom()),
            ResizeEdge::SW => (r.x, r.bottom()),
            ResizeEdge::W => (r.x, r.center_y()),
        }
    }

    fn hit_resize_handle(r: Rect, px: f32, py: f32) -> Option<ResizeEdge> {
        for edge in ResizeEdge::ALL {
            let (cx, cy) = Self::handle_center(r, edge);
            if (px - cx).abs() <= HANDLE_HIT_R && (py - cy).abs() <= HANDLE_HIT_R {
                return Some(edge);
            }
        }
        None
    }

    fn zone_rect_dip(&self, zone: &ZoneModel) -> ZoneRectDip {
        if let Some(drag) = &self.drag {
            match &drag.kind {
                DragKind::ZoneMove(id) | DragKind::ZoneResize(id, _)
                    if id.eq_ignore_ascii_case(&zone.id) =>
                {
                    return drag.current_rect;
                }
                _ => {}
            }
        }
        compute_zone_rect_dip(zone, self.work_w, self.work_h, self.snapshot.as_ref())
    }

    fn floating_rect_dip(&self, store: &ConfigStore, kind: &DragKind) -> Option<ZoneRectDip> {
        if let Some(drag) = &self.drag {
            if &drag.kind == kind {
                return Some(drag.current_rect);
            }
        }
        match kind {
            DragKind::Island => {
                if !store.get_bool(("DynamicIsland", "Enabled"), false) {
                    return None;
                }
                if let Some(snap) = self.snapshot.as_ref() {
                    if let Some(it) = find_snapshot_system_rect(
                        snap,
                        &["system:dynamic_island", "dynamic_island", "island"],
                        self.work_w,
                        self.work_h,
                    ) {
                        return Some(it);
                    }
                }
                let w = 236.0;
                let h = 38.0;
                let ox = store.get_f64(("DynamicIsland", "OffsetX"), 0.0);
                let oy = store.get_f64(("DynamicIsland", "OffsetY"), 0.0);
                Some(
                    ZoneRectDip::new((self.work_w - w) * 0.5 + ox, 10.0 + oy, w, h)
                        .clamp_in_work(self.work_w, self.work_h),
                )
            }
            DragKind::TopBar => {
                if !store.get_bool(("TopSystemBar", "Enabled"), true) {
                    return None;
                }
                if let Some(snap) = self.snapshot.as_ref() {
                    if let Some(it) = find_snapshot_system_rect(
                        snap,
                        &["system:top_capsule", "top_system_bar", "topbar"],
                        self.work_w,
                        self.work_h,
                    ) {
                        return Some(it);
                    }
                }
                let vertical = store
                    .get_str(("TopSystemBar", "Orientation"), "horizontal")
                    .eq_ignore_ascii_case("vertical");
                let sz = store.get_i32(("TopSystemBar", "IconSize"), 32).clamp(22, 64) as f64;
                let (w, h) = if vertical {
                    (sz + 18.0, (sz + 12.0) * 5.0)
                } else {
                    ((sz + 12.0) * 6.0, sz + 16.0)
                };
                let ox = store.get_f64(("TopSystemBar", "OffsetX"), 0.0);
                let oy = store.get_f64(("TopSystemBar", "OffsetY"), 0.0);
                let base_x = if vertical { 14.0 } else { (self.work_w - w) * 0.5 };
                let base_y = if vertical { (self.work_h - h) * 0.5 } else { 12.0 };
                Some(
                    ZoneRectDip::new(base_x + ox, base_y + oy, w, h)
                        .clamp_in_work(self.work_w, self.work_h),
                )
            }
            DragKind::Dock => {
                if !store.get_bool(("Dock", "Enabled"), false) {
                    return None;
                }
                if let Some(snap) = self.snapshot.as_ref() {
                    if let Some(it) = find_snapshot_system_rect(
                        snap,
                        &["system:floating_dock", "dock"],
                        self.work_w,
                        self.work_h,
                    ) {
                        return Some(it);
                    }
                }
                let vertical = store
                    .get_str(("Dock", "Orientation"), "horizontal")
                    .eq_ignore_ascii_case("vertical");
                let sz = store.get_i32(("Dock", "IconSize"), 40).clamp(22, 64) as f64;
                let (w, h) = if vertical {
                    (sz + 20.0, (sz + 12.0) * 6.0)
                } else {
                    ((sz + 12.0) * 7.5, sz + 20.0)
                };
                let ox = store.get_f64(("Dock", "OffsetX"), 0.0);
                let oy = store.get_f64(("Dock", "OffsetY"), 0.0);
                let base_x = if vertical { self.work_w - w - 14.0 } else { (self.work_w - w) * 0.5 };
                let base_y = if vertical { (self.work_h - h) * 0.5 } else { self.work_h - h - 12.0 };
                Some(
                    ZoneRectDip::new(base_x + ox, base_y + oy, w, h)
                        .clamp_in_work(self.work_w, self.work_h),
                )
            }
            DragKind::Widget(wid) => {
                let meta = BUILTIN_WIDGETS.iter().find(|m| m.id == wid)?;
                let en_key = format!("{}Enabled", meta.key_prefix);
                if !store.get_bool(("Widgets", en_key.as_str()), false) {
                    return None;
                }
                if let Some(snap) = self.snapshot.as_ref() {
                    if let Some(it) =
                        find_snapshot_builtin_widget_rect(snap, meta.id, self.work_w, self.work_h)
                    {
                        return Some(it);
                    }
                }
                let x_key = format!("{}X", meta.key_prefix);
                let y_key = format!("{}Y", meta.key_prefix);
                let x = store.get_f64(("Widgets", x_key.as_str()), meta.default_x);
                let y = store.get_f64(("Widgets", y_key.as_str()), meta.default_y);
                Some(
                    ZoneRectDip::new(x, y, meta.w, meta.h).clamp_in_work(self.work_w, self.work_h),
                )
            }
            _ => None,
        }
    }

    fn peer_obstacles(&self, exclude_zone_id: &str) -> Vec<ZoneRectDip> {
        self.zones
            .iter()
            .filter(|z| !z.id.eq_ignore_ascii_case(exclude_zone_id))
            .map(|z| self.zone_rect_dip(z))
            .collect()
    }

    // -----------------------------------------------------------------------
    // Painting: Left 1* Workbench
    // -----------------------------------------------------------------------

    pub(crate) fn paint_canvas_workbench(
        &mut self,
        painter: &mut FramePainter<'_>,
        area: Rect,
        palette: &ThemePalette,
        store: &ConfigStore,
        entries: &[DesktopEntry],
        wallpaper_bmp: Option<&ID2D1Bitmap1>,
    ) {
        let toolbar_rect = Rect::new(area.x, area.y, area.w, TOOLBAR_H);
        let quick_rect = Rect::new(area.x, area.bottom() - QUICK_BAR_H, area.w, QUICK_BAR_H);
        let context_rect = Rect::new(
            area.x,
            quick_rect.y - ROW_GAP - CONTEXT_BAR_H,
            area.w,
            CONTEXT_BAR_H,
        );
        let canvas_y = toolbar_rect.bottom() + ROW_GAP;
        let canvas_h = (context_rect.y - ROW_GAP - canvas_y).max(120.0);
        self.canvas_outer_rect = Rect::new(area.x, canvas_y, area.w, canvas_h);

        self.paint_toolbar(painter, toolbar_rect, palette, store);
        self.paint_mirror_canvas(painter, self.canvas_outer_rect, palette, store, entries, wallpaper_bmp);
        self.paint_context_bar(painter, context_rect, palette);
        self.paint_floating_quick_bar(painter, quick_rect, palette, store);
    }

    fn paint_toolbar(
        &mut self,
        painter: &mut FramePainter<'_>,
        rect: Rect,
        palette: &ThemePalette,
        store: &ConfigStore,
    ) {
        self.toolbar_btn_rects.clear();
        let drop_w = 108.0_f32.min(rect.w * 0.24);
        let drop_rect = Rect::new(rect.x, rect.y + 1.0, drop_w, rect.h - 2.0);
        self.style_dropdown.paint_trigger(painter, drop_rect, palette);

        // DIP resolution badge
        let badge_x = drop_rect.right() + 8.0;
        let res_label = if (self.dpi_x - 1.0).abs() > 0.04 {
            format!(
                "{:.0}×{:.0} DIP · {:.0}%",
                self.work_w,
                self.work_h,
                self.dpi_x * 100.0
            )
        } else {
            format!("{:.0}×{:.0} DIP", self.work_w, self.work_h)
        };
        let badge_w = 122.0_f32.min((rect.w - drop_w - 430.0).max(0.0));
        if badge_w >= 86.0 {
            let badge_rect = Rect::new(badge_x, rect.y + 4.0, badge_w, rect.h - 8.0);
            painter.fill_rounded_rect(badge_rect, 8.0, palette.control_bg.with_alpha(0.65));
            let st = TextStyle::new(11.0)
                .with_weight(FontWeight::Medium)
                .with_align(TextAlign::Center);
            painter.draw_text(&res_label, badge_rect, st, palette.fg_secondary);
        }

        // Right-aligned 6 monochrome toolbar buttons
        let frames_on = store.get_bool("ShowDesktopZoneFrames", true);
        let adapt_on = store.get_bool("AutoAdaptLayout", true);
        let specs: [(ToolbarBtn, &str, f32, ButtonVariant); 6] = [
            (ToolbarBtn::WingAuto, "双翼一键整理", 96.0, ButtonVariant::Primary),
            (
                ToolbarBtn::FramesToggle,
                if frames_on { "边框：开" } else { "边框：关" },
                70.0,
                if frames_on { ButtonVariant::PillAccent } else { ButtonVariant::Secondary },
            ),
            (
                ToolbarBtn::AutoAdapt,
                "自适应",
                58.0,
                if adapt_on { ButtonVariant::PillAccent } else { ButtonVariant::Secondary },
            ),
            (ToolbarBtn::AddZone, "+ 新增", 58.0, ButtonVariant::Secondary),
            (ToolbarBtn::ReloadWallpaper, "↻ 壁纸", 58.0, ButtonVariant::Secondary),
            (ToolbarBtn::ResetDefault, "重置", 48.0, ButtonVariant::Danger),
        ];

        let gap = 6.0;
        let total_w: f32 = specs.iter().map(|s| s.2).sum::<f32>() + gap * (specs.len() as f32 - 1.0);
        let scale = ((rect.right() - (drop_rect.right() + 8.0)) / total_w).clamp(0.72, 1.0);
        let mut cursor_x = rect.right();
        for (btn, label, base_w, variant) in specs.into_iter().rev() {
            let w = (base_w * scale).round();
            cursor_x -= w;
            let r = Rect::new(cursor_x, rect.y + 2.0, w, rect.h - 4.0);
            let st = ButtonState {
                hovered: self.hovered_toolbar == Some(btn),
                pressed: self.pressed_toolbar == Some(btn),
                disabled: false,
            };
            LumeButton::paint_with_font(painter, r, label, variant, false, st, palette, 11.5);
            self.toolbar_btn_rects.push((btn, r));
            cursor_x -= gap;
        }
    }

    fn paint_mirror_canvas(
        &mut self,
        painter: &mut FramePainter<'_>,
        outer: Rect,
        palette: &ThemePalette,
        store: &ConfigStore,
        entries: &[DesktopEntry],
        wallpaper_bmp: Option<&ID2D1Bitmap1>,
    ) {
        let mode = infer_theme_mode(palette);
        LumeCard::paint(painter, outer, mode, palette, CardLevel::Outer, false);

        let pad = 10.0;
        let avail = outer.inset(pad, pad);
        let aspect = (self.work_w / self.work_h.max(1.0)) as f32;
        let (stage_w, stage_h) = if avail.w / avail.h.max(1.0) > aspect {
            let h = avail.h;
            (h * aspect, h)
        } else {
            let w = avail.w;
            (w, w / aspect.max(0.1))
        };
        let stage = Rect::new(
            avail.x + (avail.w - stage_w) * 0.5,
            avail.y + (avail.h - stage_h) * 0.5,
            stage_w.max(20.0),
            stage_h.max(20.0),
        );
        self.canvas_stage_rect = stage;

        painter.push_rounded_clip(stage, 12.0);
        if let Some(bmp) = wallpaper_bmp {
            painter.draw_bitmap_cover(bmp, stage, 1.0);
            painter.fill_rect(stage, Color::BLACK.with_alpha(0.28));
        } else {
            let stops = if palette.is_light() {
                [
                    (0.0, Color::from_rgb(0xE8, 0xEC, 0xF3)),
                    (1.0, Color::from_rgb(0xD8, 0xDE, 0xEA)),
                ]
            } else {
                [
                    (0.0, Color::from_rgb(0x16, 0x19, 0x20)),
                    (1.0, Color::from_rgb(0x0E, 0x10, 0x14)),
                ]
            };
            painter.fill_rounded_rect_vgradient(stage, 0.0, &stops);
        }

        // Subtle 16x10 desktop grid guide lines
        let grid_col = if palette.is_light() {
            Color::BLACK.with_alpha(0.05)
        } else {
            Color::WHITE.with_alpha(0.045)
        };
        for c in 1..16 {
            let gx = stage.x + stage.w * (c as f32 / 16.0);
            painter.draw_line(gx, stage.y, gx, stage.bottom(), grid_col, 0.75);
        }
        for r in 1..10 {
            let gy = stage.y + stage.h * (r as f32 / 10.0);
            painter.draw_line(stage.x, gy, stage.right(), gy, grid_col, 0.75);
        }

        // Floating desktop elements (Island, TopBar, Dock or read-only Taskbar, 12 Widgets)
        self.paint_floating_surfaces(painter, stage, palette, store);

        // Cache live zone rects and draw unselected first, selected last
        self.live_zone_rects.clear();
        let border_skin = self.active_border_skin();
        let zones_snapshot = self.zones.clone();
        let mut selected_pair: Option<(ZoneModel, ZoneRectDip)> = None;
        for z in &zones_snapshot {
            let dip = self.zone_rect_dip(z);
            self.live_zone_rects.insert(z.id.clone(), dip);
            if self
                .selected_zone_id
                .as_deref()
                .is_some_and(|sel| sel.eq_ignore_ascii_case(&z.id))
            {
                selected_pair = Some((z.clone(), dip));
            } else {
                self.paint_zone_card(painter, z, dip, false, border_skin, palette, entries);
            }
        }
        if let Some((z, dip)) = selected_pair {
            self.paint_zone_card(painter, &z, dip, true, border_skin, palette, entries);
        }

        // Magnetic snap dashed guides
        self.paint_snap_guides(painter, stage);

        painter.pop_layer();
        painter.stroke_rounded_rect(stage, 12.0, palette.card_rim.with_alpha(0.55), 1.0);
    }

    fn paint_floating_surfaces(
        &self,
        painter: &mut FramePainter<'_>,
        stage: Rect,
        palette: &ThemePalette,
        store: &ConfigStore,
    ) {
        // 12 built-in widgets
        for meta in BUILTIN_WIDGETS {
            if let Some(dip) = self.floating_rect_dip(store, &DragKind::Widget(meta.id.to_string())) {
                let r = self.dip_to_stage(dip);
                let hovered = self.hovered_floating.as_deref() == Some(meta.id);
                let bg = Color::from_rgba(24, 27, 33, if hovered { 215 } else { 175 });
                let rim = Color::WHITE.with_alpha(if hovered { 0.45 } else { 0.20 });
                painter.fill_rounded_rect(r, 8.0, bg);
                painter.stroke_rounded_rect(r, 8.0, rim, 1.0);
                let st = TextStyle::new(9.5)
                    .with_weight(FontWeight::Medium)
                    .with_align(TextAlign::Center);
                painter.draw_text(meta.label, r.inset(3.0, 2.0), st, Color::from_rgb(0xE4, 0xE7, 0xEC));
            }
        }

        // Custom QuickJS widgets reported by host snapshot (preserved read-only mirror)
        if let Some(snap) = self.snapshot.as_ref() {
            for (label, dip) in snapshot_custom_widget_rects(snap, self.work_w, self.work_h) {
                let r = self.dip_to_stage(dip);
                painter.fill_rounded_rect(r, 8.0, Color::from_rgba(28, 32, 42, 165));
                painter.stroke_rounded_rect(r, 8.0, palette.accent.with_alpha(0.32), 1.0);
                let st = TextStyle::new(9.0)
                    .with_weight(FontWeight::Medium)
                    .with_align(TextAlign::Center)
                    .with_ellipsis(true);
                painter.draw_text(&label, r.inset(3.0, 2.0), st, Color::from_rgb(0xDC, 0xE4, 0xF2));
            }
        }

        // Dynamic Island
        if let Some(dip) = self.floating_rect_dip(store, &DragKind::Island) {
            let r = self.dip_to_stage(dip);
            let hovered = self.hovered_floating.as_deref() == Some("island");
            painter.fill_rounded_rect(r, r.h * 0.5, Color::from_rgba(12, 13, 16, 235));
            painter.stroke_rounded_rect(
                r,
                r.h * 0.5,
                Color::WHITE.with_alpha(if hovered { 0.55 } else { 0.22 }),
                1.0,
            );
            let st = TextStyle::new(8.5).with_align(TextAlign::Center);
            painter.draw_text("灵动岛", r, st, Color::from_rgb(0xD4, 0xD8, 0xE2));
        }

        // Top System Bar
        if let Some(dip) = self.floating_rect_dip(store, &DragKind::TopBar) {
            let r = self.dip_to_stage(dip);
            let hovered = self.hovered_floating.as_deref() == Some("topbar");
            let active = self.floating_target == FloatingBarTarget::TopBar;
            painter.fill_rounded_rect(r, r.h.min(r.w) * 0.45, Color::from_rgba(26, 29, 36, 210));
            painter.stroke_rounded_rect(
                r,
                r.h.min(r.w) * 0.45,
                Color::WHITE.with_alpha(if hovered || active { 0.65 } else { 0.24 }),
                if active { 1.25 } else { 1.0 },
            );
            let st = TextStyle::new(8.5)
                .with_weight(FontWeight::Medium)
                .with_align(TextAlign::Center);
            painter.draw_text("顶部条", r, st, Color::from_rgb(0xEE, 0xF0, 0xF4));
        }

        // Dock or read-only Windows taskbar
        if let Some(dip) = self.floating_rect_dip(store, &DragKind::Dock) {
            let r = self.dip_to_stage(dip);
            let hovered = self.hovered_floating.as_deref() == Some("dock");
            let active = self.floating_target == FloatingBarTarget::Dock;
            painter.fill_rounded_rect(r, r.h.min(r.w) * 0.45, Color::from_rgba(24, 27, 34, 215));
            painter.stroke_rounded_rect(
                r,
                r.h.min(r.w) * 0.45,
                Color::WHITE.with_alpha(if hovered || active { 0.65 } else { 0.24 }),
                if active { 1.25 } else { 1.0 },
            );
            let st = TextStyle::new(8.5)
                .with_weight(FontWeight::Medium)
                .with_align(TextAlign::Center);
            painter.draw_text("Dock", r, st, Color::from_rgb(0xEE, 0xF0, 0xF4));
        } else {
            // Read-only Windows Taskbar strip
            let tb_h = (stage.h * 0.044).clamp(12.0, 18.0);
            let tb = Rect::new(stage.x, stage.bottom() - tb_h, stage.w, tb_h);
            let tb_bg = if palette.is_light() {
                Color::from_rgba(240, 242, 246, 175)
            } else {
                Color::from_rgba(14, 16, 20, 185)
            };
            painter.fill_rect(tb, tb_bg);
            painter.draw_line(
                tb.x,
                tb.y,
                tb.right(),
                tb.y,
                Color::WHITE.with_alpha(0.12),
                0.75,
            );
            let st = TextStyle::new(8.0).with_align(TextAlign::Center);
            painter.draw_text("系统任务栏（只读）", tb, st, palette.fg_muted);
        }
    }

    fn paint_zone_card(
        &self,
        painter: &mut FramePainter<'_>,
        zone: &ZoneModel,
        dip: ZoneRectDip,
        selected: bool,
        border_skin: &str,
        palette: &ThemePalette,
        entries: &[DesktopEntry],
    ) {
        let r = self.dip_to_stage(dip);
        if r.w < 4.0 || r.h < 4.0 {
            return;
        }
        let hovered = self
            .hovered_zone_id
            .as_deref()
            .is_some_and(|id| id.eq_ignore_ascii_case(&zone.id));
        let is_dragging_this = self.drag.as_ref().is_some_and(|d| match &d.kind {
            DragKind::ZoneMove(id) | DragKind::ZoneResize(id, _) => {
                id.eq_ignore_ascii_case(&zone.id)
            }
            _ => false,
        });
        let collided = is_dragging_this && self.drag_collided;

        let is_light = palette.is_light();
        let mat = resolve_zone_material(border_skin, is_light, hovered, selected);
        let radius = mat.radius;

        // 1. Optical material body fill
        if let Some(stops) = mat.fill_gradient {
            painter.fill_rounded_rect_vgradient(r, radius, &stops);
        } else {
            painter.fill_rounded_rect(r, radius, mat.fill_solid);
        }

        // 2. Material optical top specular / prism highlight edge
        if let Some(sheen) = mat.top_sheen {
            painter.draw_top_specular_line(r, radius, sheen);
        }

        // 3. Base material border
        painter.stroke_rounded_rect(r, radius, mat.border_color, mat.border_width);

        // 4. Selection accent glow ring / collision warning overlay
        let active_ring_col = if collided {
            let warn = Color::from_rgb(0xF5, 0x9E, 0x0B);
            painter.stroke_rounded_rect(r.inset(-1.0, -1.0), radius + 1.0, warn.with_alpha(0.35), 3.0);
            painter.stroke_rounded_rect(r, radius, warn, 2.0);
            warn
        } else if selected {
            painter.stroke_rounded_rect(
                r.inset(-1.5, -1.5),
                radius + 1.5,
                palette.accent.with_alpha(0.34),
                3.0,
            );
            painter.stroke_rounded_rect(r, radius, palette.accent, 1.85);
            palette.accent
        } else {
            mat.border_color
        };

        let card_is_dark = mat.is_dark_surface;
        let card_fg_primary = if card_is_dark {
            Color::from_rgb(0xF8, 0xFA, 0xFC)
        } else {
            palette.fg_primary
        };
        let card_fg_muted = if card_is_dark {
            Color::from_rgba(0xCB, 0xD5, 0xE1, 200)
        } else {
            palette.fg_muted
        };
        let card_divider = if card_is_dark {
            Color::WHITE.with_alpha(0.14)
        } else {
            palette.divider.with_alpha(0.65)
        };

        let members: Vec<&DesktopEntry> = entries
            .iter()
            .filter(|e| e.zone_id.eq_ignore_ascii_case(&zone.id))
            .collect();

        let zone_accent = parse_hex_color(&zone.accent).unwrap_or(palette.accent);

        // Header bar (honors BentoHeaderMode)
        let hide_header = normalize_bento_header_mode(&zone.bento_header_mode) == "hide";
        let header_h = if hide_header || r.h < 34.0 { 0.0 } else { 20.0_f32.min(r.h * 0.34) };
        if header_h > 0.0 {
            painter.fill_circle(r.x + 9.0, r.y + header_h * 0.5, 3.0, zone_accent);

            let count_txt = format!("{}", members.len());
            let count_w = 22.0;
            let title_rect = Rect::new(
                r.x + 16.0,
                r.y + 1.0,
                (r.w - 20.0 - count_w).max(0.0),
                header_h,
            );
            let title_style = TextStyle::new(10.0)
                .with_weight(FontWeight::SemiBold)
                .with_align(TextAlign::Leading)
                .with_ellipsis(true);
            painter.draw_text(&zone.name, title_rect, title_style, card_fg_primary);

            let count_rect = Rect::new(r.right() - count_w - 4.0, r.y + 1.0, count_w, header_h);
            let cnt_style = TextStyle::new(9.0)
                .with_weight(FontWeight::Medium)
                .with_align(TextAlign::Trailing);
            painter.draw_text(&count_txt, count_rect, cnt_style, card_fg_muted);

            painter.draw_line(
                r.x + 6.0,
                r.y + header_h,
                r.right() - 6.0,
                r.y + header_h,
                card_divider,
                0.75,
            );
        }

        // Refined rounded-badge miniature icon grid inside body (soft fill + micro-border + high-contrast glyph)
        let body = Rect::new(
            r.x + 6.0,
            r.y + header_h + 4.0,
            (r.w - 12.0).max(0.0),
            (r.h - header_h - 8.0).max(0.0),
        );
        if body.w >= 14.0 && body.h >= 14.0 && !members.is_empty() {
            let tile = (body.w.min(body.h) * 0.26).clamp(14.0, 20.0);
            let gap = 3.5;
            let badge_r = (tile * 0.26).clamp(3.5, 5.0);
            let cols = (((body.w + gap) / (tile + gap)).floor() as usize).max(1);
            let rows = (((body.h + gap) / (tile + gap)).floor() as usize).max(1);
            let max_slots = cols * rows;
            let overflow = members.len() > max_slots;
            let draw_count = if overflow {
                max_slots.saturating_sub(1)
            } else {
                members.len()
            };

            let file_bg = if card_is_dark {
                zone_accent
                    .with_alpha(0.20)
                    .lerp(Color::from_rgba(255, 255, 255, 36), 0.62)
            } else {
                Color::from_rgba(255, 255, 255, 196).lerp(zone_accent.with_alpha(0.24), 0.16)
            };
            let file_rim = if card_is_dark {
                Color::WHITE.with_alpha(0.28)
            } else {
                Color::from_rgba(30, 41, 59, 46)
            };
            let folder_bg = if card_is_dark {
                Color::from_rgba(245, 184, 72, 62)
            } else {
                Color::from_rgba(217, 154, 42, 56)
            };
            let folder_rim = if card_is_dark {
                Color::from_rgba(251, 206, 114, 120)
            } else {
                Color::from_rgba(180, 120, 24, 96)
            };

            for (idx, entry) in members.iter().take(draw_count).enumerate() {
                let c = idx % cols;
                let row = idx / cols;
                let tx = body.x + (c as f32) * (tile + gap);
                let ty = body.y + (row as f32) * (tile + gap);
                let tr = Rect::new(tx, ty, tile, tile);
                let (bg_col, rim_col) = if entry.is_dir {
                    (folder_bg, folder_rim)
                } else {
                    (file_bg, file_rim)
                };
                painter.fill_rounded_rect(tr, badge_r, bg_col);
                painter.stroke_rounded_rect(tr, badge_r, rim_col, 0.85);
                let glyph = entry
                    .name
                    .chars()
                    .next()
                    .map(|ch| ch.to_uppercase().to_string())
                    .unwrap_or_else(|| "·".to_string());
                let gst = TextStyle::new((tile * 0.54).clamp(8.5, 10.5))
                    .with_weight(FontWeight::SemiBold)
                    .with_align(TextAlign::Center)
                    .with_ellipsis(false);
                painter.draw_text(&glyph, tr, gst, card_fg_primary);
            }

            if overflow && max_slots > 0 {
                let last_idx = max_slots - 1;
                let tx = body.x + ((last_idx % cols) as f32) * (tile + gap);
                let ty = body.y + ((last_idx / cols) as f32) * (tile + gap);
                let tr = Rect::new(tx, ty, tile, tile);
                painter.fill_rounded_rect(tr, badge_r, palette.accent.with_alpha(0.28));
                painter.stroke_rounded_rect(tr, badge_r, palette.accent.with_alpha(0.62), 0.9);
                let more = format!("+{}", (members.len() - draw_count).min(99));
                let mst = TextStyle::new(8.5)
                    .with_weight(FontWeight::SemiBold)
                    .with_align(TextAlign::Center)
                    .with_ellipsis(false);
                painter.draw_text(&more, tr, mst, card_fg_primary);
            }
        }

        // Refined 8-way resize handles on selected zone (crisp white core + accent ring)
        if selected {
            let core_fill = Color::WHITE;
            let ring_col = if collided {
                Color::from_rgb(0xF5, 0x9E, 0x0B)
            } else {
                palette.accent
            };
            for edge in ResizeEdge::ALL {
                let (cx, cy) = Self::handle_center(r, edge);
                let hr = Rect::new(
                    cx - HANDLE_DRAW_HALF,
                    cy - HANDLE_DRAW_HALF,
                    HANDLE_DRAW_HALF * 2.0,
                    HANDLE_DRAW_HALF * 2.0,
                );
                painter.fill_rounded_rect(hr, 2.0, core_fill);
                painter.stroke_rounded_rect(hr, 2.0, ring_col, 1.4);
            }
        }

        // Live DIP coordinate pill while dragging/resizing
        if is_dragging_this {
            let badge = format!("{:.0},{:.0} · {:.0}×{:.0}", dip.x, dip.y, dip.w, dip.h);
            let bw = 114.0;
            let bh = 18.0;
            let br = Rect::new(
                (r.center_x() - bw * 0.5).clamp(self.canvas_stage_rect.x + 4.0, (self.canvas_stage_rect.right() - bw - 4.0).max(self.canvas_stage_rect.x)),
                (r.y - bh - 4.0).max(self.canvas_stage_rect.y + 4.0),
                bw,
                bh,
            );
            painter.fill_rounded_rect(br, 6.0, Color::from_rgba(14, 15, 18, 232));
            painter.stroke_rounded_rect(br, 6.0, active_ring_col, 1.0);
            let bst = TextStyle::new(9.5)
                .with_weight(FontWeight::SemiBold)
                .with_align(TextAlign::Center);
            painter.draw_text(&badge, br, bst, Color::from_rgb(0xF3, 0xF4, 0xF6));
        }
    }

    fn paint_snap_guides(&self, painter: &mut FramePainter<'_>, stage: Rect) {
        if self.snap_guides.is_empty() || self.work_w <= 1.0 || self.work_h <= 1.0 {
            return;
        }
        let col = Color::from_rgba(239, 239, 242, 185);
        let dash = 5.0_f32;
        let step = 9.0_f32;
        for g in &self.snap_guides {
            match *g {
                SnapGuide::Vertical(vx) => {
                    let x = stage.x + (vx as f32) * (stage.w / self.work_w as f32);
                    let mut y = stage.y;
                    while y < stage.bottom() {
                        painter.draw_line(x, y, x, (y + dash).min(stage.bottom()), col, 1.0);
                        y += step;
                    }
                }
                SnapGuide::Horizontal(hy) => {
                    let y = stage.y + (hy as f32) * (stage.h / self.work_h as f32);
                    let mut x = stage.x;
                    while x < stage.right() {
                        painter.draw_line(x, y, (x + dash).min(stage.right()), y, col, 1.0);
                        x += step;
                    }
                }
            }
        }
    }

    fn paint_context_bar(
        &mut self,
        painter: &mut FramePainter<'_>,
        rect: Rect,
        palette: &ThemePalette,
    ) {
        self.context_btn_rects.clear();
        painter.fill_rounded_rect(rect, 9.0, palette.inner_card_bg);
        painter.stroke_rounded_rect(rect, 9.0, palette.card_rim, 1.0);

        let sel = self.selected_zone().cloned();
        let (accent_dot, info_text) = match &sel {
            Some(z) => {
                let dip = self
                    .live_zone_rects
                    .get(&z.id)
                    .copied()
                    .unwrap_or_else(|| self.zone_rect_dip(z));
                let dot = parse_hex_color(&z.accent).unwrap_or(palette.accent);
                (
                    Some(dot),
                    format!(
                        "{}  ·  {:.0}×{:.0} DIP  ({:.0}, {:.0})",
                        z.name, dip.w, dip.h, dip.x, dip.y
                    ),
                )
            }
            None => (None, "点击画布中的分区卡片以调整布局与参数".to_string()),
        };

        let spatial_w = 82.0;
        let br = Rect::new(rect.right() - spatial_w - 6.0, rect.y + 3.0, spatial_w, rect.h - 6.0);
        LumeButton::paint_with_font(
            painter,
            br,
            "桌面 Alt+E",
            ButtonVariant::PillAccent,
            true,
            ButtonState {
                hovered: self.hovered_context == Some(ContextBtn::SpatialEdit),
                pressed: false,
                disabled: false,
            },
            palette,
            10.5,
        );
        self.context_btn_rects.push((ContextBtn::SpatialEdit, br));

        let mut text_x = rect.x + 10.0;
        if let Some(dot_col) = accent_dot {
            painter.fill_circle(text_x + 3.0, rect.center_y(), 3.2, dot_col);
            text_x += 12.0;
        }
        let info_rect = Rect::new(text_x, rect.y, (br.x - text_x - 10.0).max(0.0), rect.h);
        let st = TextStyle::new(11.0)
            .with_weight(FontWeight::Medium)
            .with_align(TextAlign::Leading)
            .with_ellipsis(true);
        painter.draw_text(&info_text, info_rect, st, palette.fg_secondary);
    }

    fn paint_floating_quick_bar(
        &mut self,
        painter: &mut FramePainter<'_>,
        rect: Rect,
        palette: &ThemePalette,
        store: &ConfigStore,
    ) {
        self.quick_btn_rects.clear();
        let mode = infer_theme_mode(palette);
        LumeCard::paint(painter, rect, mode, palette, CardLevel::Inner, false);

        let is_top = self.floating_target == FloatingBarTarget::TopBar;
        let section = if is_top { "TopSystemBar" } else { "Dock" };
        let icon_sz = store.get_i32((section, "IconSize"), if is_top { 32 } else { 40 });
        let vertical = store
            .get_str((section, "Orientation"), "horizontal")
            .eq_ignore_ascii_case("vertical");

        let mut x = rect.x + 8.0;
        let by = rect.y + 6.0;
        let bh = rect.h - 12.0;

        // Target switcher: 顶部条 / 底部栏
        for (btn, lbl, active) in [
            (QuickBarBtn::SelectTopBar, "顶部条", is_top),
            (QuickBarBtn::SelectDock, "底部栏", !is_top),
        ] {
            let r = Rect::new(x, by, 54.0, bh);
            LumeButton::paint_with_font(
                painter,
                r,
                lbl,
                if active { ButtonVariant::Primary } else { ButtonVariant::Secondary },
                true,
                ButtonState {
                    hovered: self.hovered_quick == Some(btn),
                    ..Default::default()
                },
                palette,
                11.0,
            );
            self.quick_btn_rects.push((btn, r));
            x += 58.0;
        }

        x += 4.0;
        // Size - / val / +
        let minus_r = Rect::new(x, by, 24.0, bh);
        LumeButton::paint_with_font(
            painter,
            minus_r,
            "−",
            ButtonVariant::Secondary,
            false,
            ButtonState { hovered: self.hovered_quick == Some(QuickBarBtn::SizeMinus), ..Default::default() },
            palette,
            12.0,
        );
        self.quick_btn_rects.push((QuickBarBtn::SizeMinus, minus_r));
        x += 26.0;

        let sz_rect = Rect::new(x, by, 38.0, bh);
        painter.draw_text(
            &format!("{icon_sz}px"),
            sz_rect,
            TextStyle::new(11.0).with_align(TextAlign::Center),
            palette.fg_primary,
        );
        x += 40.0;

        let plus_r = Rect::new(x, by, 24.0, bh);
        LumeButton::paint_with_font(
            painter,
            plus_r,
            "+",
            ButtonVariant::Secondary,
            false,
            ButtonState { hovered: self.hovered_quick == Some(QuickBarBtn::SizePlus), ..Default::default() },
            palette,
            12.0,
        );
        self.quick_btn_rects.push((QuickBarBtn::SizePlus, plus_r));
        x += 30.0;

        // Orientation toggle: 横排 / 竖排
        let orient_r = Rect::new(x, by, 48.0, bh);
        LumeButton::paint_with_font(
            painter,
            orient_r,
            if vertical { "竖排" } else { "横排" },
            ButtonVariant::Secondary,
            false,
            ButtonState { hovered: self.hovered_quick == Some(QuickBarBtn::ToggleOrientation), ..Default::default() },
            palette,
            11.0,
        );
        self.quick_btn_rects.push((QuickBarBtn::ToggleOrientation, orient_r));
        x += 54.0;

        // Right side: 0° and ⌖ 居中
        let center_r = Rect::new(rect.right() - 62.0, by, 54.0, bh);
        let zero_r = Rect::new(center_r.x - 40.0, by, 34.0, bh);
        let deg_rect = Rect::new(zero_r.x - 42.0, by, 38.0, bh);

        LumeButton::paint_with_font(
            painter,
            zero_r,
            "0°",
            ButtonVariant::Secondary,
            false,
            ButtonState { hovered: self.hovered_quick == Some(QuickBarBtn::ZeroTilt), ..Default::default() },
            palette,
            11.0,
        );
        LumeButton::paint_with_font(
            painter,
            center_r,
            "⌖ 居中",
            ButtonVariant::Secondary,
            false,
            ButtonState { hovered: self.hovered_quick == Some(QuickBarBtn::CenterPos), ..Default::default() },
            palette,
            11.0,
        );
        self.quick_btn_rects.push((QuickBarBtn::ZeroTilt, zero_r));
        self.quick_btn_rects.push((QuickBarBtn::CenterPos, center_r));

        let deg = self.tilt_slider.value.round() as i32;
        painter.draw_text(
            &format!("{deg:+}°"),
            deg_rect,
            TextStyle::new(11.0).with_align(TextAlign::Center),
            palette.fg_secondary,
        );

        let slider_w = (deg_rect.x - x - 6.0).max(48.0);
        self.tilt_slider_rect = Rect::new(x, by, slider_w, bh);
        self.tilt_slider.paint(painter, self.tilt_slider_rect, palette);
    }

    // -----------------------------------------------------------------------
    // Pointer Interaction: Left 1* Workbench
    // -----------------------------------------------------------------------

    pub(crate) fn handle_style_dropdown_down(
        &mut self,
        x: f32,
        y: f32,
        store: &mut ConfigStore,
    ) -> ZonesAction {
        match self.style_dropdown.on_pointer_down(self.last_bounds, x, y) {
            DropdownEvent::Selected(idx) => {
                if let Some(&(skin_key, _)) = BORDER_STYLES.get(idx) {
                    self.style_dropdown.selected = idx;
                    store.set_str("ZoneFrameStyle", skin_key);
                    store.set_bool("ShowDesktopZoneFrames", true);
                    let _ = store.save_atomic();
                    return ZonesAction::ConfigSavedRefreshGlass;
                }
                ZonesAction::None
            }
            _ => ZonesAction::None,
        }
    }

    pub(crate) fn on_canvas_pointer_move(
        &mut self,
        x: f32,
        y: f32,
        alt_held: bool,
        store: &mut ConfigStore,
    ) -> (ZonesCursor, ZonesAction) {
        // 1. Live tilt slider drag with 16ms IPC throttle
        if self.tilt_slider.dragging {
            let prev = self.tilt_slider.value;
            self.tilt_slider.on_pointer_move(self.tilt_slider_rect, x, y);
            if (self.tilt_slider.value - prev).abs() > 0.1 {
                self.send_throttled_live_tilt(self.tilt_slider.value as f64);
            }
            return (ZonesCursor::Hand, ZonesAction::None);
        }

        // 2. Active zone or floating surface drag / 8-way resize
        if let Some(mut drag) = self.drag.take() {
            let (dx, dy) = self.stage_delta_to_dip(x - drag.start_ptr_x, y - drag.start_ptr_y);
            if dx.abs() > 0.5 || dy.abs() > 0.5 {
                drag.moved = true;
            }
            let cursor = match &drag.kind {
                DragKind::ZoneMove(id) => {
                    let peers = self.peer_obstacles(id);
                    let raw = ZoneRectDip::new(
                        drag.start_rect.x + dx,
                        drag.start_rect.y + dy,
                        drag.start_rect.w,
                        drag.start_rect.h,
                    );
                    let (snapped, guides) = if alt_held {
                        (raw, Vec::new())
                    } else {
                        snap_rect_to_targets(raw, self.work_w, self.work_h, &peers, SNAP_TOLERANCE_DIP)
                    };
                    let (resolved, collided) = resolve_drag_overlap(
                        snapped,
                        drag.last_valid,
                        &peers,
                        self.work_w,
                        self.work_h,
                        COLLISION_GAP_DIP,
                    );
                    drag.current_rect = resolved;
                    drag.last_valid = resolved;
                    self.snap_guides = guides;
                    self.drag_collided = collided;
                    ZonesCursor::SizeAll
                }
                DragKind::ZoneResize(id, edge) => {
                    let peers = self.peer_obstacles(id);
                    let (resolved, collided) = apply_resize_edge(
                        drag.start_rect,
                        *edge,
                        dx,
                        dy,
                        self.work_w,
                        self.work_h,
                        &peers,
                        drag.last_valid,
                    );
                    drag.current_rect = resolved;
                    if !collided {
                        drag.last_valid = resolved;
                    }
                    self.snap_guides.clear();
                    self.drag_collided = collided;
                    edge.cursor()
                }
                DragKind::TopBar | DragKind::Dock | DragKind::Island | DragKind::Widget(_) => {
                    let raw = ZoneRectDip::new(
                        drag.start_rect.x + dx,
                        drag.start_rect.y + dy,
                        drag.start_rect.w,
                        drag.start_rect.h,
                    )
                    .clamp_in_work(self.work_w, self.work_h);
                    drag.current_rect = raw;
                    drag.last_valid = raw;
                    self.snap_guides.clear();
                    self.drag_collided = false;
                    ZonesCursor::SizeAll
                }
            };
            self.drag = Some(drag);
            return (cursor, ZonesAction::None);
        }

        // 3. Hover hit-testing
        self.style_dropdown.on_pointer_move(self.last_bounds, x, y);
        self.tilt_slider.on_pointer_move(self.tilt_slider_rect, x, y);
        self.hovered_toolbar = self
            .toolbar_btn_rects
            .iter()
            .find(|(_, r)| r.contains(x, y))
            .map(|(b, _)| *b);
        self.hovered_context = self
            .context_btn_rects
            .iter()
            .find(|(_, r)| r.contains(x, y))
            .map(|(b, _)| *b);
        self.hovered_quick = self
            .quick_btn_rects
            .iter()
            .find(|(_, r)| r.contains(x, y))
            .map(|(b, _)| *b);

        if self.style_dropdown.trigger_hovered
            || self.hovered_toolbar.is_some()
            || self.hovered_context.is_some()
            || self.hovered_quick.is_some()
            || self.tilt_slider.hovered
        {
            self.hovered_zone_id = None;
            self.hovered_resize = None;
            self.hovered_floating = None;
            return (ZonesCursor::Hand, ZonesAction::None);
        }

        // Selected zone 8-way resize handles first
        self.hovered_resize = None;
        self.hovered_zone_id = None;
        self.hovered_floating = None;

        if self.canvas_stage_rect.contains(x, y) {
            if let Some(sel_id) = self.selected_zone_id.clone() {
                if let Some(&dip) = self.live_zone_rects.get(&sel_id) {
                    let stage_r = self.dip_to_stage(dip);
                    if let Some(edge) = Self::hit_resize_handle(stage_r, x, y) {
                        self.hovered_resize = Some((sel_id, edge));
                        return (edge.cursor(), ZonesAction::None);
                    }
                }
            }

            if let Some(zid) = self.hit_test_zone(x, y) {
                self.hovered_zone_id = Some(zid);
                return (ZonesCursor::SizeAll, ZonesAction::None);
            }

            if let Some((tag, _)) = self.hit_test_floating(x, y, store) {
                self.hovered_floating = Some(tag);
                return (ZonesCursor::SizeAll, ZonesAction::None);
            }
        }

        (ZonesCursor::Arrow, ZonesAction::None)
    }

    pub(crate) fn on_canvas_pointer_down(
        &mut self,
        x: f32,
        y: f32,
        _alt_held: bool,
        store: &mut ConfigStore,
    ) -> ZonesAction {
        if self.style_dropdown.trigger_rect.contains(x, y) {
            self.style_dropdown.on_pointer_down(self.last_bounds, x, y);
            return ZonesAction::None;
        }

        if let Some((btn, _)) = self
            .toolbar_btn_rects
            .iter()
            .find(|(_, r)| r.contains(x, y))
            .copied()
        {
            self.pressed_toolbar = Some(btn);
            return self.exec_toolbar_btn(btn, store);
        }

        if let Some((btn, _)) = self
            .context_btn_rects
            .iter()
            .find(|(_, r)| r.contains(x, y))
            .copied()
        {
            return self.exec_context_btn(btn, store);
        }

        if let Some((btn, _)) = self
            .quick_btn_rects
            .iter()
            .find(|(_, r)| r.contains(x, y))
            .copied()
        {
            return self.exec_quick_btn(btn, store);
        }

        if self.tilt_slider.on_pointer_down(self.tilt_slider_rect, x, y) {
            self.send_throttled_live_tilt(self.tilt_slider.value as f64);
            return ZonesAction::None;
        }

        if !self.canvas_stage_rect.contains(x, y) {
            return ZonesAction::None;
        }

        // 1. Selected zone 8-way resize handle
        if let Some(sel_id) = self.selected_zone_id.clone() {
            if let Some(&dip) = self.live_zone_rects.get(&sel_id) {
                if let Some(edge) = Self::hit_resize_handle(self.dip_to_stage(dip), x, y) {
                    self.drag = Some(ActiveDrag {
                        kind: DragKind::ZoneResize(sel_id, edge),
                        start_ptr_x: x,
                        start_ptr_y: y,
                        start_rect: dip,
                        last_valid: dip,
                        current_rect: dip,
                        moved: false,
                    });
                    return ZonesAction::None;
                }
            }
        }

        // 2. Zone card select + drag
        if let Some(zid) = self.hit_test_zone(x, y) {
            self.select_zone(&zid, store);
            if let Some(&dip) = self.live_zone_rects.get(&zid) {
                self.drag = Some(ActiveDrag {
                    kind: DragKind::ZoneMove(zid),
                    start_ptr_x: x,
                    start_ptr_y: y,
                    start_rect: dip,
                    last_valid: dip,
                    current_rect: dip,
                    moved: false,
                });
            }
            return ZonesAction::None;
        }

        // 3. Floating desktop surfaces (Island / TopBar / Dock / 12 Widgets)
        if let Some((_, kind)) = self.hit_test_floating(x, y, store) {
            if kind == DragKind::TopBar {
                self.floating_target = FloatingBarTarget::TopBar;
                self.sync_tilt_slider_from_store(store);
            } else if kind == DragKind::Dock {
                self.floating_target = FloatingBarTarget::Dock;
                self.sync_tilt_slider_from_store(store);
            }
            if let Some(dip) = self.floating_rect_dip(store, &kind) {
                self.drag = Some(ActiveDrag {
                    kind,
                    start_ptr_x: x,
                    start_ptr_y: y,
                    start_rect: dip,
                    last_valid: dip,
                    current_rect: dip,
                    moved: false,
                });
            }
        }

        ZonesAction::None
    }

    pub(crate) fn on_canvas_pointer_up(
        &mut self,
        _x: f32,
        _y: f32,
        store: &mut ConfigStore,
    ) -> ZonesAction {
        if self.tilt_slider.on_pointer_up() {
            let deg = round_tenths(self.tilt_slider.value as f64);
            let section = match self.floating_target {
                FloatingBarTarget::TopBar => "TopSystemBar",
                FloatingBarTarget::Dock => "Dock",
            };
            store.set_f64((section, "TiltAngle"), deg);
            let _ = store.save_atomic();
            return ZonesAction::ConfigSavedSyncBeauty;
        }

        let Some(drag) = self.drag.take() else {
            return ZonesAction::None;
        };
        self.snap_guides.clear();
        self.drag_collided = false;

        if !drag.moved {
            return ZonesAction::None;
        }

        let final_r = drag.current_rect.round1();
        match drag.kind {
            DragKind::ZoneMove(id) | DragKind::ZoneResize(id, _) => {
                if let Some(mut z) = self
                    .zones
                    .iter()
                    .find(|z| z.id.eq_ignore_ascii_case(&id))
                    .cloned()
                {
                    z.custom_position = true;
                    z.free_x = Some(final_r.x);
                    z.free_y = Some(final_r.y);
                    z.free_w = Some(final_r.w.max(120.0));
                    z.free_h = Some(final_r.h.max(84.0));
                    store.upsert_zone(&z);
                    let _ = store.save_atomic();
                    self.zones = store.zones();
                    return ZonesAction::ConfigSavedSyncZones;
                }
            }
            DragKind::TopBar => {
                let dx = round_tenths(final_r.x - drag.start_rect.x);
                let dy = round_tenths(final_r.y - drag.start_rect.y);
                let ox = round_tenths(store.get_f64(("TopSystemBar", "OffsetX"), 0.0) + dx);
                let oy = round_tenths(store.get_f64(("TopSystemBar", "OffsetY"), 0.0) + dy);
                store.set_f64(("TopSystemBar", "OffsetX"), ox);
                store.set_f64(("TopSystemBar", "OffsetY"), oy);
                let _ = store.save_atomic();
                return ZonesAction::ConfigSavedSyncBeauty;
            }
            DragKind::Dock => {
                let dx = round_tenths(final_r.x - drag.start_rect.x);
                let dy = round_tenths(final_r.y - drag.start_rect.y);
                let ox = round_tenths(store.get_f64(("Dock", "OffsetX"), 0.0) + dx);
                let oy = round_tenths(store.get_f64(("Dock", "OffsetY"), 0.0) + dy);
                store.set_f64(("Dock", "OffsetX"), ox);
                store.set_f64(("Dock", "OffsetY"), oy);
                let _ = store.save_atomic();
                return ZonesAction::ConfigSavedSyncBeauty;
            }
            DragKind::Island => {
                let dx = round_tenths(final_r.x - drag.start_rect.x);
                let dy = round_tenths(final_r.y - drag.start_rect.y);
                let ox = round_tenths(store.get_f64(("DynamicIsland", "OffsetX"), 0.0) + dx);
                let oy = round_tenths(store.get_f64(("DynamicIsland", "OffsetY"), 0.0) + dy);
                store.set_f64(("DynamicIsland", "OffsetX"), ox);
                store.set_f64(("DynamicIsland", "OffsetY"), oy);
                let _ = store.save_atomic();
                return ZonesAction::ConfigSavedSyncBeauty;
            }
            DragKind::Widget(wid) => {
                if let Some(meta) = BUILTIN_WIDGETS.iter().find(|m| m.id == wid) {
                    let xk = format!("{}X", meta.key_prefix);
                    let yk = format!("{}Y", meta.key_prefix);
                    store.set_f64(("Widgets", xk.as_str()), final_r.x);
                    store.set_f64(("Widgets", yk.as_str()), final_r.y);
                    let _ = store.save_atomic();
                    return ZonesAction::ConfigSavedSyncBeauty;
                }
            }
        }
        ZonesAction::None
    }

    fn hit_test_zone(&self, x: f32, y: f32) -> Option<String> {
        if let Some(sel) = &self.selected_zone_id {
            if let Some(&dip) = self.live_zone_rects.get(sel) {
                if self.dip_to_stage(dip).contains(x, y) {
                    return Some(sel.clone());
                }
            }
        }
        for z in self.zones.iter().rev() {
            if let Some(&dip) = self.live_zone_rects.get(&z.id) {
                if self.dip_to_stage(dip).contains(x, y) {
                    return Some(z.id.clone());
                }
            }
        }
        None
    }

    fn hit_test_floating(&self, x: f32, y: f32, store: &ConfigStore) -> Option<(String, DragKind)> {
        for (tag, kind) in [
            ("island", DragKind::Island),
            ("topbar", DragKind::TopBar),
            ("dock", DragKind::Dock),
        ] {
            if let Some(dip) = self.floating_rect_dip(store, &kind) {
                if self.dip_to_stage(dip).contains(x, y) {
                    return Some((tag.to_string(), kind));
                }
            }
        }
        for meta in BUILTIN_WIDGETS {
            let kind = DragKind::Widget(meta.id.to_string());
            if let Some(dip) = self.floating_rect_dip(store, &kind) {
                if self.dip_to_stage(dip).contains(x, y) {
                    return Some((meta.id.to_string(), kind));
                }
            }
        }
        None
    }

    // -----------------------------------------------------------------------
    // Action Execution: Toolbar, Context Bar & Floating Quick Bar
    // -----------------------------------------------------------------------

    pub(crate) fn exec_toolbar_btn(&mut self, btn: ToolbarBtn, store: &mut ConfigStore) -> ZonesAction {
        match btn {
            ToolbarBtn::WingAuto => {
                store.reset_zones_to_wing_auto();
                let _ = store.save_atomic();
                self.zones = store.zones();
                self.sync_inspector_widgets(store);
                ZonesAction::ConfigSavedSyncZonesWithToast(
                    "已执行双翼一键整理，正在同步桌面布局".to_string(),
                    ToastKind::Success,
                )
            }
            ToolbarBtn::FramesToggle => {
                let next = !store.get_bool("ShowDesktopZoneFrames", true);
                store.set_bool("ShowDesktopZoneFrames", next);
                let _ = store.save_atomic();
                let msg = if next {
                    "已开启桌面分区玻璃边框"
                } else {
                    "已隐藏桌面分区玻璃边框"
                };
                ZonesAction::ConfigSavedSyncZonesWithToast(msg.to_string(), ToastKind::Info)
            }
            ToolbarBtn::AutoAdapt => {
                let next = !store.get_bool("AutoAdaptLayout", true);
                store.set_bool("AutoAdaptLayout", next);
                let _ = store.save_atomic();
                let msg = if next {
                    "已开启自适应分区布局，正在同步桌面"
                } else {
                    "已关闭自适应分区布局，正在同步桌面"
                };
                ZonesAction::ConfigSavedSyncZonesWithToast(msg.to_string(), ToastKind::Info)
            }
            ToolbarBtn::AddZone => self.create_new_zone(store),
            ToolbarBtn::ReloadWallpaper => ZonesAction::RequestReloadWallpaper,
            ToolbarBtn::ResetDefault => {
                store.reset_zones_to_default();
                let _ = store.save_atomic();
                self.sync_from_store(store, None, &[]);
                ZonesAction::ConfigSavedSyncZonesWithToast(
                    "已重置为默认 6 分区布局，正在同步桌面".to_string(),
                    ToastKind::Success,
                )
            }
        }
    }

    fn exec_context_btn(&mut self, btn: ContextBtn, _store: &mut ConfigStore) -> ZonesAction {
        match btn {
            ContextBtn::SpatialEdit => ZonesAction::RequestToggleSpatialEdit,
        }
    }

    fn exec_quick_btn(&mut self, btn: QuickBarBtn, store: &mut ConfigStore) -> ZonesAction {
        let section = match self.floating_target {
            FloatingBarTarget::TopBar => "TopSystemBar",
            FloatingBarTarget::Dock => "Dock",
        };
        match btn {
            QuickBarBtn::SelectTopBar => {
                self.floating_target = FloatingBarTarget::TopBar;
                self.sync_tilt_slider_from_store(store);
                ZonesAction::None
            }
            QuickBarBtn::SelectDock => {
                self.floating_target = FloatingBarTarget::Dock;
                self.sync_tilt_slider_from_store(store);
                ZonesAction::None
            }
            QuickBarBtn::SizeMinus | QuickBarBtn::SizePlus => {
                let delta = if btn == QuickBarBtn::SizePlus { 2 } else { -2 };
                let cur = store.get_i32((section, "IconSize"), 32);
                store.set_i32((section, "IconSize"), (cur + delta).clamp(22, 64));
                let _ = store.save_atomic();
                ZonesAction::ConfigSavedSyncBeauty
            }
            QuickBarBtn::ToggleOrientation => {
                let cur = store.get_str((section, "Orientation"), "horizontal");
                let next = if cur.eq_ignore_ascii_case("vertical") {
                    "horizontal"
                } else {
                    "vertical"
                };
                store.set_str((section, "Orientation"), next);
                let _ = store.save_atomic();
                ZonesAction::ConfigSavedSyncBeauty
            }
            QuickBarBtn::ZeroTilt => {
                self.tilt_slider.set_value(0.0);
                self.send_live_tilt_immediate(0.0);
                store.set_f64((section, "TiltAngle"), 0.0);
                let _ = store.save_atomic();
                ZonesAction::ConfigSavedSyncBeauty
            }
            QuickBarBtn::CenterPos => {
                store.set_f64((section, "OffsetX"), 0.0);
                store.set_f64((section, "OffsetY"), 0.0);
                let _ = store.save_atomic();
                ZonesAction::ConfigSavedSyncBeauty
            }
        }
    }

    pub(crate) fn create_new_zone(&mut self, store: &mut ConfigStore) -> ZonesAction {
        let mut n = self.zones.len() + 1;
        let mut id = format!("custom_{n}");
        while self.zones.iter().any(|z| z.id.eq_ignore_ascii_case(&id)) {
            n += 1;
            id = format!("custom_{n}");
        }
        let z = ZoneModel {
            id: id.clone(),
            name: format!("新建分区 {n}"),
            accent: "#A1A1AA".to_string(),
            symbol: "📁".to_string(),
            start_col: 5,
            start_row: 3,
            cols: 4,
            rows: 3,
            auto_size: true,
            ..Default::default()
        };
        store.upsert_zone(&z);
        let _ = store.save_atomic();
        self.zones = store.zones();
        self.select_zone(&id, store);
        ZonesAction::ConfigSavedSyncZones
    }

    fn send_throttled_live_tilt(&mut self, deg: f64) {
        let now = Instant::now();
        if let Some(prev) = self.last_tilt_ipc {
            if now.duration_since(prev) < TILT_IPC_INTERVAL {
                return;
            }
        }
        self.last_tilt_ipc = Some(now);
        self.send_live_tilt_immediate(deg);
    }

    fn send_live_tilt_immediate(&self, deg: f64) {
        match self.floating_target {
            FloatingBarTarget::TopBar => {
                let _ = ipc_client::live_topbar_tilt(deg);
            }
            FloatingBarTarget::Dock => {
                let _ = ipc_client::live_dock_tilt(deg);
            }
        }
    }
}

struct ZoneMaterialVisual {
    fill_solid: Color,
    fill_gradient: Option<[(f32, Color); 2]>,
    border_color: Color,
    border_width: f32,
    top_sheen: Option<Color>,
    radius: f32,
    is_dark_surface: bool,
}

fn resolve_zone_material(
    skin: &str,
    is_light: bool,
    hovered: bool,
    selected: bool,
) -> ZoneMaterialVisual {
    let lift: u8 = if selected {
        22
    } else if hovered {
        12
    } else {
        0
    };
    match skin {
        "aurora" => {
            // 极光冰晶：深极夜蓝透底 + 冰蓝/青色折光描边 (#5AC8FA / #38BDF8) + 顶部冰蓝高光棱边
            let top = Color::from_rgba(14, 34, 66, 188u8.saturating_add(lift));
            let bot = Color::from_rgba(9, 20, 44, 174u8.saturating_add(lift));
            let rim = if hovered {
                Color::from_rgba(0x5A, 0xC8, 0xFA, 240)
            } else {
                Color::from_rgba(0x38, 0xBD, 0xF8, 212)
            };
            ZoneMaterialVisual {
                fill_solid: top,
                fill_gradient: Some([(0.0, top), (1.0, bot)]),
                border_color: rim,
                border_width: 1.35,
                top_sheen: Some(Color::from_rgba(0x5A, 0xC8, 0xFA, 235)),
                radius: 9.0,
                is_dark_surface: true,
            }
        }
        "crystal" => {
            // 清透水晶：高通透清亮底 + 锐利亮白水晶边 rgba(232,245,255,215) + 明亮顶高光
            if is_light {
                let top = Color::from_rgba(246, 251, 255, 138u8.saturating_add(lift));
                let bot = Color::from_rgba(232, 244, 255, 112u8.saturating_add(lift));
                ZoneMaterialVisual {
                    fill_solid: top,
                    fill_gradient: Some([(0.0, top), (1.0, bot)]),
                    border_color: Color::from_rgba(232, 245, 255, if hovered { 245 } else { 220 }),
                    border_width: 1.4,
                    top_sheen: Some(Color::WHITE),
                    radius: 9.0,
                    is_dark_surface: false,
                }
            } else {
                let top = Color::from_rgba(220, 238, 255, 46u8.saturating_add(lift));
                let bot = Color::from_rgba(186, 218, 248, 28u8.saturating_add(lift));
                ZoneMaterialVisual {
                    fill_solid: top,
                    fill_gradient: Some([(0.0, top), (1.0, bot)]),
                    border_color: Color::from_rgba(232, 245, 255, if hovered { 240 } else { 215 }),
                    border_width: 1.35,
                    top_sheen: Some(Color::from_rgba(245, 252, 255, 240)),
                    radius: 9.0,
                    is_dark_surface: true,
                }
            }
        }
        "obsidian" => {
            // 黑曜石：深炭哑光实底 (#111319 高不透明度) + 内敛金属灰边 rgba(165,176,192,120)
            let fill = Color::from_rgba(0x11, 0x13, 0x19, 238u8.saturating_add(lift.min(14)));
            ZoneMaterialVisual {
                fill_solid: fill,
                fill_gradient: None,
                border_color: Color::from_rgba(165, 176, 192, if hovered { 165 } else { 120 }),
                border_width: 1.2,
                top_sheen: Some(Color::from_rgba(195, 205, 220, 42)),
                radius: 8.5,
                is_dark_surface: true,
            }
        }
        "frosted" => {
            // 柔雾磨砂：柔和乳雾半透底（淡灰蓝漫反射雾面）+ 柔和磨砂边
            if is_light {
                let top = Color::from_rgba(236, 242, 249, 214u8.saturating_add(lift));
                let bot = Color::from_rgba(218, 228, 240, 200u8.saturating_add(lift));
                ZoneMaterialVisual {
                    fill_solid: top,
                    fill_gradient: Some([(0.0, top), (1.0, bot)]),
                    border_color: Color::from_rgba(148, 163, 184, if hovered { 172 } else { 136 }),
                    border_width: 1.15,
                    top_sheen: Some(Color::from_rgba(255, 255, 255, 190)),
                    radius: 9.0,
                    is_dark_surface: false,
                }
            } else {
                let top = Color::from_rgba(176, 192, 214, 108u8.saturating_add(lift));
                let bot = Color::from_rgba(128, 144, 166, 92u8.saturating_add(lift));
                ZoneMaterialVisual {
                    fill_solid: top,
                    fill_gradient: Some([(0.0, top), (1.0, bot)]),
                    border_color: Color::from_rgba(222, 232, 244, if hovered { 178 } else { 140 }),
                    border_width: 1.15,
                    top_sheen: Some(Color::from_rgba(242, 248, 255, 112)),
                    radius: 9.0,
                    is_dark_surface: true,
                }
            }
        }
        "minimal" => {
            // 极简轻框：极低视觉干扰透明底 + 极细 1px 轻边
            if is_light {
                ZoneMaterialVisual {
                    fill_solid: Color::from_rgba(250, 252, 255, 104u8.saturating_add(lift)),
                    fill_gradient: None,
                    border_color: Color::from_rgba(30, 41, 59, if hovered { 108 } else { 64 }),
                    border_width: 1.0,
                    top_sheen: None,
                    radius: 7.0,
                    is_dark_surface: false,
                }
            } else {
                ZoneMaterialVisual {
                    fill_solid: Color::from_rgba(16, 19, 25, 38u8.saturating_add(lift)),
                    fill_gradient: None,
                    border_color: Color::from_rgba(226, 232, 240, if hovered { 126 } else { 78 }),
                    border_width: 1.0,
                    top_sheen: None,
                    radius: 7.0,
                    is_dark_surface: true,
                }
            }
        }
        _ => {
            // liquid（液态玻璃）：柔润深透玻璃底 + 柔和冷白光学边 + 顶部柔光高光线
            if is_light {
                let top = Color::from_rgba(248, 251, 255, 206u8.saturating_add(lift));
                let bot = Color::from_rgba(236, 243, 252, 192u8.saturating_add(lift));
                ZoneMaterialVisual {
                    fill_solid: top,
                    fill_gradient: Some([(0.0, top), (1.0, bot)]),
                    border_color: Color::from_rgba(122, 144, 174, if hovered { 155 } else { 114 }),
                    border_width: 1.15,
                    top_sheen: Some(Color::from_rgba(255, 255, 255, 224)),
                    radius: 9.0,
                    is_dark_surface: false,
                }
            } else {
                let top = Color::from_rgba(24, 30, 42, 180u8.saturating_add(lift));
                let bot = Color::from_rgba(15, 19, 28, 162u8.saturating_add(lift));
                ZoneMaterialVisual {
                    fill_solid: top,
                    fill_gradient: Some([(0.0, top), (1.0, bot)]),
                    border_color: Color::from_rgba(224, 236, 252, if hovered { 156 } else { 114 }),
                    border_width: 1.15,
                    top_sheen: Some(Color::from_rgba(244, 250, 255, 138)),
                    radius: 9.0,
                    is_dark_surface: true,
                }
            }
        }
    }
}

fn parse_hex_color(raw: &str) -> Option<Color> {
    let hex = raw.trim().trim_start_matches('#');
    if hex.len() == 6 {
        let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
        let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
        let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
        Some(Color::from_rgb(r, g, b))
    } else if hex.len() == 8 {
        let a = u8::from_str_radix(&hex[0..2], 16).ok()?;
        let r = u8::from_str_radix(&hex[2..4], 16).ok()?;
        let g = u8::from_str_radix(&hex[4..6], 16).ok()?;
        let b = u8::from_str_radix(&hex[6..8], 16).ok()?;
        Some(Color::from_rgba(r, g, b, a))
    } else {
        None
    }
}
