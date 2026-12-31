//! Dynamic Island DirectComposition Liquid Glass renderer (IslandInner::present_glass).

use super::*;

/// Dynamic Island surface policy:
/// - `Collapsed` is a lightweight resident desktop glass capsule (`is_popup = false`) so
///   non-`Frosted` skins use true-transparent DComp hardware passthrough + refractive bezel.
/// - `Expanded` & `Alert` use opaque frosted popup glass (`is_popup = true`) with a restrained
///   cool-slate readability veil on `Expanded` so pure-white typography & controls remain sharp
///   even when positioned directly over bright application titlebars.
#[inline]
pub(super) fn island_glass_is_popup(mode: IslandMode) -> bool {
    matches!(mode, IslandMode::Alert | IslandMode::Expanded | IslandMode::Shelf)
}

/// Applies a skin-aware translucent optical mist onto the Expanded Island glass plate so
/// pure-white typography stays crisp across both dark and bright wallpapers without ever turning
/// the glass into an opaque dark slab.
fn apply_expanded_readability_veil(plate_pbgra: &mut [u8], w: i32, h: i32, skin_code: i32) {
    if w <= 0 || h <= 0 || plate_pbgra.len() < (w as usize) * (h as usize) * 4 {
        return;
    }
    let skin = GlassSkin::from_code(skin_code);
    let mut sum = 0.0f64;
    let mut cnt = 0u64;
    for px in plate_pbgra.chunks_exact(4).step_by(13) {
        let a = px[3];
        if a >= 40 {
            let inv = 255.0 / a as f64;
            let b = (px[0] as f64 * inv).min(255.0);
            let g = (px[1] as f64 * inv).min(255.0);
            let r = (px[2] as f64 * inv).min(255.0);
            let y = 0.114 * b + 0.587 * g + 0.299 * r;
            sum += y;
            cnt += 1;
        }
    }
    let luma = if cnt > 0 { (sum / cnt as f64) as f32 } else { 128.0 };
    let bright_t = (luma / 255.0).clamp(0.0, 1.0);

    // (veil_strength, tint_r, tint_g, tint_b)
    let (veil_max, tint_r, tint_g, tint_b) = match skin {
        GlassSkin::Obsidian => {
            // Deep obsidian blue-slate mist, translucent rather than opaque black
            let v = (0.16 + bright_t * 0.10).clamp(0.16, 0.26);
            (v, 18.0f32, 26.0f32, 44.0f32)
        }
        GlassSkin::Frosted => {
            // Higher-grade optical frosted mist: soft milky-cool sheen on dark/mid, cool slate-frost on bright
            let v = (0.18 + bright_t * 0.10).clamp(0.18, 0.28);
            let shift = ((bright_t - 0.50) / 0.35).clamp(0.0, 1.0);
            let r = 168.0 * (1.0 - shift) + 44.0 * shift;
            let g = 186.0 * (1.0 - shift) + 64.0 * shift;
            let b = 212.0 * (1.0 - shift) + 92.0 * shift;
            (v, r, g, b)
        }
        _ => {
            // Aurora / Crystal / Liquid / Hairline / Minimal:
            // Translucent ice-crystal sheen (6%..14%) on dark/mid wallpapers;
            // gentle cool cyan-blue mist (20%..30%) only on very bright/white wallpapers (bright_t > 0.65).
            if bright_t <= 0.65 {
                let t = (bright_t / 0.65).clamp(0.0, 1.0);
                let v = 0.06 + t * 0.08;
                if skin == GlassSkin::Aurora {
                    (v, 168.0, 212.0, 248.0)
                } else {
                    (v, 196.0, 222.0, 248.0)
                }
            } else {
                let hi = ((bright_t - 0.65) / 0.35).clamp(0.0, 1.0);
                let v = (0.20 + hi * 0.10).clamp(0.20, 0.30);
                (v, 22.0, 48.0, 78.0)
            }
        }
    };

    let wu = w as usize;
    let hu = h as usize;
    for y in 0..hu {
        let edge_y = y.min(hu.saturating_sub(1).saturating_sub(y));
        for x in 0..wu {
            let idx = (y * wu + x) * 4;
            let a = plate_pbgra[idx + 3];
            if a == 0 {
                continue;
            }
            let edge_x = x.min(wu.saturating_sub(1).saturating_sub(x));
            let edge_dist = edge_x.min(edge_y);
            // Preserve prismatic bevel specular highlights along outer 3px rim
            let rim_factor = match edge_dist {
                0 => 0.35,
                1 => 0.58,
                2 => 0.80,
                _ => 1.0,
            };
            let veil = veil_max * rim_factor;
            let inv = 1.0 - veil;
            let af = a as f32 / 255.0;
            let max_c = a as f32;
            plate_pbgra[idx] =
                (plate_pbgra[idx] as f32 * inv + tint_b * veil * af).min(max_c) as u8;
            plate_pbgra[idx + 1] =
                (plate_pbgra[idx + 1] as f32 * inv + tint_g * veil * af).min(max_c) as u8;
            plate_pbgra[idx + 2] =
                (plate_pbgra[idx + 2] as f32 * inv + tint_r * veil * af).min(max_c) as u8;
        }
    }
}

#[inline]
fn resolve_island_prismatic_rim(skin: GlassSkin, base_intensity: f32) -> PrismaticRimParams {
    let clamped = base_intensity.clamp(0.0, 1.0);
    let intensity = match skin {
        GlassSkin::Aurora => clamped.max(0.68),
        GlassSkin::Crystal | GlassSkin::Liquid => clamped.max(0.55),
        _ => {
            if clamped > 0.01 {
                clamped.max(0.42)
            } else {
                0.0
            }
        }
    };
    PrismaticRimParams {
        intensity,
        hover_boost: 0.0,
        yaw_deg: 0.0,
        pitch_deg: 0.0,
        norm_x: 0.0,
        norm_y: -0.65,
        vector_rim_mode: true,
    }
}

#[inline]
pub(super) fn should_draw_island_ice_hairline(mode: IslandMode) -> bool {
    mode != IslandMode::Collapsed
}

#[inline]
pub(super) fn should_emit_island_vector_rim(_rim: &PrismaticRimParams) -> bool {
    // Always draw 2× SSAA D2D vector rim: rainbow prism when intensity > 0.01,
    // and adaptive silver / cool-slate hairline when intensity == 0.0.
    true
}

#[inline]
fn append_island_trailing_prismatic_rim<'a>(
    prims: &mut Vec<OverlayPrimitive<'a>>,
    fw: f32,
    fh: f32,
    radius: f32,
    dpi: f32,
    bg_luma: f32,
    rim: PrismaticRimParams,
) {
    if should_emit_island_vector_rim(&rim) {
        prims.push(OverlayPrimitive::PrismaticRim(OverlayPrismaticRim {
            x: 0.0,
            y: 0.0,
            w: fw,
            h: fh,
            radius,
            stroke_width: (1.45 * dpi).max(1.25),
            halo_width: (3.2 * dpi).max(2.4),
            bg_luma,
            rim,
        }));
    }
}

#[inline]
fn resolve_island_ice_rim_argb(skin: GlassSkin) -> u32 {
    match skin {
        GlassSkin::Aurora => 0x6AD8_F3FF,
        GlassSkin::Crystal | GlassSkin::Liquid => 0x62FF_FFFF,
        GlassSkin::Obsidian => 0x4AC8_D8F0,
        _ => 0x5AE8_F4FF,
    }
}

const DESKTOP_WHITE_PALETTE: AdaptiveTextPalette = AdaptiveTextPalette {
    primary: DESKTOP_TEXT_PRIMARY,
    secondary: DESKTOP_TEXT_SECONDARY,
    muted: DESKTOP_TEXT_MUTED,
    shadow: DESKTOP_TEXT_SHADOW,
    is_light_bg: false,
};

#[inline]
fn resolve_island_button_style(hovered: bool, pressed: bool) -> (u32, u32, f32, f32) {
    if pressed {
        (0x48A8_E6FF, 0x98E0_F2FE, 1.05, 0.90)
    } else if hovered {
        (0x3EFF_FFFF, 0x88FF_FFFF, 1.05, 1.0)
    } else {
        (0x24FF_FFFF, 0x46FF_FFFF, 0.85, 1.0)
    }
}

impl IslandInner {
    #[inline]
    pub(super) fn current_backdrop_sig(&self, glass: &crate::glass::NativeGlassLib) -> u64 {
        let skin_code = encode_zone_skin_code(&self.cfg.skin);
        let bezel_only = crate::glass::use_passthrough_glass(false, skin_code);
        let mut wrc: RECT = unsafe { core::mem::zeroed() };
        if !self.hwnd.is_null() && unsafe { GetWindowRect(self.hwnd, &mut wrc) } != 0 {
            let w = (wrc.right - wrc.left).max(1);
            let h = (wrc.bottom - wrc.top).max(1);
            glass.region_backdrop_signature(wrc.left, wrc.top, w, h, bezel_only)
        } else {
            glass.wallpaper_signature()
        }
    }

    pub(super) fn present_glass(&mut self) {
        if self.hwnd.is_null() || self.dcomp_host.is_null() {
            return;
        }
        let _ = self.sync_album_art();
        let Some(glass) = self.glass.as_ref() else {
            return;
        };
        let mut rc: RECT = unsafe { core::mem::zeroed() };
        let (w, h) = if unsafe { GetClientRect(self.hwnd, &mut rc) } != 0 {
            ((rc.right - rc.left).max(1), (rc.bottom - rc.top).max(1))
        } else {
            return;
        };
        let mut wrc: RECT = unsafe { core::mem::zeroed() };
        let (sx, sy) = if unsafe { GetWindowRect(self.hwnd, &mut wrc) } != 0 {
            (wrc.left, wrc.top)
        } else {
            (0, 0)
        };

        let dpi = self.dpi();
        let fw = w as f32;
        let fh = h as f32;
        let radius = resolve_unified_outer_radius_px(self.card_corner_radius, dpi, fw, fh);

        let needed = (w as usize) * (h as usize) * 4;
        let skin_code = encode_zone_skin_code(&self.cfg.skin);
        let wp_sig = glass.region_backdrop_signature(
            sx,
            sy,
            w,
            h,
            crate::glass::use_passthrough_glass(false, skin_code),
        );
        let skin = GlassSkin::from_code(skin_code);
        let now = Instant::now();
        let base_rim = resolve_island_prismatic_rim(skin, self.prismatic_rim_intensity);
        let rim = if self.mode == IslandMode::Shelf {
            shelf::resolve_shelf_prismatic_rim(base_rim, &self.shelf, now)
        } else {
            base_rim
        };
        let rim_key = (rim.intensity * 1000.0).round() as i32;
        let use_live_backdrop = (self.mode == IslandMode::Alert
            || self.mode == IslandMode::Shelf
            || self.todo_input_focused)
            && self.alert_live_backdrop.is_some();
        let active_alert_gen = if use_live_backdrop {
            self.alert_backdrop_gen
        } else {
            0
        };
        let cached_plate_bytes = (self.last_plate_w.max(0) as usize)
            * (self.last_plate_h.max(0) as usize)
            * 4;
        let has_cached_plate = self.last_plate_w > 0
            && self.last_plate_h > 0
            && cached_plate_bytes > 0
            && self.backdrop_buf.len() >= cached_plate_bytes;

        let exact_match = has_cached_plate
            && self.last_plate_w == w
            && self.last_plate_h == h
            && self.last_plate_sx == sx
            && self.last_plate_sy == sy
            && (!use_live_backdrop && self.last_plate_sig == wp_sig || use_live_backdrop)
            && self.last_plate_alert_gen == active_alert_gen
            && self.last_plate_mode == self.mode
            && self.last_plate_skin == skin_code
            && self.last_plate_rim_key == rim_key;

        let need_plate = if self.morphing {
            if !has_cached_plate
                || self.last_plate_skin != skin_code
                || self.last_plate_rim_key != rim_key
                || self.last_plate_alert_gen != active_alert_gen
                || self.last_plate_mode != self.mode
            {
                true
            } else {
                // During active 8ms morph frames, avoid recomputing heavy full-resolution CPU
                // Snell refraction on every tick: GPU-stretch the cached glass plate and throttle
                // intermediate rebuilds (>=40ms AND meaningful geometry delta).
                // On settle (`self.morphing == false`), `!exact_match` immediately performs a
                // crisp 1:1 full optical refraction repaint.
                let elapsed_ok = self
                    .last_plate_rebuild
                    .map(|t| t.elapsed() >= Duration::from_millis(40))
                    .unwrap_or(true);
                let size_delta = (w - self.last_plate_w).abs() >= 48
                    || (h - self.last_plate_h).abs() >= 18;
                let pos_delta = (sx - self.last_plate_sx).abs() >= 48
                    || (sy - self.last_plate_sy).abs() >= 18;
                elapsed_ok && (size_delta || pos_delta)
            }
        } else {
            !exact_match
        };

        if need_plate {
            if self.backdrop_buf.len() < needed {
                self.backdrop_buf.resize(needed, 0);
            }
            let is_popup_surface = island_glass_is_popup(self.mode);
            let rendered = if let Some(patch) =
                self.alert_live_backdrop.as_ref().filter(|_| use_live_backdrop)
            {
                glass.render_glass_from_backdrop_patch(
                    patch,
                    sx,
                    sy,
                    w,
                    h,
                    radius,
                    skin_code,
                    is_popup_surface,
                    &mut self.backdrop_buf[..needed],
                ) || glass.render_overlay_glass_plate_with_rim(
                    sx,
                    sy,
                    w,
                    h,
                    radius,
                    skin_code,
                    is_popup_surface,
                    &rim,
                    &mut self.backdrop_buf[..needed],
                )
            } else {
                glass.render_overlay_glass_plate_with_rim(
                    sx,
                    sy,
                    w,
                    h,
                    radius,
                    skin_code,
                    is_popup_surface,
                    &rim,
                    &mut self.backdrop_buf[..needed],
                )
            };
            if rendered {
                if matches!(self.mode, IslandMode::Expanded | IslandMode::Shelf) {
                    apply_expanded_readability_veil(&mut self.backdrop_buf[..needed], w, h, skin_code);
                }
                if !self.morphing && self.backdrop_buf.len() > needed {
                    self.backdrop_buf.truncate(needed);
                    if self.backdrop_buf.capacity() > needed.saturating_mul(2) {
                        self.backdrop_buf.shrink_to_fit();
                    }
                }
                self.last_plate_w = w;
                self.last_plate_h = h;
                self.last_plate_sx = sx;
                self.last_plate_sy = sy;
                self.last_plate_sig = wp_sig;
                self.last_plate_alert_gen = active_alert_gen;
                self.last_plate_mode = self.mode;
                self.last_plate_skin = skin_code;
                self.last_plate_rim_key = rim_key;
                self.last_plate_rebuild = Some(Instant::now());
            }
        }

        let (st, hhmm, short_date, full_wd) = format_local_clock_and_date();
        let mut prims: Vec<OverlayPrimitive<'_>> = Vec::with_capacity(96);

        let plate_bytes = (self.last_plate_w.max(0) as usize)
            * (self.last_plate_h.max(0) as usize)
            * 4;
        let has_plate = self.last_plate_w > 0
            && self.last_plate_h > 0
            && plate_bytes > 0
            && self.backdrop_buf.len() >= plate_bytes;
        let plate_opacity = if self.mode == IslandMode::Collapsed {
            crate::widgets::base::global_card_opacity()
        } else {
            1.0
        };
        if has_plate {
            prims.push(OverlayPrimitive::Bitmap(OverlayBitmapLayer {
                pbgra: &self.backdrop_buf[..plate_bytes],
                src_w: self.last_plate_w as u32,
                src_h: self.last_plate_h as u32,
                src_rect: None,
                dst_left: 0.0,
                dst_top: 0.0,
                dst_right: fw,
                dst_bottom: fh,
                opacity: plate_opacity,
            }));
        }
        // Keep the subtle outer hairline only for Expanded / Alert popup glass;
        // Collapsed capsule relies solely on the unified 2× SSAA D2D vector rim (no double frame).
        if should_draw_island_ice_hairline(self.mode) {
            prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left: 0.5,
                top: 0.5,
                right: (fw - 0.5).max(1.0),
                bottom: (fh - 0.5).max(1.0),
                radius: (radius - 0.5).max(0.0),
                fill_argb: 0,
                border_argb: resolve_island_ice_rim_argb(skin),
                border_width: (1.0 * dpi).max(1.0),
            }));
        }
        match self.mode {
            IslandMode::Collapsed => {
                // Blue emblem dot + track/brand + HH:MM + chevron
                let dot_r = 3.5 * dpi;
                let dot_cx = 16.0 * dpi;
                let dot_cy = fh * 0.5;
                let dot_color = if self.media.has_session && self.media.is_playing {
                    0xFF34_D399
                } else {
                    0xFF60_A5FA
                };
                prims.push(OverlayPrimitive::Ellipse(OverlayEllipse {
                    cx: dot_cx,
                    cy: dot_cy,
                    rx: dot_r,
                    ry: dot_r,
                    fill_argb: dot_color,
                    border_argb: 0,
                    border_width: 0.0,
                }));

                let (track, track_left) =
                    if self.media.has_session && !self.media.title.is_empty() {
                        if self.media.is_playing {
                            (format!("♪ {}", self.media.title), 26.0 * dpi)
                        } else {
                            push_media_transport_glyph(
                                &mut prims,
                                MediaGlyphKind::Pause,
                                30.5 * dpi,
                                fh * 0.5,
                                8.5 * dpi,
                                DESKTOP_TEXT_PRIMARY,
                            );
                            (self.media.title.clone(), 39.0 * dpi)
                        }
                    } else {
                        ("DeskPilot 灵动岛 · 点击展开".to_string(), 26.0 * dpi)
                    };
                let track_right = if self.cfg.shelf_enabled && !self.shelf.is_empty() {
                    shelf::append_collapsed_shelf_badge(&mut prims, fw, fh, dpi, self.shelf.len())
                } else {
                    (fw - 72.0 * dpi).max(40.0)
                };
                push_desktop_glass_text(
                    &mut prims,
                    OverlayRichText {
                        text: track,
                        left: track_left,
                        top: 0.0,
                        right: track_right,
                        bottom: fh,
                        font_size: 11.8 * dpi,
                        bold: true,
                        color_argb: DESKTOP_TEXT_PRIMARY,
                        align: OverlayTextAlign::Leading,
                        valign_top: false,
                        wrap: false,
                        ellipsis: true,
                    },
                    dpi,
                );
                push_desktop_glass_text(
                    &mut prims,
                    OverlayRichText {
                        text: format!("{} ▾", hhmm),
                        left: (fw - 72.0 * dpi).max(40.0),
                        top: 0.0,
                        right: (fw - 13.0 * dpi).max(48.0),
                        bottom: fh,
                        font_size: 12.0 * dpi,
                        bold: true,
                        color_argb: DESKTOP_TEXT_PRIMARY,
                        align: OverlayTextAlign::Trailing,
                        valign_top: false,
                        wrap: false,
                        ellipsis: false,
                    },
                    dpi,
                );
            }
            IslandMode::Alert => {
                let alert = self.active_alert.as_ref();
                let accent = alert
                    .map(|a| parse_hex_argb(&a.accent_hex, 0xFF60_A5FA))
                    .unwrap_or(0xFF60_A5FA);
                let glyph = alert.map(|a| a.glyph.as_str()).unwrap_or("🔔");
                let title = alert
                    .map(|a| a.title.as_str())
                    .unwrap_or("收到新消息");
                let subtitle = alert.map(|a| a.subtitle.as_str()).unwrap_or("");

                let badge_r = 15.0 * dpi;
                let badge_cx = 28.0 * dpi;
                let badge_cy = fh * 0.5;
                prims.push(OverlayPrimitive::Ellipse(OverlayEllipse {
                    cx: badge_cx,
                    cy: badge_cy,
                    rx: badge_r,
                    ry: badge_r,
                    fill_argb: (accent & 0x00FF_FFFF) | 0xE800_0000,
                    border_argb: 0x44FF_FFFF,
                    border_width: 1.0,
                }));
                push_desktop_glass_text(
                    &mut prims,
                    OverlayRichText {
                        text: glyph.to_string(),
                        left: badge_cx - badge_r,
                        top: badge_cy - badge_r,
                        right: badge_cx + badge_r,
                        bottom: badge_cy + badge_r,
                        font_size: 14.0 * dpi,
                        bold: false,
                        color_argb: 0xFFFF_FFFF,
                        align: OverlayTextAlign::Center,
                        valign_top: false,
                        wrap: false,
                        ellipsis: false,
                    },
                    dpi,
                );
                push_desktop_glass_text(
                    &mut prims,
                    OverlayRichText {
                        text: title.to_string(),
                        left: 52.0 * dpi,
                        top: 7.0 * dpi,
                        right: (fw - 36.0 * dpi).max(80.0),
                        bottom: fh * 0.54,
                        font_size: 12.5 * dpi,
                        bold: true,
                        color_argb: DESKTOP_TEXT_PRIMARY,
                        align: OverlayTextAlign::Leading,
                        valign_top: false,
                        wrap: false,
                        ellipsis: true,
                    },
                    dpi,
                );
                push_desktop_glass_text(
                    &mut prims,
                    OverlayRichText {
                        text: subtitle.to_string(),
                        left: 52.0 * dpi,
                        top: fh * 0.50,
                        right: (fw - 36.0 * dpi).max(80.0),
                        bottom: fh - 6.0 * dpi,
                        font_size: 10.5 * dpi,
                        bold: false,
                        color_argb: DESKTOP_TEXT_SECONDARY,
                        align: OverlayTextAlign::Leading,
                        valign_top: false,
                        wrap: false,
                        ellipsis: true,
                    },
                    dpi,
                );
                push_desktop_glass_text(
                    &mut prims,
                    OverlayRichText {
                        text: "✕".to_string(),
                        left: fw - 34.0 * dpi,
                        top: 0.0,
                        right: fw - 10.0 * dpi,
                        bottom: fh,
                        font_size: 11.5 * dpi,
                        bold: true,
                        color_argb: DESKTOP_TEXT_MUTED,
                        align: OverlayTextAlign::Center,
                        valign_top: false,
                        wrap: false,
                        ellipsis: false,
                    },
                    dpi,
                );
            }
            IslandMode::Expanded => {
                let cols = compute_expanded_column_rects(fw, fh, dpi);
                let btn_sz = 22.0 * dpi;
                let cov_sz = 44.0 * dpi;
                let mb_w = 30.0 * dpi;
                let mb_h = 26.0 * dpi;
                let btn_rad = resolve_concentric_inner_radius_px(radius, cols.pad_y, btn_sz, btn_sz);
                let cov_rad = resolve_concentric_inner_radius_px(radius, 12.0 * dpi, cov_sz, cov_sz);
                let mb_rad = resolve_concentric_inner_radius_px(radius, 12.0 * dpi, mb_w, mb_h);
                let prog_rad = resolve_concentric_inner_radius_px(radius, 12.0 * dpi, 80.0 * dpi, 3.0 * dpi);
                let add_h_pre = 26.0 * dpi;
                let c3_w_pre = (cols.col_w[3] - 16.0 * dpi).max(40.0);
                let input_rad = resolve_concentric_inner_radius_px(radius, 10.0 * dpi, c3_w_pre, add_h_pre);
                let plus_sz_pre = 20.0 * dpi;
                let plus_rad = resolve_concentric_inner_radius_px(input_rad, 3.0 * dpi, plus_sz_pre, plus_sz_pre);
                let sel_rad = resolve_concentric_inner_radius_px(input_rad, 4.0 * dpi, 40.0 * dpi, (add_h_pre - 8.0 * dpi).max(6.0));
                const PILL_FILL: u32 = 0x24FF_FFFF;
                const PILL_HOVER_FILL: u32 = 0x3CFF_FFFF;
                const PILL_BORDER: u32 = 0x46FF_FFFF;

                // ---- Col 0: Quick Toolbar + Live SMTC Media Player ----
                let c0_l = cols.col_x[0];
                let c0_r = c0_l + cols.col_w[0] - 12.0 * dpi;
                let btn_gap = 5.0 * dpi;
                let quick_items: [(&str, ExpandedHitTarget); 4] = [
                    ("✦", ExpandedHitTarget::OpenConsole),
                    ("📁", ExpandedHitTarget::OpenDownloads),
                    ("⚙", ExpandedHitTarget::OpenSettings),
                    ("📎", ExpandedHitTarget::OpenShelf),
                ];
                let quick_len = if self.cfg.shelf_enabled { 4 } else { 3 };
                for (i, (g, target)) in quick_items[..quick_len].iter().enumerate() {
                    let bx = c0_l + (i as f32) * (btn_sz + btn_gap);
                    let hovered = self.hover_target.as_ref() == Some(target);
                    let pressed = self.pressed_target.as_ref() == Some(target);
                    let (mut fill_argb, mut border_argb, border_width, glyph_scale) =
                        resolve_island_button_style(hovered, pressed);
                    if *target == ExpandedHitTarget::OpenShelf && !self.shelf.is_empty() && !pressed {
                        fill_argb = if hovered { 0x5238_BDF8 } else { 0x3A38_BDF8 };
                        border_argb = 0x9A7D_D3FC;
                    }
                    prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                        left: bx,
                        top: cols.pad_y,
                        right: bx + btn_sz,
                        bottom: cols.pad_y + btn_sz,
                        radius: btn_rad,
                        fill_argb,
                        border_argb,
                        border_width,
                    }));
                    push_desktop_glass_text(
                        &mut prims,
                        OverlayRichText {
                            text: (*g).to_string(),
                            left: bx,
                            top: cols.pad_y,
                            right: bx + btn_sz,
                            bottom: cols.pad_y + btn_sz,
                            font_size: 11.0 * dpi * glyph_scale,
                            bold: false,
                            color_argb: DESKTOP_TEXT_PRIMARY,
                            align: OverlayTextAlign::Center,
                            valign_top: false,
                            wrap: false,
                            ellipsis: false,
                        },
                        dpi,
                    );
                }
                // Collapse button on right of Col 0 toolbar
                let col_btn_x = c0_r - btn_sz;
                let col_hovered = self.hover_target == Some(ExpandedHitTarget::Collapse);
                let col_pressed = self.pressed_target == Some(ExpandedHitTarget::Collapse);
                let (col_fill, col_border, col_bw, col_scale) =
                    resolve_island_button_style(col_hovered, col_pressed);
                prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                    left: col_btn_x,
                    top: cols.pad_y,
                    right: c0_r,
                    bottom: cols.pad_y + btn_sz,
                    radius: btn_rad,
                    fill_argb: col_fill,
                    border_argb: col_border,
                    border_width: col_bw,
                }));
                push_desktop_glass_text(
                    &mut prims,
                    OverlayRichText {
                        text: "▴".to_string(),
                        left: col_btn_x,
                        top: cols.pad_y,
                        right: c0_r,
                        bottom: cols.pad_y + btn_sz,
                        font_size: 11.0 * dpi * col_scale,
                        bold: true,
                        color_argb: DESKTOP_TEXT_PRIMARY,
                        align: OverlayTextAlign::Center,
                        valign_top: false,
                        wrap: false,
                        ellipsis: false,
                    },
                    dpi,
                );

                // Media cover + track + artist
                let cov_y = cols.pad_y + btn_sz + 10.0 * dpi;
                let cov_r = c0_l + cov_sz;
                let cov_b = cov_y + cov_sz;
                if let Some(art_layer) = self.album_art.as_layer(c0_l, cov_y, cov_r, cov_b) {
                    // Soft translucent glass backing under album art so transparent artwork stays crisp
                    prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                        left: c0_l,
                        top: cov_y,
                        right: cov_r,
                        bottom: cov_b,
                        radius: cov_rad,
                        fill_argb: 0x6814_1E32,
                        border_argb: 0,
                        border_width: 0.0,
                    }));
                    prims.push(OverlayPrimitive::Bitmap(art_layer));
                    prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                        left: c0_l,
                        top: cov_y,
                        right: cov_r,
                        bottom: cov_b,
                        radius: cov_rad,
                        fill_argb: 0,
                        border_argb: 0x52FF_FFFF,
                        border_width: 1.0,
                    }));
                } else {
                    prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                        left: c0_l,
                        top: cov_y,
                        right: cov_r,
                        bottom: cov_b,
                        radius: cov_rad,
                        fill_argb: 0xEB6B_5CE7,
                        border_argb: 0x46FF_FFFF,
                        border_width: 1.0,
                    }));
                    push_desktop_glass_text(
                        &mut prims,
                        OverlayRichText {
                            text: "♪".to_string(),
                            left: c0_l,
                            top: cov_y,
                            right: cov_r,
                            bottom: cov_b,
                            font_size: 19.0 * dpi,
                            bold: true,
                            color_argb: 0xFFFF_FFFF,
                            align: OverlayTextAlign::Center,
                            valign_top: false,
                            wrap: false,
                            ellipsis: false,
                        },
                        dpi,
                    );
                }

                let (m_title, m_artist) = if self.media.has_session && !self.media.title.is_empty()
                {
                    let art = if self.media.artist.trim().is_empty() {
                        if self.media.is_playing {
                            "正在播放".to_string()
                        } else {
                            "已暂停".to_string()
                        }
                    } else {
                        self.media.artist.clone()
                    };
                    (self.media.title.clone(), art)
                } else {
                    ("暂无播放".to_string(), "系统媒体联动".to_string())
                };
                push_desktop_glass_text(
                    &mut prims,
                    OverlayRichText {
                        text: m_title,
                        left: c0_l + cov_sz + 10.0 * dpi,
                        top: cov_y + 2.0 * dpi,
                        right: c0_r,
                        bottom: cov_y + 22.0 * dpi,
                        font_size: 12.2 * dpi,
                        bold: true,
                        color_argb: DESKTOP_TEXT_PRIMARY,
                        align: OverlayTextAlign::Leading,
                        valign_top: false,
                        wrap: false,
                        ellipsis: true,
                    },
                    dpi,
                );
                push_desktop_glass_text(
                    &mut prims,
                    OverlayRichText {
                        text: m_artist,
                        left: c0_l + cov_sz + 10.0 * dpi,
                        top: cov_y + 22.0 * dpi,
                        right: c0_r,
                        bottom: cov_y + 40.0 * dpi,
                        font_size: 10.2 * dpi,
                        bold: false,
                        color_argb: DESKTOP_TEXT_SECONDARY,
                        align: OverlayTextAlign::Leading,
                        valign_top: false,
                        wrap: false,
                        ellipsis: true,
                    },
                    dpi,
                );

                // Progress bar track + real SMTC timeline fill
                let prog_y = cov_y + cov_sz + 10.0 * dpi;
                let prog_w = (c0_r - c0_l).max(40.0);
                let fill_ratio = if self.media.has_session && self.media.duration_ms > 0 {
                    (self.media.position_ms as f32 / self.media.duration_ms as f32).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                    left: c0_l,
                    top: prog_y,
                    right: c0_r,
                    bottom: prog_y + 3.0 * dpi,
                    radius: prog_rad,
                    fill_argb: if self.media.has_session && self.media.duration_ms > 0 {
                        0x38FF_FFFF
                    } else {
                        0x22FF_FFFF
                    },
                    border_argb: 0,
                    border_width: 0.0,
                }));
                if fill_ratio > 0.001 {
                    let fill_w = (prog_w * fill_ratio).max(3.0 * dpi).min(prog_w);
                    prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                        left: c0_l,
                        top: prog_y,
                        right: c0_l + fill_w,
                        bottom: prog_y + 3.0 * dpi,
                        radius: prog_rad,
                        fill_argb: DESKTOP_TEXT_PRIMARY,
                        border_argb: 0,
                        border_width: 0.0,
                    }));
                }

                // Media transport buttons (3-state hover/pressed feedback + crisp white vector glyphs)
                let mb_gap = 8.0 * dpi;
                let mb_total = mb_w * 3.0 + mb_gap * 2.0;
                let mb_x0 = c0_l + ((c0_r - c0_l) - mb_total) * 0.5;
                let mb_y0 = cols.pad_y + cols.inner_h - mb_h - 4.0 * dpi;
                let play_kind = if self.media.is_playing {
                    MediaGlyphKind::Pause
                } else {
                    MediaGlyphKind::Play
                };
                let media_btns = [
                    (MediaGlyphKind::Prev, ExpandedHitTarget::MediaPrev),
                    (play_kind, ExpandedHitTarget::MediaPlayPause),
                    (MediaGlyphKind::Next, ExpandedHitTarget::MediaNext),
                ];
                for (i, (kind, target)) in media_btns.iter().enumerate() {
                    let bx = mb_x0 + (i as f32) * (mb_w + mb_gap);
                    let hovered = self.hover_target.as_ref() == Some(target);
                    let pressed = self.pressed_target.as_ref() == Some(target);
                    let (fill_argb, border_argb, border_width, glyph_scale) =
                        resolve_island_button_style(hovered, pressed);
                    prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                        left: bx,
                        top: mb_y0,
                        right: bx + mb_w,
                        bottom: mb_y0 + mb_h,
                        radius: mb_rad,
                        fill_argb,
                        border_argb,
                        border_width,
                    }));
                    push_media_transport_glyph(
                        &mut prims,
                        *kind,
                        bx + mb_w * 0.5,
                        mb_y0 + mb_h * 0.5,
                        11.5 * dpi * glyph_scale,
                        DESKTOP_TEXT_PRIMARY,
                    );
                }

                // ---- Col 1: Today + Lunar + Weather ----
                let c1_l = cols.col_x[1] + 6.0 * dpi;
                let c1_r = cols.col_x[1] + cols.col_w[1] - 8.0 * dpi;
                let lunar = compute_lunar_info(st.wYear as i32, st.wMonth as u32, st.wDay as u32);
                push_desktop_glass_text(
                    &mut prims,
                    OverlayRichText {
                        text: full_wd,
                        left: c1_l,
                        top: cols.pad_y + 10.0 * dpi,
                        right: c1_r,
                        bottom: cols.pad_y + 28.0 * dpi,
                        font_size: 11.5 * dpi,
                        bold: true,
                        color_argb: 0xFFF8_7171,
                        align: OverlayTextAlign::Leading,
                        valign_top: false,
                        wrap: false,
                        ellipsis: false,
                    },
                    dpi,
                );
                push_desktop_glass_text(
                    &mut prims,
                    OverlayRichText {
                        text: st.wDay.to_string(),
                        left: c1_l,
                        top: cols.pad_y + 28.0 * dpi,
                        right: c1_r,
                        bottom: cols.pad_y + 74.0 * dpi,
                        font_size: 36.0 * dpi,
                        bold: true,
                        color_argb: DESKTOP_TEXT_PRIMARY,
                        align: OverlayTextAlign::Leading,
                        valign_top: false,
                        wrap: false,
                        ellipsis: false,
                    },
                    dpi,
                );
                push_desktop_glass_text(
                    &mut prims,
                    OverlayRichText {
                        text: format!("{} · 第{}周", lunar.month_day_text, lunar.week_of_year),
                        left: c1_l,
                        top: cols.pad_y + 76.0 * dpi,
                        right: c1_r,
                        bottom: cols.pad_y + 94.0 * dpi,
                        font_size: 10.5 * dpi,
                        bold: false,
                        color_argb: DESKTOP_TEXT_SECONDARY,
                        align: OverlayTextAlign::Leading,
                        valign_top: false,
                        wrap: false,
                        ellipsis: true,
                    },
                    dpi,
                );
                let weather_city = self.weather.city.trim();
                let weather_line = if !weather_city.is_empty() {
                    format!(
                        "{} {} · {} {}",
                        self.weather.glyph, weather_city, self.weather.temp_c, self.weather.desc
                    )
                } else {
                    format!("{} {} {}", self.weather.glyph, self.weather.temp_c, self.weather.desc)
                };
                push_desktop_glass_text(
                    &mut prims,
                    OverlayRichText {
                        text: weather_line,
                        left: c1_l,
                        top: cols.pad_y + 104.0 * dpi,
                        right: c1_r,
                        bottom: cols.pad_y + cols.inner_h - 4.0 * dpi,
                        font_size: 11.4 * dpi,
                        bold: true,
                        color_argb: DESKTOP_TEXT_PRIMARY,
                        align: OverlayTextAlign::Leading,
                        valign_top: true,
                        wrap: true,
                        ellipsis: true,
                    },
                    dpi,
                );

                // ---- Col 2: Interactive Compact Month Calendar ----
                let c2_l = cols.col_x[2] + 4.0 * dpi;
                let c2_r = cols.col_x[2] + cols.col_w[2] - 10.0 * dpi;
                let cal_m_idx = (self.cal_month.clamp(1, 12) - 1) as usize;
                push_desktop_glass_text(
                    &mut prims,
                    OverlayRichText {
                        text: format!("{} {}", CN_MONTHS[cal_m_idx], self.cal_month_year_str()),
                        left: c2_l,
                        top: cols.pad_y,
                        right: c2_r - btn_sz * 2.0 - 6.0 * dpi,
                        bottom: cols.pad_y + btn_sz,
                        font_size: 12.0 * dpi,
                        bold: true,
                        color_argb: DESKTOP_TEXT_PRIMARY,
                        align: OverlayTextAlign::Leading,
                        valign_top: false,
                        wrap: false,
                        ellipsis: true,
                    },
                    dpi,
                );
                let next_x = c2_r - btn_sz;
                let prev_x = next_x - btn_sz - 4.0 * dpi;
                for (bx, g, target) in [
                    (prev_x, "‹", ExpandedHitTarget::CalendarPrevMonth),
                    (next_x, "›", ExpandedHitTarget::CalendarNextMonth),
                ] {
                    let hovered = self.hover_target.as_ref() == Some(&target);
                    let pressed = self.pressed_target.as_ref() == Some(&target);
                    let (fill_argb, border_argb, border_width, glyph_scale) =
                        resolve_island_button_style(hovered, pressed);
                    prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                        left: bx,
                        top: cols.pad_y,
                        right: bx + btn_sz,
                        bottom: cols.pad_y + btn_sz,
                        radius: btn_rad,
                        fill_argb,
                        border_argb,
                        border_width,
                    }));
                    push_desktop_glass_text(
                        &mut prims,
                        OverlayRichText {
                            text: g.to_string(),
                            left: bx,
                            top: cols.pad_y,
                            right: bx + btn_sz,
                            bottom: cols.pad_y + btn_sz,
                            font_size: 12.0 * dpi * glyph_scale,
                            bold: true,
                            color_argb: DESKTOP_TEXT_PRIMARY,
                            align: OverlayTextAlign::Center,
                            valign_top: false,
                            wrap: false,
                            ellipsis: false,
                        },
                        dpi,
                    );
                }

                let cell_w = (c2_r - c2_l) / 7.0;
                let wk_y = cols.pad_y + 26.0 * dpi;
                for (c, lbl) in ["一", "二", "三", "四", "五", "六", "日"].iter().enumerate() {
                    let x0 = c2_l + (c as f32) * cell_w;
                    push_desktop_glass_text(
                        &mut prims,
                        OverlayRichText {
                            text: (*lbl).to_string(),
                            left: x0,
                            top: wk_y,
                            right: x0 + cell_w,
                            bottom: wk_y + 14.0 * dpi,
                            font_size: 9.5 * dpi,
                            bold: false,
                            color_argb: DESKTOP_TEXT_MUTED,
                            align: OverlayTextAlign::Center,
                            valign_top: false,
                            wrap: false,
                            ellipsis: false,
                        },
                        dpi,
                    );
                }
                let grid_y0 = wk_y + 16.0 * dpi;
                let row_h = 20.0 * dpi;
                let days_in_m = days_in_gregorian_month(self.cal_year, self.cal_month);
                let first_col = ((day_of_week(self.cal_year, self.cal_month, 1) as i32) + 6) % 7;
                for d in 1..=days_in_m {
                    let slot = first_col + (d as i32) - 1;
                    let r = slot / 7;
                    let c = slot % 7;
                    if r >= 6 {
                        break;
                    }
                    let is_today = self.cal_year == st.wYear as i32
                        && self.cal_month == st.wMonth as u32
                        && d == st.wDay as u32;
                    let cx = c2_l + (c as f32 + 0.5) * cell_w;
                    let cy = grid_y0 + (r as f32 + 0.5) * row_h;
                    if is_today {
                        let br = 8.5 * dpi;
                        prims.push(OverlayPrimitive::Ellipse(OverlayEllipse {
                            cx,
                            cy,
                            rx: br,
                            ry: br,
                            fill_argb: 0xEBEF_4444,
                            border_argb: 0,
                            border_width: 0.0,
                        }));
                        push_desktop_glass_text(
                            &mut prims,
                            OverlayRichText {
                                text: d.to_string(),
                                left: c2_l + (c as f32) * cell_w,
                                top: grid_y0 + (r as f32) * row_h,
                                right: c2_l + (c as f32 + 1.0) * cell_w,
                                bottom: grid_y0 + (r as f32 + 1.0) * row_h,
                                font_size: 9.8 * dpi,
                                bold: true,
                                color_argb: 0xFFFF_FFFF,
                                align: OverlayTextAlign::Center,
                                valign_top: false,
                                wrap: false,
                                ellipsis: false,
                            },
                            dpi,
                        );
                    } else {
                        push_desktop_glass_text(
                            &mut prims,
                            OverlayRichText {
                                text: d.to_string(),
                                left: c2_l + (c as f32) * cell_w,
                                top: grid_y0 + (r as f32) * row_h,
                                right: c2_l + (c as f32 + 1.0) * cell_w,
                                bottom: grid_y0 + (r as f32 + 1.0) * row_h,
                                font_size: 9.8 * dpi,
                                bold: false,
                                color_argb: DESKTOP_TEXT_PRIMARY,
                                align: OverlayTextAlign::Center,
                                valign_top: false,
                                wrap: false,
                                ellipsis: false,
                            },
                            dpi,
                        );
                    }
                }

                // ---- Col 3: Today Todo List + Inline Add ----
                let c3_l = cols.col_x[3] + 6.0 * dpi;
                let c3_r = cols.col_x[3] + cols.col_w[3] - 10.0 * dpi;
                let pending = self.todo_items.iter().filter(|t| !t.done).count();
                push_desktop_glass_text(
                    &mut prims,
                    OverlayRichText {
                        text: "今天".to_string(),
                        left: c3_l,
                        top: cols.pad_y + 2.0 * dpi,
                        right: c3_l + 40.0 * dpi,
                        bottom: cols.pad_y + 22.0 * dpi,
                        font_size: 12.0 * dpi,
                        bold: true,
                        color_argb: DESKTOP_TEXT_PRIMARY,
                        align: OverlayTextAlign::Leading,
                        valign_top: false,
                        wrap: false,
                        ellipsis: false,
                    },
                    dpi,
                );
                push_desktop_glass_text(
                    &mut prims,
                    OverlayRichText {
                        text: format!("{} 项待办", pending),
                        left: c3_l + 36.0 * dpi,
                        top: cols.pad_y + 3.0 * dpi,
                        right: c3_r,
                        bottom: cols.pad_y + 22.0 * dpi,
                        font_size: 10.5 * dpi,
                        bold: false,
                        color_argb: DESKTOP_TEXT_SECONDARY,
                        align: OverlayTextAlign::Leading,
                        valign_top: false,
                        wrap: false,
                        ellipsis: false,
                    },
                    dpi,
                );

                let add_h = 26.0 * dpi;
                let add_top = cols.pad_y + cols.inner_h - add_h;
                let list_top = cols.pad_y + 24.0 * dpi;
                let todo_row_h = 22.0 * dpi;
                let max_vis = (((add_top - list_top) / todo_row_h).floor() as usize).clamp(1, 6);

                if self.todo_items.is_empty() {
                    push_desktop_glass_text(
                        &mut prims,
                        OverlayRichText {
                            text: "暂无待办 · 下方输入回车新增".to_string(),
                            left: c3_l,
                            top: list_top + 12.0 * dpi,
                            right: c3_r,
                            bottom: list_top + 36.0 * dpi,
                            font_size: 10.2 * dpi,
                            bold: false,
                            color_argb: DESKTOP_TEXT_MUTED,
                            align: OverlayTextAlign::Leading,
                            valign_top: false,
                            wrap: false,
                            ellipsis: true,
                        },
                        dpi,
                    );
                } else {
                    let start = self
                        .todo_scroll
                        .min(self.todo_items.len().saturating_sub(max_vis));
                    let end = (start + max_vis).min(self.todo_items.len());
                    for (vis_idx, item) in self.todo_items[start..end].iter().enumerate() {
                        let ry = list_top + (vis_idx as f32) * todo_row_h;
                        let chk_r = 6.2 * dpi;
                        let chk_cx = c3_l + chk_r + 1.0 * dpi;
                        let chk_cy = ry + todo_row_h * 0.5;
                        prims.push(OverlayPrimitive::Ellipse(OverlayEllipse {
                            cx: chk_cx,
                            cy: chk_cy,
                            rx: chk_r,
                            ry: chk_r,
                            fill_argb: if item.done { 0xDC3B_82F6 } else { 0 },
                            border_argb: if item.done { 0xFF60_A5FA } else { 0xAFFF_FFFF },
                            border_width: 1.2 * dpi,
                        }));
                        if item.done {
                            push_desktop_glass_text(
                                &mut prims,
                                OverlayRichText {
                                    text: "✓".to_string(),
                                    left: chk_cx - chk_r,
                                    top: chk_cy - chk_r,
                                    right: chk_cx + chk_r,
                                    bottom: chk_cy + chk_r,
                                    font_size: 8.5 * dpi,
                                    bold: true,
                                    color_argb: 0xFFFF_FFFF,
                                    align: OverlayTextAlign::Center,
                                    valign_top: false,
                                    wrap: false,
                                    ellipsis: false,
                                },
                                dpi,
                            );
                        }
                        push_desktop_glass_text(
                            &mut prims,
                            OverlayRichText {
                                text: item.title.clone(),
                                left: c3_l + 18.0 * dpi,
                                top: ry,
                                right: c3_r,
                                bottom: ry + todo_row_h,
                                font_size: 10.8 * dpi,
                                bold: false,
                                color_argb: if item.done {
                                    DESKTOP_TEXT_MUTED
                                } else {
                                    DESKTOP_TEXT_PRIMARY
                                },
                                align: OverlayTextAlign::Leading,
                                valign_top: false,
                                wrap: false,
                                ellipsis: true,
                            },
                            dpi,
                        );
                    }
                }

                // Inline todo input box
                let input_hovered = self.hover_target == Some(ExpandedHitTarget::TodoInput);
                prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                    left: c3_l,
                    top: add_top,
                    right: c3_r,
                    bottom: add_top + add_h,
                    radius: input_rad,
                    fill_argb: if self.todo_input_focused || input_hovered {
                        PILL_HOVER_FILL
                    } else {
                        PILL_FILL
                    },
                    border_argb: if self.todo_input_focused {
                        0xB038_BDF8
                    } else if input_hovered {
                        0x66FF_FFFF
                    } else {
                        PILL_BORDER
                    },
                    border_width: 1.0,
                }));
                let plus_sz = 20.0 * dpi;
                let plus_x = c3_r - plus_sz - 4.0 * dpi;
                let plus_y = add_top + (add_h - plus_sz) * 0.5;
                let plus_hovered = self.hover_target == Some(ExpandedHitTarget::TodoAdd);
                let plus_pressed = self.pressed_target == Some(ExpandedHitTarget::TodoAdd);
                let (plus_fill, plus_border, plus_bw, plus_scale) =
                    resolve_island_button_style(plus_hovered, plus_pressed);
                prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                    left: plus_x,
                    top: plus_y,
                    right: plus_x + plus_sz,
                    bottom: plus_y + plus_sz,
                    radius: plus_rad,
                    fill_argb: plus_fill,
                    border_argb: plus_border,
                    border_width: plus_bw,
                }));
                push_desktop_glass_text(
                    &mut prims,
                    OverlayRichText {
                        text: "+".to_string(),
                        left: plus_x,
                        top: plus_y,
                        right: plus_x + plus_sz,
                        bottom: plus_y + plus_sz,
                        font_size: 12.0 * dpi * plus_scale,
                        bold: true,
                        color_argb: DESKTOP_TEXT_PRIMARY,
                        align: OverlayTextAlign::Center,
                        valign_top: false,
                        wrap: false,
                        ellipsis: false,
                    },
                    dpi,
                );
                let text_l = c3_l + 8.0 * dpi;
                let text_r = (plus_x - 4.0 * dpi).max(text_l + 16.0);
                let font_sz = 10.6 * dpi;
                let (full_display, comp_start, comp_end) =
                    self.todo_edit.display_text_with_composition();
                let is_empty_all = full_display.is_empty();

                if self.todo_input_focused
                    && self.todo_edit.composition.is_empty()
                    && !is_empty_all
                {
                    if let Some((sel_s, sel_e)) = self.todo_edit.selection_range() {
                        let s_clamped = sel_s.min(full_display.len());
                        let e_clamped = sel_e.min(full_display.len());
                        if s_clamped < e_clamped {
                            let sx0 = text_l
                                + measure_text_size(
                                    &full_display[..s_clamped],
                                    font_sz,
                                    false,
                                    4096.0,
                                    false,
                                )
                                .0;
                            let sx1 = text_l
                                + measure_text_size(
                                    &full_display[..e_clamped],
                                    font_sz,
                                    false,
                                    4096.0,
                                    false,
                                )
                                .0;
                            let hl_l = sx0.min(text_r);
                            let hl_r = sx1.min(text_r);
                            if hl_r > hl_l + 0.5 {
                                prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                                    left: hl_l,
                                    top: add_top + 4.0 * dpi,
                                    right: hl_r,
                                    bottom: add_top + add_h - 4.0 * dpi,
                                    radius: sel_rad,
                                    fill_argb: 0x5538_BDF8,
                                    border_argb: 0,
                                    border_width: 0.0,
                                }));
                            }
                        }
                    }
                }

                if is_empty_all {
                    if !self.todo_input_focused {
                        push_desktop_glass_text(
                            &mut prims,
                            OverlayRichText {
                                text: "添加待办...".to_string(),
                                left: text_l,
                                top: add_top,
                                right: text_r,
                                bottom: add_top + add_h,
                                font_size: font_sz,
                                bold: false,
                                color_argb: DESKTOP_TEXT_MUTED,
                                align: OverlayTextAlign::Leading,
                                valign_top: false,
                                wrap: false,
                                ellipsis: true,
                            },
                            dpi,
                        );
                    }
                } else {
                    push_desktop_glass_text(
                        &mut prims,
                        OverlayRichText {
                            text: full_display.clone(),
                            left: text_l,
                            top: add_top,
                            right: text_r,
                            bottom: add_top + add_h,
                            font_size: font_sz,
                            bold: false,
                            color_argb: DESKTOP_TEXT_PRIMARY,
                            align: OverlayTextAlign::Leading,
                            valign_top: false,
                            wrap: false,
                            ellipsis: true,
                        },
                        dpi,
                    );
                }

                // Live IME composition pre-edit underline
                if self.todo_input_focused && comp_start < comp_end && comp_end <= full_display.len()
                {
                    let cx0 = (text_l
                        + measure_text_size(
                            &full_display[..comp_start],
                            font_sz,
                            false,
                            4096.0,
                            false,
                        )
                        .0)
                    .min(text_r);
                    let cx1 = (text_l
                        + measure_text_size(
                            &full_display[..comp_end],
                            font_sz,
                            false,
                            4096.0,
                            false,
                        )
                        .0)
                    .min(text_r);
                    if cx1 > cx0 + 0.5 {
                        let uy = add_top + add_h - 4.5 * dpi;
                        prims.push(OverlayPrimitive::Line(OverlayLine {
                            x1: cx0,
                            y1: uy,
                            x2: cx1,
                            y2: uy,
                            color_argb: 0xFF38_BDF8,
                            stroke_width: (1.5 * dpi).max(1.2),
                        }));
                    }
                }

                // Caret rendered at exact caret_char_index()
                if self.todo_input_focused && self.caret_visible {
                    let caret_chars = self.todo_edit.caret_char_index();
                    let caret_byte = full_display
                        .char_indices()
                        .nth(caret_chars)
                        .map_or(full_display.len(), |(b, _)| b);
                    let caret_dx = measure_text_size(
                        &full_display[..caret_byte],
                        font_sz,
                        false,
                        4096.0,
                        false,
                    )
                    .0;
                    let cx = (text_l + caret_dx).min(text_r - 1.0 * dpi);
                    prims.push(OverlayPrimitive::Line(OverlayLine {
                        x1: cx,
                        y1: add_top + 5.5 * dpi,
                        x2: cx,
                        y2: add_top + add_h - 5.5 * dpi,
                        color_argb: DESKTOP_TEXT_PRIMARY,
                        stroke_width: (1.4 * dpi).max(1.2),
                    }));
                }

                // ---- Col 4: Giant Crisp Digital Clock ----
                let c4_l = cols.col_x[4] + 4.0 * dpi;
                let c4_r = cols.col_x[4] + cols.col_w[4] - 8.0 * dpi;
                let mid_y = cols.pad_y + cols.inner_h * 0.5;
                push_desktop_glass_text(
                    &mut prims,
                    OverlayRichText {
                        text: short_date,
                        left: c4_l,
                        top: mid_y - 34.0 * dpi,
                        right: c4_r,
                        bottom: mid_y - 14.0 * dpi,
                        font_size: 11.5 * dpi,
                        bold: false,
                        color_argb: DESKTOP_TEXT_SECONDARY,
                        align: OverlayTextAlign::Center,
                        valign_top: false,
                        wrap: false,
                        ellipsis: false,
                    },
                    dpi,
                );
                push_desktop_glass_text(
                    &mut prims,
                    OverlayRichText {
                        text: hhmm,
                        left: c4_l,
                        top: mid_y - 14.0 * dpi,
                        right: c4_r,
                        bottom: mid_y + 38.0 * dpi,
                        font_size: 40.0 * dpi,
                        bold: true,
                        color_argb: DESKTOP_TEXT_PRIMARY,
                        align: OverlayTextAlign::Center,
                        valign_top: false,
                        wrap: false,
                        ellipsis: false,
                    },
                    dpi,
                );

                // ---- Col 5: CPU / GPU / MEM 3-Ring Gauges ----
                let c5_l = cols.col_x[5];
                let c5_w = cols.col_w[5];
                let ring_d = (52.0 * dpi).min((c5_w / 3.2).max(36.0));
                let gauge_top = cols.pad_y + (cols.inner_h - (ring_d + 20.0 * dpi)) * 0.5;
                let seg_w = c5_w / 3.0;
                let gauge_start = prims.len();
                append_ring_gauge_primitives(
                    &mut prims,
                    c5_l + seg_w * 0.5,
                    gauge_top,
                    ring_d,
                    "CPU",
                    self.perf.cpu_percent,
                    0xFF38_BDF8,
                    dpi,
                );
                append_ring_gauge_primitives(
                    &mut prims,
                    c5_l + seg_w * 1.5,
                    gauge_top,
                    ring_d,
                    "GPU",
                    self.perf.gpu_percent,
                    0xFFC0_84FC,
                    dpi,
                );
                append_ring_gauge_primitives(
                    &mut prims,
                    c5_l + seg_w * 2.5,
                    gauge_top,
                    ring_d,
                    "MEM",
                    self.perf.mem_percent,
                    0xFFFB_BF24,
                    dpi,
                );
                adapt_ring_gauge_texts(&mut prims, gauge_start, DESKTOP_WHITE_PALETTE, dpi);
            }
            IslandMode::Shelf => {
                shelf::render_shelf_primitives(
                    &mut prims,
                    fw,
                    fh,
                    radius,
                    dpi,
                    &self.shelf,
                    self.shelf_hover_target,
                    self.shelf_pressed_target,
                    now,
                );
            }
        }

        // Emit 2× SSAA vector PrismaticRim at the tail of `prims` (matching spatial_zones/render.rs)
        // so `dcomp.rs` cleanly splits it out of the foreground cache hash and tiny `bg_luma` drift
        // never triggers full WARP foreground redraws.
        if should_emit_island_vector_rim(&rim) {
            let bg_luma = if has_plate {
                crate::glass::estimate_backdrop_luma_norm(
                    &self.backdrop_buf[..plate_bytes],
                    self.last_plate_w,
                    self.last_plate_h,
                )
            } else {
                0.38
            };
            append_island_trailing_prismatic_rim(&mut prims, fw, fh, radius, dpi, bg_luma, rim);
        }

        let _ = glass.dcomp_present_primitives(self.dcomp_host, w, h, radius, &prims);
    }
}

impl DynamicIslandManager {
    pub(crate) fn repaint_for_card_opacity() {
        ACTIVE_ISLAND.with(|cell| {
            if let Ok(mut guard) = cell.try_borrow_mut() {
                if let Some(isl) = guard.as_mut() {
                    if !isl.hwnd.is_null()
                        && !isl.dcomp_host.is_null()
                        && isl.mode == IslandMode::Collapsed
                    {
                        isl.last_collapsed_sig = 0;
                        isl.present_glass();
                    }
                }
            }
        });
    }
}

#[cfg(test)]
mod render_tests {
    use super::*;

    #[test]
    fn island_collapsed_drops_double_ice_hairline_and_retains_vector_rim_at_zero_intensity() {
        assert!(!should_draw_island_ice_hairline(IslandMode::Collapsed));
        assert!(should_draw_island_ice_hairline(IslandMode::Expanded));
        assert!(should_draw_island_ice_hairline(IslandMode::Alert));

        let minimal_zero = resolve_island_prismatic_rim(GlassSkin::Minimal, 0.0);
        assert_eq!(minimal_zero.intensity, 0.0);
        assert!(minimal_zero.vector_rim_mode);
        assert!(should_emit_island_vector_rim(&minimal_zero));

        let obsidian_zero = resolve_island_prismatic_rim(GlassSkin::Obsidian, 0.0);
        assert_eq!(obsidian_zero.intensity, 0.0);
        assert!(should_emit_island_vector_rim(&obsidian_zero));
    }

    #[test]
    fn island_prismatic_rim_appends_at_tail_for_dcomp_fg_cache_split() {
        let plate = [0u8; 4];
        let mut prims: Vec<OverlayPrimitive<'_>> = Vec::new();
        prims.push(OverlayPrimitive::Bitmap(OverlayBitmapLayer {
            pbgra: &plate,
            src_w: 1,
            src_h: 1,
            src_rect: None,
            dst_left: 0.0,
            dst_top: 0.0,
            dst_right: 220.0,
            dst_bottom: 38.0,
            opacity: 1.0,
        }));
        prims.push(OverlayPrimitive::Ellipse(OverlayEllipse {
            cx: 16.0,
            cy: 19.0,
            rx: 3.5,
            ry: 3.5,
            fill_argb: 0xFF60_A5FA,
            border_argb: 0,
            border_width: 0.0,
        }));
        push_desktop_glass_text(
            &mut prims,
            OverlayRichText {
                text: "DeskPilot".to_string(),
                left: 26.0,
                top: 0.0,
                right: 148.0,
                bottom: 38.0,
                font_size: 11.8,
                bold: true,
                color_argb: DESKTOP_TEXT_PRIMARY,
                align: OverlayTextAlign::Leading,
                valign_top: false,
                wrap: false,
                ellipsis: true,
            },
            1.0,
        );
        let rim = resolve_island_prismatic_rim(GlassSkin::Aurora, 0.72);
        append_island_trailing_prismatic_rim(&mut prims, 220.0, 38.0, 19.0, 1.0, 0.42, rim);

        assert!(prims.len() >= 4);
        assert!(matches!(prims.first(), Some(OverlayPrimitive::Bitmap(_))));
        assert!(!matches!(
            prims.first(),
            Some(OverlayPrimitive::PrismaticRim(_))
        ));
        assert!(matches!(
            prims.last(),
            Some(OverlayPrimitive::PrismaticRim(_))
        ));
        let rim_positions: Vec<usize> = prims
            .iter()
            .enumerate()
            .filter_map(|(idx, p)| matches!(p, OverlayPrimitive::PrismaticRim(_)).then_some(idx))
            .collect();
        assert_eq!(rim_positions, vec![prims.len() - 1]);
        let fg_end = prims.len() - 1;
        assert!(fg_end >= 3);
        assert!(
            prims[1..fg_end]
                .iter()
                .all(|p| !matches!(p, OverlayPrimitive::PrismaticRim(_)))
        );
    }
}
