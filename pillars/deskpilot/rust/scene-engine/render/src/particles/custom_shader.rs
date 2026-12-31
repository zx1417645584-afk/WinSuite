use std::collections::BTreeMap;
use std::mem::size_of;
use std::sync::Arc;

use frame_pkg::TexFile;
use serde_json::Value;

use crate::assets::SceneAssetSource;
use crate::context::GpuContext;
use crate::scene_renderer::{
    BindGroupLayoutKey, DepthStencilKey, PipelineCachePool, PipelineLayoutKey, RenderPipelineKey,
    ShaderKey,
};
use crate::texture::{GpuTexture, normalize_texture_cache_key};
use crate::we_shader::{ReflectedUniform, translate_we_shader_pair};

use super::RendererKind;

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub(super) struct ParticleUniforms {
    pub(super) model: [f32; 16],
    pub(super) vp: [f32; 16],
    pub(super) tint: [f32; 4],
    pub(super) params: [f32; 4],
}

impl ParticleUniforms {
    pub(super) fn as_bytes(&self) -> &[u8] {
        // SAFETY: `ParticleUniforms` is `#[repr(C)]` containing strictly `f32` arrays with no padding.
        unsafe {
            std::slice::from_raw_parts(std::ptr::from_ref(self).cast::<u8>(), size_of::<Self>())
        }
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub(super) struct ParticleInstance {
    pub(super) pos_rot: [f32; 4],
    pub(super) axis_size: [f32; 4],
    pub(super) color_rgba: [f32; 4],
    pub(super) uv_rect: [f32; 4],
}

impl ParticleInstance {
    pub(super) const LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
        array_stride: size_of::<Self>() as wgpu::BufferAddress,
        step_mode: wgpu::VertexStepMode::Instance,
        attributes: &[
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32x4,
                offset: 0,
                shader_location: 0,
            },
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32x4,
                offset: 16,
                shader_location: 1,
            },
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32x4,
                offset: 32,
                shader_location: 2,
            },
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32x4,
                offset: 48,
                shader_location: 3,
            },
        ],
    };

    pub(super) fn slice_as_bytes(items: &[Self]) -> &[u8] {
        // SAFETY: `ParticleInstance` is `#[repr(C)]` containing strictly `[f32; 4]` arrays.
        unsafe {
            std::slice::from_raw_parts(items.as_ptr().cast::<u8>(), std::mem::size_of_val(items))
        }
    }
}

/// Frame view/transform context passed to [`super::ParticleLayer::update_and_upload`].
#[derive(Debug, Clone, Copy)]
pub struct ParticleFrameContext {
    /// Column-major model-view-projection matrix.
    pub mvp: [f32; 16],
    /// Column-major world model matrix.
    pub model: [f32; 16],
    /// Column-major view-projection matrix.
    pub vp: [f32; 16],
    /// Active camera eye position in world space.
    pub eye_position: [f32; 3],
    /// Camera right axis in world space.
    pub view_right: [f32; 3],
    /// Camera up axis in world space.
    pub view_up: [f32; 3],
    /// Camera forward axis in world space.
    pub view_forward: [f32; 3],
    /// Cursor position in scene world space (for cursor-locked particle control points), or
    /// `None` while the cursor is on another monitor.
    pub cursor_world: Option<[f32; 3]>,
}

/// Per-corner vertex for custom translated WE particle shaders (`shaders/particle.{vert,frag}` etc.).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub(super) struct ParticleCustomVertex {
    pub(super) position: [f32; 3], // @location(0) a_Position
    pub(super) tc4: [f32; 4],      // @location(5) a_TexCoordVec4 = [u, v, rot_z, size]
    pub(super) color: [f32; 4],    // @location(7) a_Color
    pub(super) tc2: [f32; 2],      // @location(8) a_TexCoordC2 = [rot_x, rot_y]
    pub(super) tc4_c1: [f32; 4],   // @location(9) a_TexCoordVec4C1 = [vx, vy, vz, age_frac]
}

impl ParticleCustomVertex {
    pub(super) const LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
        array_stride: size_of::<Self>() as wgpu::BufferAddress,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &[
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32x3,
                offset: 0,
                shader_location: 0,
            },
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32x4,
                offset: 12,
                shader_location: 5,
            },
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32x4,
                offset: 28,
                shader_location: 7,
            },
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32x2,
                offset: 44,
                shader_location: 8,
            },
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32x4,
                offset: 52,
                shader_location: 9,
            },
        ],
    };

    pub(super) fn slice_as_bytes(items: &[Self]) -> &[u8] {
        // SAFETY: `ParticleCustomVertex` is `#[repr(C)]` containing strictly `f32` arrays with no padding.
        unsafe {
            std::slice::from_raw_parts(items.as_ptr().cast::<u8>(), std::mem::size_of_val(items))
        }
    }
}

pub(super) struct ParticleCustomShader {
    pub(super) pipeline: Arc<wgpu::RenderPipeline>,
    pub(super) vs_bgl: Arc<wgpu::BindGroupLayout>,
    pub(super) fs_bgl: Arc<wgpu::BindGroupLayout>,
    pub(super) vs_uniforms: Arc<Vec<ReflectedUniform>>,
    pub(super) vs_ubo_size: u32,
    pub(super) fs_uniforms: Arc<Vec<ReflectedUniform>>,
    pub(super) fs_ubo_size: u32,
    pub(super) fs_samplers: Arc<Vec<(u32, u32, u32)>>,
    pub(super) constants: Arc<BTreeMap<String, Value>>,
    pub(super) textures: Arc<Vec<Arc<GpuTexture>>>,
    pub(super) vs_ubo: Option<wgpu::Buffer>,
    pub(super) fs_ubo: Option<wgpu::Buffer>,
    pub(super) vs_bind_group: wgpu::BindGroup,
    pub(super) fs_bind_group: wgpu::BindGroup,
    pub(super) vertex_buffer: wgpu::Buffer,
}

/// Loads a particle texture through the scene's shared `tex_cache`, keyed by canonical
/// resolved asset path so duplicate references across particle systems and image layers
/// never upload redundant copies to VRAM.
pub(super) fn load_or_cache_particle_texture(
    gpu: &GpuContext,
    assets: &SceneAssetSource,
    tex_ref: &str,
    tex_cache: &mut std::collections::HashMap<String, Arc<GpuTexture>>,
    max_uncompressed_dim: Option<u32>,
) -> Option<Arc<GpuTexture>> {
    if let Some(cached) = tex_cache.get(tex_ref) {
        return Some(Arc::clone(cached));
    }
    let (resolved, bytes) = assets.read_texture_bytes(tex_ref)?;
    let canonical = normalize_texture_cache_key(&resolved);
    if let Some(cached) = tex_cache.get(&canonical) {
        let arc = Arc::clone(cached);
        tex_cache.insert(tex_ref.to_string(), Arc::clone(&arc));
        return Some(arc);
    }
    let tf = TexFile::from_bytes(&bytes).ok()?;
    let gpu_tex =
        GpuTexture::from_tex_file_capped(gpu, &tf, &resolved, max_uncompressed_dim).ok()?;
    let arc = Arc::new(gpu_tex);
    tex_cache.insert(canonical, Arc::clone(&arc));
    tex_cache.insert(tex_ref.to_string(), Arc::clone(&arc));
    Some(arc)
}

impl ParticleCustomShader {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn try_compile(
        gpu: &GpuContext,
        assets: &SceneAssetSource,
        name: &str,
        mat_pass: &frame_scene::MaterialPass,
        user_props: &BTreeMap<String, Value>,
        primary_tex: &Arc<GpuTexture>,
        fallback_white: &Arc<GpuTexture>,
        tex_cache: &mut std::collections::HashMap<String, Arc<GpuTexture>>,
        max_uncompressed_dim: Option<u32>,
        has_spritesheet: bool,
        is_trail: bool,
        max_count: usize,
        target_format: wgpu::TextureFormat,
        blend: wgpu::BlendState,
        depth_stencil: Option<wgpu::DepthStencilState>,
        pipeline_cache: &mut PipelineCachePool,
    ) -> Option<Self> {
        let shader_name = mat_pass.shader.as_deref()?;
        let is_stock_particle = shader_name.eq_ignore_ascii_case("particle")
            || shader_name.eq_ignore_ascii_case("genericparticle");
        if is_stock_particle && !assets.has_project_shader(shader_name) {
            return None;
        }
        let (vert_src, frag_src) = assets.read_shader_pair(shader_name)?;

        let mut combos: BTreeMap<String, i64> = BTreeMap::new();
        combos.insert("HLSL_GS40_DISABLED".to_string(), 0);
        combos.insert("GS_ENABLED".to_string(), 0);
        combos.insert("THICKFORMAT".to_string(), i64::from(is_trail));
        combos.insert("TRAILRENDERER".to_string(), i64::from(is_trail));
        combos.insert("SPRITESHEET".to_string(), i64::from(has_spritesheet));
        for (k, v) in &mat_pass.combos {
            let iv = match v {
                Value::Number(n) => n.as_i64().unwrap_or(0),
                Value::Bool(b) => i64::from(*b),
                Value::String(s) => s.trim().parse::<i64>().unwrap_or(0),
                _ => 0,
            };
            combos.insert(k.clone(), iv);
        }

        let (vs_meta, fs_meta) = translate_we_shader_pair(&vert_src, &frag_src, &combos, |inc| {
            assets.read_shader_include(inc)
        })
        .ok()?;
        if !fs_meta
            .varying_locations
            .keys()
            .all(|k| vs_meta.varying_locations.contains_key(k))
        {
            return None;
        }

        // Resolve additional textures beyond slot 0 through the shared scene texture cache.
        let mut textures: Vec<Arc<GpuTexture>> = vec![Arc::clone(primary_tex)];
        for extra in mat_pass.textures.iter().skip(1) {
            let tex = extra
                .as_deref()
                .and_then(|tref| {
                    load_or_cache_particle_texture(
                        gpu,
                        assets,
                        tref,
                        tex_cache,
                        max_uncompressed_dim,
                    )
                })
                .unwrap_or_else(|| Arc::clone(fallback_white));
            textures.push(tex);
        }

        // Merge material `constantshadervalues` + resolved `usershadervalues`.
        let mut constants = mat_pass.constantshadervalues.clone();
        for (prop_key, mat_key) in &mat_pass.usershadervalues {
            if let Some(val) = user_props.get(prop_key) {
                constants.insert(mat_key.clone(), val.clone());
            }
        }

        let device = gpu.device();
        let safe_name: String = name
            .chars()
            .map(|c| if c.is_ascii_graphic() || c == ' ' { c } else { '_' })
            .take(96)
            .collect();

        let vs_bgl_key = BindGroupLayoutKey {
            ubo_visibility: (vs_meta.uniform_buffer_size > 0)
                .then_some(wgpu::ShaderStages::VERTEX),
            sampler_visibility: wgpu::ShaderStages::VERTEX,
            samplers: Vec::new(),
        };
        let vs_bgl = pipeline_cache.get_or_create_bind_group_layout(
            device,
            &vs_bgl_key,
            &format!("we-particle-custom-vs-bgl-{safe_name}"),
        );

        let mut fs_samplers: Vec<(u32, u32, u32)> = Vec::new();
        let mut fs_bgl_samplers: Vec<(u32, u32, bool)> = Vec::new();
        for s in &fs_meta.samplers {
            let slot = s
                .name
                .strip_prefix("g_Texture")
                .and_then(|rest| rest.parse::<u32>().ok())
                .unwrap_or(0);
            fs_samplers.push((s.texture_binding, s.sampler_binding, slot));
            fs_bgl_samplers.push((s.texture_binding, s.sampler_binding, false));
        }
        let fs_bgl_key = BindGroupLayoutKey {
            ubo_visibility: (fs_meta.uniform_buffer_size > 0)
                .then_some(wgpu::ShaderStages::FRAGMENT),
            sampler_visibility: wgpu::ShaderStages::FRAGMENT,
            samplers: fs_bgl_samplers,
        };
        let fs_bgl = pipeline_cache.get_or_create_bind_group_layout(
            device,
            &fs_bgl_key,
            &format!("we-particle-custom-fs-bgl-{safe_name}"),
        );

        let rp_key = RenderPipelineKey {
            vs_shader: ShaderKey::new(&vs_meta.wgsl),
            fs_shader: ShaderKey::new(&fs_meta.wgsl),
            vs_entry: "main",
            fs_entry: "main",
            vertex_stride: ParticleCustomVertex::LAYOUT.array_stride,
            vertex_step_mode: ParticleCustomVertex::LAYOUT.step_mode,
            vertex_attrs: ParticleCustomVertex::LAYOUT
                .attributes
                .iter()
                .map(|a| (a.format, a.offset, a.shader_location))
                .collect(),
            layout_key: PipelineLayoutKey {
                layouts: vec![vs_bgl_key, fs_bgl_key],
            },
            target_format,
            blend: Some(blend),
            write_mask: wgpu::ColorWrites::ALL,
            cull_mode: None,
            front_face: wgpu::FrontFace::Ccw,
            depth_stencil: depth_stencil.as_ref().map(DepthStencilKey::from_state),
        };
        let pipeline = pipeline_cache.get_or_create_render_pipeline(
            device,
            rp_key,
            &format!("we-particle-custom-rp-{safe_name}"),
            depth_stencil,
        );

        let vs_uniforms = Arc::new(vs_meta.uniforms);
        let vs_ubo_size = vs_meta.uniform_buffer_size;
        let fs_uniforms = Arc::new(fs_meta.uniforms);
        let fs_ubo_size = fs_meta.uniform_buffer_size;
        let fs_samplers = Arc::new(fs_samplers);
        let constants = Arc::new(constants);
        let textures = Arc::new(textures);

        Some(Self::create_instance_buffers(
            gpu,
            name,
            pipeline,
            vs_bgl,
            fs_bgl,
            vs_uniforms,
            vs_ubo_size,
            fs_uniforms,
            fs_ubo_size,
            fs_samplers,
            constants,
            textures,
            max_count.max(1),
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn create_instance_buffers(
        gpu: &GpuContext,
        name: &str,
        pipeline: Arc<wgpu::RenderPipeline>,
        vs_bgl: Arc<wgpu::BindGroupLayout>,
        fs_bgl: Arc<wgpu::BindGroupLayout>,
        vs_uniforms: Arc<Vec<ReflectedUniform>>,
        vs_ubo_size: u32,
        fs_uniforms: Arc<Vec<ReflectedUniform>>,
        fs_ubo_size: u32,
        fs_samplers: Arc<Vec<(u32, u32, u32)>>,
        constants: Arc<BTreeMap<String, Value>>,
        textures: Arc<Vec<Arc<GpuTexture>>>,
        max_count: usize,
    ) -> Self {
        let device = gpu.device();
        let vs_ubo = (vs_ubo_size > 0).then(|| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(&format!("particle-custom-vs-ubo-{name}")),
                size: u64::from(vs_ubo_size.max(16)),
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        });
        let fs_ubo = (fs_ubo_size > 0).then(|| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(&format!("particle-custom-fs-ubo-{name}")),
                size: u64::from(fs_ubo_size.max(16)),
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        });

        let mut vs_bg_entries = Vec::new();
        if let Some(ref buf) = vs_ubo {
            vs_bg_entries.push(wgpu::BindGroupEntry {
                binding: 0,
                resource: buf.as_entire_binding(),
            });
        }
        let vs_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(&format!("particle-custom-vs-bg-{name}")),
            layout: vs_bgl.as_ref(),
            entries: &vs_bg_entries,
        });

        let mut fs_bg_entries = Vec::new();
        if let Some(ref buf) = fs_ubo {
            fs_bg_entries.push(wgpu::BindGroupEntry {
                binding: 0,
                resource: buf.as_entire_binding(),
            });
        }
        for &(tex_binding, smp_binding, slot) in fs_samplers.iter() {
            let tex = textures.get(slot as usize).unwrap_or(&textures[0]);
            fs_bg_entries.push(wgpu::BindGroupEntry {
                binding: tex_binding,
                resource: wgpu::BindingResource::TextureView(&tex.view),
            });
            fs_bg_entries.push(wgpu::BindGroupEntry {
                binding: smp_binding,
                resource: wgpu::BindingResource::Sampler(&tex.sampler),
            });
        }
        let fs_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(&format!("particle-custom-fs-bg-{name}")),
            layout: fs_bgl.as_ref(),
            entries: &fs_bg_entries,
        });

        let vertex_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(&format!("particle-custom-vb-{name}")),
            size: (max_count * 6 * size_of::<ParticleCustomVertex>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        Self {
            pipeline,
            vs_bgl,
            fs_bgl,
            vs_uniforms,
            vs_ubo_size,
            fs_uniforms,
            fs_ubo_size,
            fs_samplers,
            constants,
            textures,
            vs_ubo,
            fs_ubo,
            vs_bind_group,
            fs_bind_group,
            vertex_buffer,
        }
    }

    pub(super) fn clone_for_spawn(&self, gpu: &GpuContext, name: &str, max_count: usize) -> Self {
        Self::create_instance_buffers(
            gpu,
            name,
            Arc::clone(&self.pipeline),
            Arc::clone(&self.vs_bgl),
            Arc::clone(&self.fs_bgl),
            Arc::clone(&self.vs_uniforms),
            self.vs_ubo_size,
            Arc::clone(&self.fs_uniforms),
            self.fs_ubo_size,
            Arc::clone(&self.fs_samplers),
            Arc::clone(&self.constants),
            Arc::clone(&self.textures),
            max_count.max(1),
        )
    }

    pub(super) fn pack_ubo(
        &self,
        is_vs: bool,
        frame: &ParticleFrameContext,
        time_sec: f32,
        tex_aspect: f32,
        renderer_kind: RendererKind,
        buf: &mut Vec<u8>,
    ) {
        let (uniforms, total_size) = if is_vs {
            (self.vs_uniforms.as_slice(), self.vs_ubo_size)
        } else {
            (self.fs_uniforms.as_slice(), self.fs_ubo_size)
        };
        let textures = &self.textures;
        let constants = &self.constants;
        let len = (total_size as usize).max(16);
        buf.clear();
        buf.resize(len, 0);
        let write_f32s = |dst: &mut [u8], off: usize, vals: &[f32]| {
            let byte_len = vals.len() * 4;
            if off + byte_len <= dst.len() {
                for (i, &v) in vals.iter().enumerate() {
                    dst[off + i * 4..off + (i + 1) * 4].copy_from_slice(&v.to_le_bytes());
                }
            }
        };
        let identity: [f32; 16] = [
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ];
        for u in uniforms {
            let off = u.offset as usize;
            if off >= buf.len() {
                continue;
            }
            match u.name.as_str() {
                "g_ModelViewProjectionMatrix" => write_f32s(buf, off, &frame.mvp),
                "g_ModelMatrix" => write_f32s(buf, off, &frame.model),
                "g_ModelMatrixInverse" => write_f32s(buf, off, &identity),
                "g_ViewProjectionMatrix" => write_f32s(buf, off, &frame.vp),
                "g_EyePosition" => write_f32s(buf, off, &frame.eye_position),
                "g_OrientationRight" | "g_ViewRight" => write_f32s(buf, off, &frame.view_right),
                "g_OrientationUp" | "g_ViewUp" => write_f32s(buf, off, &frame.view_up),
                "g_OrientationForward" | "g_ViewForward" => {
                    write_f32s(buf, off, &frame.view_forward)
                }
                "g_Time" => write_f32s(buf, off, &[time_sec]),
                "g_RenderVar0" => {
                    let v = match renderer_kind {
                        RendererKind::SpriteTrail {
                            length,
                            min_length,
                            max_length,
                        }
                        | RendererKind::RopeTrail {
                            length,
                            min_length,
                            max_length,
                        } => [length, max_length, min_length, 0.0],
                        RendererKind::Sprite | RendererKind::Rope => [0.0, 1.0, 0.0, 0.0],
                    };
                    write_f32s(buf, off, &v);
                }
                "g_RenderVar1" => write_f32s(buf, off, &[1.0, 1.0, 1.0, tex_aspect]),
                name if name.starts_with("g_Texture") && name.ends_with("Resolution") => {
                    let slot = name
                        .trim_start_matches("g_Texture")
                        .trim_end_matches("Resolution")
                        .parse::<usize>()
                        .unwrap_or(0);
                    let res = textures
                        .get(slot)
                        .map_or([1.0, 1.0, 1.0, 1.0], |t| t.we_resolution_vec4());
                    write_f32s(buf, off, &res);
                }
                _ => {
                    let resolved = u
                        .material_key
                        .as_deref()
                        .and_then(|mk| constants.get(mk))
                        .or_else(|| constants.get(&u.name))
                        .or_else(|| {
                            u.name
                                .strip_prefix("g_")
                                .or_else(|| u.name.strip_prefix("u_"))
                                .and_then(|s| {
                                    let lc = s.to_ascii_lowercase();
                                    constants
                                        .iter()
                                        .find(|(k, _)| k.to_ascii_lowercase() == lc)
                                        .map(|(_, v)| v)
                                })
                        })
                        .or(u.default_value.as_ref());
                    if let Some(val) = resolved {
                        match val {
                            Value::Number(n) => {
                                write_f32s(buf, off, &[n.as_f64().unwrap_or(0.0) as f32])
                            }
                            Value::Bool(b) => write_f32s(buf, off, &[if *b { 1.0 } else { 0.0 }]),
                            Value::String(s) => {
                                let nums: Vec<f32> = s
                                    .split_whitespace()
                                    .filter_map(|t| t.parse::<f32>().ok())
                                    .collect();
                                if !nums.is_empty() {
                                    let max_f = (u.size as usize / 4).min(nums.len());
                                    write_f32s(buf, off, &nums[..max_f]);
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
    }
}
