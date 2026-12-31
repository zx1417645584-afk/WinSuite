//! Automatic visual icon balancing & vibrant icon reflection color extraction:
//! - Normalizes disparate Windows third-party icons (thin glyphs vs full-bleed squares)
//!   by measuring non-transparent pixel bounding boxes and optical fill density, zero extra RAM.
//! - Extracts high-chroma dominant color from each Dock icon to cast a subtle colored
//!   environmental reflection onto the Liquid Glass surface beneath it.

/// Result of optical icon analysis.
#[derive(Debug, Clone, Copy)]
pub struct IconVisualMetrics {
    /// Tight non-transparent bounding box (inclusive min, exclusive max).
    pub min_x: usize,
    pub min_y: usize,
    pub max_x: usize,
    pub max_y: usize,
    /// Fraction of pixels inside the bounding box with alpha >= 24 (0.0..=1.0).
    pub fill_density: f32,
    /// Dominant high-chroma color in `[B, G, R]` order for glass bounce reflection.
    pub glow_bgr: [u8; 3],
}

/// Analyze a premultiplied-BGRA icon sprite (`w * h * 4`).
pub fn analyze_icon_pbgra(pbgra: &[u8], w: usize, h: usize) -> Option<IconVisualMetrics> {
    if w == 0 || h == 0 || pbgra.len() < w * h * 4 {
        return None;
    }
    let mut min_x = w;
    let mut min_y = h;
    let mut max_x = 0usize;
    let mut max_y = 0usize;
    let mut opaque_px = 0usize;

    for y in 0..h {
        let row = &pbgra[y * w * 4..(y + 1) * w * 4];
        for x in 0..w {
            let a = row[x * 4 + 3];
            if a >= 24 {
                if x < min_x {
                    min_x = x;
                }
                if y < min_y {
                    min_y = y;
                }
                if x + 1 > max_x {
                    max_x = x + 1;
                }
                if y + 1 > max_y {
                    max_y = y + 1;
                }
                opaque_px += 1;
            }
        }
    }
    if opaque_px == 0 || max_x <= min_x || max_y <= min_y {
        return None;
    }

    let box_area = ((max_x - min_x) * (max_y - min_y)).max(1) as f32;
    let fill_density = (opaque_px as f32 / box_area).clamp(0.0, 1.0);
    let glow_bgr = extract_icon_reflection_bgr(pbgra, w, h);

    Some(IconVisualMetrics {
        min_x,
        min_y,
        max_x,
        max_y,
        fill_density,
        glow_bgr,
    })
}

/// Normalize an icon sprite in-place/into a new `w * h * 4` premultiplied-BGRA buffer so
/// thin/padded Windows icons match the visual weight of macOS squircle icons:
/// - Full-bleed solid squares (fill_density > 0.85) target ~82% occupancy (breathing room).
/// - Standard rounded/circular icons target ~88% occupancy.
/// - Thin/sparse wireframe marks (fill_density < 0.40) expand up to ~93% occupancy.
pub fn balance_icon_pbgra(pbgra: &[u8], w: usize, h: usize) -> (Vec<u8>, [u8; 3]) {
    let Some(m) = analyze_icon_pbgra(pbgra, w, h) else {
        return (pbgra.to_vec(), [210, 210, 210]);
    };

    let bw = (m.max_x - m.min_x) as f32;
    let bh = (m.max_y - m.min_y) as f32;
    let side = w.min(h) as f32;
    let max_dim = bw.max(bh).max(1.0);

    // Target occupancy adapts smoothly to silhouette fill density
    let target_frac = if m.fill_density >= 0.84 {
        0.82
    } else if m.fill_density <= 0.38 {
        0.93
    } else {
        let t = (m.fill_density - 0.38) / (0.84 - 0.38);
        0.93 - t * (0.93 - 0.82)
    };

    let cur_frac = max_dim / side;
    // Skip resampling if already within ±4% and reasonably centered
    let cx = (m.min_x + m.max_x) as f32 * 0.5;
    let cy = (m.min_y + m.max_y) as f32 * 0.5;
    let center_err = ((cx - w as f32 * 0.5).abs() / side).max((cy - h as f32 * 0.5).abs() / side);
    if (cur_frac - target_frac).abs() < 0.04 && center_err < 0.04 {
        return (pbgra.to_vec(), m.glow_bgr);
    }

    let scale = (target_frac * side / max_dim).clamp(0.76, 1.38);
    let dst_cx = w as f32 * 0.5;
    let dst_cy = h as f32 * 0.5;
    let inv_scale = 1.0 / scale;

    let mut out = vec![0u8; w * h * 4];
    let sample_zero_clamped = |ix: isize, iy: isize| -> [u8; 4] {
        if ix < 0 || iy < 0 || ix >= w as isize || iy >= h as isize {
            [0, 0, 0, 0]
        } else {
            let off = ((iy as usize) * w + (ix as usize)) * 4;
            [pbgra[off], pbgra[off + 1], pbgra[off + 2], pbgra[off + 3]]
        }
    };
    for dy in 0..h {
        let sy = cy + (dy as f32 + 0.5 - dst_cy) * inv_scale - 0.5;
        if sy <= -1.0 || sy >= h as f32 {
            continue;
        }
        let y0 = sy.floor() as isize;
        let y1 = y0 + 1;
        let ty = (sy - y0 as f32).clamp(0.0, 1.0);
        let ity = 1.0 - ty;

        for dx in 0..w {
            let sx = cx + (dx as f32 + 0.5 - dst_cx) * inv_scale - 0.5;
            if sx <= -1.0 || sx >= w as f32 {
                continue;
            }
            let x0 = sx.floor() as isize;
            let x1 = x0 + 1;
            let tx = (sx - x0 as f32).clamp(0.0, 1.0);
            let itx = 1.0 - tx;

            let p00 = sample_zero_clamped(x0, y0);
            let p10 = sample_zero_clamped(x1, y0);
            let p01 = sample_zero_clamped(x0, y1);
            let p11 = sample_zero_clamped(x1, y1);

            let o = (dy * w + dx) * 4;
            let a = (p00[3] as f32 * itx + p10[3] as f32 * tx) * ity
                + (p01[3] as f32 * itx + p11[3] as f32 * tx) * ty;
            let a_u8 = a.round().clamp(0.0, 255.0) as u8;
            if a_u8 == 0 {
                continue;
            }
            for ch in 0..3 {
                let c = (p00[ch] as f32 * itx + p10[ch] as f32 * tx) * ity
                    + (p01[ch] as f32 * itx + p11[ch] as f32 * tx) * ty;
                // Maintain strict premultiplied invariant c <= a
                out[o + ch] = (c.round().clamp(0.0, a_u8 as f32)) as u8;
            }
            out[o + 3] = a_u8;
        }
    }

    (out, m.glow_bgr)
}

/// Fixed 5×5 chroma-weighted dominant reflection color extraction (resolution & DPI independent).
/// Returns `[B, G, R]`.
pub fn extract_icon_reflection_bgr(pbgra: &[u8], w: usize, h: usize) -> [u8; 3] {
    if w == 0 || h == 0 || pbgra.len() < w * h * 4 {
        return [200, 200, 200];
    }
    let mut sum = [0u32; 3];
    let mut weight_total = 0u32;

    for j in 1..=5 {
        let py = (h * j / 6).min(h - 1);
        for i in 1..=5 {
            let px = (w * i / 6).min(w - 1);
            let idx = (py * w + px) * 4;
            let a = pbgra[idx + 3];
            if a < 140 {
                continue;
            }
            // Unpremultiply approximately for accurate chroma weight
            let inv_a = 255.0 / a as f32;
            let b = (pbgra[idx] as f32 * inv_a).min(255.0) as u8;
            let g = (pbgra[idx + 1] as f32 * inv_a).min(255.0) as u8;
            let r = (pbgra[idx + 2] as f32 * inv_a).min(255.0) as u8;
            let chroma = b.max(g).max(r) - b.min(g).min(r);
            let weight = 1 + (chroma as u32 / 18).pow(2);
            sum[0] += b as u32 * weight;
            sum[1] += g as u32 * weight;
            sum[2] += r as u32 * weight;
            weight_total += weight;
        }
    }

    if weight_total == 0 {
        // Fallback scan for hollow/ring/thin-outline icons whose center 5x5 grid is transparent
        let step_x = (w / 12).max(1);
        let step_y = (h / 12).max(1);
        for py in (0..h).step_by(step_y) {
            for px in (0..w).step_by(step_x) {
                let idx = (py * w + px) * 4;
                let a = pbgra[idx + 3];
                if a < 96 {
                    continue;
                }
                let inv_a = 255.0 / a as f32;
                let b = (pbgra[idx] as f32 * inv_a).min(255.0) as u8;
                let g = (pbgra[idx + 1] as f32 * inv_a).min(255.0) as u8;
                let r = (pbgra[idx + 2] as f32 * inv_a).min(255.0) as u8;
                let chroma = b.max(g).max(r) - b.min(g).min(r);
                let weight = 1 + (chroma as u32 / 18).pow(2);
                sum[0] += b as u32 * weight;
                sum[1] += g as u32 * weight;
                sum[2] += r as u32 * weight;
                weight_total += weight;
            }
        }
        if weight_total == 0 {
            return [200, 200, 200];
        }
    }
    [
        (sum[0] / weight_total).min(255) as u8,
        (sum[1] / weight_total).min(255) as u8,
        (sum[2] / weight_total).min(255) as u8,
    ]
}

/// Paint a soft localized icon color glow onto the lower glass lip beneath an icon (`canvas` is PBGRA).
/// Clipped strictly to existing glass alpha so it never bleeds outside the rounded pill.
pub fn paint_icon_glass_glow(
    canvas: &mut [u8],
    cw: usize,
    ch: usize,
    center_x: f32,
    glass_bottom_y: f32,
    radius_x: f32,
    radius_y: f32,
    glow_bgr: [u8; 3],
    strength: f32,
) {
    if cw == 0 || ch == 0 || radius_x < 2.0 || radius_y < 2.0 || strength <= 0.001 {
        return;
    }
    let x0 = ((center_x - radius_x).floor() as isize).clamp(0, cw as isize) as usize;
    let x1 = ((center_x + radius_x).ceil() as isize).clamp(0, cw as isize) as usize;
    let y0 = ((glass_bottom_y - radius_y).floor() as isize).clamp(0, ch as isize) as usize;
    let y1 = (glass_bottom_y.ceil() as isize).clamp(0, ch as isize) as usize;
    if x0 >= x1 || y0 >= y1 {
        return;
    }

    let inv_rx = 1.0 / radius_x;
    let inv_ry = 1.0 / radius_y;
    for y in y0..y1 {
        let dy = ((glass_bottom_y - (y as f32 + 0.5)) * inv_ry).clamp(0.0, 1.0);
        let wy = (1.0 - dy).powi(2);
        let row = &mut canvas[y * cw * 4..(y + 1) * cw * 4];
        for x in x0..x1 {
            let p = &mut row[x * 4..x * 4 + 4];
            let dst_a = p[3];
            if dst_a < 16 {
                continue;
            }
            let dx = ((x as f32 + 0.5 - center_x) * inv_rx).abs();
            if dx >= 1.0 {
                continue;
            }
            let wx = (1.0 - dx * dx).powi(2);
            let g_alpha = (wx * wy * strength * (dst_a as f32 / 255.0)).clamp(0.0, 0.35);
            if g_alpha <= 0.002 {
                continue;
            }
            let a_u = (g_alpha * 255.0 + 0.5) as u32;
            let inv = 255 - a_u;
            let max_c = dst_a as u32;
            for k in 0..3 {
                let add = (glow_bgr[k] as u32 * a_u + 127) / 255;
                let mixed = (add + (p[k] as u32 * inv + 127) / 255).min(max_c);
                p[k] = mixed as u8;
            }
        }
    }
}
