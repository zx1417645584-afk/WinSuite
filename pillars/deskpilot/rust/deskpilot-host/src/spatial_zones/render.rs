//! DirectComposition + 2× SSAA multi-shape Bento card renderer and edit-mode chrome.

use std::path::Path;

use deskpilot_glass::{
    OverlayBitmapLayer, OverlayEllipse, OverlayLine, OverlayPrimitive, OverlayPrismaticRim,
    OverlayRichText, OverlayRoundedRect, OverlayTextAlign, PrismaticRimParams,
};

use crate::glass::{
    DESKTOP_TEXT_MUTED, DESKTOP_TEXT_PRIMARY, DESKTOP_TEXT_SECONDARY, encode_zone_skin_code,
    parse_hex_argb, push_desktop_glass_text, resolve_concentric_inner_radius_px,
    resolve_unified_outer_radius_px,
};
use crate::widgets::base::{cpu_backdrop_rim_changed, set_global_card_opacity};

#[inline]
pub(crate) fn should_emit_zone_vector_rim(rim: &PrismaticRimParams) -> bool {
    rim.vector_rim_mode || rim.intensity > 0.01
}

use super::bento_grid::{
    compute_card_body_bounds, compute_card_icon_grid_layout, compute_max_scroll_y,
    format_bento_shape_badge,
};
use super::types::{
    BentoCardKind, BentoViewMode, DropTargetHalo, SpatialHitTarget, SpatialZoneItem,
};
use super::{SpatialZoneInstance, is_edit_mode};

/// Resolves the physical pixel corner radius for a Bento card (`0` => pure `0.0` sharp corners)
/// via the unified desktop outer corner radius rule.
#[allow(dead_code)]
#[inline]
pub(crate) fn resolve_card_corner_radius(
    bento_card_corner_radius: i32,
    is_single_tile: bool,
    dpi_x: f32,
) -> f32 {
    let (ref_w, ref_h) = if is_single_tile {
        (68.0 * dpi_x, 68.0 * dpi_x)
    } else {
        (300.0 * dpi_x, 200.0 * dpi_x)
    };
    resolve_unified_outer_radius_px(bento_card_corner_radius.clamp(0, 28), dpi_x, ref_w, ref_h)
}

const GLASS_PILL_FILL: u32 = 0x26FF_FFFF;
const GLASS_PILL_BORDER: u32 = 0x4AFF_FFFF;
const GLASS_DIVIDER: u32 = 0x24FF_FFFF;
const GLASS_HOVER_FILL: u32 = 0x22FF_FFFF;
const GLASS_HOVER_BORDER: u32 = 0x4EFF_FFFF;
const GLASS_SEL_FILL: u32 = 0x32FF_FFFF;
const GLASS_SEL_BORDER: u32 = 0x78FF_FFFF;
const GLASS_ZEBRA_FILL: u32 = 0x0CFF_FFFF;

pub(crate) fn extract_short_ext_badge(item: &SpatialZoneItem) -> String {
    if item.sys_id.is_some() {
        return "SYS".to_string();
    }
    if item.is_dir {
        return "DIR".to_string();
    }
    let ext = Path::new(&item.full_path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .trim()
        .to_ascii_uppercase();
    if ext.is_empty() {
        "FILE".to_string()
    } else if ext.chars().count() > 4 {
        ext.chars().take(4).collect()
    } else {
        ext
    }
}


impl SpatialZoneInstance {
    #[inline]
    pub(crate) fn current_backdrop_sig(&self, glass: &crate::glass::NativeGlassLib) -> u64 {
        let skin_code = encode_zone_skin_code(&self.zone_frame_style);
        let bezel_only = crate::glass::use_passthrough_glass(false, skin_code);
        glass.region_backdrop_signature(
            self.layout.logical_x,
            self.layout.logical_y,
            self.layout.logical_w.max(1),
            self.layout.logical_h.max(1),
            bezel_only,
        )
    }

    pub(crate) fn present_glass(&mut self) {
        if self.hwnd.is_null() || self.dcomp_host.is_null() {
            return;
        }
        let Some(glass) = self.glass.clone() else {
            return;
        };
        self.clamp_scroll();
        let card_w = self.layout.logical_w.max(1);
        let card_h = self.layout.logical_h.max(1);
        let pad_x = self.fold_pad_x.max(0);
        let pad_y = self.fold_pad_y.max(0);
        let surf_w = card_w + pad_x * 2;
        let surf_h = card_h + pad_y * 2;
        let dpi_x = self.dpi_x();
        let dpi_y = self.dpi_y();
        let wf = card_w as f32;
        let hf = card_h as f32;
        let radius = resolve_unified_outer_radius_px(
            self.visual.bento_card_corner_radius.clamp(0, 28),
            dpi_x,
            wf,
            hf,
        );

        let hover_t = if self.dragging || self.resizing {
            0.0
        } else {
            self.current_hover_t()
        };
        let pose = self.compute_current_pose(hover_t);
        let mut rim = PrismaticRimParams::from_pose(pose, &self.fold_cfg);
        if self.fold_cfg.prismatic_rim_intensity > 0.01 {
            rim.intensity = rim
                .intensity
                .max(self.fold_cfg.prismatic_rim_intensity * 0.68);
        } else {
            rim.intensity = 0.0;
        }
        rim.vector_rim_mode = true;
        let cpu_rim = rim.with_vector_rim(true);
        let sig = self.current_backdrop_sig(&glass);
        let need_backdrop = self.backdrop_buf.len() != (card_w as usize * card_h as usize * 4)
            || self.last_sig != sig
            || self.last_sx != self.layout.logical_x
            || self.last_sy != self.layout.logical_y
            || self.last_w != card_w
            || self.last_h != card_h
            || (self.last_radius - radius).abs() > 0.05
            || cpu_backdrop_rim_changed(&self.last_rim, &cpu_rim);

        if need_backdrop {
            self.backdrop_buf
                .resize((card_w as usize) * (card_h as usize) * 4, 0);
            let skin_code = encode_zone_skin_code(&self.zone_frame_style);
            if self.enable_wallpaper_refraction && glass.has_wallpaper_frame() {
                glass.render_overlay_glass_plate_with_rim(
                    self.layout.logical_x,
                    self.layout.logical_y,
                    card_w,
                    card_h,
                    radius,
                    skin_code,
                    false,
                    &cpu_rim,
                    &mut self.backdrop_buf,
                );
            } else {
                glass.render_fresnel_fallback_with_rim(
                    &mut self.backdrop_buf,
                    card_w as usize,
                    card_h as usize,
                    0,
                    0,
                    card_w as usize,
                    card_h as usize,
                    radius,
                    skin_code,
                    0.84,
                    &cpu_rim,
                );
            }
            self.last_sig = sig;
            self.last_sx = self.layout.logical_x;
            self.last_sy = self.layout.logical_y;
            self.last_w = card_w;
            self.last_h = card_h;
            self.last_radius = radius;
            self.last_rim = cpu_rim;
        }

        // Apply 3D fold matrix BEFORE building & presenting primitives so 2× SSAA activates on Frame 1.
        self.apply_spatial_fold_matrix_with_pose(&glass, pose);

        let accent = parse_hex_argb(&self.zone.accent_hex, 0xFF38_BDF8);
        let accent_glow = (accent & 0x00FF_FFFF) | 0x4200_0000;

        let card_opacity = (self.visual.bento_card_opacity as f32).clamp(0.50, 1.0);
        let _ = set_global_card_opacity(self.visual.bento_card_opacity);
        let mut prims: Vec<OverlayPrimitive<'_>> = Vec::with_capacity(80);
        prims.push(OverlayPrimitive::Bitmap(OverlayBitmapLayer {
            pbgra: &self.backdrop_buf,
            src_w: card_w as u32,
            src_h: card_h as u32,
            src_rect: None,
            dst_left: 0.0,
            dst_top: 0.0,
            dst_right: wf,
            dst_bottom: hf,
            opacity: card_opacity,
        }));

        // Cursor-tracking liquid-glass caustic highlight inside card bounds
        if !self.dragging && !self.resizing && self.hover_pointer_active {
            let glow_cx = ((self.hover_pointer_nx + 1.0) * 0.5 * wf).clamp(0.0, wf);
            let glow_cy = ((self.hover_pointer_ny + 1.0) * 0.5 * hf).clamp(0.0, hf);
            let glow_r = (wf.min(hf) * 0.62).max(72.0 * dpi_x);
            prims.push(OverlayPrimitive::PushClip {
                left: 0.0,
                top: 0.0,
                right: wf,
                bottom: hf,
            });
            prims.push(OverlayPrimitive::RadialGlow {
                cx: glow_cx,
                cy: glow_cy,
                rx: glow_r,
                ry: glow_r,
                inner_argb: 0x24FF_FFFF,
                mid_argb: 0x0BD7_ECFF,
                outer_argb: 0x00FF_FFFF,
            });
            prims.push(OverlayPrimitive::PopClip);
        }

        if self.layout.card_kind == BentoCardKind::SingleTile {
            self.push_single_tile_primitives(&mut prims, wf, hf, dpi_x, dpi_y, radius, accent);
        } else {
            self.push_card_header_primitives(
                &mut prims,
                wf,
                dpi_x,
                dpi_y,
                radius,
                accent,
                accent_glow,
            );
            match self.layout.view_mode {
                BentoViewMode::List => {
                    self.push_list_body_primitives(&mut prims, wf, dpi_x, dpi_y, radius, accent);
                }
                BentoViewMode::Icons | BentoViewMode::Grid | BentoViewMode::Auto => {
                    self.push_icon_grid_body_primitives(
                        &mut prims, wf, dpi_x, dpi_y, radius, accent,
                    );
                }
            }
            self.push_hover_scrollbar(&mut prims, wf, dpi_x, dpi_y);
        }

        let edit_now = is_edit_mode();
        if edit_now {
            self.push_edit_mode_chrome(&mut prims, wf, hf, dpi_x, dpi_y, radius);
            if self.layout.card_kind != BentoCardKind::SingleTile {
                self.push_resize_grip(&mut prims, wf, hf, dpi_x, dpi_y);
            }
        }
        self.push_active_interaction_badges(&mut prims, wf, hf, dpi_x, dpi_y, radius);

        // Top-most 2× SSAA analytic Direct2D vector Prismatic Rim (zero diagonal stair-stepping).
        // Always emitted when `vector_rim_mode` is active so `intensity == 0` still renders the
        // adaptive silver / cool-slate hairline in `dcomp.rs` (prevents minimal/dark outline loss).
        if should_emit_zone_vector_rim(&rim) {
            let bg_luma =
                crate::glass::estimate_backdrop_luma_norm(&self.backdrop_buf, card_w, card_h);
            prims.push(OverlayPrimitive::PrismaticRim(OverlayPrismaticRim {
                x: 0.0,
                y: 0.0,
                w: wf,
                h: hf,
                radius,
                stroke_width: (1.55 * dpi_x).max(1.35),
                halo_width: (3.4 * dpi_x).max(2.6),
                bg_luma,
                rim,
            }));
        }

        if self.drop_halo != DropTargetHalo::None {
            self.push_drop_target_halo_primitives(&mut prims, wf, hf, dpi_x, dpi_y, radius);
        }

        if pad_x > 0 || pad_y > 0 {
            crate::glass::offset_overlay_primitives(&mut prims, pad_x as f32, pad_y as f32);
        }
        let dcomp_clip_radius = if pad_x > 0 || pad_y > 0 { 0.0 } else { radius };
        let _ = glass.dcomp_present_primitives(
            self.dcomp_host,
            surf_w,
            surf_h,
            dcomp_clip_radius,
            &prims,
        );
    }

    fn push_single_tile_primitives<'a>(
        &'a self,
        prims: &mut Vec<OverlayPrimitive<'a>>,
        wf: f32,
        hf: f32,
        dpi_x: f32,
        dpi_y: f32,
        radius: f32,
        accent: u32,
    ) {
        let is_hovered =
            self.zone_hovered || matches!(self.hovered_target, Some(SpatialHitTarget::Item(0)));
        let is_selected = self.selected_item == Some(0);
        let is_active_drag = self.dragging && self.drag_moved;
        if is_selected || is_active_drag {
            let wash_alpha = if is_active_drag {
                0x4A00_0000
            } else {
                0x3600_0000
            };
            let edge_alpha = if is_active_drag {
                0xDC00_0000
            } else {
                0x9000_0000
            };
            let wash = (accent & 0x00FF_FFFF) | wash_alpha;
            let edge = (accent & 0x00FF_FFFF) | edge_alpha;
            let inset = 3.0 * dpi_x;
            let hl_l = inset;
            let hl_t = 3.0 * dpi_y;
            let hl_r = (wf - inset).max(hl_l);
            let hl_b = (hf - 3.0 * dpi_y).max(hl_t);
            prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left: hl_l,
                top: hl_t,
                right: hl_r,
                bottom: hl_b,
                radius: resolve_concentric_inner_radius_px(
                    radius,
                    inset,
                    hl_r - hl_l,
                    hl_b - hl_t,
                ),
                fill_argb: wash,
                border_argb: edge,
                border_width: if is_active_drag { 1.85 * dpi_x } else { 1.25 * dpi_x },
            }));
        }

        let Some(item) = self.items.first() else {
            return;
        };
        let eff_icon = self.effective_icon_size();
        let label_base = (self.visual.bento_label_font_size as f32).clamp(8.0, 14.0);
        let label_reserve = (label_base * 1.38 + 8.0) * dpi_y;
        let max_safe = (wf - 10.0 * dpi_x)
            .min(hf - label_reserve - 6.0 * dpi_y)
            .max(20.0 * dpi_x);
        let icon_draw = (eff_icon as f32 * dpi_x).min(max_safe);
        let icon_l = (wf - icon_draw) * 0.5;
        let total_h = icon_draw + 2.0 * dpi_y + label_reserve;
        let icon_t = ((hf - total_h) * 0.5).max(3.0 * dpi_y);
        push_item_icon_or_placeholder(
            prims,
            item,
            icon_l,
            icon_t,
            icon_draw,
            dpi_x,
            dpi_y,
            radius,
            is_hovered && !is_active_drag,
        );

        let lbl_t = icon_t + icon_draw + 2.0 * dpi_y;
        let lbl_b = (hf - 3.0 * dpi_y).max(lbl_t + label_base * 1.25 * dpi_y);
        let lbl_l = 3.0 * dpi_x;
        let lbl_r = (wf - 3.0 * dpi_x).max(lbl_l + 10.0);
        push_desktop_glass_text(
            prims,
            OverlayRichText {
                text: item.label.clone(),
                left: lbl_l,
                top: lbl_t,
                right: lbl_r,
                bottom: lbl_b,
                font_size: (label_base - 0.2).max(7.6) * dpi_y,
                bold: false,
                color_argb: DESKTOP_TEXT_PRIMARY,
                align: OverlayTextAlign::Center,
                valign_top: false,
                wrap: false,
                ellipsis: true,
            },
            dpi_y,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn push_card_header_primitives<'a>(
        &'a self,
        prims: &mut Vec<OverlayPrimitive<'a>>,
        wf: f32,
        dpi_x: f32,
        dpi_y: f32,
        radius: f32,
        accent: u32,
        accent_glow: u32,
    ) {
        if !self.effective_show_header() {
            return;
        }
        let header_h = self.layout.header_h as f32;
        if header_h <= 1.0 {
            return;
        }
        let compact_hdr = header_h <= 26.0 * dpi_y;
        let narrow_card = wf < 110.0 * dpi_x;

        if (is_edit_mode() && self.hovered_target == Some(SpatialHitTarget::Header)) || self.dragging {
            let hl_l = 5.0 * dpi_x;
            let hl_t = 3.0 * dpi_y;
            let hl_r = (wf - 5.0 * dpi_x).max(hl_l);
            let hl_b = (header_h - 2.0 * dpi_y).max(6.0 * dpi_y);
            prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left: hl_l,
                top: hl_t,
                right: hl_r,
                bottom: hl_b,
                radius: resolve_concentric_inner_radius_px(
                    radius,
                    5.0 * dpi_x,
                    hl_r - hl_l,
                    (hl_b - hl_t).max(0.0),
                ),
                fill_argb: GLASS_HOVER_FILL,
                border_argb: GLASS_HOVER_BORDER,
                border_width: 1.2 * dpi_x,
            }));
        }

        let dot_cx = if narrow_card { 12.0 * dpi_x } else { 15.0 * dpi_x };
        let dot_cy = header_h * 0.5;
        let glow_r = if compact_hdr { 5.2 } else { 6.4 };
        let core_r = if compact_hdr { 3.0 } else { 3.6 };
        prims.push(OverlayPrimitive::Ellipse(OverlayEllipse {
            cx: dot_cx,
            cy: dot_cy,
            rx: glow_r * dpi_x,
            ry: glow_r * dpi_y,
            fill_argb: accent_glow,
            border_argb: 0,
            border_width: 0.0,
        }));
        prims.push(OverlayPrimitive::Ellipse(OverlayEllipse {
            cx: dot_cx,
            cy: dot_cy,
            rx: core_r * dpi_x,
            ry: core_r * dpi_y,
            fill_argb: accent,
            border_argb: 0x80FF_FFFF,
            border_width: 1.05 * dpi_x,
        }));

        let title_r = if !narrow_card {
            let count_str = self.items.len().to_string();
            let pill_h = if compact_hdr { 14.5 * dpi_y } else { 17.0 * dpi_y };
            let pill_w = ((count_str.len() as f32 * 6.8 + 14.0) * dpi_x)
                .clamp(22.0 * dpi_x, 42.0 * dpi_x);
            let pill_r = wf - 10.0 * dpi_x;
            let pill_l = (pill_r - pill_w).max(dot_cx + 34.0 * dpi_x);
            let pill_t = (header_h - pill_h) * 0.5;
            prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left: pill_l,
                top: pill_t,
                right: pill_r,
                bottom: pill_t + pill_h,
                radius: resolve_concentric_inner_radius_px(
                    radius,
                    8.0 * dpi_x,
                    (pill_r - pill_l).max(0.0),
                    pill_h,
                ),
                fill_argb: GLASS_PILL_FILL,
                border_argb: GLASS_PILL_BORDER,
                border_width: 1.15 * dpi_x,
            }));
            push_desktop_glass_text(
                prims,
                OverlayRichText {
                    text: count_str,
                    left: pill_l,
                    top: pill_t,
                    right: pill_r,
                    bottom: pill_t + pill_h,
                    font_size: if compact_hdr { 9.2 * dpi_y } else { 10.0 * dpi_y },
                    bold: true,
                    color_argb: DESKTOP_TEXT_PRIMARY,
                    align: OverlayTextAlign::Center,
                    valign_top: false,
                    wrap: false,
                    ellipsis: true,
                },
                dpi_y,
            );
            (pill_l - 6.0 * dpi_x).max(dot_cx + 20.0 * dpi_x)
        } else {
            (wf - 6.0 * dpi_x).max(dot_cx + 14.0 * dpi_x)
        };

        push_desktop_glass_text(
            prims,
            OverlayRichText {
                text: self.zone.name.clone(),
                left: dot_cx + (if narrow_card { 7.5 } else { 10.0 }) * dpi_x,
                top: 0.0,
                right: title_r,
                bottom: header_h,
                font_size: if compact_hdr { 10.4 * dpi_y } else { 11.8 * dpi_y },
                bold: true,
                color_argb: DESKTOP_TEXT_PRIMARY,
                align: OverlayTextAlign::Leading,
                valign_top: false,
                wrap: false,
                ellipsis: true,
            },
            dpi_y,
        );

        prims.push(OverlayPrimitive::Line(OverlayLine {
            x1: 10.0 * dpi_x,
            y1: header_h,
            x2: wf - 10.0 * dpi_x,
            y2: header_h,
            color_argb: GLASS_DIVIDER,
            stroke_width: 1.2 * dpi_y,
        }));
    }

    fn push_icon_grid_body_primitives<'a>(
        &'a self,
        prims: &mut Vec<OverlayPrimitive<'a>>,
        wf: f32,
        dpi_x: f32,
        dpi_y: f32,
        radius: f32,
        accent: u32,
    ) {
        let (body_pad_x, body_top, body_bottom) =
            compute_card_body_bounds(&self.layout, dpi_x, dpi_y);
        let body_w = (wf - body_pad_x * 2.0).max(24.0 * dpi_x);
        let body_h = (body_bottom - body_top).max(24.0 * dpi_y);
        let eff_icon = self.effective_icon_size();
        let label_base = (self.visual.bento_label_font_size as f32).clamp(8.0, 14.0);
        let is_strip = self.layout.view_mode == BentoViewMode::Icons && self.layout.bento_rows == 1;
        let grid_m = compute_card_icon_grid_layout(
            body_w, body_h, eff_icon, label_base, dpi_x, dpi_y, is_strip,
        );
        let cols = grid_m.cols.max(1) as usize;
        let cell_w = grid_m.cell_w;
        let cell_h = grid_m.row_h.round().max(24.0);
        let icon_draw = grid_m.icon_draw;
        let wrap_label = grid_m.wrap_label;

        prims.push(OverlayPrimitive::PushClip {
            left: (body_pad_x - 3.0 * dpi_x).max(4.0 * dpi_x),
            top: body_top,
            right: (wf - (body_pad_x - 3.0 * dpi_x).max(4.0 * dpi_x)).max(body_pad_x + 4.0),
            bottom: body_bottom,
        });

        if self.items.is_empty() {
            push_desktop_glass_text(
                prims,
                OverlayRichText {
                    text: "暂无项目".to_string(),
                    left: body_pad_x,
                    top: body_top,
                    right: wf - body_pad_x,
                    bottom: body_bottom,
                    font_size: 10.6 * dpi_y,
                    bold: false,
                    color_argb: DESKTOP_TEXT_MUTED,
                    align: OverlayTextAlign::Center,
                    valign_top: false,
                    wrap: false,
                    ellipsis: true,
                },
                dpi_y,
            );
        } else {
            let first_vis_row = (self.scroll_y / cell_h).floor().max(0.0) as usize;
            let last_vis_row = (((self.scroll_y + (body_bottom - body_top)) / cell_h).ceil() as usize)
                .saturating_add(1);
            let start_idx = first_vis_row.saturating_mul(cols);
            let end_idx = last_vis_row.saturating_mul(cols).min(self.items.len());

            for idx in start_idx..end_idx {
                let item = &self.items[idx];
                let r = idx / cols;
                let c = idx % cols;
                let cx0 = body_pad_x + c as f32 * cell_w;
                let cy0 = body_top + r as f32 * cell_h - self.scroll_y;
                if cy0 + cell_h <= body_top || cy0 >= body_bottom {
                    continue;
                }

                let icon_l = cx0 + (cell_w - icon_draw) * 0.5;
                let icon_t = cy0 + 3.0 * dpi_y;
                let lbl_t = icon_t + icon_draw + 2.0 * dpi_y;
                let lbl_b = (cy0 + cell_h - 2.0 * dpi_y).max(lbl_t + grid_m.label_font_px * 1.2);
                let lbl_l = cx0 + 2.0 * dpi_x;
                let lbl_r = cx0 + cell_w - 2.0 * dpi_x;

                let is_hovered = self.hovered_target == Some(SpatialHitTarget::Item(idx));
                let is_selected = self.selected_item == Some(idx);
                let is_dragged = self.dragging_item_idx == Some(idx);
                if is_dragged || is_selected {
                    let fill_argb = if is_dragged {
                        (accent & 0x00FF_FFFF) | 0x4800_0000
                    } else {
                        GLASS_SEL_FILL
                    };
                    let border_argb = if is_dragged {
                        (accent & 0x00FF_FFFF) | 0xE200_0000
                    } else {
                        GLASS_SEL_BORDER
                    };
                    let hl_l = cx0 + 2.0 * dpi_x;
                    let hl_t = cy0 + 1.5 * dpi_y;
                    let hl_r = (cx0 + cell_w - 2.0 * dpi_x).max(hl_l);
                    let hl_b = (cy0 + cell_h - 1.5 * dpi_y).max(hl_t);
                    prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                        left: hl_l,
                        top: hl_t,
                        right: hl_r,
                        bottom: hl_b,
                        radius: resolve_concentric_inner_radius_px(
                            radius,
                            9.0 * dpi_x,
                            hl_r - hl_l,
                            hl_b - hl_t,
                        ),
                        fill_argb,
                        border_argb,
                        border_width: if is_dragged { 1.75 * dpi_x } else { 1.2 * dpi_x },
                    }));
                } else if is_hovered {
                    let hl_l = cx0 + 2.0 * dpi_x;
                    let hl_t = cy0 + 1.5 * dpi_y;
                    let hl_r = (cx0 + cell_w - 2.0 * dpi_x).max(hl_l);
                    let hl_b = (cy0 + cell_h - 1.5 * dpi_y).max(hl_t);
                    let hl_rad = resolve_concentric_inner_radius_px(
                        radius,
                        9.0 * dpi_x,
                        hl_r - hl_l,
                        hl_b - hl_t,
                    );
                    prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                        left: hl_l,
                        top: hl_t,
                        right: hl_r,
                        bottom: hl_b,
                        radius: hl_rad,
                        fill_argb: 0x16FF_FFFF,
                        border_argb: 0,
                        border_width: 0.0,
                    }));
                    let line_inset =
                        (hl_rad * 0.65).max(3.0 * dpi_x).min((hl_r - hl_l) * 0.35);
                    if hl_r - hl_l > line_inset * 2.0 + 2.0 {
                        prims.push(OverlayPrimitive::Line(OverlayLine {
                            x1: hl_l + line_inset,
                            y1: hl_t + 0.5 * dpi_y,
                            x2: hl_r - line_inset,
                            y2: hl_t + 0.5 * dpi_y,
                            color_argb: 0x34FF_FFFF,
                            stroke_width: 1.0 * dpi_y,
                        }));
                    }
                }

                push_item_icon_or_placeholder(
                    prims,
                    item,
                    icon_l,
                    icon_t,
                    icon_draw,
                    dpi_x,
                    dpi_y,
                    radius,
                    is_hovered && !is_dragged,
                );

                push_desktop_glass_text(
                    prims,
                    OverlayRichText {
                        text: item.label.clone(),
                        left: lbl_l,
                        top: lbl_t,
                        right: lbl_r,
                        bottom: lbl_b,
                        font_size: grid_m.label_font_px,
                        bold: false,
                        color_argb: DESKTOP_TEXT_PRIMARY,
                        align: OverlayTextAlign::Center,
                        valign_top: wrap_label,
                        wrap: wrap_label,
                        ellipsis: true,
                    },
                    dpi_y,
                );
            }
        }

        prims.push(OverlayPrimitive::PopClip);
    }

    fn push_list_body_primitives<'a>(
        &'a self,
        prims: &mut Vec<OverlayPrimitive<'a>>,
        wf: f32,
        dpi_x: f32,
        dpi_y: f32,
        radius: f32,
        accent: u32,
    ) {
        let (body_pad_x, body_top, body_bottom) =
            compute_card_body_bounds(&self.layout, dpi_x, dpi_y);
        let cols = self.layout.compact_cols.max(1) as usize;
        let cell_w = ((wf - body_pad_x * 2.0) / cols as f32).max(36.0 * dpi_x);
        let row_h = self.layout.cell_h as f32;
        let eff_icon = self.effective_icon_size();
        let icon_scale = eff_icon as f32 / 34.0;
        let label_base = (self.visual.bento_label_font_size as f32).clamp(8.0, 14.0);
        let icon_draw =
            (18.0 * icon_scale * dpi_x).clamp(12.0 * dpi_x, (row_h - 5.0 * dpi_y).max(14.0 * dpi_y));

        prims.push(OverlayPrimitive::PushClip {
            left: 6.0 * dpi_x,
            top: body_top,
            right: wf - 6.0 * dpi_x,
            bottom: body_bottom,
        });

        if self.items.is_empty() {
            push_desktop_glass_text(
                prims,
                OverlayRichText {
                    text: "暂无文档".to_string(),
                    left: body_pad_x,
                    top: body_top,
                    right: wf - body_pad_x,
                    bottom: body_bottom,
                    font_size: 10.8 * dpi_y,
                    bold: false,
                    color_argb: DESKTOP_TEXT_MUTED,
                    align: OverlayTextAlign::Center,
                    valign_top: false,
                    wrap: false,
                    ellipsis: true,
                },
                dpi_y,
            );
        } else {
            let first_vis_row = (self.scroll_y / row_h).floor().max(0.0) as usize;
            let last_vis_row = (((self.scroll_y + (body_bottom - body_top)) / row_h).ceil() as usize)
                .saturating_add(1);
            let start_idx = first_vis_row.saturating_mul(cols);
            let end_idx = last_vis_row.saturating_mul(cols).min(self.items.len());

            for idx in start_idx..end_idx {
                let item = &self.items[idx];
                let r = idx / cols;
                let c = idx % cols;
                let cx0 = body_pad_x + c as f32 * cell_w;
                let cy0 = body_top + r as f32 * row_h - self.scroll_y;
                if cy0 + row_h <= body_top || cy0 >= body_bottom {
                    continue;
                }

                let is_hovered = self.hovered_target == Some(SpatialHitTarget::Item(idx));
                let is_selected = self.selected_item == Some(idx);
                let is_dragged = self.dragging_item_idx == Some(idx);
                let fill = if is_dragged {
                    (accent & 0x00FF_FFFF) | 0x4800_0000
                } else if is_selected {
                    GLASS_SEL_FILL
                } else if is_hovered {
                    0x16FF_FFFF
                } else if r % 2 == 1 {
                    GLASS_ZEBRA_FILL
                } else {
                    0
                };
                if fill != 0 || is_selected || is_hovered || is_dragged {
                    let rl = cx0 + 2.0 * dpi_x;
                    let rt = cy0 + 1.5 * dpi_y;
                    let rr = (cx0 + cell_w - 3.0 * dpi_x).max(rl);
                    let rb = (cy0 + row_h - 1.5 * dpi_y).max(rt);
                    let row_rad = resolve_concentric_inner_radius_px(
                        radius,
                        11.0 * dpi_x,
                        rr - rl,
                        rb - rt,
                    );
                    prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                        left: rl,
                        top: rt,
                        right: rr,
                        bottom: rb,
                        radius: row_rad,
                        fill_argb: fill,
                        border_argb: if is_dragged {
                            (accent & 0x00FF_FFFF) | 0xE200_0000
                        } else if is_selected {
                            GLASS_SEL_BORDER
                        } else {
                            0
                        },
                        border_width: if is_dragged {
                            1.65 * dpi_x
                        } else if is_selected {
                            1.1 * dpi_x
                        } else {
                            0.0
                        },
                    }));
                    if is_hovered && !is_selected && !is_dragged {
                        let line_inset =
                            (row_rad * 0.65).max(3.0 * dpi_x).min((rr - rl) * 0.35);
                        if rr - rl > line_inset * 2.0 + 2.0 {
                            prims.push(OverlayPrimitive::Line(OverlayLine {
                                x1: rl + line_inset,
                                y1: rt + 0.5 * dpi_y,
                                x2: rr - line_inset,
                                y2: rt + 0.5 * dpi_y,
                                color_argb: 0x34FF_FFFF,
                                stroke_width: 1.0 * dpi_y,
                            }));
                        }
                    }
                }

                let icon_l = cx0 + 5.0 * dpi_x;
                let icon_t = cy0 + (row_h - icon_draw) * 0.5;
                push_item_icon_or_placeholder(
                    prims,
                    item,
                    icon_l,
                    icon_t,
                    icon_draw,
                    dpi_x,
                    dpi_y,
                    radius,
                    is_hovered && !is_dragged,
                );

                let ext_badge = extract_short_ext_badge(item);
                let badge_w = ((ext_badge.len() as f32 * 5.2 + 10.0) * dpi_x)
                    .clamp(24.0 * dpi_x, 38.0 * dpi_x);
                let badge_h = 14.5 * dpi_y;
                let badge_r = cx0 + cell_w - 6.0 * dpi_x;
                let badge_l = (badge_r - badge_w).max(icon_l + icon_draw + 24.0 * dpi_x);
                let badge_t = cy0 + (row_h - badge_h) * 0.5;

                if badge_l > icon_l + icon_draw + 22.0 * dpi_x {
                    prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                        left: badge_l,
                        top: badge_t,
                        right: badge_r,
                        bottom: badge_t + badge_h,
                        radius: resolve_concentric_inner_radius_px(
                            radius,
                            12.0 * dpi_x,
                            (badge_r - badge_l).max(0.0),
                            badge_h,
                        ),
                        fill_argb: GLASS_PILL_FILL,
                        border_argb: GLASS_PILL_BORDER,
                        border_width: 0.9 * dpi_x,
                    }));
                    push_desktop_glass_text(
                        prims,
                        OverlayRichText {
                            text: ext_badge,
                            left: badge_l,
                            top: badge_t,
                            right: badge_r,
                            bottom: badge_t + badge_h,
                            font_size: 8.0 * dpi_y,
                            bold: true,
                            color_argb: DESKTOP_TEXT_SECONDARY,
                            align: OverlayTextAlign::Center,
                            valign_top: false,
                            wrap: false,
                            ellipsis: true,
                        },
                        dpi_y,
                    );
                }

                let lbl_l = icon_l + icon_draw + 5.0 * dpi_x;
                let lbl_r = (badge_l - 4.0 * dpi_x).max(lbl_l + 12.0 * dpi_x);
                push_desktop_glass_text(
                    prims,
                    OverlayRichText {
                        text: item.label.clone(),
                        left: lbl_l,
                        top: cy0,
                        right: lbl_r,
                        bottom: cy0 + row_h,
                        font_size: (label_base + 0.4).min(15.0) * dpi_y,
                        bold: false,
                        color_argb: DESKTOP_TEXT_PRIMARY,
                        align: OverlayTextAlign::Leading,
                        valign_top: false,
                        wrap: false,
                        ellipsis: true,
                    },
                    dpi_y,
                );
            }
        }

        prims.push(OverlayPrimitive::PopClip);
    }

    fn push_hover_scrollbar<'a>(
        &self,
        prims: &mut Vec<OverlayPrimitive<'a>>,
        wf: f32,
        dpi_x: f32,
        dpi_y: f32,
    ) {
        let max_scroll = compute_max_scroll_y(&self.layout, dpi_y, self.items.len());
        if max_scroll <= 1.0 || (!self.zone_hovered && !self.scroll_indicator_active) {
            return;
        }
        let (_, body_top, body_bottom) = compute_card_body_bounds(&self.layout, dpi_x, dpi_y);
        let track_t = body_top + 3.0 * dpi_y;
        let track_h = (body_bottom - body_top - 6.0 * dpi_y).max(16.0);
        let total_content = track_h + max_scroll;
        let thumb_h = ((track_h / total_content) * track_h).clamp(18.0 * dpi_y, track_h * 0.82);
        let ratio = (self.scroll_y / max_scroll).clamp(0.0, 1.0);
        let thumb_t = track_t + ratio * (track_h - thumb_h);
        let sb_w = 2.6 * dpi_x;
        let sb_r = wf - 4.5 * dpi_x;
        prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
            left: sb_r - sb_w,
            top: thumb_t,
            right: sb_r,
            bottom: thumb_t + thumb_h,
            radius: sb_w * 0.5,
            fill_argb: 0x55FF_FFFF,
            border_argb: 0,
            border_width: 0.0,
        }));
    }

    fn push_edit_mode_chrome<'a>(
        &self,
        prims: &mut Vec<OverlayPrimitive<'a>>,
        wf: f32,
        hf: f32,
        dpi_x: f32,
        dpi_y: f32,
        radius: f32,
    ) {
        // Ultra-clean VisionOS frosted-white hairline (zero CAD dots, zero harsh neon border)
        let is_active = self.zone_hovered
            || self.dragging
            || self.resizing
            || self.dragging_item_idx.is_some();
        let hairline_argb = if is_active { 0x68FF_FFFF } else { 0x38FF_FFFF };
        let el = 1.0 * dpi_x;
        let et = 1.0 * dpi_y;
        let er = (wf - 1.0 * dpi_x).max(2.0);
        let eb = (hf - 1.0 * dpi_y).max(2.0);
        prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
            left: el,
            top: et,
            right: er,
            bottom: eb,
            radius: resolve_concentric_inner_radius_px(
                radius,
                1.0 * dpi_x,
                (er - el).max(0.0),
                (eb - et).max(0.0),
            ),
            fill_argb: 0,
            border_argb: hairline_argb,
            border_width: 1.0 * dpi_x,
        }));
    }

    fn push_resize_grip<'a>(
        &self,
        prims: &mut Vec<OverlayPrimitive<'a>>,
        wf: f32,
        hf: f32,
        dpi_x: f32,
        dpi_y: f32,
    ) {
        // Minimalist bottom-right frosted-white corner chevron grip (2 delicate diagonal micro-ticks)
        let grip_active =
            self.resizing || self.hovered_target == Some(SpatialHitTarget::ResizeHandle);
        let grip_color = if grip_active { 0xE0FF_FFFF } else { 0x72FF_FFFF };
        let stroke = if grip_active { 1.55 * dpi_x } else { 1.15 * dpi_x };
        prims.push(OverlayPrimitive::Line(OverlayLine {
            x1: wf - 13.0 * dpi_x,
            y1: hf - 5.5 * dpi_y,
            x2: wf - 5.5 * dpi_x,
            y2: hf - 13.0 * dpi_y,
            color_argb: grip_color,
            stroke_width: stroke,
        }));
        prims.push(OverlayPrimitive::Line(OverlayLine {
            x1: wf - 9.0 * dpi_x,
            y1: hf - 5.5 * dpi_y,
            x2: wf - 5.5 * dpi_x,
            y2: hf - 9.0 * dpi_y,
            color_argb: grip_color,
            stroke_width: stroke,
        }));
    }

    fn push_active_interaction_badges<'a>(
        &self,
        prims: &mut Vec<OverlayPrimitive<'a>>,
        wf: f32,
        hf: f32,
        dpi_x: f32,
        dpi_y: f32,
        radius: f32,
    ) {
        // Sleek frosted live shape badge during resize drag
        if self.resizing {
            let badge = format_bento_shape_badge(
                self.layout.bento_cols,
                self.layout.bento_rows,
                self.layout.view_mode,
            );
            let pill_h = (24.0 * dpi_y).min((hf - 10.0 * dpi_y).max(18.0 * dpi_y));
            let pill_w = (98.0 * dpi_x).min((wf - 10.0 * dpi_x).max(48.0 * dpi_x));
            let pill_l = (wf - pill_w) * 0.5;
            let pill_t = (hf - pill_h) * 0.5;
            prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left: pill_l,
                top: pill_t,
                right: pill_l + pill_w,
                bottom: pill_t + pill_h,
                radius: resolve_concentric_inner_radius_px(radius, 6.0 * dpi_x, pill_w, pill_h),
                fill_argb: 0xB80E_131C,
                border_argb: 0x44FF_FFFF,
                border_width: 1.0 * dpi_x,
            }));
            prims.push(OverlayPrimitive::Text(OverlayRichText {
                text: badge,
                left: pill_l + 4.0 * dpi_x,
                top: pill_t,
                right: pill_l + pill_w - 4.0 * dpi_x,
                bottom: pill_t + pill_h,
                font_size: 10.6 * dpi_y,
                bold: true,
                color_argb: DESKTOP_TEXT_PRIMARY,
                align: OverlayTextAlign::Center,
                valign_top: false,
                wrap: false,
                ellipsis: true,
            }));
        } else if self.dragging_item_idx.is_some()
            && self.layout.card_kind != BentoCardKind::SingleTile
        {
            let pill_h = (20.0 * dpi_y).min((hf - 8.0 * dpi_y).max(16.0 * dpi_y));
            let pill_w = (124.0 * dpi_x).min((wf - 12.0 * dpi_x).max(52.0 * dpi_x));
            let pill_l = (wf - pill_w) * 0.5;
            let pill_t = (hf - pill_h - 6.0 * dpi_y).max(4.0 * dpi_y);
            prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left: pill_l,
                top: pill_t,
                right: pill_l + pill_w,
                bottom: pill_t + pill_h,
                radius: resolve_concentric_inner_radius_px(radius, 6.0 * dpi_x, pill_w, pill_h),
                fill_argb: 0xB80E_131C,
                border_argb: 0x44FF_FFFF,
                border_width: 1.0 * dpi_x,
            }));
            prims.push(OverlayPrimitive::Text(OverlayRichText {
                text: "拖出独立 · 拖入合并".to_string(),
                left: pill_l + 4.0 * dpi_x,
                top: pill_t,
                right: pill_l + pill_w - 4.0 * dpi_x,
                bottom: pill_t + pill_h,
                font_size: 9.4 * dpi_y,
                bold: true,
                color_argb: DESKTOP_TEXT_PRIMARY,
                align: OverlayTextAlign::Center,
                valign_top: false,
                wrap: false,
                ellipsis: true,
            }));
        }
    }

    fn push_drop_target_halo_primitives<'a>(
        &self,
        prims: &mut Vec<OverlayPrimitive<'a>>,
        wf: f32,
        hf: f32,
        dpi_x: f32,
        dpi_y: f32,
        radius: f32,
    ) {
        let (sheen_argb, mist_argb, rim_argb, badge_text) = match self.drop_halo {
            DropTargetHalo::None => return,
            DropTargetHalo::MergeSingle => (
                0x166E_E7B7u32,
                0x286E_E7B7u32,
                0xC8A7_F3D0u32,
                "⊕ 松手合并成盒",
            ),
            DropTargetHalo::AbsorbBox => (
                0x1693_C5FDu32,
                0x2893_C5FDu32,
                0xC8BF_DBFEu32,
                "↘ 松手归入此盒",
            ),
        };

        // 1. Subtle 3.0*dpi outer mist whisper
        let m_l = 0.5 * dpi_x;
        let m_t = 0.5 * dpi_y;
        let m_r = (wf - 0.5 * dpi_x).max(4.0);
        let m_b = (hf - 0.5 * dpi_y).max(4.0);
        prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
            left: m_l,
            top: m_t,
            right: m_r,
            bottom: m_b,
            radius: resolve_concentric_inner_radius_px(
                radius,
                0.5 * dpi_x,
                (m_r - m_l).max(0.0),
                (m_b - m_t).max(0.0),
            ),
            fill_argb: 0,
            border_argb: mist_argb,
            border_width: 3.0 * dpi_x,
        }));

        // 2. Refined VisionOS soft frosted inner sheen + single crisp 1.4*dpi luminous rim
        let s_l = 1.0 * dpi_x;
        let s_t = 1.0 * dpi_y;
        let s_r = (wf - 1.0 * dpi_x).max(4.0);
        let s_b = (hf - 1.0 * dpi_y).max(4.0);
        prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
            left: s_l,
            top: s_t,
            right: s_r,
            bottom: s_b,
            radius: resolve_concentric_inner_radius_px(
                radius,
                1.0 * dpi_x,
                (s_r - s_l).max(0.0),
                (s_b - s_t).max(0.0),
            ),
            fill_argb: sheen_argb,
            border_argb: rim_argb,
            border_width: 1.4 * dpi_x,
        }));

        // 3. Sleek translucent glass pill badge near bottom center
        let is_compact = wf < 96.0 * dpi_x;
        let pill_h = (if is_compact { 18.0 } else { 22.0 } * dpi_y)
            .min((hf - 8.0 * dpi_y).max(15.0 * dpi_y));
        let pill_w = if is_compact {
            (wf - 4.0 * dpi_x).max(48.0 * dpi_x)
        } else {
            (126.0 * dpi_x).min((wf - 10.0 * dpi_x).max(58.0 * dpi_x))
        };
        let pill_l = (wf - pill_w) * 0.5;
        let pill_t = (hf - pill_h - (if is_compact { 4.0 } else { 7.0 }) * dpi_y).max(3.0 * dpi_y);
        prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
            left: pill_l,
            top: pill_t,
            right: pill_l + pill_w,
            bottom: pill_t + pill_h,
            radius: resolve_concentric_inner_radius_px(radius, 6.0 * dpi_x, pill_w, pill_h),
            fill_argb: 0xB00E_131C,
            border_argb: 0x46FF_FFFF,
            border_width: 1.0 * dpi_x,
        }));
        prims.push(OverlayPrimitive::Text(OverlayRichText {
            text: badge_text.to_string(),
            left: pill_l + 3.0 * dpi_x,
            top: pill_t,
            right: pill_l + pill_w - 3.0 * dpi_x,
            bottom: pill_t + pill_h,
            font_size: (if is_compact { 7.8 } else { 9.8 }) * dpi_y,
            bold: true,
            color_argb: DESKTOP_TEXT_PRIMARY,
            align: OverlayTextAlign::Center,
            valign_top: false,
            wrap: false,
            ellipsis: true,
        }));
    }
}

#[allow(clippy::too_many_arguments)]
fn push_item_icon_or_placeholder<'a>(
    prims: &mut Vec<OverlayPrimitive<'a>>,
    item: &'a SpatialZoneItem,
    icon_l: f32,
    icon_t: f32,
    icon_draw: f32,
    dpi_x: f32,
    dpi_y: f32,
    outer_radius: f32,
    is_hovered: bool,
) {
    let (draw_l, draw_t, draw_sz) = if is_hovered {
        let icon_cx = icon_l + icon_draw * 0.5;
        let icon_bottom = icon_t + icon_draw;
        prims.push(OverlayPrimitive::RadialGlow {
            cx: icon_cx,
            cy: icon_bottom + 2.0 * dpi_y,
            rx: icon_draw * 0.46,
            ry: icon_draw * 0.16,
            inner_argb: 0x3800_0000,
            mid_argb: 0x1400_0000,
            outer_argb: 0x0000_0000,
        });
        let scaled = icon_draw * 1.08;
        let delta = (scaled - icon_draw) * 0.5;
        (icon_l - delta, icon_t - delta - 2.5 * dpi_y, scaled)
    } else {
        (icon_l, icon_t, icon_draw)
    };

    if let Some(sp) = item.sprite.as_ref() {
        let src_w = sp.w.max(1) as u32;
        let src_h = sp.h.max(1) as u32;
        let (dst_left, dst_top, dst_right, dst_bottom) = if src_w == src_h {
            (draw_l, draw_t, draw_l + draw_sz, draw_t + draw_sz)
        } else {
            let scale = (draw_sz / src_w as f32).min(draw_sz / src_h as f32);
            let fit_w = src_w as f32 * scale;
            let fit_h = src_h as f32 * scale;
            let l = draw_l + (draw_sz - fit_w) * 0.5;
            let t = draw_t + (draw_sz - fit_h) * 0.5;
            (l, t, l + fit_w, t + fit_h)
        };
        prims.push(OverlayPrimitive::Bitmap(OverlayBitmapLayer {
            pbgra: &sp.pbgra,
            src_w,
            src_h,
            src_rect: None,
            dst_left,
            dst_top,
            dst_right,
            dst_bottom,
            opacity: 1.0,
        }));
    } else {
        let pl = draw_l + 2.0 * dpi_x;
        let pt = draw_t + 2.0 * dpi_y;
        let pr = (draw_l + draw_sz - 2.0 * dpi_x).max(pl);
        let pb = (draw_t + draw_sz - 2.0 * dpi_y).max(pt);
        prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
            left: pl,
            top: pt,
            right: pr,
            bottom: pb,
            radius: resolve_concentric_inner_radius_px(
                outer_radius,
                10.0 * dpi_x,
                pr - pl,
                pb - pt,
            ),
            fill_argb: 0x38FF_FFFF,
            border_argb: 0x64FF_FFFF,
            border_width: 1.1 * dpi_x,
        }));
    }
}

#[cfg(test)]
mod render_tests {
    use super::*;

    #[test]
    fn zone_vector_rim_remains_enabled_at_zero_intensity_and_skips_pose_cpu_rebuilds() {
        let mut zero_rim = PrismaticRimParams::disabled();
        zero_rim.vector_rim_mode = true;
        assert!(should_emit_zone_vector_rim(&zero_rim));

        // Dragging 3D tilt angle in vector_rim_mode must not force full-card CPU backdrop rebuilds
        let rim_a = PrismaticRimParams {
            intensity: 0.72,
            hover_boost: 0.0,
            yaw_deg: 4.0,
            pitch_deg: -1.0,
            norm_x: -0.6,
            norm_y: 0.0,
            vector_rim_mode: true,
        };
        let rim_b = PrismaticRimParams {
            yaw_deg: 14.0,
            pitch_deg: 3.0,
            hover_boost: 0.35,
            ..rim_a
        };
        assert!(!cpu_backdrop_rim_changed(&rim_a, &rim_b));

        // Crossing 0% <-> >0% or large intensity jump still refreshes bevel dispersion
        assert!(cpu_backdrop_rim_changed(&rim_a, &zero_rim));
        let rim_c = PrismaticRimParams {
            intensity: 0.90,
            ..rim_a
        };
        assert!(cpu_backdrop_rim_changed(&rim_a, &rim_c));
    }
}
