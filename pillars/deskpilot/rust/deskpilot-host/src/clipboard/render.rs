//! Clipboard overlay DirectComposition Liquid Glass renderer (ClipboardOverlayState::present_glass).

use super::*;

pub(super) fn popup_readability_veil_alpha(skin: GlassSkin, live_luma: Option<u8>) -> f32 {
    let base = match live_luma {
        Some(luma) if luma > 155 => {
            let t = ((luma as f32) - 155.0) / 100.0;
            0.28 + 0.22 * t.clamp(0.0, 1.0)
        }
        Some(luma) => {
            let t = (luma as f32) / 155.0;
            0.16 + 0.12 * t.clamp(0.0, 1.0)
        }
        None => 0.22,
    };
    match skin {
        GlassSkin::Obsidian => (base - 0.06).max(0.10),
        _ => base,
    }
}

pub(super) fn apply_popup_readability_veil(pbgra: &mut [u8], veil_alpha: f32) {
    let va = veil_alpha.clamp(0.0, 0.72);
    if va <= 0.001 {
        return;
    }
    let keep = 1.0 - va;
    const VEIL_B: f32 = 24.0;
    const VEIL_G: f32 = 14.0;
    const VEIL_R: f32 = 10.0;
    for px in pbgra.chunks_exact_mut(4) {
        let a = px[3];
        if a == 0 {
            continue;
        }
        let af = a as f32;
        let add_s = va * (af * (1.0 / 255.0));
        px[0] = (px[0] as f32 * keep + VEIL_B * add_s).round().clamp(0.0, af) as u8;
        px[1] = (px[1] as f32 * keep + VEIL_G * add_s).round().clamp(0.0, af) as u8;
        px[2] = (px[2] as f32 * keep + VEIL_R * add_s).round().clamp(0.0, af) as u8;
    }
}

impl ClipboardOverlayState {
    pub(super) fn present_glass(&mut self) {
        let Some(glass) = self.glass.as_ref() else {
            return;
        };
        if self.hwnd.is_null() || self.dcomp_host.is_null() {
            return;
        }
        let mut rc: RECT = unsafe { core::mem::zeroed() };
        if unsafe { GetClientRect(self.hwnd, &mut rc) } == 0 {
            return;
        }
        let cw = (rc.right - rc.left).max(1);
        let ch = (rc.bottom - rc.top).max(1);
        self.surface_w = cw;
        self.surface_h = ch;
        let mut wrc: RECT = unsafe { core::mem::zeroed() };
        let (win_l, win_t) = if unsafe { GetWindowRect(self.hwnd, &mut wrc) } != 0 {
            (wrc.left, wrc.top)
        } else {
            (0, 0)
        };
        let sx = self.sx();
        let sy = self.sy();
        let corner_r = 20.0 * sx.min(sy);
        let backdrop_sig = if self.live_backdrop.is_some() {
            self.live_backdrop_gen | (1u64 << 63)
        } else {
            glass.wallpaper_signature()
        };
        let cache_key = (win_l, win_t, cw, ch, self.skin_code, backdrop_sig);
        if self.glass_cache_key != Some(cache_key) {
            let skin = GlassSkin::from_code(self.skin_code);
            if let Some(mut plate) = render_popup_glass_plate_with_live(
                skin,
                win_l,
                win_t,
                cw as u32,
                ch as u32,
                corner_r,
                0,
                self.live_backdrop.as_ref(),
            ) {
                let veil_alpha = popup_readability_veil_alpha(
                    skin,
                    self.live_backdrop.as_ref().map(|b| b.luma),
                );
                apply_popup_readability_veil(&mut plate, veil_alpha);
                self.backdrop_buf = plate;
                self.has_cached_plate = true;
            } else {
                self.has_cached_plate = false;
            }
            self.glass_cache_key = Some(cache_key);
        }
        let has_plate = self.has_cached_plate
            && self.backdrop_buf.len() == (cw as usize) * (ch as usize) * 4;

        let fw = cw as f32;
        let fh = ch as f32;
        let mut prims: Vec<OverlayPrimitive<'_>> = Vec::with_capacity(96);
        if has_plate {
            prims.push(OverlayPrimitive::Bitmap(OverlayBitmapLayer {
                pbgra: &self.backdrop_buf,
                src_w: cw as u32,
                src_h: ch as u32,
                src_rect: None,
                dst_left: 0.0,
                dst_top: 0.0,
                dst_right: fw,
                dst_bottom: fh,
                opacity: 1.0,
            }));
        }

        // Row 0: Header ("📋 剪贴板历史  N 条" + [清空] [✕])
        prims.push(OverlayPrimitive::Text(OverlayRichText {
            text: format!("📋 剪贴板历史  ({} 条)", self.store.entries.len()),
            left: 18.0 * sx,
            top: 12.0 * sy,
            right: fw - 108.0 * sx,
            bottom: 40.0 * sy,
            font_size: 14.5 * sy,
            bold: true,
            color_argb: 0xFFFF_FFFF,
            align: OverlayTextAlign::Leading,
            valign_top: false,
            wrap: false,
            ellipsis: true,
        }));
        self.clear_rect = (fw - 96.0 * sx, 14.0 * sy, fw - 48.0 * sx, 38.0 * sy);
        self.close_rect = (fw - 42.0 * sx, 14.0 * sy, fw - 16.0 * sx, 38.0 * sy);
        prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
            left: self.clear_rect.0,
            top: self.clear_rect.1,
            right: self.clear_rect.2,
            bottom: self.clear_rect.3,
            radius: 10.0 * sy,
            fill_argb: 0x22FF_FFFF,
            border_argb: 0x3CFF_FFFF,
            border_width: 1.0 * sy,
        }));
        prims.push(OverlayPrimitive::Text(OverlayRichText {
            text: "清空".to_string(),
            left: self.clear_rect.0,
            top: self.clear_rect.1,
            right: self.clear_rect.2,
            bottom: self.clear_rect.3,
            font_size: 11.5 * sy,
            bold: false,
            color_argb: 0xFFF1_F5F9,
            align: OverlayTextAlign::Center,
            valign_top: false,
            wrap: false,
            ellipsis: false,
        }));
        prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
            left: self.close_rect.0,
            top: self.close_rect.1,
            right: self.close_rect.2,
            bottom: self.close_rect.3,
            radius: 10.0 * sy,
            fill_argb: 0x22FF_FFFF,
            border_argb: 0x3CFF_FFFF,
            border_width: 1.0 * sy,
        }));
        prims.push(OverlayPrimitive::Text(OverlayRichText {
            text: "✕".to_string(),
            left: self.close_rect.0,
            top: self.close_rect.1,
            right: self.close_rect.2,
            bottom: self.close_rect.3,
            font_size: 11.5 * sy,
            bold: false,
            color_argb: 0xFFF1_F5F9,
            align: OverlayTextAlign::Center,
            valign_top: false,
            wrap: false,
            ellipsis: false,
        }));

        // Row 1: Search Bar Pill with Chinese IME Pre-edit Underline & Caret
        let search_t = 48.0 * sy;
        let search_b = 84.0 * sy;
        let input_l = 48.0 * sx;
        let input_r = fw - 24.0 * sx;
        let input_font = 13.0 * sy;
        prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
            left: 16.0 * sx,
            top: search_t,
            right: fw - 16.0 * sx,
            bottom: search_b,
            radius: 13.0 * sy,
            fill_argb: 0x20FF_FFFF,
            border_argb: 0x52FF_FFFF,
            border_width: 1.0 * sy,
        }));
        prims.push(OverlayPrimitive::Text(OverlayRichText {
            text: "🔍".to_string(),
            left: 24.0 * sx,
            top: search_t,
            right: 46.0 * sx,
            bottom: search_b,
            font_size: 12.5 * sy,
            bold: false,
            color_argb: 0xD2FF_FFFF,
            align: OverlayTextAlign::Center,
            valign_top: false,
            wrap: false,
            ellipsis: false,
        }));
        let (display_query, comp_start, comp_end) = self.search_edit.display_text_with_composition();
        if display_query.is_empty() {
            prims.push(OverlayPrimitive::Text(OverlayRichText {
                text: "直接输入关键词实时过滤剪贴板历史...".to_string(),
                left: input_l,
                top: search_t,
                right: input_r,
                bottom: search_b,
                font_size: 12.8 * sy,
                bold: false,
                color_argb: 0x98E2_E8F0,
                align: OverlayTextAlign::Leading,
                valign_top: false,
                wrap: false,
                ellipsis: true,
            }));
        } else {
            if self.search_edit.composition.is_empty() {
                if let Some((sel_s, sel_e)) = self.search_edit.selection_range() {
                    let x0 = if sel_s == 0 {
                        0.0
                    } else {
                        measure_text_size(&display_query[..sel_s], input_font, true, 1200.0 * sx, false).0
                    };
                    let x1 = measure_text_size(&display_query[..sel_e], input_font, true, 1200.0 * sx, false).0;
                    let sl = (input_l + x0).min(input_r);
                    let sr = (input_l + x1).min(input_r);
                    if sr > sl + 1.0 {
                        prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                            left: sl,
                            top: search_t + 6.0 * sy,
                            right: sr,
                            bottom: search_b - 6.0 * sy,
                            radius: 4.0 * sy,
                            fill_argb: 0x6638_BDF8,
                            border_argb: 0,
                            border_width: 0.0,
                        }));
                    }
                }
            }
            if comp_start < comp_end {
                let u0 = if comp_start == 0 {
                    0.0
                } else {
                    measure_text_size(&display_query[..comp_start], input_font, true, 1200.0 * sx, false).0
                };
                let u1 = measure_text_size(&display_query[..comp_end], input_font, true, 1200.0 * sx, false).0;
                let ul = (input_l + u0).min(input_r);
                let ur = (input_l + u1).min(input_r);
                if ur > ul + 1.0 {
                    prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                        left: ul,
                        top: search_t + 6.0 * sy,
                        right: ur,
                        bottom: search_b - 6.0 * sy,
                        radius: 4.0 * sy,
                        fill_argb: 0x2E7D_D3FC,
                        border_argb: 0,
                        border_width: 0.0,
                    }));
                    prims.push(OverlayPrimitive::Line(OverlayLine {
                        x1: ul,
                        y1: search_b - 6.5 * sy,
                        x2: ur,
                        y2: search_b - 6.5 * sy,
                        color_argb: 0xFF7D_D3FC,
                        stroke_width: 1.6 * sy,
                    }));
                }
            }
            prims.push(OverlayPrimitive::Text(OverlayRichText {
                text: display_query.clone(),
                left: input_l,
                top: search_t,
                right: input_r,
                bottom: search_b,
                font_size: input_font,
                bold: true,
                color_argb: 0xFFFF_FFFF,
                align: OverlayTextAlign::Leading,
                valign_top: false,
                wrap: false,
                ellipsis: true,
            }));
            let caret_byte = self.search_edit.caret_byte_in_display();
            let tw = if caret_byte == 0 {
                0.0
            } else {
                measure_text_size(&display_query[..caret_byte], input_font, true, 1200.0 * sx, false).0
            };
            let cx = (input_l + tw + 1.0 * sx).min(input_r - 2.0 * sx);
            prims.push(OverlayPrimitive::Line(OverlayLine {
                x1: cx,
                y1: search_t + 8.0 * sy,
                x2: cx,
                y2: search_b - 8.0 * sy,
                color_argb: 0xEEFF_FFFF,
                stroke_width: 1.4 * sx,
            }));
        }

        // Row 2: Category Filter Pills
        self.filter_rects.clear();
        let mut px = 16.0 * sx;
        for &(code, label) in FILTERS {
            let pw = 56.0 * sx;
            let active = self.active_filter == code;
            let pt = 94.0 * sy;
            let pb = 120.0 * sy;
            self.filter_rects.push((code, px, pt, px + pw, pb));
            prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left: px,
                top: pt,
                right: px + pw,
                bottom: pb,
                radius: 12.0 * sy,
                fill_argb: if active { 0x44FF_FFFF } else { 0x16FF_FFFF },
                border_argb: if active { 0xA8FF_FFFF } else { 0x26FF_FFFF },
                border_width: 1.0 * sy,
            }));
            prims.push(OverlayPrimitive::Text(OverlayRichText {
                text: label.to_string(),
                left: px,
                top: pt,
                right: px + pw,
                bottom: pb,
                font_size: 11.8 * sy,
                bold: active,
                color_argb: if active { 0xFFFF_FFFF } else { 0xDCE2_E8F0 },
                align: OverlayTextAlign::Center,
                valign_top: false,
                wrap: false,
                ellipsis: false,
            }));
            px += pw + 8.0 * sx;
        }
        prims.push(OverlayPrimitive::Line(OverlayLine {
            x1: 16.0 * sx,
            y1: 128.0 * sy,
            x2: fw - 16.0 * sx,
            y2: 128.0 * sy,
            color_argb: 0x26FF_FFFF,
            stroke_width: 1.0 * sy,
        }));

        // Row 3: Scrollable Entry Cards
        let list_top = self.list_top_px();
        let footer_h = self.footer_h_px();
        let row_h = self.row_h_px();
        let list_bot = fh - footer_h - 6.0 * sy;
        let list_h = (list_bot - list_top).max(row_h);
        let total_h = self.visible_indices.len() as f32 * row_h;
        self.scroll_px = self.scroll_px.clamp(0.0, (total_h - list_h).max(0.0));
        self.row_action_rects.clear();

        prims.push(OverlayPrimitive::PushClip {
            left: 12.0 * sx,
            top: list_top,
            right: fw - 12.0 * sx,
            bottom: list_bot,
        });

        if self.visible_indices.is_empty() {
            prims.push(OverlayPrimitive::Text(OverlayRichText {
                text: "暂无剪贴板记录（敏感密钥与密码已自动过滤）".to_string(),
                left: 22.0 * sx,
                top: list_top + 24.0 * sy,
                right: fw - 22.0 * sx,
                bottom: list_top + 60.0 * sy,
                font_size: 13.0 * sy,
                bold: false,
                color_argb: 0xCCE2_E8F0,
                align: OverlayTextAlign::Leading,
                valign_top: false,
                wrap: false,
                ellipsis: true,
            }));
        } else {
            for (vis_idx, &store_idx) in self.visible_indices.iter().enumerate() {
                let top = list_top + vis_idx as f32 * row_h - self.scroll_px;
                let bot = top + row_h - 6.0 * sy;
                if bot < list_top || top > list_bot {
                    continue;
                }
                let entry = &self.store.entries[store_idx];
                let is_sel = vis_idx == self.selected;
                let is_hov = self.hover_idx == Some(vis_idx);
                let fill_argb = if is_sel {
                    0x38FF_FFFF
                } else if is_hov {
                    0x24FF_FFFF
                } else {
                    0x4C0F_172A
                };
                let border_argb = if is_sel {
                    0xCC7D_D3FC
                } else if is_hov {
                    0x66BA_E6FD
                } else {
                    0x24FF_FFFF
                };
                prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                    left: 16.0 * sx,
                    top,
                    right: fw - 20.0 * sx,
                    bottom: bot,
                    radius: 11.0 * sy,
                    fill_argb,
                    border_argb,
                    border_width: 1.0 * sy,
                }));

                // Kind badge pill
                let (kind_lbl, kind_col) = match entry.kind {
                    ClipboardKind::Text => ("文本", 0xA03B_82F6),
                    ClipboardKind::Image => ("图片", 0xA0A8_55F7),
                    ClipboardKind::Files => ("文件", 0xA00E_A5E9),
                };
                prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                    left: 24.0 * sx,
                    top: top + 8.0 * sy,
                    right: 58.0 * sx,
                    bottom: top + 24.0 * sy,
                    radius: 6.0 * sy,
                    fill_argb: kind_col,
                    border_argb: 0,
                    border_width: 0.0,
                }));
                prims.push(OverlayPrimitive::Text(OverlayRichText {
                    text: kind_lbl.to_string(),
                    left: 24.0 * sx,
                    top: top + 8.0 * sy,
                    right: 58.0 * sx,
                    bottom: top + 24.0 * sy,
                    font_size: 10.0 * sy,
                    bold: true,
                    color_argb: 0xFFFF_FFFF,
                    align: OverlayTextAlign::Center,
                    valign_top: false,
                    wrap: false,
                    ellipsis: false,
                }));

                let mut text_l = 64.0 * sx;
                if entry.kind == ClipboardKind::Image && !entry.thumb_pbgra.is_empty() {
                    prims.push(OverlayPrimitive::Bitmap(OverlayBitmapLayer {
                        pbgra: &entry.thumb_pbgra,
                        src_w: entry.thumb_w,
                        src_h: entry.thumb_h,
                        src_rect: None,
                        dst_left: 64.0 * sx,
                        dst_top: top + 7.0 * sy,
                        dst_right: 112.0 * sx,
                        dst_bottom: top + 43.0 * sy,
                        opacity: 1.0,
                    }));
                    text_l = 120.0 * sx;
                }

                // Pin & Delete micro buttons on the right
                let pin_l = fw - 76.0 * sx;
                let pin_r = fw - 52.0 * sx;
                let del_l = fw - 48.0 * sx;
                let del_r = fw - 26.0 * sx;
                let act_t = top + 14.0 * sy;
                let act_b = top + 36.0 * sy;
                self.row_action_rects.push((store_idx, pin_l, act_t, pin_r, act_b, true));
                self.row_action_rects.push((store_idx, del_l, act_t, del_r, act_b, false));

                prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                    left: pin_l,
                    top: act_t,
                    right: pin_r,
                    bottom: act_b,
                    radius: 6.0 * sy,
                    fill_argb: if entry.pinned { 0x88F5_9E0B } else { 0x1CFF_FFFF },
                    border_argb: 0,
                    border_width: 0.0,
                }));
                prims.push(OverlayPrimitive::Text(OverlayRichText {
                    text: "📌".to_string(),
                    left: pin_l,
                    top: act_t,
                    right: pin_r,
                    bottom: act_b,
                    font_size: 10.5 * sy,
                    bold: false,
                    color_argb: 0xFFFF_FFFF,
                    align: OverlayTextAlign::Center,
                    valign_top: false,
                    wrap: false,
                    ellipsis: false,
                }));
                prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                    left: del_l,
                    top: act_t,
                    right: del_r,
                    bottom: act_b,
                    radius: 6.0 * sy,
                    fill_argb: 0x1CFF_FFFF,
                    border_argb: 0,
                    border_width: 0.0,
                }));
                prims.push(OverlayPrimitive::Text(OverlayRichText {
                    text: "✕".to_string(),
                    left: del_l,
                    top: act_t,
                    right: del_r,
                    bottom: act_b,
                    font_size: 10.5 * sy,
                    bold: false,
                    color_argb: 0xD8E2_E8F0,
                    align: OverlayTextAlign::Center,
                    valign_top: false,
                    wrap: false,
                    ellipsis: false,
                }));

                prims.push(OverlayPrimitive::Text(OverlayRichText {
                    text: entry.preview.clone(),
                    left: text_l,
                    top: top + 6.0 * sy,
                    right: pin_l - 8.0 * sx,
                    bottom: bot - 6.0 * sy,
                    font_size: 12.6 * sy,
                    bold: is_sel,
                    color_argb: if is_sel || is_hov { 0xFFFF_FFFF } else { 0xE6E2_E8F0 },
                    align: OverlayTextAlign::Leading,
                    valign_top: false,
                    wrap: false,
                    ellipsis: true,
                }));
            }
        }
        prims.push(OverlayPrimitive::PopClip);

        // Sleek scrollbar
        if total_h > list_h + 1.0 {
            let ratio = (list_h / total_h).clamp(0.12, 1.0);
            let thumb_h = (list_h * ratio).max(26.0 * sy);
            let max_sc = (total_h - list_h).max(1.0);
            let thumb_t = list_top + (self.scroll_px / max_sc) * (list_h - thumb_h);
            prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left: fw - 11.0 * sx,
                top: thumb_t,
                right: fw - 7.0 * sx,
                bottom: thumb_t + thumb_h,
                radius: 2.0 * sx,
                fill_argb: 0x64FF_FFFF,
                border_argb: 0,
                border_width: 0.0,
            }));
        }

        // Footer
        prims.push(OverlayPrimitive::Text(OverlayRichText {
            text: "Enter / 点击即刻回贴 · 滚轮翻页 · 📌 置顶 · Esc 关闭".to_string(),
            left: 18.0 * sx,
            top: fh - footer_h,
            right: fw - 18.0 * sx,
            bottom: fh - 4.0 * sy,
            font_size: 11.0 * sy,
            bold: false,
            color_argb: 0xC0E2_E8F0,
            align: OverlayTextAlign::Leading,
            valign_top: false,
            wrap: false,
            ellipsis: true,
        }));

        let _ = glass.dcomp_present_primitives(self.dcomp_host, cw, ch, corner_r, &prims);
    }
}
