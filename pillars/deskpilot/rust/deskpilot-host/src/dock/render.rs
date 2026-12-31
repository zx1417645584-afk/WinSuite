//! Floating Dock DirectComposition Liquid Glass renderer (LiveDockInner::render_and_present).

use super::*;

/// Builds unified CPU optical rim parameters for the Dock glass capsule backing plate.
/// Strictly uses `vector_rim_mode: false` so the optical rim is baked directly into the
/// cached glass backing plate BELOW protruding icons (zero D2D overlay, zero icon clipping).
#[inline]
pub(super) fn resolve_dock_plate_rim(skin_code: i32) -> deskpilot_glass::PrismaticRimParams {
    let skin = deskpilot_glass::GlassSkin::from_code(skin_code);
    let intensity = match skin {
        deskpilot_glass::GlassSkin::Aurora => 0.72,
        deskpilot_glass::GlassSkin::Crystal | deskpilot_glass::GlassSkin::Liquid => 0.58,
        deskpilot_glass::GlassSkin::Obsidian | deskpilot_glass::GlassSkin::Frosted => 0.44,
        _ => 0.42,
    };
    deskpilot_glass::PrismaticRimParams {
        intensity,
        hover_boost: 0.0,
        yaw_deg: 0.0,
        pitch_deg: 0.0,
        norm_x: 0.0,
        norm_y: 0.85,
        vector_rim_mode: false,
    }
}

#[inline]
fn render_dock_passthrough_plate_with_rim(
    params: &DpGlassRenderParams,
    body_src: &[u8],
    edge_src: &[u8],
    out_pbgra: &mut [u8],
) -> bool {
    let rim = resolve_dock_plate_rim(params.skin_code);
    if crate::glass::use_passthrough_glass(params.is_popup_surface != 0, params.skin_code) {
        deskpilot_glass::render_passthrough_liquid_glass_with_rim(
            params,
            body_src,
            edge_src,
            out_pbgra,
            &rim,
        )
    } else {
        deskpilot_glass::render_liquid_glass_with_rim(
            params,
            body_src,
            edge_src,
            out_pbgra,
            &rim,
        )
    }
}

impl LiveDockInner {
    #[inline]
    pub(super) fn current_backdrop_sig(&self) -> u64 {
        let bezel_only = crate::glass::use_passthrough_glass(false, self.skin_code);
        self.glass.region_backdrop_signature(
            self.win_left + self.tilt_pad_x,
            self.win_top + self.tilt_pad_y,
            self.engine.win_w.max(1),
            self.engine.win_h.max(1),
            bezel_only,
        )
    }

    pub(super) fn render_and_present(&mut self) {
        if self.dcomp_host.is_null() {
            return;
        }
        let cw = self.engine.win_w;
        let ch = self.engine.win_h;
        let ox = self.tilt_pad_x;
        let oy = self.tilt_pad_y;
        let surf_w = cw + ox * 2;
        let surf_h = ch + oy * 2;
        let bar_screen_left = self.win_left + ox;
        let bar_screen_top = self.win_top + oy;
        let needed = (surf_w as usize) * (surf_h as usize) * 4;
        if self.canvas.len() != needed {
            self.canvas.resize(needed, 0);
        } else {
            self.canvas.fill(0);
        }

        let base = self.engine.scaled_base_px();
        let s = self.engine.effective_scale();
        let (pill_x, pill_y, pill_w, pill_h) = self.engine.pill_rect();
        let radius = ((self.engine.cfg.backdrop_radius.clamp(6, 28) as f64 * s) as f32)
            .min(pill_h as f32 * 0.5);
        let wp_sig = self.current_backdrop_sig();

        // 1. Optical Liquid Glass backdrop via pure-Rust `deskpilot-glass` (zero per-frame heap churn!)
        //    Matches C# `DockBarWindow.cs` 1:1: `reflection` & `minimal` styles are pure borderless
        //    floating icon rows with no glass pill backdrop so icon reflections never collide or clip.
        let show_pill = dock_style_uses_pill(&self.engine.cfg.style);
        if show_pill && pill_w >= 32 && pill_h >= 24 {
            let has_wp = self.glass.has_wallpaper_frame();
            let live_wgc_strip = if self.glass.is_live_wgc_enabled() {
                let pad = 22;
                self.glass.poll_live_wgc_strip(
                    bar_screen_left + pill_x - pad,
                    bar_screen_top + pill_y - pad,
                    pill_w + pad * 2,
                    pill_h + pad * 2,
                )
            } else {
                None
            };

            let (s_l, s_t, s_r, s_b) =
                compute_dock_shadow_margins(pill_x, pill_y, pill_w, pill_h, cw, ch, s);
            let out_w = pill_w + s_l + s_r;
            let out_h = pill_h + s_t + s_b;
            let plate_x = pill_x - s_l;
            let plate_y = pill_y - s_t;

            let cache_hit = live_wgc_strip.is_none()
                && self.glass_cache.valid
                && self.glass_cache.wp_sig == wp_sig
                && self.glass_cache.has_wp == has_wp
                && self.glass_cache.pill_x == pill_x
                && self.glass_cache.pill_y == pill_y
                && self.glass_cache.pill_w == pill_w
                && self.glass_cache.pill_h == pill_h
                && self.glass_cache.s_l == s_l
                && self.glass_cache.s_t == s_t
                && self.glass_cache.out_w == out_w
                && self.glass_cache.out_h == out_h
                && self.glass_cache.skin_code == self.skin_code;

            let plate_bytes = (out_w as usize) * (out_h as usize) * 4;
            if !cache_hit {
                if self.glass_cache.plate_pbgra.len() < plate_bytes {
                    self.glass_cache.plate_pbgra.resize(plate_bytes, 0);
                }
                let mut drew_optical = false;
                let pad = 22;
                let src_w = pill_w + pad * 2;
                let src_h = pill_h + pad * 2;
                let src_bytes = (src_w as usize) * (src_h as usize) * 4;

                if let Some(wgc_raw) = live_wgc_strip {
                    if self.glass_cache.blur_patch.len() < src_bytes {
                        self.glass_cache.blur_patch.resize(src_bytes, 0);
                    }
                    let body_ref = if self.glass.blur_bgra_3pass_reusable(
                        &wgc_raw,
                        &mut self.glass_cache.blur_patch[..src_bytes],
                        src_w,
                        src_h,
                        5,
                        &mut self.glass_cache.blur_scratch,
                    ) {
                        &self.glass_cache.blur_patch[..src_bytes]
                    } else {
                        &wgc_raw[..src_bytes]
                    };
                    let params = DpGlassRenderParams {
                        src_w,
                        src_h,
                        pad,
                        card_w: pill_w,
                        card_h: pill_h,
                        s_l,
                        s_t,
                        out_w,
                        out_h,
                        corner_radius: radius,
                        is_popup_surface: 0,
                        skin_code: self.skin_code,
                    };
                    drew_optical = render_dock_passthrough_plate_with_rim(
                        &params,
                        body_ref,
                        &wgc_raw[..src_bytes],
                        &mut self.glass_cache.plate_pbgra[..plate_bytes],
                    );
                } else if has_wp {
                    if self.glass_cache.raw_patch.len() < src_bytes {
                        self.glass_cache.raw_patch.resize(src_bytes, 0);
                    }
                    if self.glass_cache.blur_patch.len() < src_bytes {
                        self.glass_cache.blur_patch.resize(src_bytes, 0);
                    }
                    let params = DpGlassRenderParams {
                        src_w,
                        src_h,
                        pad,
                        card_w: pill_w,
                        card_h: pill_h,
                        s_l,
                        s_t,
                        out_w,
                        out_h,
                        corner_radius: radius,
                        is_popup_surface: 0,
                        skin_code: self.skin_code,
                    };
                    let can_slice_strip = pill_x >= 0 && (pill_x + pill_w) <= cw;
                    if can_slice_strip {
                        let strip_w = cw + pad * 2;
                        let strip_h = pill_h + pad * 2;
                        let strip_key = (
                            wp_sig,
                            bar_screen_left,
                            bar_screen_top,
                            cw,
                            pill_y,
                            pill_h,
                            self.skin_code,
                        );
                        if !self.glass_cache.strip_valid || self.glass_cache.strip_key != strip_key {
                            let strip_bytes = (strip_w as usize) * (strip_h as usize) * 4;
                            if self.glass_cache.strip_raw.len() < strip_bytes {
                                self.glass_cache.strip_raw.resize(strip_bytes, 0);
                            }
                            if self.glass_cache.strip_blur.len() < strip_bytes {
                                self.glass_cache.strip_blur.resize(strip_bytes, 0);
                            }
                            let sx = bar_screen_left - pad;
                            let sy = bar_screen_top + pill_y - pad;
                            if self.glass.extract_wallpaper_patch(
                                sx,
                                sy,
                                strip_w,
                                strip_h,
                                &mut self.glass_cache.strip_raw[..strip_bytes],
                            ) {
                                let got_preblur = self.glass.extract_blurred_wallpaper_patch(
                                    sx,
                                    sy,
                                    strip_w,
                                    strip_h,
                                    &mut self.glass_cache.strip_blur[..strip_bytes],
                                );
                                if !got_preblur
                                    && !self.glass.blur_bgra_3pass_reusable(
                                        &self.glass_cache.strip_raw[..strip_bytes],
                                        &mut self.glass_cache.strip_blur[..strip_bytes],
                                        strip_w,
                                        strip_h,
                                        5,
                                        &mut self.glass_cache.blur_scratch,
                                    )
                                {
                                    self.glass_cache.strip_blur[..strip_bytes]
                                        .copy_from_slice(&self.glass_cache.strip_raw[..strip_bytes]);
                                }
                                self.glass_cache.strip_key = strip_key;
                                self.glass_cache.strip_w = strip_w;
                                self.glass_cache.strip_h = strip_h;
                                self.glass_cache.strip_valid = true;
                            } else {
                                self.glass_cache.strip_valid = false;
                            }
                        }

                        if self.glass_cache.strip_valid
                            && self.glass_cache.strip_w == strip_w
                            && self.glass_cache.strip_h == strip_h
                        {
                            // Slice [pill_x .. pill_x + src_w] directly from cached strip via row copy_from_slice
                            // (zero PIPELINE lock, zero rescaling, zero per-frame blur during wave animation!)
                            let strip_stride = (strip_w as usize) * 4;
                            let src_stride = (src_w as usize) * 4;
                            let x_off_bytes = (pill_x as usize) * 4;
                            let strip_raw = &self.glass_cache.strip_raw;
                            let strip_blur = &self.glass_cache.strip_blur;
                            let raw_patch = &mut self.glass_cache.raw_patch[..src_bytes];
                            let blur_patch = &mut self.glass_cache.blur_patch[..src_bytes];
                            for y in 0..(src_h as usize) {
                                let s0 = y * strip_stride + x_off_bytes;
                                let d0 = y * src_stride;
                                raw_patch[d0..d0 + src_stride]
                                    .copy_from_slice(&strip_raw[s0..s0 + src_stride]);
                                blur_patch[d0..d0 + src_stride]
                                    .copy_from_slice(&strip_blur[s0..s0 + src_stride]);
                            }
                            drew_optical = render_dock_passthrough_plate_with_rim(
                                &params,
                                &self.glass_cache.blur_patch[..src_bytes],
                                &self.glass_cache.raw_patch[..src_bytes],
                                &mut self.glass_cache.plate_pbgra[..plate_bytes],
                            );
                        }
                    } else {
                        let is_passthrough =
                            crate::glass::use_passthrough_glass(false, self.skin_code);
                        let extracted = if is_passthrough {
                            let outer_skip = deskpilot_glass::passthrough_outer_skip_margin(pad);
                            let inner_margin = deskpilot_glass::passthrough_safe_extract_margin(
                                pad,
                                pill_w,
                                pill_h,
                                radius,
                                self.skin_code,
                                false,
                            );
                            self.glass.extract_wallpaper_patch_border(
                                bar_screen_left + pill_x - pad,
                                bar_screen_top + pill_y - pad,
                                src_w,
                                src_h,
                                outer_skip,
                                inner_margin,
                                Some((pad, pill_w, pill_h)),
                                &mut self.glass_cache.raw_patch[..src_bytes],
                            )
                        } else {
                            self.glass.extract_wallpaper_patch(
                                bar_screen_left + pill_x - pad,
                                bar_screen_top + pill_y - pad,
                                src_w,
                                src_h,
                                &mut self.glass_cache.raw_patch[..src_bytes],
                            )
                        };
                        if extracted {
                            let got_preblur = if is_passthrough {
                                let outer_skip =
                                    deskpilot_glass::passthrough_outer_skip_margin(pad);
                                let inner_margin =
                                    deskpilot_glass::passthrough_safe_extract_margin(
                                        pad,
                                        pill_w,
                                        pill_h,
                                        radius,
                                        self.skin_code,
                                        false,
                                    );
                                self.glass.extract_blurred_wallpaper_patch_border(
                                    bar_screen_left + pill_x - pad,
                                    bar_screen_top + pill_y - pad,
                                    src_w,
                                    src_h,
                                    outer_skip,
                                    inner_margin,
                                    &mut self.glass_cache.blur_patch[..src_bytes],
                                )
                            } else {
                                self.glass.extract_blurred_wallpaper_patch(
                                    bar_screen_left + pill_x - pad,
                                    bar_screen_top + pill_y - pad,
                                    src_w,
                                    src_h,
                                    &mut self.glass_cache.blur_patch[..src_bytes],
                                )
                            };
                            let body_ref = if got_preblur {
                                &self.glass_cache.blur_patch[..src_bytes]
                            } else if !is_passthrough
                                && self.glass.blur_bgra_3pass_reusable(
                                    &self.glass_cache.raw_patch[..src_bytes],
                                    &mut self.glass_cache.blur_patch[..src_bytes],
                                    src_w,
                                    src_h,
                                    5,
                                    &mut self.glass_cache.blur_scratch,
                                )
                            {
                                &self.glass_cache.blur_patch[..src_bytes]
                            } else {
                                &self.glass_cache.raw_patch[..src_bytes]
                            };
                            drew_optical = render_dock_passthrough_plate_with_rim(
                                &params,
                                body_ref,
                                &self.glass_cache.raw_patch[..src_bytes],
                                &mut self.glass_cache.plate_pbgra[..plate_bytes],
                            );
                        }
                    }
                } else {
                    self.glass_cache.strip_valid = false;
                }

                if !drew_optical {
                    let op = self.engine.cfg.backdrop_opacity.clamp(0.35, 0.94) as f32;
                    let rim = resolve_dock_plate_rim(self.skin_code);
                    self.glass.render_fresnel_fallback_with_rim(
                        &mut self.glass_cache.plate_pbgra[..plate_bytes],
                        out_w as usize,
                        out_h as usize,
                        s_l as usize,
                        s_t as usize,
                        pill_w as usize,
                        pill_h as usize,
                        radius,
                        self.skin_code,
                        op,
                        &rim,
                    );
                }

                self.glass_cache.wp_sig = wp_sig;
                self.glass_cache.has_wp = has_wp;
                self.glass_cache.pill_x = pill_x;
                self.glass_cache.pill_y = pill_y;
                self.glass_cache.pill_w = pill_w;
                self.glass_cache.pill_h = pill_h;
                self.glass_cache.s_l = s_l;
                self.glass_cache.s_t = s_t;
                self.glass_cache.out_w = out_w;
                self.glass_cache.out_h = out_h;
                self.glass_cache.skin_code = self.skin_code;
                self.glass_cache.valid = true;
            }

            // Blit cached optical glass plate (including soft floating outer drop shadow) directly into canvas
            let plate = &self.glass_cache.plate_pbgra[..plate_bytes];
            for y in 0..out_h {
                let dst_y = oy + plate_y + y;
                if dst_y < 0 || dst_y >= surf_h {
                    continue;
                }
                let src_row_off = (y as usize * out_w as usize) * 4;
                let dst_x0 = (ox + plate_x).max(0) as usize;
                let dst_row_off = (dst_y as usize * surf_w as usize + dst_x0) * 4;
                let copy_x0 = (-(ox + plate_x)).max(0) as usize;
                let copy_w = (out_w as usize)
                    .saturating_sub(copy_x0)
                    .min((surf_w as usize).saturating_sub(dst_x0));
                if copy_w > 0 {
                    let s0 = src_row_off + copy_x0 * 4;
                    self.canvas[dst_row_off..dst_row_off + copy_w * 4]
                        .copy_from_slice(&plate[s0..s0 + copy_w * 4]);
                }
            }
        }

        // 2. Icons (silhouette-balanced + press-spring bounce + vibrant color glass glow), reflections & dots
        let now_spring = Instant::now();
        let dock_op = self.engine.cfg.dock_opacity.clamp(0.30, 1.0) as f32;
        let show_ref = dock_style_shows_reflection(&self.engine.cfg);
        let ref_op = (self.engine.cfg.reflection_opacity.clamp(0.10, 1.0) as f32) * dock_op;
        let ref_ratio = self.engine.cfg.reflection_height_ratio.clamp(0.15, 0.85);
        let ref_gap = (self.engine.cfg.reflection_gap_px.clamp(-4, 14) as f64 * s).round() as i32;
        let glass_bottom_y = (oy + pill_y + pill_h) as f32;
        let glow_mode = self.engine.cfg.hover_effect.eq_ignore_ascii_case("glow");

        for (i, sl) in self.engine.slots.iter().enumerate() {
            if sl.is_separator {
                let sx = ox + sl.live_center.round() as i32;
                let pad_sep = (8.0 * s).round() as i32;
                let sy0 = (oy + self.engine.baseline_y.round() as i32 - base.round() as i32 + pad_sep).max(0);
                let sy1 = (oy + self.engine.baseline_y.round() as i32 - pad_sep).min(surf_h);
                let half_w = if s >= 1.4 { 1 } else { 0 };
                for y in sy0..sy1 {
                    for dx in 0..=half_w {
                        let px = sx + dx;
                        if px >= 0 && px < surf_w {
                            let off = ((y * surf_w + px) * 4) as usize;
                            blend_premul_over(&mut self.canvas[off..off + 4], 165, 165, 165, 120);
                        }
                    }
                }
                continue;
            }
            let press_mul = sl.press_spring.value_at(now_spring) as f64;
            let bounce_lift = self.engine.slot_launch_bounce_px(i, now_spring);
            let sz = (base * sl.current_scale * press_mul).round().max(12.0) as i32;
            let ix = ox + (sl.live_center - (sz as f64) * 0.5).round() as i32;
            let iy = oy + (self.engine.baseline_y - (sz as f64) - sl.current_lift - bounce_lift).round() as i32;

            if let Some(Some(sp)) = self.sprites.get(i) {
                if show_pill {
                    // Cast subtle dominant icon color bounce glow onto the lower Liquid Glass lip
                    let is_hovered = self.engine.hovered_index == Some(i);
                    let glow_strength = if glow_mode && is_hovered {
                        0.38 * dock_op
                    } else {
                        0.16 * dock_op
                    };
                    self.glass.paint_icon_glow(
                        &mut self.canvas,
                        surf_w as usize,
                        surf_h as usize,
                        ox as f32 + sl.live_center as f32,
                        glass_bottom_y,
                        (sz as f32) * 0.58,
                        (pill_h as f32) * 0.42,
                        sp.glow_bgr,
                        glow_strength,
                    );
                }
                if show_ref {
                    let rh = ((sz as f64) * ref_ratio).round().max(6.0) as i32;
                    let ry = oy + self.engine.baseline_y.round() as i32 + ref_gap;
                    blit_sprite_scaled(&mut self.canvas, surf_w, surf_h, sp, ix, ry, sz, rh, true, ref_op);
                }
                blit_sprite_scaled(&mut self.canvas, surf_w, surf_h, sp, ix, iy, sz, sz, false, dock_op);
            }

            if sl.is_running {
                let dot_x = ox + sl.live_center.round() as i32;
                let dot_r = (2.0 * s).round().clamp(2.0, 4.0) as i32;
                let dot_y = (oy + self.engine.baseline_y.round() as i32 + (4.0 * s).round() as i32)
                    .min(surf_h - dot_r - 1);
                let r2 = dot_r * dot_r;
                for dy in -dot_r..=dot_r {
                    for dx in -dot_r..=dot_r {
                        if dx * dx + dy * dy <= r2 {
                            let px = dot_x + dx;
                            let py = dot_y + dy;
                            if px >= 0 && px < surf_w && py >= 0 && py < surf_h {
                                let off = ((py * surf_w + px) * 4) as usize;
                                blend_premul_over(&mut self.canvas[off..off + 4], 0xF8, 0xBD, 0x38, 0xFF);
                            }
                        }
                    }
                }
            }
        }

        // 3. Optical Liquid Glass Tooltip Bubble above hovered icon + hardware DirectWrite label
        let mut tip_overlay: Option<(i32, i32, i32, i32, String, f32)> = None;
        if self.engine.cfg.show_tooltip {
            if let Some(hov_idx) = self.engine.hovered_index {
                if let Some(sl) = self.engine.slots.get(hov_idx) {
                    if !sl.is_separator {
                        let label = resolve_dock_item_tooltip(&sl.config);
                        if !label.is_empty() {
                            let font_sz = (self.engine.cfg.tooltip_font_size.clamp(10, 16) as f32)
                                * (self.engine.dpi_scale as f32);
                            let font_bits = font_sz.to_bits();
                            let dpi_bits = (self.engine.dpi_scale as f32).to_bits();
                            let tw_raw = if let Some(&(_, _, _, w)) = self
                                .tooltip_width_cache
                                .iter()
                                .find(|(k, fb, db, _)| k == &label && *fb == font_bits && *db == dpi_bits)
                            {
                                w
                            } else {
                                let (w, _) = measure_text_size(
                                    &label,
                                    font_sz,
                                    true,
                                    260.0 * self.engine.dpi_scale as f32,
                                    false,
                                );
                                if self.tooltip_width_cache.len() >= 64 {
                                    self.tooltip_width_cache.clear();
                                }
                                self.tooltip_width_cache
                                    .push((label.clone(), font_bits, dpi_bits, w));
                                w
                            };
                            let pad_tip_x = (24.0 * self.engine.dpi_scale).round() as i32;
                            let pad_tip_y = (12.0 * self.engine.dpi_scale).round() as i32;
                            let tip_w = (tw_raw.ceil() as i32 + pad_tip_x)
                                .clamp((52.0 * self.engine.dpi_scale) as i32, (cw - 8).max(52));
                            let tip_h = (font_sz.ceil() as i32 + pad_tip_y)
                                .clamp((24.0 * self.engine.dpi_scale) as i32, (48.0 * self.engine.dpi_scale) as i32);
                            let press_mul = sl.press_spring.value_at(now_spring) as f64;
                            let bounce_lift = self.engine.slot_launch_bounce_px(hov_idx, now_spring);
                            let sz = (base * sl.current_scale * press_mul).round().max(12.0);
                            let icon_top = self.engine.baseline_y - sz - sl.current_lift - bounce_lift;
                            let tip_x = ox + (sl.live_center.round() as i32 - tip_w / 2).clamp(4, cw - tip_w - 4);
                            let tip_y = oy + (icon_top.round() as i32 - tip_h - (10.0 * s).round() as i32)
                                .clamp(2, ch - tip_h - 6);
                            let tip_total_h = tip_h + 6;
                            let needed_tip = (tip_w as usize) * (tip_total_h as usize) * 4;
                            if self.tooltip_glass.len() != needed_tip {
                                self.tooltip_glass.resize(needed_tip, 0);
                                self.tooltip_key.valid = false;
                            }
                            let cur_sx = self.win_left + tip_x;
                            let cur_sy = self.win_top + tip_y;
                            let need_tip_redraw = !self.tooltip_key.valid
                                || self.tooltip_key.wp_sig != wp_sig
                                || self.tooltip_key.tip_w != tip_w
                                || self.tooltip_key.tip_h != tip_h
                                || self.tooltip_key.skin_code != self.skin_code
                                || (cur_sx - self.tooltip_key.screen_x).abs() >= 24
                                || (cur_sy - self.tooltip_key.screen_y).abs() >= 24;
                            if need_tip_redraw {
                                self.tooltip_glass.fill(0);
                                let _ = self.glass.render_overlay_glass_plate(
                                    cur_sx,
                                    cur_sy,
                                    tip_w,
                                    tip_h,
                                    (tip_h as f32) * 0.48,
                                    self.skin_code,
                                    true,
                                    &mut self.tooltip_glass[..(tip_w as usize * tip_h as usize * 4)],
                                );
                                // Crisp downward optical pointer stem below bubble center
                                let cx = tip_w / 2;
                                for row in 0..5i32 {
                                    let half = 5 - row;
                                    let py = tip_h + row - 1;
                                    if py < 0 || py >= tip_total_h {
                                        continue;
                                    }
                                    for dx in -half..=half {
                                        let px = cx + dx;
                                        if px >= 0 && px < tip_w {
                                            let is_edge = dx.abs() == half || row == 4;
                                            let off = ((py * tip_w + px) * 4) as usize;
                                            if is_edge {
                                                self.tooltip_glass[off..off + 4]
                                                    .copy_from_slice(&[195, 185, 175, 200]);
                                            } else {
                                                self.tooltip_glass[off..off + 4]
                                                    .copy_from_slice(&[46, 32, 24, 210]);
                                            }
                                        }
                                    }
                                }
                                self.tooltip_key = TooltipPlateKey {
                                    valid: true,
                                    wp_sig,
                                    screen_x: cur_sx,
                                    screen_y: cur_sy,
                                    tip_w,
                                    tip_h,
                                    skin_code: self.skin_code,
                                };
                            }
                            tip_overlay = Some((tip_x, tip_y, tip_w, tip_total_h, label, font_sz));
                        }
                    }
                }
            }
        }

        let mut prims: Vec<OverlayPrimitive<'_>> = Vec::with_capacity(4);
        prims.push(OverlayPrimitive::Bitmap(OverlayBitmapLayer {
            pbgra: &self.canvas,
            src_w: surf_w as u32,
            src_h: surf_h as u32,
            src_rect: None,
            dst_left: 0.0,
            dst_top: 0.0,
            dst_right: surf_w as f32,
            dst_bottom: surf_h as f32,
            opacity: 1.0,
        }));
        if let Some((tx, ty, tw, th, label, font_sz)) = tip_overlay {
            prims.push(OverlayPrimitive::Bitmap(OverlayBitmapLayer {
                pbgra: &self.tooltip_glass,
                src_w: tw as u32,
                src_h: th as u32,
                src_rect: None,
                dst_left: tx as f32,
                dst_top: ty as f32,
                dst_right: (tx + tw) as f32,
                dst_bottom: (ty + th) as f32,
                opacity: 1.0,
            }));
            prims.push(OverlayPrimitive::Text(OverlayRichText {
                text: label,
                left: tx as f32 + 6.0,
                top: ty as f32,
                right: (tx + tw) as f32 - 6.0,
                bottom: (ty + th - 6) as f32,
                font_size: font_sz,
                bold: true,
                color_argb: 0xFFFF_FFFF,
                align: OverlayTextAlign::Center,
                valign_top: false,
                wrap: false,
                ellipsis: true,
            }));
        }

        let _ = self
            .glass
            .dcomp_present_primitives(self.dcomp_host, surf_w, surf_h, 0.0, &prims);
    }

}
