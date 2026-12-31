//! Clean-room Wallpaper Engine particle simulator and instanced `wgpu` renderer (Stage S4).
//!
//! Supports `sphererandom`/`boxrandom` emitters, standard initializers (`lifetimerandom`,
//! `sizerandom`, `alpharandom`, `colorrandom`, `velocityrandom`, `turbulentvelocityrandom`,
//! `rotationrandom`, `angularvelocityrandom`), operators (`movement`, `angularmovement`,
//! `alphafade`, `sizechange`, `colorchange`, `oscillate*`, `turbulence`, `vortex`),
//! `sprite` & `spritetrail` renderers, and `.tex` `TEXS` spritesheet frame animation.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::mem::size_of;
use std::sync::Arc;

use frame_pkg::TexFile;
use frame_scene::{
    MaterialDefinition, ParticleDefinition, ParticleEntry, ParticleInstanceOverride, parse_vec3_str,
};
use serde_json::Value;

use crate::assets::SceneAssetSource;
use crate::context::GpuContext;
use crate::scene_renderer::{
    BindGroupLayoutKey, DepthStencilKey, PipelineCachePool, PipelineLayoutKey, RenderPipelineKey,
    ShaderKey,
};
use crate::texture::{GpuTexture, normalize_texture_cache_key};
use crate::timeline::TimelineTrack;

mod custom_shader;
mod helpers;
mod shaders;
mod sim;

pub use self::custom_shader::ParticleFrameContext;
use self::custom_shader::{
    ParticleCustomShader, ParticleCustomVertex, ParticleInstance, ParticleUniforms,
    load_or_cache_particle_texture,
};
use self::helpers::{
    effective_particle_max_count, parse_control_point_angles, parse_emitters, parse_renderer,
    particle_blend_state, sprite_frame_to_uv_rect,
};
use self::shaders::{PARTICLE_REFRACT_WGSL, PARTICLE_WGSL};

/// Fast deterministic xorshift64 PRNG for repeatable particle simulation.
#[derive(Debug, Clone)]
struct FastRng(u64);

impl FastRng {
    fn new(seed: u64) -> Self {
        Self(seed.max(1) ^ 0x9E37_79B9_7F4A_7C15)
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn f01(&mut self) -> f32 {
        ((self.next_u64() >> 40) as f32) / ((1u32 << 24) as f32)
    }

    fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.f01()
    }
}

#[derive(Debug, Clone)]
struct LiveParticle {
    pos: [f32; 3],
    vel: [f32; 3],
    rot_z: f32,
    ang_vel_z: f32,
    base_size: f32,
    size: f32,
    base_alpha: f32,
    alpha: f32,
    base_color: [f32; 3],
    color: [f32; 3],
    age: f32,
    lifetime: f32,
    seed: f32,
    frame_seed: usize,
}

#[derive(Debug, Clone)]
enum EmitterKind {
    SphereRandom {
        origin: [f32; 3],
        directions: [f32; 3],
        dist_min: [f32; 3],
        dist_max: [f32; 3],
        rate: f32,
        instantaneous: u32,
    },
    BoxRandom {
        origin: [f32; 3],
        directions: [f32; 3],
        dist_min: [f32; 3],
        dist_max: [f32; 3],
        rate: f32,
        instantaneous: u32,
    },
}

#[derive(Debug, Clone, Copy)]
enum RendererKind {
    Sprite,
    SpriteTrail {
        length: f32,
        min_length: f32,
        max_length: f32,
    },
    /// Connected continuous ribbon (`rope`) stitching consecutive emitted particles end-to-end.
    Rope,
    /// Ribbon/rope trail (`ropetrail`) where `length` is trail duration in seconds
    /// (`world_length = speed * length`), NOT a multiplier on `half_size * tex_aspect`.
    RopeTrail {
        length: f32,
        min_length: f32,
        max_length: f32,
    },
}

struct ParticleSimState {
    particles: Vec<LiveParticle>,
    emit_accum: Vec<f32>,
    did_burst: bool,
    sim_time: f32,
    last_render_time: Option<f32>,
    rng: FastRng,
    scratch_instances: Vec<ParticleInstance>,
    scratch_custom_verts: Vec<ParticleCustomVertex>,
    scratch_ubo: Vec<u8>,
    last_ubo: Option<[u8; std::mem::size_of::<ParticleUniforms>()]>,
}

struct ChildParticleLayer {
    layer: ParticleLayer,
    local_origin: [f32; 3],
    local_scale: [f32; 3],
    local_angles: [f32; 3],
    last_count: Cell<u32>,
}

/// Prepared GPU + CPU particle system attached to a `SceneRenderer`.
pub struct ParticleLayer {
    /// Human-readable layer name.
    pub name: String,
    /// Object world origin `[x, y, z]`.
    pub origin: [f32; 3],
    /// Object scale `[sx, sy, sz]`.
    pub scale: [f32; 3],
    /// Object Euler angles `[rx, ry, rz]`.
    pub angles: [f32; 3],
    /// Accumulated parent transform (column-major 4×4).
    pub parent_transform: [f32; 16],
    /// Parallax depth factor `[px, py]`.
    pub parallax_depth: [f32; 2],
    /// Layer tint RGB.
    pub color: [f32; 3],
    /// Layer brightness multiplier.
    pub brightness: f32,
    /// Layer opacity multiplier.
    pub alpha: f32,

    max_count: usize,
    count_mult: f32,
    avg_lifetime: f32,
    speed_mult: f32,
    lifetime_mult: f32,
    size_mult: f32,
    alpha_mult: f32,
    rate_mult: f32,
    tex_aspect: f32,
    perspective: bool,
    camera_z: f32,
    color_override: Option<[f32; 3]>,
    /// Optional `USERCOLORBLEND` two-color palette `(color1, color2)` from `mat_pass.usershadervalues`.
    user_color_blend: Option<([f32; 3], [f32; 3])>,
    seq_multiplier: f32,
    random_frame: bool,
    emitters: Vec<EmitterKind>,
    /// Control point each emitter spawns around (`0` = system origin), parallel to `emitters`.
    emitter_cps: Vec<u32>,
    /// `(speedmin, speedmax)` away from the emitter center, parallel to `emitters`.
    emitter_speeds: Vec<(f32, f32)>,
    /// Control point rotations from `instanceoverride.controlpointangle<N>`: `(id, base, track)`.
    cp_angles: Vec<(u32, [f32; 3], Option<TimelineTrack>)>,
    initializers: Vec<ParticleEntry>,
    operators: Vec<ParticleEntry>,
    /// Pre-parsed control points `(id, lock_to_pointer, offset)` so the per-particle inner loop
    /// never re-parses `"x y z"` offset strings.
    resolved_cps: Vec<(u32, bool, [f32; 3])>,
    renderer_kind: RendererKind,
    sprite_uv_frames: Vec<[f32; 4]>,
    default_uv_rect: [f32; 4],
    channel_mode: f32,
    normal_mode: f32,
    refract_amount: f32,
    overbright: f32,
    uses_refract: bool,

    state: RefCell<ParticleSimState>,
    bgl: Arc<wgpu::BindGroupLayout>,
    pipeline: Arc<wgpu::RenderPipeline>,
    uniform_buffer: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    instance_buffer: wgpu::Buffer,
    texture: Arc<GpuTexture>,
    normal_texture: Option<Arc<GpuTexture>>,
    refract_bg_texture: Option<Arc<GpuTexture>>,
    custom_shader: Option<ParticleCustomShader>,
    last_self_count: Cell<u32>,
    children: Vec<ChildParticleLayer>,
}

impl ParticleLayer {
    /// Loads a `particles/*.json` preset (and its material/texture) and prepares its GPU resources.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn load(
        gpu: &GpuContext,
        assets: &SceneAssetSource,
        name: String,
        particle_path: &str,
        origin: [f32; 3],
        scale: [f32; 3],
        angles: [f32; 3],
        parent_transform: [f32; 16],
        parallax_depth: [f32; 2],
        color: [f32; 3],
        brightness: f32,
        alpha: f32,
        instance_override: Option<&Value>,
        user_props: &BTreeMap<String, Value>,
        ortho_height: f32,
        perspective_fov_deg: f32,
        target_format: wgpu::TextureFormat,
        depth_stencil: Option<wgpu::DepthStencilState>,
        fallback_white: &Arc<GpuTexture>,
        fallback_particle: &Arc<GpuTexture>,
        tex_cache: &mut std::collections::HashMap<String, Arc<GpuTexture>>,
        max_uncompressed_dim: Option<u32>,
        refract_bg_rt: Option<&Arc<GpuTexture>>,
        density_scale: f32,
        seed: u64,
        pipeline_cache: &mut PipelineCachePool,
    ) -> Option<(Self, bool)> {
        Self::load_with_depth(
            gpu,
            assets,
            name,
            particle_path,
            origin,
            scale,
            angles,
            parent_transform,
            parallax_depth,
            color,
            brightness,
            alpha,
            instance_override,
            None,
            user_props,
            ortho_height,
            perspective_fov_deg,
            target_format,
            depth_stencil,
            fallback_white,
            fallback_particle,
            tex_cache,
            max_uncompressed_dim,
            refract_bg_rt,
            density_scale,
            seed,
            0,
            pipeline_cache,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn load_with_depth(
        gpu: &GpuContext,
        assets: &SceneAssetSource,
        name: String,
        particle_path: &str,
        origin: [f32; 3],
        scale: [f32; 3],
        angles: [f32; 3],
        parent_transform: [f32; 16],
        parallax_depth: [f32; 2],
        color: [f32; 3],
        brightness: f32,
        alpha: f32,
        instance_override: Option<&Value>,
        child_maxcount_cap: Option<u32>,
        user_props: &BTreeMap<String, Value>,
        ortho_height: f32,
        perspective_fov_deg: f32,
        target_format: wgpu::TextureFormat,
        depth_stencil: Option<wgpu::DepthStencilState>,
        fallback_white: &Arc<GpuTexture>,
        fallback_particle: &Arc<GpuTexture>,
        tex_cache: &mut std::collections::HashMap<String, Arc<GpuTexture>>,
        max_uncompressed_dim: Option<u32>,
        refract_bg_rt: Option<&Arc<GpuTexture>>,
        density_scale: f32,
        seed: u64,
        depth: u8,
        pipeline_cache: &mut PipelineCachePool,
    ) -> Option<(Self, bool)> {
        if depth > 4 {
            return None;
        }
        let json = assets.read_text(particle_path)?;
        let def = ParticleDefinition::parse_str(&json).ok()?;
        let mut ov = ParticleInstanceOverride::from_json(instance_override, user_props);
        let raw_ov_count = ov.count;
        let density = density_scale.clamp(0.25, 1.0);
        ov.count *= density;
        ov.rate *= density;

        // Load material & texture (including optional TEXS spritesheet UV frames).
        let mat_pass = def
            .material
            .as_deref()
            .and_then(|p| assets.read_text(p))
            .and_then(|txt| MaterialDefinition::parse_str(&txt).ok())
            .and_then(|m| m.passes.into_iter().next())
            .unwrap_or_default();

        // Resolve `mat_pass.usershadervalues` (`{ "<user_prop_key>": "<shader_material_key>" }`).
        let mut effective_color = color;
        let mut user_c1: Option<[f32; 3]> = None;
        let mut user_c2: Option<[f32; 3]> = None;
        for (prop_key, mat_key) in &mat_pass.usershadervalues {
            let Some(rgb) = user_props
                .get(prop_key)
                .and_then(Value::as_str)
                .and_then(frame_scene::parse_vec3_str)
            else {
                continue;
            };
            match mat_key.to_ascii_lowercase().as_str() {
                "tint" | "color" => {
                    effective_color = [
                        effective_color[0] * rgb[0],
                        effective_color[1] * rgb[1],
                        effective_color[2] * rgb[2],
                    ];
                }
                "color1" => user_c1 = Some(rgb),
                "color2" => user_c2 = Some(rgb),
                _ => {}
            }
        }
        let has_user_color_blend = mat_pass.combos.iter().any(|(k, v)| {
            k.eq_ignore_ascii_case("USERCOLORBLEND")
                && matches!(v, Value::Number(n) if n.as_i64().unwrap_or(0) != 0)
        });
        let user_color_blend = if has_user_color_blend || (user_c1.is_some() && user_c2.is_some()) {
            Some((user_c1.unwrap_or([1.0; 3]), user_c2.unwrap_or([1.0; 3])))
        } else {
            None
        };

        let mut sprite_uv_frames: Vec<[f32; 4]> = Vec::new();
        let mut first_frame_aspect: Option<f32> = None;
        let mut uploaded_bc = false;
        let mut used_fallback_tex = false;
        let texture = mat_pass
            .textures
            .first()
            .and_then(|t| t.as_deref())
            .and_then(|tref| {
                let (resolved, bytes) = assets.read_texture_bytes(tref)?;
                let tf = TexFile::from_bytes(&bytes).ok()?;
                if let Some(sheet) = &tf.spritesheet {
                    let tw = tf.header.texture_width.max(1) as f32;
                    let th = tf.header.texture_height.max(1) as f32;
                    for f in &sheet.frames {
                        if first_frame_aspect.is_none() {
                            let fw = f.width.abs().max(f.width_y.abs()).max(1.0);
                            let fh = f.height.abs().max(f.height_x.abs()).max(1.0);
                            first_frame_aspect = Some((fh / fw).clamp(0.1, 10.0));
                        }
                        sprite_uv_frames.push(sprite_frame_to_uv_rect(f, tw, th));
                    }
                }
                let canonical = normalize_texture_cache_key(&resolved);
                if let Some(cached) = tex_cache.get(&canonical) {
                    uploaded_bc = cached.is_bc_compressed;
                    let arc = Arc::clone(cached);
                    tex_cache.insert(tref.to_string(), Arc::clone(&arc));
                    return Some(arc);
                }
                let gpu_tex =
                    GpuTexture::from_tex_file_capped(gpu, &tf, &resolved, max_uncompressed_dim)
                        .ok()?;
                uploaded_bc = gpu_tex.is_bc_compressed;
                let arc = Arc::new(gpu_tex);
                tex_cache.insert(canonical, Arc::clone(&arc));
                tex_cache.insert(tref.to_string(), Arc::clone(&arc));
                Some(arc)
            })
            .unwrap_or_else(|| {
                used_fallback_tex = true;
                Arc::clone(fallback_particle)
            });

        let tex_aspect = first_frame_aspect.unwrap_or_else(|| {
            (texture.image_size.1 as f32 / texture.image_size.0.max(1) as f32).clamp(0.1, 10.0)
        });
        let perspective = (def.flags.unwrap_or(0) & 4) != 0;
        // Perspective camera distance from the scene's `perspectiveoverridefov` (or `fov`, default 50°):
        // `camera_z = ortho_h / (2 * tan(fov_y / 2))`.
        let half_fov_rad = (perspective_fov_deg.clamp(10.0, 160.0) * 0.5).to_radians();
        let camera_z = (ortho_height.max(64.0) / (2.0 * half_fov_rad.tan())).max(120.0);

        let default_uv_rect = [0.0, 0.0, texture.uv_scale[0], texture.uv_scale[1]];

        let raw_base_max = def.maxcount.unwrap_or(128).clamp(1, 4096);
        let base_max = child_maxcount_cap
            .map_or(raw_base_max, |cap| raw_base_max.min(cap.clamp(1, 4096)))
            as f32;
        // Match WE's C++ integer truncation (`int(maxcount * count)`): when an explicit
        // `instanceoverride.count` scales a system below 1 (e.g. `magic_charge_rays` `8 * 0.07 = 0.56`),
        // it emits 0 particles instead of rounding up to 1. Quality `density_scale` alone never
        // zeroes out a `>= 1` emitter.
        let max_count = effective_particle_max_count(base_max, raw_ov_count, ov.count);
        let avg_lifetime = def
            .initializer
            .iter()
            .find(|i| i.name == "lifetimerandom")
            .map_or(3.0, |i| {
                let lo = i.get_f32("min").unwrap_or(1.0);
                let hi = i.get_f32("max").unwrap_or(lo);
                0.5 * (lo + hi)
            })
            .max(0.05)
            * ov.lifetime.max(0.05);

        let emitters = parse_emitters(&def.emitter);
        let emitter_cps = def
            .emitter
            .iter()
            .map(|e| e.get_f32("controlpoint").unwrap_or(0.0).max(0.0) as u32)
            .collect();
        let emitter_speeds = def
            .emitter
            .iter()
            .map(|e| {
                (
                    e.get_f32("speedmin").unwrap_or(0.0),
                    e.get_f32("speedmax").unwrap_or(0.0),
                )
            })
            .collect();
        let cp_angles = parse_control_point_angles(instance_override);
        if emitters.is_empty() {
            return None;
        }
        let renderer_kind = parse_renderer(&def.renderer);

        let has_refract_combo = mat_pass.combos.iter().any(|(k, v)| {
            k.eq_ignore_ascii_case("REFRACT")
                && match v {
                    Value::Number(n) => n.as_i64().unwrap_or(0) != 0,
                    Value::Bool(b) => *b,
                    Value::String(s) => s.trim().parse::<i64>().unwrap_or(0) != 0,
                    _ => false,
                }
        });
        let uses_refract = has_refract_combo && refract_bg_rt.is_some();
        let mut normal_mode = 0.0f32;
        let normal_texture = if uses_refract {
            mat_pass
                .textures
                .get(1)
                .and_then(|t| t.as_deref())
                .and_then(|tref| {
                    let arc = load_or_cache_particle_texture(
                        gpu,
                        assets,
                        tref,
                        tex_cache,
                        max_uncompressed_dim,
                    )?;
                    normal_mode = if arc.format == wgpu::TextureFormat::Rg8Unorm {
                        1.0
                    } else {
                        2.0
                    };
                    Some(arc)
                })
        } else {
            None
        };
        let refract_amount = mat_pass
            .constantshadervalues
            .iter()
            .find(|(k, _)| {
                let lc = k.to_ascii_lowercase();
                lc.contains("refract_amount") || lc == "refractamount"
            })
            .and_then(|(_, v)| match v {
                Value::Number(n) => n.as_f64().map(|f| f as f32),
                Value::String(s) => s.trim().parse::<f32>().ok(),
                _ => None,
            })
            .unwrap_or(0.05)
            .clamp(-1.0, 1.0);
        let overbright = mat_pass
            .constantshadervalues
            .iter()
            .find(|(k, _)| k.to_ascii_lowercase().contains("overbright"))
            .and_then(|(_, v)| match v {
                Value::Number(n) => n.as_f64().map(|f| f as f32),
                Value::String(s) => s.trim().parse::<f32>().ok(),
                _ => None,
            })
            .unwrap_or(1.0)
            .clamp(0.0, 5.0);

        let bgl_key = BindGroupLayoutKey {
            ubo_visibility: Some(wgpu::ShaderStages::VERTEX_FRAGMENT),
            sampler_visibility: wgpu::ShaderStages::FRAGMENT,
            samplers: if uses_refract {
                vec![(1, 2, false), (3, 4, false), (5, 6, false)]
            } else {
                vec![(1, 2, false)]
            },
        };
        let bgl = pipeline_cache.get_or_create_bind_group_layout(
            gpu.device(),
            &bgl_key,
            "we-particle-bgl",
        );

        let uniform_buffer = gpu.device().create_buffer(&wgpu::BufferDescriptor {
            label: Some(&format!("particle-ubo-{name}")),
            size: size_of::<ParticleUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let normal_bind_tex = normal_texture.as_ref().unwrap_or(fallback_white);
        let bg_bind_tex = refract_bg_rt.unwrap_or(fallback_white);
        let mut bg_entries = vec![
            wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform_buffer.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(&texture.view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Sampler(&texture.sampler),
            },
        ];
        if uses_refract {
            bg_entries.push(wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::TextureView(&normal_bind_tex.view),
            });
            bg_entries.push(wgpu::BindGroupEntry {
                binding: 4,
                resource: wgpu::BindingResource::Sampler(&normal_bind_tex.sampler),
            });
            bg_entries.push(wgpu::BindGroupEntry {
                binding: 5,
                resource: wgpu::BindingResource::TextureView(&bg_bind_tex.view),
            });
            bg_entries.push(wgpu::BindGroupEntry {
                binding: 6,
                resource: wgpu::BindingResource::Sampler(&bg_bind_tex.sampler),
            });
        }
        let bind_group = gpu.device().create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(&format!("particle-bg-{name}")),
            layout: &bgl,
            entries: &bg_entries,
        });

        let blend = particle_blend_state(mat_pass.blending.as_deref());
        let custom_shader = ParticleCustomShader::try_compile(
            gpu,
            assets,
            &name,
            &mat_pass,
            user_props,
            &texture,
            fallback_white,
            tex_cache,
            max_uncompressed_dim,
            !sprite_uv_frames.is_empty(),
            matches!(
                renderer_kind,
                RendererKind::SpriteTrail { .. } | RendererKind::RopeTrail { .. }
            ),
            max_count.max(1),
            target_format,
            blend,
            depth_stencil.clone(),
            pipeline_cache,
        );

        let wgsl_src = if uses_refract {
            PARTICLE_REFRACT_WGSL
        } else {
            PARTICLE_WGSL
        };
        let shader_key = ShaderKey::new(wgsl_src);
        let rp_key = RenderPipelineKey {
            vs_shader: shader_key.clone(),
            fs_shader: shader_key,
            vs_entry: "vs_main",
            fs_entry: "fs_main",
            vertex_stride: ParticleInstance::LAYOUT.array_stride,
            vertex_step_mode: ParticleInstance::LAYOUT.step_mode,
            vertex_attrs: ParticleInstance::LAYOUT
                .attributes
                .iter()
                .map(|a| (a.format, a.offset, a.shader_location))
                .collect(),
            layout_key: PipelineLayoutKey {
                layouts: vec![bgl_key],
            },
            target_format,
            blend: Some(blend),
            write_mask: wgpu::ColorWrites::ALL,
            cull_mode: None,
            front_face: wgpu::FrontFace::Ccw,
            depth_stencil: depth_stencil.as_ref().map(DepthStencilKey::from_state),
        };
        let pipeline = pipeline_cache.get_or_create_render_pipeline(
            gpu.device(),
            rp_key,
            &format!("we-particle-rp-{name}"),
            depth_stencil.clone(),
        );

        let instance_buffer = gpu.device().create_buffer(&wgpu::BufferDescriptor {
            label: Some(&format!("particle-inst-{name}")),
            size: (max_count.max(1) * size_of::<ParticleInstance>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let channel_mode = match texture.format {
            wgpu::TextureFormat::R8Unorm => 1.0,
            wgpu::TextureFormat::Rg8Unorm => 2.0,
            _ => 0.0,
        };
        let emit_len = emitters.len();
        // Load static child particle systems (`children: [{ name: "particles/..." }]`),
        // e.g. `magic_charge_rays.json` under `magic_charge.json` and `snowstormfog.json` under `snowstorm.json`.
        let mut children = Vec::new();
        if let Some(child_defs) = def.children.as_ref() {
            for (ci, child_def) in child_defs.iter().enumerate() {
                if child_def.name.is_empty() {
                    continue;
                }
                let is_static_child = child_def
                    .child_type
                    .as_deref()
                    .is_none_or(|t| t.eq_ignore_ascii_case("static") || t.is_empty());
                if !is_static_child {
                    continue;
                }
                let c_origin = child_def
                    .origin
                    .as_deref()
                    .and_then(parse_vec3_str)
                    .unwrap_or([0.0; 3]);
                let c_scale = child_def
                    .scale
                    .as_deref()
                    .and_then(parse_vec3_str)
                    .unwrap_or([1.0; 3]);
                let c_angles = child_def
                    .angles
                    .as_deref()
                    .and_then(parse_vec3_str)
                    .unwrap_or([0.0; 3]);
                let c_seed = seed
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add((ci as u64 + 1).wrapping_mul(1442695040888963407));
                if let Some((child_layer, _)) = Self::load_with_depth(
                    gpu,
                    assets,
                    format!("{name}::child{ci}"),
                    &child_def.name,
                    c_origin,
                    c_scale,
                    c_angles,
                    parent_transform,
                    parallax_depth,
                    color,
                    brightness,
                    alpha,
                    instance_override,
                    child_def.maxcount,
                    user_props,
                    ortho_height,
                    perspective_fov_deg,
                    target_format,
                    depth_stencil.clone(),
                    fallback_white,
                    fallback_particle,
                    tex_cache,
                    max_uncompressed_dim,
                    refract_bg_rt,
                    density_scale,
                    c_seed,
                    depth + 1,
                    pipeline_cache,
                ) {
                    children.push(ChildParticleLayer {
                        layer: child_layer,
                        local_origin: c_origin,
                        local_scale: c_scale,
                        local_angles: c_angles,
                        last_count: Cell::new(0),
                    });
                }
            }
        }

        let layer = Self {
            name,
            origin,
            scale,
            angles,
            parent_transform,
            parallax_depth,
            color: effective_color,
            brightness,
            alpha,
            max_count,
            count_mult: ov.count.max(0.01),
            avg_lifetime,
            speed_mult: ov.speed,
            lifetime_mult: ov.lifetime,
            size_mult: ov.size,
            // When a stock WE particle texture (e.g. wispy `particle/fog/fog3`) is missing and
            // falls back to our dense radial glow circle, attenuate opacity so stacked additive
            // fog/glow emitters never blow out into a blinding white blotch.
            alpha_mult: if used_fallback_tex {
                let is_additive = mat_pass
                    .blending
                    .as_deref()
                    .is_some_and(|b| b.eq_ignore_ascii_case("additive"));
                ov.alpha * if is_additive { 0.12 } else { 0.25 }
            } else {
                ov.alpha
            },
            rate_mult: ov.rate,
            tex_aspect,
            perspective,
            camera_z,
            color_override: ov.color_override,
            user_color_blend,
            seq_multiplier: def.sequencemultiplier.unwrap_or(1.0).max(0.01),
            random_frame: def
                .animationmode
                .as_deref()
                .is_some_and(|m| m.eq_ignore_ascii_case("randomframe")),
            emitters,
            emitter_cps,
            emitter_speeds,
            cp_angles,
            initializers: def.initializer,
            operators: def.operator,
            resolved_cps: def
                .controlpoint
                .into_iter()
                .map(|cp| {
                    let off = cp
                        .offset
                        .as_deref()
                        .and_then(parse_vec3_str)
                        .unwrap_or([0.0; 3]);
                    (cp.id, (cp.flags & 1) != 0, off)
                })
                .collect(),
            renderer_kind,
            sprite_uv_frames,
            default_uv_rect,
            channel_mode,
            normal_mode,
            refract_amount,
            overbright,
            uses_refract,
            state: RefCell::new(ParticleSimState {
                particles: Vec::with_capacity(max_count),
                emit_accum: vec![0.0; emit_len],
                did_burst: false,
                sim_time: 0.0,
                last_render_time: None,
                rng: FastRng::new(seed),
                scratch_instances: Vec::with_capacity(max_count),
                scratch_custom_verts: Vec::with_capacity(if custom_shader.is_some() {
                    max_count * 6
                } else {
                    0
                }),
                scratch_ubo: Vec::with_capacity(256),
                last_ubo: None,
            }),
            bgl,
            pipeline,
            uniform_buffer,
            bind_group,
            instance_buffer,
            texture,
            normal_texture,
            refract_bg_texture: if uses_refract {
                refract_bg_rt.cloned()
            } else {
                None
            },
            custom_shader,
            last_self_count: Cell::new(0),
            children,
        };

        // Pre-warm continuous emitters (`rate > 0`) respecting `starttime` (up to 60s so slow
        // drifting clouds like dust motes reach steady-state spatial distribution); burst-only
        // emitters (`rate == 0`) respect `starttime` directly.
        let has_continuous_emitter = layer.emitters.iter().any(|e| match e {
            EmitterKind::SphereRandom { rate, .. } | EmitterKind::BoxRandom { rate, .. } => {
                *rate > 0.0
            }
        });
        let prewarm = if has_continuous_emitter {
            def.starttime
                .unwrap_or(0.0)
                .max(avg_lifetime.clamp(0.5, 4.0))
                .clamp(0.5, 60.0)
        } else {
            def.starttime.unwrap_or(0.0).clamp(0.0, 60.0)
        };
        if prewarm > 0.0 {
            layer.advance_by(prewarm, None);
        } else {
            // Trigger instantaneous bursts at t=0 without advancing positions.
            layer.step_once(0.0, None);
        }

        Some((layer, uploaded_bc))
    }

    /// Returns `true` when this particle system samples `_rt_FullFrameBuffer` for refraction
    /// (`REFRACT=1`), requiring a scene snapshot copy prior to drawing.
    #[must_use]
    pub fn needs_scene_capture(&self) -> bool {
        self.uses_refract || self.children.iter().any(|c| c.layer.needs_scene_capture())
    }

    /// Spawns a fresh runtime particle instance sharing this template's compiled pipeline and texture
    /// (used for `thisScene.createLayer('particles/*.json')` dynamic bursts).
    #[must_use]
    pub fn spawn_instance(
        &self,
        gpu: &GpuContext,
        name: String,
        spawn_time: f32,
        seed: u64,
    ) -> Self {
        let uniform_buffer = gpu.device().create_buffer(&wgpu::BufferDescriptor {
            label: Some(&format!("particle-dyn-ubo-{name}")),
            size: size_of::<ParticleUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut bg_entries = vec![
            wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform_buffer.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(&self.texture.view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Sampler(&self.texture.sampler),
            },
        ];
        if self.uses_refract {
            let n_tex = self.normal_texture.as_ref().unwrap_or(&self.texture);
            let bg_tex = self.refract_bg_texture.as_ref().unwrap_or(&self.texture);
            bg_entries.push(wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::TextureView(&n_tex.view),
            });
            bg_entries.push(wgpu::BindGroupEntry {
                binding: 4,
                resource: wgpu::BindingResource::Sampler(&n_tex.sampler),
            });
            bg_entries.push(wgpu::BindGroupEntry {
                binding: 5,
                resource: wgpu::BindingResource::TextureView(&bg_tex.view),
            });
            bg_entries.push(wgpu::BindGroupEntry {
                binding: 6,
                resource: wgpu::BindingResource::Sampler(&bg_tex.sampler),
            });
        }
        let bind_group = gpu.device().create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(&format!("particle-dyn-bg-{name}")),
            layout: self.bgl.as_ref(),
            entries: &bg_entries,
        });
        let instance_buffer = gpu.device().create_buffer(&wgpu::BufferDescriptor {
            label: Some(&format!("particle-dyn-inst-{name}")),
            size: (self.max_count.max(1) * size_of::<ParticleInstance>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let inst_name = name.clone();
        let inst = Self {
            name,
            origin: [0.0; 3],
            scale: [1.0; 3],
            angles: [0.0; 3],
            parent_transform: [
                1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
            ],
            parallax_depth: [0.0; 2],
            color: self.color,
            brightness: self.brightness,
            alpha: self.alpha,
            max_count: self.max_count,
            count_mult: self.count_mult,
            avg_lifetime: self.avg_lifetime,
            speed_mult: self.speed_mult,
            lifetime_mult: self.lifetime_mult,
            size_mult: self.size_mult,
            alpha_mult: self.alpha_mult,
            rate_mult: self.rate_mult,
            tex_aspect: self.tex_aspect,
            perspective: self.perspective,
            camera_z: self.camera_z,
            color_override: self.color_override,
            user_color_blend: self.user_color_blend,
            seq_multiplier: self.seq_multiplier,
            random_frame: self.random_frame,
            emitters: self.emitters.clone(),
            emitter_cps: self.emitter_cps.clone(),
            emitter_speeds: self.emitter_speeds.clone(),
            cp_angles: self.cp_angles.clone(),
            initializers: self.initializers.clone(),
            operators: self.operators.clone(),
            resolved_cps: self.resolved_cps.clone(),
            renderer_kind: self.renderer_kind,
            sprite_uv_frames: self.sprite_uv_frames.clone(),
            default_uv_rect: self.default_uv_rect,
            channel_mode: self.channel_mode,
            normal_mode: self.normal_mode,
            refract_amount: self.refract_amount,
            overbright: self.overbright,
            uses_refract: self.uses_refract,
            state: RefCell::new(ParticleSimState {
                particles: Vec::with_capacity(self.max_count.min(64)),
                emit_accum: vec![0.0; self.emitters.len()],
                did_burst: false,
                sim_time: 0.0,
                last_render_time: Some(spawn_time),
                rng: FastRng::new(seed),
                scratch_instances: Vec::with_capacity(self.max_count.min(64)),
                scratch_custom_verts: Vec::new(),
                scratch_ubo: Vec::new(),
                last_ubo: None,
            }),
            bgl: Arc::clone(&self.bgl),
            pipeline: Arc::clone(&self.pipeline),
            uniform_buffer,
            bind_group,
            instance_buffer,
            texture: Arc::clone(&self.texture),
            normal_texture: self.normal_texture.clone(),
            refract_bg_texture: self.refract_bg_texture.clone(),
            custom_shader: self
                .custom_shader
                .as_ref()
                .map(|cs| cs.clone_for_spawn(gpu, &inst_name, self.max_count)),
            last_self_count: Cell::new(0),
            children: self
                .children
                .iter()
                .enumerate()
                .map(|(ci, c)| ChildParticleLayer {
                    layer: c.layer.spawn_instance(
                        gpu,
                        format!("{inst_name}::child{ci}"),
                        spawn_time,
                        seed.wrapping_add(ci as u64 + 1),
                    ),
                    local_origin: c.local_origin,
                    local_scale: c.local_scale,
                    local_angles: c.local_angles,
                    last_count: Cell::new(0),
                })
                .collect(),
        };
        inst.step_once(0.0, None);
        inst
    }

    /// Advances the particle simulation to `time_sec` and uploads active instances to the GPU.
    /// Returns `true` if this particle layer reacts to cursor coordinates (either via a
    /// pointer-locked control point or a custom particle shader that may read `g_PointerPosition`).
    #[must_use]
    pub fn uses_cursor(&self) -> bool {
        self.custom_shader.is_some()
            || self.resolved_cps.iter().any(|&(_, lock, _)| lock)
            || self.children.iter().any(|c| c.layer.uses_cursor())
    }
}
