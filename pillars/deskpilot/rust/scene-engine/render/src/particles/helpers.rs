use frame_pkg::TexSpriteFrame;
use frame_scene::{ParticleEntry, parse_vec3_str};

use crate::timeline::TimelineTrack;

use super::{EmitterKind, FastRng, RendererKind};

pub(super) fn parse_emitters(entries: &[ParticleEntry]) -> Vec<EmitterKind> {
    let mut out = Vec::new();
    for e in entries {
        let origin = e.get_vec3("origin").unwrap_or([0.0; 3]);
        let directions = e.get_vec3("directions").unwrap_or([1.0, 1.0, 0.0]);
        let dist_min = e.get_vec3("distancemin").unwrap_or([0.0; 3]);
        let dist_max = e.get_vec3("distancemax").unwrap_or([256.0, 256.0, 0.0]);
        let rate = e.get_f32("rate").unwrap_or(10.0).max(0.0);
        let instantaneous = e.get_f32("instantaneous").unwrap_or(0.0).max(0.0) as u32;
        if e.name.eq_ignore_ascii_case("boxrandom") {
            out.push(EmitterKind::BoxRandom {
                origin,
                directions,
                dist_min,
                dist_max,
                rate,
                instantaneous,
            });
        } else {
            out.push(EmitterKind::SphereRandom {
                origin,
                directions,
                dist_min,
                dist_max,
                rate,
                instantaneous,
            });
        }
    }
    out
}

pub(super) fn parse_renderer(entries: &[ParticleEntry]) -> RendererKind {
    for r in entries {
        if r.name.eq_ignore_ascii_case("spritetrail") {
            let length = r.get_f32("length").unwrap_or(0.01).max(0.0001);
            let min_length = r.get_f32("minlength").unwrap_or(0.0).max(0.0);
            let max_length = r.get_f32("maxlength").unwrap_or(100.0).max(1.0);
            return RendererKind::SpriteTrail {
                length,
                min_length,
                max_length,
            };
        }
        if r.name.eq_ignore_ascii_case("rope") {
            return RendererKind::Rope;
        }
        if r.name.eq_ignore_ascii_case("ropetrail") {
            let length = r.get_f32("length").unwrap_or(0.5).max(0.01);
            let min_length = r.get_f32("minlength").unwrap_or(0.0).max(0.0);
            let max_length = r.get_f32("maxlength").unwrap_or(256.0).max(1.0);
            return RendererKind::RopeTrail {
                length,
                min_length,
                max_length,
            };
        }
    }
    RendererKind::Sprite
}

pub(super) fn sprite_frame_to_uv_rect(frame: &TexSpriteFrame, tex_w: f32, tex_h: f32) -> [f32; 4] {
    let u0 = (frame.x / tex_w).clamp(0.0, 1.0);
    let v0 = (frame.y / tex_h).clamp(0.0, 1.0);
    let w = (frame.width.abs().max(frame.width_y.abs()) / tex_w).clamp(1e-4, 1.0);
    let h = (frame.height.abs().max(frame.height_x.abs()) / tex_h).clamp(1e-4, 1.0);
    [u0, v0, (u0 + w).min(1.0), (v0 + h).min(1.0)]
}

pub(super) fn particle_blend_state(blending: Option<&str>) -> wgpu::BlendState {
    match blending
        .unwrap_or("translucent")
        .to_ascii_lowercase()
        .as_str()
    {
        "additive" => wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::SrcAlpha,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::Zero,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
        },
        "screen" => wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::OneMinusSrc,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: wgpu::BlendComponent::OVER,
        },
        _ => wgpu::BlendState::ALPHA_BLENDING,
    }
}

pub(super) fn effective_particle_max_count(base_max: f32, raw_ov_count: f32, scaled_ov_count: f32) -> usize {
    if base_max * raw_ov_count < 1.0 {
        0
    } else {
        ((base_max * scaled_ov_count).floor() as usize).clamp(1, 4096)
    }
}

pub(super) fn rng_exp_range(rng: &mut FastRng, lo: f32, hi: f32, exponent: f32) -> f32 {
    let u = rng.f01().powf(exponent);
    lo + (hi - lo) * u
}

pub(super) fn hsv_to_rgb(h: f32, s: f32, v: f32) -> [f32; 3] {
    let h6 = h.rem_euclid(1.0) * 6.0;
    let c = v * s;
    let x = c * (1.0 - ((h6 % 2.0) - 1.0).abs());
    let m = v - c;
    let (r, g, b) = if h6 < 1.0 {
        (c, x, 0.0)
    } else if h6 < 2.0 {
        (x, c, 0.0)
    } else if h6 < 3.0 {
        (0.0, c, x)
    } else if h6 < 4.0 {
        (0.0, x, c)
    } else if h6 < 5.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };
    [r + m, g + m, b + m]
}

pub(super) fn mat4_mul(a: [f32; 16], b: [f32; 16]) -> [f32; 16] {
    let mut out = [0.0f32; 16];
    for col in 0..4 {
        for row in 0..4 {
            out[col * 4 + row] = a[row] * b[col * 4]
                + a[4 + row] * b[col * 4 + 1]
                + a[8 + row] * b[col * 4 + 2]
                + a[12 + row] * b[col * 4 + 3];
        }
    }
    out
}

pub(super) fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

pub(super) fn length3(v: [f32; 3]) -> f32 {
    dot3(v, v).sqrt()
}

pub(super) fn cross3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// Reads `controlpointangle0..7` from a scene object's `instanceoverride`.
pub(super) fn parse_control_point_angles(
    instance_override: Option<&serde_json::Value>,
) -> Vec<(u32, [f32; 3], Option<TimelineTrack>)> {
    let Some(map) = instance_override.and_then(serde_json::Value::as_object) else {
        return Vec::new();
    };
    (0..8u32)
        .filter_map(|id| {
            let raw = map.get(&format!("controlpointangle{id}"))?;
            let base = raw
                .get("value")
                .unwrap_or(raw)
                .as_str()
                .and_then(parse_vec3_str)?;
            let track = raw
                .get("animation")
                .and_then(TimelineTrack::from_animation_json);
            Some((id, base, track))
        })
        .collect()
}

pub(super) fn mat4_trs(origin: [f32; 3], angles: [f32; 3], scale: [f32; 3]) -> [f32; 16] {
    let (sx, cx) = angles[0].sin_cos();
    let (sy, cy) = angles[1].sin_cos();
    let (sz, cz) = angles[2].sin_cos();
    // Standard column-major T * Rz * Ry * Rx * S.
    let r00 = cz * cy;
    let r10 = sz * cy;
    let r20 = -sy;
    let r01 = cz * sy * sx - sz * cx;
    let r11 = sz * sy * sx + cz * cx;
    let r21 = cy * sx;
    let r02 = cz * sy * cx + sz * sx;
    let r12 = sz * sy * cx - cz * sx;
    let r22 = cy * cx;
    [
        r00 * scale[0],
        r10 * scale[0],
        r20 * scale[0],
        0.0,
        r01 * scale[1],
        r11 * scale[1],
        r21 * scale[1],
        0.0,
        r02 * scale[2],
        r12 * scale[2],
        r22 * scale[2],
        0.0,
        origin[0],
        origin[1],
        origin[2],
        1.0,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hsv_to_rgb_and_exp_range_produce_expected_distributions() {
        let red = hsv_to_rgb(0.0, 1.0, 1.0);
        assert!((red[0] - 1.0).abs() < 1e-5 && red[1].abs() < 1e-5 && red[2].abs() < 1e-5);
        let cyan = hsv_to_rgb(0.5, 1.0, 1.0);
        assert!(
            cyan[0].abs() < 1e-5 && (cyan[1] - 1.0).abs() < 1e-5 && (cyan[2] - 1.0).abs() < 1e-5
        );

        let mut rng = FastRng::new(42);
        let mut sum_exp5 = 0.0f32;
        for _ in 0..1000 {
            sum_exp5 += rng_exp_range(&mut rng, 50.0, 450.0, 5.0);
        }
        let avg = sum_exp5 / 1000.0;
        // E[50 + 400 * U^5] = 50 + 400/6 = 116.7 (much smaller than uniform 250.0).
        assert!(
            avg > 90.0 && avg < 150.0,
            "expected skewed avg ~117, got {avg}"
        );

        // `magic_charge_rays` (`maxcount = 8`) with `instanceoverride.count = 0.07`: `8 * 0.07 = 0.56` -> 0.
        assert_eq!(effective_particle_max_count(8.0, 0.07, 0.07), 0);
        // `magic_charge` (`maxcount = 32`) with `instanceoverride.count = 0.07`: `32 * 0.07 = 2.24` -> 2.
        assert_eq!(effective_particle_max_count(32.0, 0.07, 0.07), 2);
        // User quality `density_scale` alone must not zero out a 1-particle system.
        assert_eq!(effective_particle_max_count(1.0, 1.0, 0.5), 1);
    }

    #[test]
    fn parses_rope_and_ropetrail_renderers_distinctly() {
        let rope_entry: ParticleEntry = serde_json::from_str(r#"{"name":"rope"}"#).unwrap();
        assert!(matches!(parse_renderer(&[rope_entry]), RendererKind::Rope));

        let entry: ParticleEntry =
            serde_json::from_str(r#"{"name":"ropetrail","length":0.5}"#).unwrap();
        match parse_renderer(&[entry]) {
            RendererKind::RopeTrail {
                length,
                min_length,
                max_length,
            } => {
                assert!((length - 0.5).abs() < 1e-5);
                assert!(min_length >= 0.0);
                assert!(max_length >= 1.0);
            }
            other => panic!("expected RopeTrail, got {other:?}"),
        }
    }
}
