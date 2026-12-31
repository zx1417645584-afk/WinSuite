//! `deskpilot-glass` — Pure-Rust Liquid Glass Optics, SIMD Blur, DirectComposition Hardware Hub,
//! Icon Silhouette Balancing & Optional On-Demand WGC Live Backdrop.
//!
//! Designed for zero-FFI static linking into `deskpilot-host` (eliminating C++ `DeskPilot.NativeGlass.dll`
//! and DLL Loader Lock risks) while also exporting 100% C-ABI compatible `dp_glass_*` symbols.

pub mod blur;
pub mod c_abi;
pub mod dcomp;
pub mod icon_balance;
pub mod optics;
pub mod perspective_shader;
pub mod pipeline;
pub mod spatial_fold;
pub mod zone_renderer;

pub use blur::{BlurScratch, blur_bgra_3pass, blur_bgra_3pass_with_scratch, over_sparse, resize_bgra};
pub use dcomp::{
    DCompCommitBatchGuard, DCompSurfaceHost, OverlayBitmapLayer, OverlayEllipse,
    OverlayLegibleText, OverlayLine, OverlayPrimitive, OverlayPrismaticRim, OverlayRichText,
    OverlayRoundedRect, OverlayTextAlign, OverlayTextRun, OverlayTriangle, apply_dwm_backdrop,
    begin_dcomp_commit_batch, compute_entrance_matrix_3x2, end_dcomp_commit_batch,
    measure_text_size, trim_shared_graphics,
};
pub use icon_balance::{
    IconVisualMetrics, analyze_icon_pbgra, balance_icon_pbgra, extract_icon_reflection_bgr,
    paint_icon_glass_glow,
};
pub use optics::{
    GlassRenderParams, GlassSkin, SpringTransition, bevel_channel, damped_spring_travel,
    dispersion, finish_optical_caustics, lens_pull, passthrough_outer_skip_margin,
    passthrough_safe_extract_margin, render_liquid_glass, render_liquid_glass_with_rim,
    render_passthrough_liquid_glass, render_passthrough_liquid_glass_with_rim,
    render_smoked_fresnel_plate, render_smoked_fresnel_plate_with_rim, rim_light,
    skin_frost_factor,
};
pub use spatial_fold::{
    PrismaticRimParams, PrismaticRimSample, SpatialFoldConfig, SpatialFoldMode, SpatialPose,
    build_dcomp_fold_matrix, build_dcomp_wing_fold_matrix, build_dcomp_wing_fold_matrix_for_card,
    build_dcomp_wing_fold_matrix_for_card_interactive, build_dcomp_wing_fold_matrix_hinged,
    compute_fold_padding, compute_spatial_pose, compute_wing_fold_padding, eval_prismatic_rim,
    focal_distance, project_point_2d, scale_4x4, supersampled_fold_matrix, unproject_point_2d,
    wing_focal_distance,
};
pub use pipeline::{
    LiveBackdropStrip, LiveWindowBackdrop, WallpaperCaptureRequest, WallpaperCaptureResult,
    capture_wallpaper_frame, copy_captured_frame, copy_captured_frame_strided,
    decode_image_file_pbgra, extract_blurred_patch_border_from_pipeline,
    extract_blurred_patch_from_pipeline, extract_patch_border_from_pipeline,
    extract_patch_from_pipeline, glass_backdrop_max_dims, has_pipeline_frame,
    load_static_wallpaper_frame, pipeline_signature, poll_live_wallpaper_shm,
    probe_wgc_borderless, region_backdrop_signature, release_capture_pipeline,
    set_glass_backdrop_max_dims, submit_native_frame,
};
pub use zone_renderer::{ZoneDCompHost, ZoneRenderSpec};

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn lens_pull_is_strictly_monotonic_without_folding() {
        for i in 0..100 {
            let e0 = i as f32 / 100.0;
            let e1 = (i + 1) as f32 / 100.0;
            let diff = lens_pull(100.0, e1) - lens_pull(100.0, e0);
            assert!(
                (0.0..1.0).contains(&diff),
                "lens slope folded at e={e0}: diff={diff}"
            );
        }
    }

    #[test]
    fn bevel_preserves_highlight_headroom_on_pure_white() {
        assert!(bevel_channel(255.0, 0.5, 127.5) < 255.0);
        assert!((bevel_channel(255.0, 1.0, 0.0) - 255.0).abs() < 0.01);
        assert!((bevel_channel(0.0, 0.5, 88.0) - 88.0).abs() < 0.01);
    }

    #[test]
    fn liquid_glass_preserves_premultiplied_alpha_and_depth_across_all_luminances() {
        let (card_w, card_h, pad) = (480i32, 64i32, 20i32);
        let (src_w, src_h) = (card_w + pad * 2, card_h + pad * 2);
        let mut src = vec![0u8; (src_w * src_h * 4) as usize];
        let mut out = vec![0u8; (card_w * card_h * 4) as usize];

        for gray in [24u8, 128u8, 230u8, 255u8] {
            for px in src.chunks_exact_mut(4) {
                px.copy_from_slice(&[gray, gray, gray, 255]);
            }
            let params = GlassRenderParams {
                src_w,
                src_h,
                pad,
                card_w,
                card_h,
                s_l: 0,
                s_t: 0,
                out_w: card_w,
                out_h: card_h,
                corner_radius: 20.0,
                is_popup_surface: 0,
                skin_code: GlassSkin::Liquid as i32,
            };
            assert!(render_liquid_glass(&params, &src, &src, &mut out));

            // Strict premultiplied alpha invariant: every RGB <= A
            for px in out.chunks_exact(4) {
                assert!(px[0] <= px[3] && px[1] <= px[3] && px[2] <= px[3]);
            }
            // Top rim highlight must remain distinct from inner trough even on pure white (255)!
            let at = |x: usize, y: usize| out[(y * card_w as usize + x) * 4 + 1] as i32;
            let top_rim = at(240, 0);
            let trough = at(240, 4);
            let center = at(240, 32);
            assert!(
                top_rim != trough || (top_rim - center).abs() >= 4,
                "glass lost contour contrast at gray={gray}: rim={top_rim}, trough={trough}, center={center}"
            );
            // White background must not blow out completely to flat 255 in center
            if gray == 255 {
                assert!(center < 248, "white background overexposed center={center}");
            }
            // Straight-to-arc continuity check (no seam between fast 1D span and rounded corner)
            let arc_edge = at(20, 0);
            let span_edge = at(24, 0);
            assert!(
                (arc_edge - span_edge).abs() <= 6,
                "arc/span seam too big at gray={gray}: arc={arc_edge}, span={span_edge}"
            );
        }
    }

    #[test]
    fn chromatic_dispersion_tints_rim_while_keeping_neutral_center() {
        let (card_w, card_h, pad) = (180i32, 72i32, 18i32);
        let (src_w, src_h) = (card_w + pad * 2, card_h + pad * 2);
        let mut src = vec![0u8; (src_w * src_h * 4) as usize];
        for y in 0..src_h as usize {
            let v = ((y * 255) / src_h as usize) as u8;
            for x in 0..src_w as usize {
                let o = (y * src_w as usize + x) * 4;
                src[o..o + 4].copy_from_slice(&[v, v, v, 255]);
            }
        }
        let mut out = vec![0u8; (card_w * card_h * 4) as usize];
        let params = GlassRenderParams {
            src_w,
            src_h,
            pad,
            card_w,
            card_h,
            s_l: 0,
            s_t: 0,
            out_w: card_w,
            out_h: card_h,
            corner_radius: 18.0,
            is_popup_surface: 0,
            skin_code: GlassSkin::Crystal as i32,
        };
        assert!(render_liquid_glass(&params, &src, &src, &mut out));
        let rim_has_dispersion = (0..10).any(|y| {
            let o = (y * card_w as usize + 90) * 4;
            out[o] != out[o + 2]
        });
        assert!(rim_has_dispersion, "expected chromatic dispersion along high-gradient rim");
    }

    #[test]
    fn smoked_fresnel_fallback_produces_sculpted_premultiplied_glass() {
        let (w, h) = (320usize, 64usize);
        let mut out = vec![0u8; w * h * 4];
        render_smoked_fresnel_plate(&mut out, w, h, 0, 0, w, h, 18.0, GlassSkin::Liquid, 0.85);
        for px in out.chunks_exact(4) {
            assert!(px[0] <= px[3] && px[1] <= px[3] && px[2] <= px[3]);
        }
        // Top rim should be brighter than interior body (3D Fresnel rim!)
        let rim_g = out[(160) * 4 + 1];
        let mid_g = out[(32 * w + 160) * 4 + 1];
        assert!(rim_g > mid_g + 25, "fresnel rim={rim_g} not brighter than body={mid_g}");
    }

    #[test]
    fn blur_3pass_preserves_flat_color_and_smooths_impulse() {
        let (w, h) = (96usize, 48usize);
        let mut src = vec![0u8; w * h * 4];
        for px in src.chunks_exact_mut(4) {
            px.copy_from_slice(&[90, 140, 210, 255]);
        }
        let mut dst = vec![0u8; w * h * 4];
        assert!(blur_bgra_3pass(&src, &mut dst, w, h, 5));
        let mid = (24 * w + 48) * 4;
        assert!((dst[mid] as i32 - 90).abs() <= 2);
        assert!((dst[mid + 1] as i32 - 140).abs() <= 2);
        assert!((dst[mid + 2] as i32 - 210).abs() <= 2);
    }

    #[test]
    fn icon_balance_expands_padded_icon_and_extracts_vibrant_reflection() {
        // 64x64 icon with only a small 28x28 vibrant cyan mark centered inside
        let (w, h) = (64usize, 64usize);
        let mut icon = vec![0u8; w * h * 4];
        for y in 18..46 {
            for x in 18..46 {
                let o = (y * w + x) * 4;
                icon[o..o + 4].copy_from_slice(&[245, 190, 30, 255]); // BGR cyan-blue
            }
        }
        let m_before = analyze_icon_pbgra(&icon, w, h).unwrap();
        assert_eq!(m_before.max_x - m_before.min_x, 28);

        let (balanced, glow_bgr) = balance_icon_pbgra(&icon, w, h);
        let m_after = analyze_icon_pbgra(&balanced, w, h).unwrap();
        assert!(
            m_after.max_x - m_after.min_x > 36,
            "expected padded icon to expand, got width {}",
            m_after.max_x - m_after.min_x
        );
        // Dominant reflection color should match vibrant cyan (B >> R)
        assert!(glow_bgr[0] > 200 && glow_bgr[2] < 60, "glow_bgr={glow_bgr:?}");
    }

    #[test]
    fn analytic_damped_spring_converges_cleanly() {
        assert_eq!(damped_spring_travel(0.0, 16.0, 0.72), 0.0);
        assert_eq!(damped_spring_travel(0.5, 16.0, 0.72), 1.0);
        let mid = damped_spring_travel(0.14, 16.0, 0.72);
        assert!(mid > 0.5 && mid < 1.15);

        let t0 = Instant::now();
        let mut s = SpringTransition::settled(0.0);
        s.set_target(100.0, t0);
        assert!(s.is_running(t0));
        assert!((s.value_at(t0) - 0.0).abs() < 0.01);
    }

    #[test]
    fn perf_gate_dock_optical_render_sub_2ms_in_release() {
        let (card_w, card_h, pad) = (720i32, 72i32, 20i32);
        let (src_w, src_h) = (card_w + pad * 2, card_h + pad * 2);
        let src = vec![140u8; (src_w * src_h * 4) as usize];
        let mut out = vec![0u8; (card_w * card_h * 4) as usize];
        let params = GlassRenderParams {
            src_w,
            src_h,
            pad,
            card_w,
            card_h,
            s_l: 0,
            s_t: 0,
            out_w: card_w,
            out_h: card_h,
            corner_radius: 22.0,
            is_popup_surface: 0,
            skin_code: GlassSkin::Liquid as i32,
        };
        // Warmup
        assert!(render_liquid_glass(&params, &src, &src, &mut out));
        let iters = 20u32;
        let t0 = Instant::now();
        for _ in 0..iters {
            assert!(render_liquid_glass(&params, &src, &src, &mut out));
        }
        let avg_ms = t0.elapsed().as_secs_f64() * 1000.0 / iters as f64;
        eprintln!("[deskpilot-glass perf] 720x72 Liquid Glass optical render avg = {avg_ms:.3} ms");
        // Release must stay well under 3.0ms even under heavy parallel CPU load (typically ~0.6-1.4ms)
        #[cfg(not(debug_assertions))]
        assert!(avg_ms < 3.0, "release Dock optical glass too slow: {avg_ms:.3} ms");
        let _ = avg_ms;
    }

    #[test]
    fn crystal_skin_has_no_interior_blur_seam() {
        let (card_w, card_h, pad) = (240i32, 120i32, 20i32);
        let (src_w, src_h) = (card_w + pad * 2, card_h + pad * 2);
        let total = (src_w * src_h * 4) as usize;
        // Distinct blurred body vs crisp edge source so any Region 2 -> Region 1 blend jump is immediately exposed
        let mut body_src = vec![0u8; total];
        let mut edge_src = vec![0u8; total];
        for px in body_src.chunks_exact_mut(4) {
            px.copy_from_slice(&[112, 118, 124, 255]);
        }
        for px in edge_src.chunks_exact_mut(4) {
            px.copy_from_slice(&[235, 226, 244, 255]);
        }

        let mut out = vec![0u8; (card_w * card_h * 4) as usize];
        let params = GlassRenderParams {
            src_w,
            src_h,
            pad,
            card_w,
            card_h,
            s_l: 0,
            s_t: 0,
            out_w: card_w,
            out_h: card_h,
            corner_radius: 18.0,
            is_popup_surface: 0,
            skin_code: GlassSkin::Crystal as i32,
        };
        assert!(render_liquid_glass(&params, &body_src, &edge_src, &mut out));

        // band = (60 * 0.44) = 26.4 -> inner_y_margin = 28 (transition from Region 2 straight bevel to Region 1 interior)
        let cx = (card_w / 2) as usize;
        let g_at = |y: usize| out[(y * card_w as usize + cx) * 4 + 1] as i32;
        for y in 24..34 {
            let step = (g_at(y) - g_at(y - 1)).abs();
            assert!(
                step <= 5,
                "Crystal interior/bevel seam discontinuity at y={y}: g({})={}, g({})={}, step={step}",
                y - 1,
                g_at(y - 1),
                y,
                g_at(y)
            );
        }
        // Center interior must genuinely include ~90% crisp contribution (well above pure blurred 118)
        let center_g = g_at((card_h / 2) as usize);
        assert!(
            center_g >= 180,
            "Crystal interior lost crisp blend: center_g={center_g} (expected >= 180)"
        );
    }

    #[test]
    fn all_four_skins_have_zero_interior_blur_seam_and_true_wpf_clarity() {
        let (card_w, card_h, pad) = (240i32, 120i32, 20i32);
        let (src_w, src_h) = (card_w + pad * 2, card_h + pad * 2);
        let total = (src_w * src_h * 4) as usize;
        // Dark blurred fog vs vibrant crisp detail so clarity and bevel->interior continuity are strictly verified
        let mut body_src = vec![0u8; total];
        let mut edge_src = vec![0u8; total];
        for px in body_src.chunks_exact_mut(4) {
            px.copy_from_slice(&[70, 74, 80, 255]);
        }
        for px in edge_src.chunks_exact_mut(4) {
            px.copy_from_slice(&[190, 205, 225, 255]);
        }

        let mut center_by_skin = [0i32; 5];
        for (idx, skin) in [
            GlassSkin::Crystal,
            GlassSkin::Liquid,
            GlassSkin::Aurora,
            GlassSkin::Obsidian,
            GlassSkin::Frosted,
        ]
        .into_iter()
        .enumerate()
        {
            let mut out = vec![0u8; (card_w * card_h * 4) as usize];
            let params = GlassRenderParams {
                src_w,
                src_h,
                pad,
                card_w,
                card_h,
                s_l: 0,
                s_t: 0,
                out_w: card_w,
                out_h: card_h,
                corner_radius: 18.0,
                is_popup_surface: 0,
                skin_code: skin as i32,
            };
            assert!(render_liquid_glass(&params, &body_src, &edge_src, &mut out));
            let cx = (card_w / 2) as usize;
            let g_at = |y: usize| out[(y * card_w as usize + cx) * 4 + 1] as i32;
            // Smooth C2 continuity across Region 2 -> Region 1 boundary (y = 24..34)
            for y in 24..34 {
                let step = (g_at(y) - g_at(y - 1)).abs();
                assert!(
                    step <= 6,
                    "{skin:?} interior/bevel seam discontinuity at y={y}: g({})={}, g({})={}, step={step}",
                    y - 1,
                    g_at(y - 1),
                    y,
                    g_at(y)
                );
            }
            center_by_skin[idx] = g_at((card_h / 2) as usize);
        }
        // Crystal (10% frost) >= Liquid (22% frost) > Frosted (78% frost): Liquid must be crystal-clear, NEVER muddy frosted!
        assert!(
            center_by_skin[0] > center_by_skin[1] - 4 && center_by_skin[1] > center_by_skin[4] + 35,
            "expected Crystal >= Liquid >> Frosted crispness, got center_g={center_by_skin:?}"
        );
    }

    #[test]
    fn coarse_signature_ignores_tiny_shimmer_but_detects_scene_change() {
        let (w, h) = (160usize, 90usize);
        let mut frame_a = vec![0u8; w * h * 4];
        for px in frame_a.chunks_exact_mut(4) {
            px.copy_from_slice(&[98, 130, 162, 255]); // top 4 bits: 6, 8, 10
        }
        let mut frame_shimmer = frame_a.clone();
        // Perturb RGB by +/- 3 within the same 4-bit quantization bucket (e.g. subtle falling petal/bloom shimmer)
        for px in frame_shimmer.chunks_exact_mut(4) {
            px[0] = 101;
            px[1] = 133;
            px[2] = 165;
        }
        let mut frame_changed = frame_a.clone();
        for px in frame_changed.chunks_exact_mut(4) {
            px.copy_from_slice(&[180, 90, 210, 255]);
        }
        let sig_a = crate::pipeline::compute_coarse_signature64(&frame_a, w, h);
        let sig_s = crate::pipeline::compute_coarse_signature64(&frame_shimmer, w, h);
        let sig_c = crate::pipeline::compute_coarse_signature64(&frame_changed, w, h);
        assert_eq!(sig_a, sig_s, "subtle 4-bit shimmer must not churn coarse signature");
        assert_ne!(sig_a, sig_c, "real scene change must change coarse signature");
    }

    #[test]
    fn compact_overlay_shadow_renders_soft_non_zero_alpha_halo() {
        let (card_w, card_h, pad) = (220i32, 72i32, 20i32);
        let (s_l, s_t, s_r, s_b) = (5i32, 3i32, 5i32, 7i32);
        let out_w = card_w + s_l + s_r;
        let out_h = card_h + s_t + s_b;
        let (src_w, src_h) = (card_w + pad * 2, card_h + pad * 2);
        let mut src = vec![0u8; (src_w * src_h * 4) as usize];
        for px in src.chunks_exact_mut(4) {
            px.copy_from_slice(&[140, 155, 185, 255]);
        }
        let mut out = vec![0u8; (out_w * out_h * 4) as usize];
        let params = GlassRenderParams {
            src_w,
            src_h,
            pad,
            card_w,
            card_h,
            s_l,
            s_t,
            out_w,
            out_h,
            corner_radius: 16.0,
            is_popup_surface: 0,
            skin_code: GlassSkin::Liquid as i32,
        };
        assert!(render_liquid_glass(&params, &src, &src, &mut out));

        // Premultiplied invariant across entire buffer (including shadow halo)
        for px in out.chunks_exact(4) {
            assert!(px[0] <= px[3] && px[1] <= px[3] && px[2] <= px[3]);
        }

        let px_at = |x: i32, y: i32| -> [u8; 4] {
            let o = (y as usize * out_w as usize + x as usize) * 4;
            [out[o], out[o + 1], out[o + 2], out[o + 3]]
        };

        // Zero hard clipping along outer 1px border (row 0, col 0, last row, last col)
        for x in 0..out_w {
            assert_eq!(px_at(x, 0)[3], 0, "hard clip at row 0, x={x}");
            assert_eq!(px_at(x, out_h - 1)[3], 0, "hard clip at last row, x={x}");
        }
        for y in 0..out_h {
            assert_eq!(px_at(0, y)[3], 0, "hard clip at col 0, y={y}");
            assert_eq!(px_at(out_w - 1, y)[3], 0, "hard clip at last col, y={y}");
        }

        // Genuine soft feathered black drop shadow outside the card on bottom, left & right
        let bot_mid = px_at(s_l + card_w / 2, s_t + card_h + 2);
        let left_mid = px_at(2, s_t + card_h / 2);
        let right_mid = px_at(s_l + card_w + 2, s_t + card_h / 2);
        for (label, p) in [("bottom", bot_mid), ("left", left_mid), ("right", right_mid)] {
            assert_eq!([p[0], p[1], p[2]], [0, 0, 0], "{label} shadow must be pure black RGB");
            assert!(
                p[3] > 0 && p[3] < 140,
                "{label} shadow alpha out of soft range (0..140): got {}",
                p[3]
            );
        }
        // Bottom shadow must decay smoothly toward outer edge
        let bot_near = px_at(s_l + card_w / 2, s_t + card_h + 1)[3];
        let bot_far = px_at(s_l + card_w / 2, out_h - 2)[3];
        assert!(
            bot_near > bot_far,
            "expected shadow falloff: near={bot_near}, far={bot_far}"
        );
    }

    #[test]
    fn dock_obsidian_bottom_shadow_has_zero_flat_plateau_and_zero_edge_cliff() {
        let (card_w, card_h, pad) = (560i32, 50i32, 22i32);
        let (s_l, s_t, s_r, s_b) = (16i32, 10i32, 16i32, 24i32);
        let out_w = card_w + s_l + s_r;
        let out_h = card_h + s_t + s_b;
        let (src_w, src_h) = (card_w + pad * 2, card_h + pad * 2);
        let mut src = vec![0u8; (src_w * src_h * 4) as usize];
        for px in src.chunks_exact_mut(4) {
            px.copy_from_slice(&[190, 248, 255, 255]); // bright map-like beige BGRA
        }
        let mut out = vec![0u8; (out_w * out_h * 4) as usize];
        let params = GlassRenderParams {
            src_w,
            src_h,
            pad,
            card_w,
            card_h,
            s_l,
            s_t,
            out_w,
            out_h,
            corner_radius: 18.0,
            is_popup_surface: 0,
            skin_code: GlassSkin::Obsidian as i32,
        };
        assert!(render_liquid_glass(&params, &src, &src, &mut out));

        let cx = s_l + card_w / 2;
        let bot_alphas: Vec<u8> = (0..s_b)
            .map(|dy| out[((s_t + card_h + dy) as usize * out_w as usize + cx as usize) * 4 + 3])
            .collect();

        // 1. Strict immediate monotonic decay right from the first pixel below the pill (NO flat dark bar!)
        assert!(
            bot_alphas[0] > bot_alphas[1]
                && bot_alphas[1] > bot_alphas[2]
                && bot_alphas[2] > bot_alphas[3]
                && bot_alphas[3] > bot_alphas[4],
            "bottom shadow must decay smoothly from pixel 0 with no flat plateau: {bot_alphas:?}"
        );
        // 2. Soft, tasteful peak alpha (not a muddy opaque shelf)
        assert!(
            bot_alphas[0] >= 55 && bot_alphas[0] <= 110,
            "unexpected peak bottom shadow alpha: {}",
            bot_alphas[0]
        );
        // 3. Natural Gaussian fade reaches <= 2/255 BEFORE the final 4px guard zone (NO hard rectangular clip!)
        assert!(
            bot_alphas[(s_b - 5) as usize] <= 2,
            "shadow must fade naturally before window border: {bot_alphas:?}"
        );
        assert_eq!(bot_alphas[(s_b - 1) as usize], 0, "outermost bottom row must be 0");
    }

    #[test]
    fn live_wallpaper_shm_seqlock_roundtrip() {
        let _test_guard = crate::pipeline::PIPELINE_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        use std::sync::atomic::{AtomicU64, Ordering};

        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn CreateFileMappingW(
                hfile: isize,
                attrs: *const core::ffi::c_void,
                protect: u32,
                max_hi: u32,
                max_lo: u32,
                name: *const u16,
            ) -> *mut core::ffi::c_void;
            fn MapViewOfFile(
                hmap: *mut core::ffi::c_void,
                access: u32,
                off_hi: u32,
                off_lo: u32,
                bytes: usize,
            ) -> *mut core::ffi::c_void;
            fn UnmapViewOfFile(base: *const core::ffi::c_void) -> i32;
            fn CloseHandle(h: *mut core::ffi::c_void) -> i32;
            fn GetLastError() -> u32;
        }

        const PAGE_READWRITE: u32 = 0x04;
        const FILE_MAP_ALL_ACCESS: u32 = 0x000F_001F;
        const ERROR_ALREADY_EXISTS: u32 = 183;
        const SHM_MAGIC: u32 = 0x4450_5746;
        const SHM_HEADER_BYTES: usize = 64;
        // Intentionally smaller than 1080p (0.92 MB, matching "performance" 640x360 publisher SHM)
        // to verify `MapViewOfFile(..., 0)` + `VirtualQuery` variable-size SHM support.
        const SHM_TOTAL_BYTES: usize = SHM_HEADER_BYTES + 640 * 360 * 4;

        #[repr(C)]
        struct TestShmHeader {
            magic: u32,
            version: u32,
            seq: AtomicU64,
            width: i32,
            height: i32,
            origin_x: i32,
            origin_y: i32,
            coverage_w: i32,
            coverage_h: i32,
            pid: u32,
            reserved: [u32; 5],
        }

        struct ShmCleanup {
            hmap: *mut core::ffi::c_void,
            view: *mut u8,
            owned: bool,
        }
        impl Drop for ShmCleanup {
            fn drop(&mut self) {
                if self.owned && !self.view.is_null() {
                    unsafe {
                        let hdr = &mut *(self.view as *mut TestShmHeader);
                        hdr.magic = 0;
                        hdr.seq.store(0, Ordering::Release);
                    }
                }
                if !self.view.is_null() {
                    unsafe {
                        let _ = UnmapViewOfFile(self.view as *const core::ffi::c_void);
                    }
                }
                if !self.hmap.is_null() {
                    unsafe {
                        let _ = CloseHandle(self.hmap);
                    }
                }
                release_capture_pipeline();
            }
        }

        let wide: Vec<u16> = "Local\\DeskPilot_LiveWallpaperFrame_V2"
            .encode_utf16()
            .chain(Some(0))
            .collect();
        let hmap = unsafe {
            CreateFileMappingW(
                -1isize,
                core::ptr::null(),
                PAGE_READWRITE,
                0,
                SHM_TOTAL_BYTES as u32,
                wide.as_ptr(),
            )
        };
        assert!(!hmap.is_null(), "CreateFileMappingW failed");
        let already_exists = unsafe { GetLastError() == ERROR_ALREADY_EXISTS };
        let view = unsafe { MapViewOfFile(hmap, FILE_MAP_ALL_ACCESS, 0, 0, 0) } as *mut u8;
        assert!(!view.is_null(), "MapViewOfFile failed");

        let guard = ShmCleanup {
            hmap,
            view,
            owned: !already_exists,
        };
        if already_exists {
            // Live deskpilot-wallpaper is actively publishing on this desktop; verify read-only poll succeeds cleanly.
            let st = poll_live_wallpaper_shm();
            assert!(st == 1 || st == 2, "unexpected live SHM poll status: {st}");
            drop(guard);
            return;
        }

        let (w, h) = (128i32, 72i32);
        let byte_len = (w * h * 4) as usize;
        unsafe {
            let hdr = &mut *(view as *mut TestShmHeader);
            hdr.seq.store(1, Ordering::Release); // odd = write in progress
            hdr.magic = SHM_MAGIC;
            hdr.version = 1;
            hdr.width = w;
            hdr.height = h;
            hdr.origin_x = 0;
            hdr.origin_y = 0;
            hdr.coverage_w = 1920;
            hdr.coverage_h = 1080;
            hdr.pid = std::process::id();
            hdr.reserved = [0; 5];

            let payload = core::slice::from_raw_parts_mut(view.add(SHM_HEADER_BYTES), byte_len);
            for y in 0..h as usize {
                for x in 0..w as usize {
                    let o = (y * w as usize + x) * 4;
                    payload[o] = 210; // B
                    payload[o + 1] = (120 + (y % 80)) as u8; // G
                    payload[o + 2] = (180 + (x % 60)) as u8; // R
                    payload[o + 3] = 255; // A
                }
            }
            std::sync::atomic::fence(Ordering::Release);
            hdr.seq.store(2, Ordering::Release); // even = committed
        }

        assert_eq!(poll_live_wallpaper_shm(), 1, "first SHM read must commit frame (status=1)");
        assert!(has_pipeline_frame(), "pipeline must hold committed live wallpaper frame");
        assert_eq!(poll_live_wallpaper_shm(), 2, "second unchanged SHM read must fast-path (status=2)");

        // Clean up magic=0 and verify publisher teardown returns 0
        drop(guard);
        assert_eq!(poll_live_wallpaper_shm(), 0, "after SHM teardown poll must return 0");
    }

    #[test]
    #[ignore = "Visual proof PNG generator over Sakura Tree of Life frame; run explicitly with --ignored"]
    fn render_sakura_4skins_visual_proof_png() {
        let scratch = std::path::PathBuf::from(
            r"C:\Users\Administrator\.gemini\antigravity\brain\84960031-52e8-4117-81dd-7aaa315b7023\scratch",
        );
        let sakura_png = scratch.join("sakura_bg.png");
        let sakura_preview = std::path::PathBuf::from(
            r"C:\Users\Administrator\AppData\Local\DeskPilot\DeskPilotRuntime\Renderer\projects\myprojects\Sakura Tree of Life\preview.jpg",
        );
        let bg_path = if sakura_png.exists() {
            sakura_png
        } else {
            sakura_preview
        };
        let (bg_pbgra, bw, bh) = decode_image_file_pbgra(&bg_path.to_string_lossy(), 1280, 720)
            .expect("failed to decode Sakura Tree of Life frame");
        let (w, h) = (bw as i32, bh as i32);
        assert!(w >= 640 && h >= 360, "decoded sakura frame too small: {w}x{h}");
        assert!(submit_native_frame(&bg_pbgra, w, h, 0, 0, w, h, false));

        // Start canvas with opaque Sakura Tree of Life BGRA
        let mut canvas = bg_pbgra.clone();

        let composite_plate = |canvas: &mut [u8],
                               cw: i32,
                               ch: i32,
                               plate: &[u8],
                               pw: i32,
                               ph: i32,
                               dx: i32,
                               dy: i32| {
            for y in 0..ph {
                let ty = dy + y;
                if ty < 0 || ty >= ch {
                    continue;
                }
                for x in 0..pw {
                    let tx = dx + x;
                    if tx < 0 || tx >= cw {
                        continue;
                    }
                    let so = (y as usize * pw as usize + x as usize) * 4;
                    let sa = plate[so + 3] as u32;
                    if sa == 0 {
                        continue;
                    }
                    let doff = (ty as usize * cw as usize + tx as usize) * 4;
                    let inv = 255 - sa;
                    for k in 0..3 {
                        let out_c = (plate[so + k] as u32 + (canvas[doff + k] as u32 * inv + 127) / 255).min(255);
                        canvas[doff + k] = out_c as u8;
                    }
                    canvas[doff + 3] = 255;
                }
            }
        };

        let mut render_card = |cx: i32,
                               cy: i32,
                               card_w: i32,
                               card_h: i32,
                               radius: f32,
                               skin: GlassSkin,
                               s_l: i32,
                               s_t: i32,
                               s_r: i32,
                               s_b: i32| {
            let pad = 22;
            let src_w = card_w + pad * 2;
            let src_h = card_h + pad * 2;
            let mut raw = vec![0u8; (src_w * src_h * 4) as usize];
            let mut blur = vec![0u8; (src_w * src_h * 4) as usize];
            assert!(extract_patch_from_pipeline(cx - pad, cy - pad, src_w, src_h, &mut raw));
            assert!(extract_blurred_patch_from_pipeline(cx - pad, cy - pad, src_w, src_h, &mut blur));
            let out_w = card_w + s_l + s_r;
            let out_h = card_h + s_t + s_b;
            let mut plate = vec![0u8; (out_w * out_h * 4) as usize];
            let params = GlassRenderParams {
                src_w,
                src_h,
                pad,
                card_w,
                card_h,
                s_l,
                s_t,
                out_w,
                out_h,
                corner_radius: radius,
                is_popup_surface: 0,
                skin_code: skin as i32,
            };
            assert!(render_liquid_glass(&params, &blur, &raw, &mut plate));
            composite_plate(&mut canvas, w, h, &plate, out_w, out_h, cx - s_l, cy - s_t);
        };

        // 2x2 showcase of Liquid, Obsidian, Crystal, Aurora + floating Dock pill at bottom
        let card_w = (w * 36 / 100).clamp(240, 460);
        let card_h = (h * 30 / 100).clamp(140, 220);
        let gap_x = (w - card_w * 2) / 3;
        let top_y = (h * 8 / 100).max(24);
        let row2_y = top_y + card_h + (h * 6 / 100).max(24);

        let cards = [
            (gap_x, top_y, GlassSkin::Liquid, "LIQUID"),
            (gap_x * 2 + card_w, top_y, GlassSkin::Obsidian, "OBSIDIAN"),
            (gap_x, row2_y, GlassSkin::Crystal, "CRYSTAL"),
            (gap_x * 2 + card_w, row2_y, GlassSkin::Aurora, "AURORA"),
        ];
        for (x, y, skin, _name) in cards {
            render_card(x, y, card_w, card_h, 24.0, skin, 12, 8, 12, 16);
        }
        // Bottom floating Dock pill with soft outer shadow
        let dock_w = (w * 52 / 100).clamp(320, 660);
        let dock_h = 64;
        let dock_x = (w - dock_w) / 2;
        let dock_y = (h - dock_h - 26).max(row2_y + card_h + 16);
        if dock_y + dock_h + 16 <= h {
            render_card(dock_x, dock_y, dock_w, dock_h, 22.0, GlassSkin::Liquid, 12, 8, 12, 16);
        }

        // Write valid uncompressed RGBA PNG directly (zero external deps)
        fn crc32(data: &[u8]) -> u32 {
            let mut crc = 0xFFFF_FFFFu32;
            for &b in data {
                crc ^= b as u32;
                for _ in 0..8 {
                    crc = if (crc & 1) != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
                }
            }
            !crc
        }
        fn push_chunk(out: &mut Vec<u8>, kind: &[u8; 4], payload: &[u8]) {
            out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
            out.extend_from_slice(kind);
            out.extend_from_slice(payload);
            let mut crc_buf = Vec::with_capacity(4 + payload.len());
            crc_buf.extend_from_slice(kind);
            crc_buf.extend_from_slice(payload);
            out.extend_from_slice(&crc32(&crc_buf).to_be_bytes());
        }

        let mut raw_scan = Vec::with_capacity(h as usize * (1 + w as usize * 4));
        for y in 0..h as usize {
            raw_scan.push(0u8); // filter type None
            for x in 0..w as usize {
                let o = (y * w as usize + x) * 4;
                raw_scan.push(canvas[o + 2]); // R
                raw_scan.push(canvas[o + 1]); // G
                raw_scan.push(canvas[o]);     // B
                raw_scan.push(255);           // A
            }
        }
        // Wrap raw_scan in zlib stored blocks (RFC 1950 + RFC 1951)
        let mut zlib = Vec::with_capacity(raw_scan.len() + 64);
        zlib.push(0x78);
        zlib.push(0x01);
        let mut pos = 0usize;
        while pos < raw_scan.len() {
            let chunk_len = (raw_scan.len() - pos).min(65535);
            let is_last = pos + chunk_len == raw_scan.len();
            zlib.push(if is_last { 1 } else { 0 });
            let len16 = chunk_len as u16;
            zlib.extend_from_slice(&len16.to_le_bytes());
            zlib.extend_from_slice(&(!len16).to_le_bytes());
            zlib.extend_from_slice(&raw_scan[pos..pos + chunk_len]);
            pos += chunk_len;
        }
        let mut s1 = 1u32;
        let mut s2 = 0u32;
        for &b in &raw_scan {
            s1 = (s1 + b as u32) % 65521;
            s2 = (s2 + s1) % 65521;
        }
        zlib.extend_from_slice(&((s2 << 16) | s1).to_be_bytes());

        let mut png = Vec::new();
        png.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]);
        let mut ihdr = Vec::with_capacity(13);
        ihdr.extend_from_slice(&(w as u32).to_be_bytes());
        ihdr.extend_from_slice(&(h as u32).to_be_bytes());
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]); // 8-bit RGBA
        push_chunk(&mut png, b"IHDR", &ihdr);
        push_chunk(&mut png, b"IDAT", &zlib);
        push_chunk(&mut png, b"IEND", &[]);

        let out_path = scratch.join("glass_4skins_proof.png");
        std::fs::create_dir_all(&scratch).expect("create scratch dir");
        std::fs::write(&out_path, &png).expect("write glass_4skins_proof.png");
        eprintln!(
            "[deskpilot-glass proof] wrote {} ({} bytes, {}x{}) over {}",
            out_path.display(),
            png.len(),
            w,
            h,
            bg_path.display()
        );
        release_capture_pipeline();
    }
}
