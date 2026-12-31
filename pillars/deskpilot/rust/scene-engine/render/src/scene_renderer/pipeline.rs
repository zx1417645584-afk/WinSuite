use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PassGeometry {
    /// Skinned or static `.mdl` puppet triangle mesh (`puppet_vb` + `puppet_ib`).
    PuppetMesh,
    /// Layer's aligned quad with `primary_tex.uv_scale` baked into UVs (for direct base texture sampling).
    LayerQuad,
    /// Layer's aligned quad with unpadded `[0..1]` UVs (for effect passes sampling offscreen RTs).
    LayerQuadUnpadded,
    /// Local passthrough compose capture (`layer.vertex_buffer` with `world_mvp` sampling `scene_rt` into `ping_a`).
    LocalComposeCapture,
    /// Fullscreen clip-space NDC quad (`[-1..+1, -1..+1, 0]`).
    NdcQuad,
}

/// Compact post-compilation uniform layout retained after dropping `glsl_450` / `wgsl` source strings.
pub(super) struct CompactStageUniforms {
    pub(super) uniforms: Vec<ReflectedUniform>,
    pub(super) buffer_size: u32,
}

/// Shared pool of off-screen `Rgba8Unorm` render targets reused sequentially across layers and effects.
///
/// Because scene layers execute strictly sequentially (layer `i` finishes writing to `SceneOutput`
/// before layer `i + 1` starts), sharing `(ping_a, ping_b, fbos...)` across layers slashes RT VRAM/RAM
/// by 5×–8× on multi-effect scenes with zero aliasing. Sparse `(w, h, slot)` keys ensure allocating
/// named FBOs (`slot >= 2`) never eagerly allocates unused `ping_a`/`ping_b` (`slot 0`/`1`).
#[derive(Default)]
pub(super) struct RenderTargetPool {
    pub(super) slots: HashMap<(u32, u32, usize), Arc<GpuTexture>>,
}

impl RenderTargetPool {
    pub(super) fn get_or_alloc(&mut self, gpu: &GpuContext, w: u32, h: u32, slot: usize) -> Arc<GpuTexture> {
        let key = (w.max(1), h.max(1), slot);
        Arc::clone(self.slots.entry(key).or_insert_with(|| {
            Arc::new(GpuTexture::render_target(
                gpu,
                key.0,
                key.1,
                OFFSCREEN_FORMAT,
                &format!("rt-pool-{}x{}-{slot}", key.0, key.1),
            ))
        }))
    }
}

/// Collision-free shader source key (`64-bit FNV-1a` fast-reject + exact WGSL string).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct ShaderKey {
    pub(super) hash: u64,
    pub(super) wgsl: String,
}

impl ShaderKey {
    pub(crate) fn new(wgsl: &str) -> Self {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for b in wgsl.as_bytes() {
            h ^= u64::from(*b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        Self {
            hash: h,
            wgsl: wgsl.to_string(),
        }
    }

    pub(crate) fn wgsl(&self) -> &str {
        &self.wgsl
    }
}

/// Immutable key describing a `wgpu::BindGroupLayout` (optional binding-0 UBO + sampled textures).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct BindGroupLayoutKey {
    pub ubo_visibility: Option<wgpu::ShaderStages>,
    pub sampler_visibility: wgpu::ShaderStages,
    pub samplers: Vec<(u32, u32, bool)>,
}

/// Immutable key describing a `wgpu::PipelineLayout` as an ordered list of bind group layout keys.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct PipelineLayoutKey {
    pub layouts: Vec<BindGroupLayoutKey>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct StencilFaceKey {
    pub(super) compare: wgpu::CompareFunction,
    pub(super) fail_op: wgpu::StencilOperation,
    pub(super) depth_fail_op: wgpu::StencilOperation,
    pub(super) pass_op: wgpu::StencilOperation,
}

impl StencilFaceKey {
    pub(super) fn from_state(s: wgpu::StencilFaceState) -> Self {
        Self {
            compare: s.compare,
            fail_op: s.fail_op,
            depth_fail_op: s.depth_fail_op,
            pass_op: s.pass_op,
        }
    }
}

/// Immutable bit-exact key for `wgpu::DepthStencilState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct DepthStencilKey {
    pub(super) format: wgpu::TextureFormat,
    pub(super) depth_write_enabled: Option<bool>,
    pub(super) depth_compare: Option<wgpu::CompareFunction>,
    pub(super) stencil_front: StencilFaceKey,
    pub(super) stencil_back: StencilFaceKey,
    pub(super) stencil_read_mask: u32,
    pub(super) stencil_write_mask: u32,
    pub(super) bias_constant: i32,
    pub(super) bias_slope_scale_bits: u32,
    pub(super) bias_clamp_bits: u32,
}

impl DepthStencilKey {
    pub(crate) fn from_state(ds: &wgpu::DepthStencilState) -> Self {
        Self {
            format: ds.format,
            depth_write_enabled: ds.depth_write_enabled,
            depth_compare: ds.depth_compare,
            stencil_front: StencilFaceKey::from_state(ds.stencil.front),
            stencil_back: StencilFaceKey::from_state(ds.stencil.back),
            stencil_read_mask: ds.stencil.read_mask,
            stencil_write_mask: ds.stencil.write_mask,
            bias_constant: ds.bias.constant,
            bias_slope_scale_bits: ds.bias.slope_scale.to_bits(),
            bias_clamp_bits: ds.bias.clamp.to_bits(),
        }
    }
}

/// Immutable bit-exact key for a `wgpu::RenderPipeline`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct RenderPipelineKey {
    pub vs_shader: ShaderKey,
    pub fs_shader: ShaderKey,
    pub vs_entry: &'static str,
    pub fs_entry: &'static str,
    pub vertex_stride: u64,
    pub vertex_step_mode: wgpu::VertexStepMode,
    pub vertex_attrs: Vec<(wgpu::VertexFormat, u64, u32)>,
    pub layout_key: PipelineLayoutKey,
    pub target_format: wgpu::TextureFormat,
    pub blend: Option<wgpu::BlendState>,
    pub write_mask: wgpu::ColorWrites,
    pub cull_mode: Option<wgpu::Face>,
    pub front_face: wgpu::FrontFace,
    pub depth_stencil: Option<DepthStencilKey>,
}

/// Load-scoped in-process deduplication pool for `ShaderModule`, `BindGroupLayout`,
/// `PipelineLayout`, and `RenderPipeline` handles across scene layers, effects, and particles.
///
/// Guarantees `wgpu` validation compatibility by always returning the exact `Arc<BindGroupLayout>`
/// handles used to construct cached `PipelineLayout` / `RenderPipeline` objects.
#[derive(Default)]
pub(crate) struct PipelineCachePool {
    pub(super) shaders: HashMap<ShaderKey, Arc<wgpu::ShaderModule>>,
    pub(super) bgls: HashMap<BindGroupLayoutKey, Arc<wgpu::BindGroupLayout>>,
    pub(super) pls: HashMap<PipelineLayoutKey, Arc<wgpu::PipelineLayout>>,
    pub(super) pipelines: HashMap<RenderPipelineKey, Arc<wgpu::RenderPipeline>>,
}

impl PipelineCachePool {
    pub(crate) fn get_or_create_bind_group_layout(
        &mut self,
        device: &wgpu::Device,
        key: &BindGroupLayoutKey,
        label: &str,
    ) -> Arc<wgpu::BindGroupLayout> {
        if let Some(existing) = self.bgls.get(key) {
            return Arc::clone(existing);
        }
        let mut entries = Vec::with_capacity(
            usize::from(key.ubo_visibility.is_some()) + key.samplers.len() * 2,
        );
        if let Some(visibility) = key.ubo_visibility {
            entries.push(wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            });
        }
        let samp_vis = key.sampler_visibility;
        for &(tex_binding, samp_binding, is_cube) in &key.samplers {
            entries.push(wgpu::BindGroupLayoutEntry {
                binding: tex_binding,
                visibility: samp_vis,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: if is_cube {
                        wgpu::TextureViewDimension::Cube
                    } else {
                        wgpu::TextureViewDimension::D2
                    },
                    multisampled: false,
                },
                count: None,
            });
            entries.push(wgpu::BindGroupLayoutEntry {
                binding: samp_binding,
                visibility: samp_vis,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            });
        }
        let layout = Arc::new(device.create_bind_group_layout(
            &wgpu::BindGroupLayoutDescriptor {
                label: Some(label),
                entries: &entries,
            },
        ));
        self.bgls.insert(key.clone(), Arc::clone(&layout));
        layout
    }

    pub(crate) fn get_or_create_pipeline_layout(
        &mut self,
        device: &wgpu::Device,
        key: &PipelineLayoutKey,
        label: &str,
    ) -> Arc<wgpu::PipelineLayout> {
        if let Some(existing) = self.pls.get(key) {
            return Arc::clone(existing);
        }
        let bgl_arcs: Vec<Arc<wgpu::BindGroupLayout>> = key
            .layouts
            .iter()
            .enumerate()
            .map(|(i, bgl_key)| {
                self.get_or_create_bind_group_layout(device, bgl_key, &format!("{label}-bgl-{i}"))
            })
            .collect();
        let bgl_refs: Vec<Option<&wgpu::BindGroupLayout>> =
            bgl_arcs.iter().map(|b| Some(b.as_ref())).collect();
        let pl = Arc::new(device.create_pipeline_layout(
            &wgpu::PipelineLayoutDescriptor {
                label: Some(label),
                bind_group_layouts: &bgl_refs,
                immediate_size: 0,
            },
        ));
        self.pls.insert(key.clone(), Arc::clone(&pl));
        pl
    }

    pub(crate) fn get_shader_module(&self, key: &ShaderKey) -> Option<Arc<wgpu::ShaderModule>> {
        self.shaders.get(key).map(Arc::clone)
    }

    pub(crate) fn insert_shader_module(&mut self, key: ShaderKey, module: Arc<wgpu::ShaderModule>) {
        self.shaders.entry(key).or_insert(module);
    }

    pub(crate) fn get_or_create_shader_module(
        &mut self,
        device: &wgpu::Device,
        key: &ShaderKey,
        label: &str,
    ) -> Arc<wgpu::ShaderModule> {
        if let Some(existing) = self.shaders.get(key) {
            return Arc::clone(existing);
        }
        let module = Arc::new(device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some(label),
            source: wgpu::ShaderSource::Wgsl(key.wgsl().into()),
        }));
        self.shaders.insert(key.clone(), Arc::clone(&module));
        module
    }

    pub(crate) fn get_render_pipeline(
        &self,
        key: &RenderPipelineKey,
    ) -> Option<Arc<wgpu::RenderPipeline>> {
        self.pipelines.get(key).map(Arc::clone)
    }

    pub(crate) fn insert_render_pipeline(
        &mut self,
        key: RenderPipelineKey,
        pipeline: Arc<wgpu::RenderPipeline>,
    ) {
        self.pipelines.entry(key).or_insert(pipeline);
    }

    pub(crate) fn get_or_create_render_pipeline(
        &mut self,
        device: &wgpu::Device,
        key: RenderPipelineKey,
        label: &str,
        depth_stencil: Option<wgpu::DepthStencilState>,
    ) -> Arc<wgpu::RenderPipeline> {
        if let Some(existing) = self.pipelines.get(&key) {
            return Arc::clone(existing);
        }
        let vs_module = self.get_or_create_shader_module(
            device,
            &key.vs_shader,
            &format!("vs-{label}"),
        );
        let fs_module = if key.vs_shader == key.fs_shader {
            Arc::clone(&vs_module)
        } else {
            self.get_or_create_shader_module(device, &key.fs_shader, &format!("fs-{label}"))
        };
        let pl = self.get_or_create_pipeline_layout(device, &key.layout_key, &format!("pl-{label}"));
        let attrs: Vec<wgpu::VertexAttribute> = key
            .vertex_attrs
            .iter()
            .map(|&(format, offset, shader_location)| wgpu::VertexAttribute {
                format,
                offset,
                shader_location,
            })
            .collect();
        let vert_layout = wgpu::VertexBufferLayout {
            array_stride: key.vertex_stride,
            step_mode: key.vertex_step_mode,
            attributes: &attrs,
        };
        let pipeline = Arc::new(device.create_render_pipeline(
            &wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(pl.as_ref()),
                vertex: wgpu::VertexState {
                    module: vs_module.as_ref(),
                    entry_point: Some(key.vs_entry),
                    buffers: &[Some(vert_layout)],
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: fs_module.as_ref(),
                    entry_point: Some(key.fs_entry),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: key.target_format,
                        blend: key.blend,
                        write_mask: key.write_mask,
                    })],
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                }),
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    strip_index_format: None,
                    front_face: key.front_face,
                    cull_mode: key.cull_mode,
                    unclipped_depth: false,
                    polygon_mode: wgpu::PolygonMode::Fill,
                    conservative: false,
                },
                depth_stencil,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            },
        ));
        self.pipelines.insert(key, Arc::clone(&pipeline));
        pipeline
    }
}


/// Internal texture key for the finished image of another layer.
pub(super) const COMPOSITE_KEY_PREFIX: &str = "_rt_we_composite_";

/// Hidden copy of a layer whose finished image other layers sample.
pub(super) struct CompositeSource {
    /// Texture key the image is published under.
    pub(super) key: String,
    /// Name of the copied layer.
    pub(super) layer_name: String,
}

/// Layer ID in `_rt_imageLayerComposite_<id>_a` when it names a layer other than `own_id`.
pub(super) fn foreign_composite_id(texture: &str, own_id: Option<u64>) -> Option<u64> {
    let id = texture
        .strip_prefix("_rt_imageLayerComposite_")?
        .split('_')
        .next()?
        .parse()
        .ok()?;
    (Some(id) != own_id).then_some(id)
}

/// Effects can sample the finished image of another layer (`_rt_imageLayerComposite_<id>_a`), often
/// a hidden one: X-ray reveals, outfit and version switches. This inserts a hidden copy of every
/// such layer right before its first user and points the texture slots at it. The copies have no
/// name, which keeps them out of the layer list scripts see. Returns them by object index.
pub(super) fn insert_composite_sources(
    doc: &mut SceneDocument,
    user_props: &BTreeMap<String, Value>,
) -> HashMap<usize, CompositeSource> {
    struct Inserter<'a> {
        originals: &'a [SceneObject],
        user_props: &'a BTreeMap<String, Value>,
        out: Vec<SceneObject>,
        sources: HashMap<usize, CompositeSource>,
        /// `false` while a layer is being prepared, to break reference cycles.
        ready: HashMap<u64, bool>,
        next_id: u64,
    }

    impl Inserter<'_> {
        fn is_active(&self, visible: Option<&DynamicValue>) -> bool {
            visible.is_none_or(|v| {
                v.has_script() || dynamic_to_bool(v, self.user_props).unwrap_or(true)
            })
        }

        /// Prepares every layer `obj` samples and rewrites its texture slots.
        fn link(&mut self, obj: &mut SceneObject, own_id: Option<u64>) {
            for effect in &mut obj.effects {
                if !self.is_active(effect.visible.as_ref()) {
                    continue;
                }
                for texture in effect.passes.iter_mut().flat_map(|p| p.textures.iter_mut()) {
                    if let Some(name) = texture
                        && let Some(id) = foreign_composite_id(name, own_id)
                        && self.insert(id)
                    {
                        *name = format!("{COMPOSITE_KEY_PREFIX}{id}");
                    }
                }
            }
        }

        fn insert(&mut self, id: u64) -> bool {
            if let Some(ready) = self.ready.get(&id) {
                return *ready;
            }
            let Some(original) = self.originals.iter().find(|o| o.id == Some(id)) else {
                return false;
            };
            if original.image.is_none() {
                return false;
            }
            self.ready.insert(id, false);
            let mut copy = original.clone();
            self.link(&mut copy, Some(id));
            let key = format!("{COMPOSITE_KEY_PREFIX}{id}");
            copy.id = Some(self.next_id);
            self.next_id += 1;
            let layer_name = std::mem::take(&mut copy.name);
            copy.visible = None;
            self.sources
                .insert(self.out.len(), CompositeSource { key, layer_name });
            self.out.push(copy);
            self.ready.insert(id, true);
            true
        }
    }

    // Scripts can show layers that start hidden.
    let any_can_show = scene_has_dynamic_layer_scripts(doc);
    let objects = &mut doc.objects;
    let uses_composites = objects.iter().any(|o| {
        o.effects.iter().flat_map(|e| &e.passes).any(|p| {
            p.textures
                .iter()
                .flatten()
                .any(|t| foreign_composite_id(t, o.id).is_some())
        })
    });
    if !uses_composites {
        return HashMap::new();
    }

    let originals = std::mem::take(objects);
    let mut inserter = Inserter {
        originals: &originals,
        user_props,
        out: Vec::with_capacity(originals.len() + 4),
        sources: HashMap::new(),
        ready: HashMap::new(),
        next_id: originals.iter().filter_map(|o| o.id).max().unwrap_or(0) + 1,
    };
    for original in &originals {
        let mut obj = original.clone();
        if any_can_show || obj_can_become_visible(&obj) || inserter.is_active(obj.visible.as_ref())
        {
            let own_id = obj.id;
            inserter.link(&mut obj, own_id);
        }
        inserter.out.push(obj);
    }
    let Inserter { out, sources, .. } = inserter;
    *objects = out;
    sources
}

pub(super) fn resolve_rt_ref(
    name: &str,
    prev_or_next_rt: &LazyRtRef,
    gpu: &GpuContext,
    rt_pool: &mut RenderTargetPool,
    rt_size: (u32, u32),
    scene_rt: Option<&Arc<GpuTexture>>,
    fbo_map: &HashMap<String, Arc<GpuTexture>>,
) -> Option<Arc<GpuTexture>> {
    if name.eq_ignore_ascii_case("previous") || name.starts_with("_rt_imageLayerComposite") {
        return Some(prev_or_next_rt.resolve(gpu, rt_pool, rt_size));
    }
    if name == "_rt_FullFrameBuffer" || name == "_rt_MipMappedFrameBuffer" {
        return scene_rt
            .map(Arc::clone)
            .or_else(|| Some(prev_or_next_rt.resolve(gpu, rt_pool, rt_size)));
    }
    fbo_map.get(name).map(Arc::clone)
}

/// Pre-decodes and uploads all static `.tex` files referenced by visible scene layers and
/// effects in parallel across CPU cores (`std::thread::scope`), eliminating single-threaded
/// LZ4/PNG/JPEG/downscale stalls when switching wallpapers.
#[allow(clippy::too_many_arguments)]
pub(super) fn preload_scene_textures_parallel(
    gpu: &GpuContext,
    assets: &SceneAssetSource,
    doc: &SceneDocument,
    obj_by_id: &HashMap<u64, &SceneObject>,
    user_props: &BTreeMap<String, Value>,
    has_dynamic_layer_scripts: bool,
    max_uncompressed_dim: Option<u32>,
    tex_cache: &mut HashMap<String, Arc<GpuTexture>>,
    stats: &mut LoadStats,
) {
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut refs: Vec<String> = Vec::new();
    let mut push_ref = |r: &str| {
        if !r.is_empty() && !r.starts_with("_rt_") && seen.insert(r.to_string()) {
            refs.push(r.to_string());
        }
    };

    for obj in &doc.objects {
        let vis = has_dynamic_layer_scripts
            || obj_can_become_visible(obj)
            || (obj
                .visible
                .as_ref()
                .and_then(|d| dynamic_to_bool(d, user_props))
                .unwrap_or(true)
                && is_ancestor_visible(obj.parent, obj_by_id, user_props));
        if !vis {
            continue;
        }
        if let Some(model_path) = obj
            .image
            .as_deref()
            .or(obj.model.as_deref())
            .or(obj.sprite.as_deref())
            && let Some(model_txt) = assets.read_text(model_path)
            && let Ok(model_def) = ModelDefinition::parse_str(&model_txt)
            && let Some(mat_path) = model_def.material.as_deref()
            && let Some(mat_txt) = assets.read_text(mat_path)
            && let Ok(mat_def) = MaterialDefinition::parse_str(&mat_txt)
        {
            for pass in &mat_def.passes {
                for t in pass.textures.iter().flatten() {
                    push_ref(t);
                }
            }
        }
        for eff in &obj.effects {
            let eff_vis = eff
                .visible
                .as_ref()
                .and_then(|d| dynamic_to_bool(d, user_props))
                .unwrap_or(true);
            if !eff_vis {
                continue;
            }
            for pass in &eff.passes {
                for t in pass.textures.iter().flatten() {
                    push_ref(t);
                }
            }
        }
    }

    if refs.len() < 2 {
        return;
    }

    // Resolve texture refs without reading their payloads, deduplicating by canonical resolved
    // asset path so differently spelled refs to the same file (e.g. with/without `.tex`) are
    // decoded and uploaded to VRAM only once. Workers read one texture at a time so the whole
    // scene's compressed texture set never sits in RAM at once during load.
    let mut job_idx_by_resolved: HashMap<String, usize> = HashMap::new();
    let mut jobs: Vec<(Vec<String>, String, String)> = Vec::new();
    for tex_ref in refs {
        let Some(resolved) = assets.resolve_texture_path(&tex_ref) else {
            continue;
        };
        let canonical = crate::texture::normalize_texture_cache_key(&resolved);
        if let Some(&existing_idx) = job_idx_by_resolved.get(&canonical) {
            jobs[existing_idx].0.push(tex_ref);
        } else {
            let idx = jobs.len();
            job_idx_by_resolved.insert(canonical.clone(), idx);
            jobs.push((vec![tex_ref], canonical, resolved));
        }
    }
    if jobs.len() < 2 {
        return;
    }

    let worker_count = std::thread::available_parallelism()
        .map(std::num::NonZeroUsize::get)
        .unwrap_or(4)
        .min(8)
        .min(jobs.len());
    type PreloadedTex = (Vec<String>, String, Arc<GpuTexture>);
    let next_idx = std::sync::atomic::AtomicUsize::new(0);
    let results: std::sync::Mutex<Vec<PreloadedTex>> =
        std::sync::Mutex::new(Vec::with_capacity(jobs.len()));

    std::thread::scope(|scope| {
        for _ in 0..worker_count {
            scope.spawn(|| {
                loop {
                    let i = next_idx.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if i >= jobs.len() {
                        break;
                    }
                    let (ref aliases, ref canonical, ref resolved) = jobs[i];
                    // Drop the raw bytes as soon as the texture is parsed so only the decoded
                    // mip payloads of in-flight jobs stay resident.
                    let tf = {
                        let Some(bytes) = assets.read_bytes(resolved) else {
                            continue;
                        };
                        let Ok(tf) = TexFile::from_bytes(&bytes) else {
                            continue;
                        };
                        tf
                    };
                    // Leave embedded MP4 video streams (COM STA Media Foundation) and
                    // spritesheets for the main layer loader.
                    if tf.video_mp4_bytes().is_some()
                        || tf.images.len() > 1
                        || tf.spritesheet.is_some()
                    {
                        continue;
                    }
                    if let Ok(gpu_tex) =
                        GpuTexture::from_tex_file_capped(gpu, &tf, resolved, max_uncompressed_dim)
                        && let Ok(mut guard) = results.lock()
                    {
                        guard.push((aliases.clone(), canonical.clone(), Arc::new(gpu_tex)));
                    }
                }
            });
        }
    });

    if let Ok(decoded) = results.into_inner() {
        for (aliases, canonical, arc) in decoded {
            if arc.is_bc_compressed {
                stats.bc_textures += 1;
            } else {
                stats.uncompressed_textures += 1;
            }
            tex_cache.insert(canonical, Arc::clone(&arc));
            for tex_ref in aliases {
                tex_cache.insert(tex_ref, Arc::clone(&arc));
            }
        }
    }
}

pub(super) fn try_load_or_cache_texture(
    gpu: &GpuContext,
    assets: &SceneAssetSource,
    tex_ref: &str,
    tex_cache: &mut HashMap<String, Arc<GpuTexture>>,
    max_uncompressed_dim: Option<u32>,
    stats: &mut LoadStats,
) -> Option<Arc<GpuTexture>> {
    if let Some(cached) = tex_cache.get(tex_ref) {
        return Some(Arc::clone(cached));
    }
    let (resolved_path, bytes) = assets.read_texture_bytes(tex_ref)?;
    let canonical_key = crate::texture::normalize_texture_cache_key(&resolved_path);
    if let Some(cached) = tex_cache.get(&canonical_key) {
        let arc = Arc::clone(cached);
        tex_cache.insert(tex_ref.to_string(), Arc::clone(&arc));
        return Some(arc);
    }
    let tf = match TexFile::from_bytes(&bytes) {
        Ok(tf) => tf,
        Err(err) => {
            tracing::warn!(texture = %tex_ref, error = %err, "failed to parse texture");
            return None;
        }
    };
    if let Some(mp4_bytes) = tf.video_mp4_bytes() {
        match VideoTexturePlayer::from_mp4_bytes(
            gpu,
            mp4_bytes,
            tf.header.flags_raw,
            &resolved_path,
            stats.max_video_tex_dim.or(max_uncompressed_dim),
        ) {
            Ok((player, gpu_tex)) => {
                stats.uncompressed_textures += 1;
                let arc = Arc::new(gpu_tex);
                tex_cache.insert(canonical_key, Arc::clone(&arc));
                tex_cache.insert(tex_ref.to_string(), Arc::clone(&arc));
                stats.video_textures.push((Arc::clone(&arc), player));
                return Some(arc);
            }
            Err(err) => {
                #[cfg(not(windows))]
                {
                    stats.unsupported_video_texture = Some(format!("{tex_ref}: {err}"));
                }
                tracing::warn!(
                    texture = %tex_ref,
                    error = %err,
                    "failed to decode embedded MP4 .tex video stream"
                );
                return None;
            }
        }
    }
    match GpuTexture::from_tex_file_capped(gpu, &tf, &resolved_path, max_uncompressed_dim) {
        Ok(gpu_tex) => {
            if gpu_tex.is_bc_compressed {
                stats.bc_textures += 1;
            } else {
                stats.uncompressed_textures += 1;
            }
            let arc = Arc::new(gpu_tex);
            tex_cache.insert(canonical_key, Arc::clone(&arc));
            tex_cache.insert(tex_ref.to_string(), Arc::clone(&arc));
            Some(arc)
        }
        Err(err) => {
            tracing::warn!(texture = %tex_ref, error = %err, "failed to upload texture");
            None
        }
    }
}

pub(super) fn load_or_cache_texture(
    gpu: &GpuContext,
    assets: &SceneAssetSource,
    tex_ref: &str,
    tex_cache: &mut HashMap<String, Arc<GpuTexture>>,
    fallback_white: &Arc<GpuTexture>,
    max_uncompressed_dim: Option<u32>,
    stats: &mut LoadStats,
) -> Arc<GpuTexture> {
    try_load_or_cache_texture(gpu, assets, tex_ref, tex_cache, max_uncompressed_dim, stats)
        .unwrap_or_else(|| Arc::clone(fallback_white))
}

/// Checks whether a WE vertex shader's `main()` body actually transforms vertices by
/// `g_ModelViewProjectionMatrix` / `M_MVP` (vs writing `gl_Position = vec4(a_Position, 1.0)`
/// directly in clip space).
pub(super) fn vert_uses_mvp_in_main(vert_src: &str) -> bool {
    let Some(main_idx) = vert_src.find("void main") else {
        return true;
    };
    let body = &vert_src[main_idx..];
    body.contains("g_ModelViewProjectionMatrix") || body.contains("M_MVP")
}

pub(super) fn is_compose_object(obj: &SceneObject) -> bool {
    obj.image.as_deref().is_some_and(|p| {
        let low = p.to_ascii_lowercase();
        low.contains("composelayer")
            || low.contains("fullscreenlayer")
            || low.contains("projectlayer")
    })
}

/// Returns `true` for composition layers that cover the full framebuffer (`fullscreenlayer`,
/// `projectlayer`, or a `composelayer` matching scene ortho dimensions), and `false` for
/// small local `composelayer` widgets (e.g. a `240×75` audio bar) that do not need a full-screen RT.
pub(super) fn is_fullscreen_compose_object(obj: &SceneObject, ortho_w: u32, ortho_h: u32) -> bool {
    if !is_compose_object(obj) {
        return false;
    }
    if obj.fullscreen == Some(true) {
        return true;
    }
    let low = obj.image.as_deref().unwrap_or("").to_ascii_lowercase();
    if low.contains("fullscreenlayer") || low.contains("projectlayer") {
        return true;
    }
    // A plain `composelayer` (without `fullscreen: true` or `config.passthrough: true`, or with
    // `copybackground: false`) is a transparent overlay widget (e.g. a full-width audio visualizer
    // like `bar1U`/`bar1D` outputting `alpha = 0` outside the bars), NOT a framebuffer-replacing
    // post-process layer!
    let is_passthrough = obj.copybackground != Some(false)
        && obj
            .config
            .as_ref()
            .and_then(|c| c.get("passthrough"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
    if !is_passthrough {
        return false;
    }
    if let Some([w, h]) = obj.size.as_deref().and_then(parse_vec2_str) {
        let empty_props = BTreeMap::new();
        let [sx, sy, _] = obj
            .scale
            .as_ref()
            .and_then(|d| dynamic_to_vec3(d, &empty_props))
            .unwrap_or([1.0, 1.0, 1.0]);
        let eff_w = w * sx.abs();
        let eff_h = h * sy.abs();
        return eff_w >= ortho_w as f32 * 0.9 && eff_h >= ortho_h as f32 * 0.9;
    }
    true
}

pub(super) fn cap_rt_dimensions_to(w: u32, h: u32, max_dim: u32) -> (u32, u32) {
    let w = w.max(1);
    let h = h.max(1);
    let cap = max_dim.clamp(64, MAX_RT_DIM);
    let max_side = w.max(h);
    if max_side <= cap {
        return (w, h);
    }
    let scale = cap as f32 / max_side as f32;
    (
        ((w as f32 * scale).round() as u32).max(1),
        ((h as f32 * scale).round() as u32).max(1),
    )
}

pub(super) struct UniformEvalContext<'a> {
    pub(super) mvp: Mat4,
    pub(super) effect_mvp: Mat4,
    pub(super) model: Mat4,
    pub(super) normal_mat3: [f32; 12],
    pub(super) vp: Mat4,
    pub(super) eye_position: [f32; 3],
    pub(super) view_right: [f32; 3],
    pub(super) view_up: [f32; 3],
    pub(super) view_forward: [f32; 3],
    pub(super) color: [f32; 3],
    pub(super) brightness: f32,
    pub(super) alpha: f32,
    pub(super) time_sec: f32,
    pub(super) frametime: f32,
    pub(super) viewport: [f32; 2],
    pub(super) texel_viewport: [f32; 2],
    pub(super) pointer: [f32; 2],
    pub(super) pointer_last: [f32; 2],
    pub(super) pointer_state: [f32; 4],
    /// Normalized camera parallax position, `(0.5, 0.5)` while the camera is centered.
    pub(super) parallax_position: [f32; 2],
    pub(super) effect_tex_proj: Mat4,
    pub(super) effect_tex_proj_inv: Mat4,
    pub(super) textures: &'a [Arc<GpuTexture>],
    pub(super) constants: &'a BTreeMap<String, Value>,
    pub(super) scripted_constants: &'a [(&'a str, f32)],
    pub(super) animated_constants: &'a [(&'a str, [f32; 4])],
    pub(super) ambient_color: [f32; 3],
    pub(super) skylight_color: [f32; 3],
    pub(super) fog_distance_color: [f32; 3],
    pub(super) fog_distance_params: [f32; 4],
    pub(super) tex0_translation: [f32; 2],
    pub(super) tex0_rotation: [f32; 4],
    pub(super) lights: &'a [SceneLight],
    pub(super) shadow_matrices: [Mat4; 4],
    pub(super) shadow_atlas_info: [f32; 4],
    pub(super) ssao_texel: [f32; 4],
    pub(super) bones_std140: Option<&'a [u8]>,
    pub(super) bone_alphas: Option<&'a [f32]>,
    pub(super) blend_weights: &'a [f32],
    pub(super) audio: &'a AudioSpectrumSnapshot,
}

pub(super) fn inverse_or_identity(m: &Mat4) -> Mat4 {
    m.invert().unwrap_or(Mat4::identity())
}

pub(super) fn pack_uniform_buffer_into(
    uniforms: &[ReflectedUniform],
    total_size: u32,
    ctx: &UniformEvalContext<'_>,
    buf: &mut Vec<u8>,
) {
    let buf_len = (total_size as usize).max(16);
    buf.clear();
    buf.resize(buf_len, 0);

    for u in uniforms {
        let off = u.offset as usize;
        if off >= buf.len() {
            continue;
        }
        match u.name.as_str() {
            "g_ModelViewProjectionMatrix" => write_bytes(buf, off, ctx.mvp.as_bytes()),
            "g_EffectModelViewProjectionMatrix" => write_bytes(buf, off, ctx.effect_mvp.as_bytes()),
            "g_EffectTextureProjectionMatrix" => {
                write_bytes(buf, off, ctx.effect_tex_proj.as_bytes())
            }
            "g_EffectTextureProjectionMatrixInverse" => {
                write_bytes(buf, off, ctx.effect_tex_proj_inv.as_bytes())
            }
            // Effects map the pointer into layer space with these, also while drawing offscreen, so
            // they always refer to the layer's placement in the scene and not to the pass target.
            "g_ModelViewProjectionMatrixInverse" | "g_EffectModelViewProjectionMatrixInverse" => {
                write_bytes(buf, off, inverse_or_identity(&ctx.effect_mvp).as_bytes());
            }
            "g_ModelMatrixInverse" => {
                write_bytes(buf, off, inverse_or_identity(&ctx.model).as_bytes());
            }
            "g_LayerModelMatrix" | "g_EffectModelMatrix" => {
                write_bytes(buf, off, ctx.model.as_bytes());
            }
            "g_ModelMatrix" | "g_AltModelMatrix" => write_bytes(buf, off, ctx.model.as_bytes()),
            "g_NormalModelMatrix" | "g_AltNormalModelMatrix" => {
                write_f32s(buf, off, &ctx.normal_mat3)
            }
            "g_ViewProjectionMatrix" | "g_AltViewProjectionMatrix" => {
                write_bytes(buf, off, ctx.vp.as_bytes())
            }
            "g_ShadowMatrix" => write_bytes(buf, off, ctx.shadow_matrices[0].as_bytes()),
            "g_ShadowMatrices" => {
                let slots = (u.size as usize / 64).min(4);
                for (i, mat) in ctx.shadow_matrices.iter().enumerate().take(slots) {
                    write_bytes(buf, off + i * 64, mat.as_bytes());
                }
            }
            "g_ShadowAtlasInfo" => write_f32s(buf, off, &ctx.shadow_atlas_info),
            "g_TextureSSAOTexel" => write_f32s(buf, off, &ctx.ssao_texel),
            "g_BlendMap" => {
                let cap = (u.size as usize / 4).min(ctx.blend_weights.len());
                if cap > 0 {
                    write_f32s(buf, off, &ctx.blend_weights[..cap]);
                }
            }
            "g_EyePosition" => write_f32s(buf, off, &ctx.eye_position),
            "g_ViewRight" | "g_OrientationRight" => write_f32s(buf, off, &ctx.view_right),
            "g_ViewUp" | "g_OrientationUp" => write_f32s(buf, off, &ctx.view_up),
            "g_ViewForward" | "g_OrientationForward" => write_f32s(buf, off, &ctx.view_forward),
            "g_LightAmbientColor" => write_f32s(buf, off, &ctx.ambient_color),
            "g_LightSkylightColor" => write_f32s(buf, off, &ctx.skylight_color),
            "g_FogDistanceColor" => write_f32s(buf, off, &ctx.fog_distance_color),
            "g_FogDistanceParams" => write_f32s(buf, off, &ctx.fog_distance_params),
            "g_LightsPosition" => {
                // `vec3 g_LightsPosition[4]` in std140 uses a 16-byte stride per element.
                let slots = (u.size as usize / 16).min(4);
                for i in 0..slots {
                    let pos = ctx.lights.get(i).map_or([0.0, 0.0, 1000.0], |l| l.position);
                    write_f32s(buf, off + i * 16, &pos);
                }
            }
            "g_LightsColorRadius" => {
                let slots = (u.size as usize / 16).min(4);
                for i in 0..slots {
                    let val = ctx.lights.get(i).map_or([0.0, 0.0, 0.0, 1.0], |l| {
                        [
                            l.color[0] * l.intensity,
                            l.color[1] * l.intensity,
                            l.color[2] * l.intensity,
                            l.radius.max(0.01),
                        ]
                    });
                    write_f32s(buf, off + i * 16, &val);
                }
            }
            "g_LightsColorPremultiplied" => {
                let premul = |idx: usize| -> [f32; 3] {
                    ctx.lights.get(idx).map_or([0.0, 0.0, 0.0], |l| {
                        let scale = l.intensity * l.radius * l.radius;
                        [l.color[0] * scale, l.color[1] * scale, l.color[2] * scale]
                    })
                };
                if u.size as usize >= 64 {
                    for i in 0..4 {
                        let c = premul(i);
                        let rad = ctx.lights.get(i).map_or(1.0, |l| l.radius);
                        write_f32s(buf, off + i * 16, &[c[0], c[1], c[2], rad]);
                    }
                } else {
                    // WE `genericimage2.frag` packs 4 RGB lights into `vec4[3]` with light 3 in `.w`.
                    let l0 = premul(0);
                    let l1 = premul(1);
                    let l2 = premul(2);
                    let l3 = premul(3);
                    write_f32s(buf, off, &[l0[0], l0[1], l0[2], l3[0]]);
                    write_f32s(buf, off + 16, &[l1[0], l1[1], l1[2], l3[1]]);
                    write_f32s(buf, off + 32, &[l2[0], l2[1], l2[2], l3[2]]);
                }
            }
            "g_Bones" => {
                if let Some(bones) = ctx.bones_std140 {
                    let len = bones.len().min(u.size as usize);
                    write_bytes(buf, off, &bones[..len]);
                }
            }
            "g_BonesAlpha" => {
                // Per-bone skinning alpha (`std140` `float[]` stride = 16 bytes), defaulting to 1.0.
                let count = (u.size as usize) / 16;
                for i in 0..count {
                    let a = ctx
                        .bone_alphas
                        .and_then(|arr| arr.get(i).copied())
                        .unwrap_or(1.0);
                    write_f32s(buf, off + i * 16, &[a]);
                }
            }
            "g_AudioSpectrum16Left" => {
                let (l, _) = ctx.audio.downsample_16();
                write_std140_float_array(buf, off, u.size as usize, &l);
            }
            "g_AudioSpectrum16Right" => {
                let (_, r) = ctx.audio.downsample_16();
                write_std140_float_array(buf, off, u.size as usize, &r);
            }
            "g_AudioSpectrum32Left" => {
                let (l, _) = ctx.audio.downsample_32();
                write_std140_float_array(buf, off, u.size as usize, &l);
            }
            "g_AudioSpectrum32Right" => {
                let (_, r) = ctx.audio.downsample_32();
                write_std140_float_array(buf, off, u.size as usize, &r);
            }
            "g_AudioSpectrum64Left" => {
                write_std140_float_array(buf, off, u.size as usize, &ctx.audio.left_64);
            }
            "g_AudioSpectrum64Right" => {
                write_std140_float_array(buf, off, u.size as usize, &ctx.audio.right_64);
            }
            "g_Texture0Rotation" => write_f32s(buf, off, &ctx.tex0_rotation),
            "g_Texture0Translation" => write_f32s(buf, off, &ctx.tex0_translation),
            "g_Color4" => write_f32s(
                buf,
                off,
                &[
                    ctx.color[0] * ctx.brightness,
                    ctx.color[1] * ctx.brightness,
                    ctx.color[2] * ctx.brightness,
                    ctx.alpha,
                ],
            ),
            "g_Color" | "g_Color3" => write_f32s(
                buf,
                off,
                &[
                    ctx.color[0] * ctx.brightness,
                    ctx.color[1] * ctx.brightness,
                    ctx.color[2] * ctx.brightness,
                ],
            ),
            "g_Brightness" => write_f32s(buf, off, &[ctx.brightness]),
            "g_UserAlpha" | "g_Alpha" => write_f32s(buf, off, &[ctx.alpha]),
            "g_Time" => write_f32s(buf, off, &[ctx.time_sec]),
            "g_Daytime" => write_f32s(buf, off, &[0.5]),
            "g_Frametime" => write_f32s(buf, off, &[ctx.frametime]),
            "g_Screen" => write_f32s(
                buf,
                off,
                &[
                    ctx.viewport[0],
                    ctx.viewport[1],
                    ctx.viewport[0] / ctx.viewport[1].max(1.0),
                ],
            ),
            "g_TexelSize" => write_f32s(
                buf,
                off,
                &[
                    1.0 / ctx.texel_viewport[0].max(1.0),
                    1.0 / ctx.texel_viewport[1].max(1.0),
                ],
            ),
            "g_TexelSizeHalf" => write_f32s(
                buf,
                off,
                &[
                    0.5 / ctx.texel_viewport[0].max(1.0),
                    0.5 / ctx.texel_viewport[1].max(1.0),
                ],
            ),
            "g_TextureReductionScale" => write_f32s(buf, off, &[1.0]),
            "g_ParallaxPosition" => write_f32s(buf, off, &ctx.parallax_position),
            "g_PointerPosition" => write_f32s(buf, off, &ctx.pointer),
            "g_PointerPositionLast" => write_f32s(buf, off, &ctx.pointer_last),
            "g_PointerState" => write_f32s(buf, off, &ctx.pointer_state),
            name if name.starts_with("g_Texture") && name.ends_with("Resolution") => {
                let slot = name
                    .trim_start_matches("g_Texture")
                    .trim_end_matches("Resolution")
                    .parse::<usize>()
                    .unwrap_or(0);
                if let Some(tex) = ctx.textures.get(slot) {
                    write_f32s(buf, off, &tex.we_resolution_vec4());
                } else {
                    write_f32s(buf, off, &[1.0, 1.0, 1.0, 1.0]);
                }
            }
            name if name.starts_with("g_Texture") && name.ends_with("Texel") => {
                let slot = name
                    .trim_start_matches("g_Texture")
                    .trim_end_matches("Texel")
                    .parse::<usize>()
                    .unwrap_or(0);
                if let Some(tex) = ctx.textures.get(slot) {
                    write_f32s(buf, off, &tex.we_texel_vec4());
                } else {
                    write_f32s(buf, off, &[1.0, 1.0, 1.0, 1.0]);
                }
            }
            other => {
                // Priority:
                // 0. Live SceneScript-driven `constantshadervalues.*.script` overrides
                // 1. `constantshadervalues` by inline `"material"` key (e.g. `"raylength"` -> `g_Length`)
                // 2. `constantshadervalues` by exact uniform name or stripped `u_`/`g_` suffix
                // 3. Inline shader `// {"default": ...}` metadata value!
                if !ctx.scripted_constants.is_empty() {
                    let stripped = other
                        .strip_prefix("u_")
                        .or_else(|| other.strip_prefix("g_"));
                    let hit = ctx.scripted_constants.iter().find_map(|&(k, val)| {
                        let matches_mk = u.material_key.as_deref() == Some(k);
                        let matches_name = k == other
                            || stripped.is_some_and(|s| s == k || s.eq_ignore_ascii_case(k));
                        (matches_mk || matches_name).then_some(val)
                    });
                    if let Some(f32_v) = hit {
                        let count = match u.glsl_type.as_str() {
                            "vec2" => 2,
                            "vec3" => 3,
                            "vec4" => 4,
                            _ => 1,
                        };
                        let arr = [f32_v; 4];
                        write_f32s(buf, off, &arr[..count]);
                        continue;
                    }
                }
                if !ctx.animated_constants.is_empty() {
                    let stripped = other
                        .strip_prefix("u_")
                        .or_else(|| other.strip_prefix("g_"));
                    let hit = ctx.animated_constants.iter().find_map(|&(k, val)| {
                        let matches_mk = u.material_key.as_deref() == Some(k);
                        let matches_name = k == other
                            || stripped.is_some_and(|s| s == k || s.eq_ignore_ascii_case(k));
                        (matches_mk || matches_name).then_some(val)
                    });
                    if let Some(arr) = hit {
                        let count = match u.glsl_type.as_str() {
                            "vec2" => 2,
                            "vec3" => 3,
                            "vec4" => 4,
                            _ => 1,
                        };
                        write_f32s(buf, off, &arr[..count]);
                        continue;
                    }
                }
                let val = u
                    .material_key
                    .as_deref()
                    .and_then(|mk| ctx.constants.get(mk))
                    .or_else(|| ctx.constants.get(other))
                    .or_else(|| {
                        other
                            .strip_prefix("u_")
                            .or_else(|| other.strip_prefix("g_"))
                            .and_then(|s| ctx.constants.get(s))
                    })
                    .or_else(|| {
                        other
                            .strip_prefix("u_")
                            .or_else(|| other.strip_prefix("g_"))
                            .map(str::to_ascii_lowercase)
                            .and_then(|low| ctx.constants.get(&low))
                    })
                    .or(u.default_value.as_ref());
                if let Some(v) = val {
                    write_json_uniform(buf, off, &u.glsl_type, v);
                }
            }
        }
    }
}

pub(super) fn write_bytes(dst: &mut [u8], offset: usize, src: &[u8]) {
    let end = (offset + src.len()).min(dst.len());
    if end > offset {
        dst[offset..end].copy_from_slice(&src[..end - offset]);
    }
}

pub(super) fn write_f32s(dst: &mut [u8], offset: usize, vals: &[f32]) {
    for (i, v) in vals.iter().enumerate() {
        write_bytes(dst, offset + i * 4, &v.to_le_bytes());
    }
}

/// Writes a GLSL `std140` `float[N]` array where each scalar element has a 16-byte stride.
pub(super) fn write_std140_float_array(dst: &mut [u8], offset: usize, max_bytes: usize, vals: &[f32]) {
    let slots = (max_bytes / 16).min(vals.len());
    for (i, &v) in vals.iter().take(slots).enumerate() {
        write_bytes(dst, offset + i * 16, &v.to_le_bytes());
    }
}

pub(super) fn write_json_uniform(dst: &mut [u8], offset: usize, glsl_type: &str, val: &Value) {
    match val {
        Value::Number(n) => {
            if let Some(f) = n.as_f64() {
                let f32_v = f as f32;
                let count = match glsl_type {
                    "vec2" => 2,
                    "vec3" => 3,
                    "vec4" => 4,
                    _ => 1,
                };
                write_f32s(dst, offset, &vec![f32_v; count]);
            }
        }
        Value::Bool(b) => {
            write_f32s(dst, offset, &[if *b { 1.0 } else { 0.0 }]);
        }
        Value::String(s) => {
            let nums: Vec<f32> = s
                .split(|c: char| c.is_whitespace() || c == ',')
                .filter(|p| !p.is_empty())
                .filter_map(|p| p.parse::<f32>().ok())
                .collect();
            if !nums.is_empty() {
                let cap = match glsl_type {
                    "float" => 1,
                    "vec2" => 2,
                    "vec3" => 3,
                    "vec4" => 4,
                    _ => nums.len(),
                };
                write_f32s(dst, offset, &nums[..nums.len().min(cap)]);
            }
        }
        _ => {}
    }
}

pub(super) fn create_stage_bindings(
    device: &wgpu::Device,
    shader: &TranslatedShader,
    visibility: wgpu::ShaderStages,
    layer_textures: &[Arc<GpuTexture>],
    fallback_white: &Arc<GpuTexture>,
    pipeline_cache: &mut PipelineCachePool,
) -> (
    BindGroupLayoutKey,
    Arc<wgpu::BindGroupLayout>,
    Option<wgpu::Buffer>,
    wgpu::BindGroup,
) {
    let has_ubo = !shader.uniforms.is_empty();
    let ubo = if has_ubo {
        let size = u64::from(shader.uniform_buffer_size.max(16));
        Some(device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("we-stage-ubo"),
            size,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        }))
    } else {
        None
    };

    let bgl_key = BindGroupLayoutKey {
        ubo_visibility: has_ubo.then_some(visibility),
        sampler_visibility: visibility,
        samplers: shader
            .samplers
            .iter()
            .map(|s| (s.texture_binding, s.sampler_binding, s.is_cube))
            .collect(),
    };
    let layout = pipeline_cache.get_or_create_bind_group_layout(device, &bgl_key, "we-stage-bgl");

    let bind_group = create_stage_bind_group_with_layout(
        device,
        &layout,
        shader,
        ubo.as_ref(),
        layer_textures,
        fallback_white,
    );

    (bgl_key, layout, ubo, bind_group)
}

pub(super) fn create_stage_bind_group_with_layout(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    shader: &TranslatedShader,
    ubo: Option<&wgpu::Buffer>,
    layer_textures: &[Arc<GpuTexture>],
    fallback_white: &Arc<GpuTexture>,
) -> wgpu::BindGroup {
    let mut bg_entries: Vec<wgpu::BindGroupEntry<'_>> = Vec::new();
    if let Some(buf) = ubo {
        bg_entries.push(wgpu::BindGroupEntry {
            binding: 0,
            resource: buf.as_entire_binding(),
        });
    }
    for s in &shader.samplers {
        let slot = if s.name == "g_TextureSSAO" {
            8
        } else {
            s.name
                .strip_prefix("g_Texture")
                .and_then(|n| n.parse::<usize>().ok())
                .unwrap_or(0)
        };
        let tex = layer_textures.get(slot).unwrap_or(fallback_white);
        bg_entries.push(wgpu::BindGroupEntry {
            binding: s.texture_binding,
            resource: wgpu::BindingResource::TextureView(&tex.view),
        });
        bg_entries.push(wgpu::BindGroupEntry {
            binding: s.sampler_binding,
            resource: wgpu::BindingResource::Sampler(&tex.sampler),
        });
    }

    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("we-stage-bg"),
        layout,
        entries: &bg_entries,
    })
}

pub(super) fn compile_pass_shader_pair(
    pass: &MaterialPass,
    assets: &SceneAssetSource,
    user_props: &BTreeMap<String, Value>,
) -> Result<(TranslatedShader, TranslatedShader, bool, bool)> {
    let mut combos: BTreeMap<String, i64> = BTreeMap::new();
    for (k, v) in &pass.combos {
        combos.insert(k.to_ascii_uppercase(), json_to_combo_i64(v, user_props));
    }
    // Base layer pass keeps unlit defaults until Stage S6 lighting.
    combos.entry("LIGHTING".to_string()).or_insert(0);
    combos.entry("REFLECTION".to_string()).or_insert(0);
    combos.insert("BLENDMODE".to_string(), 0);

    if let Some(shader_name) = pass.shader.as_deref()
        && let Some((vert_src, frag_src)) = assets.read_shader_pair(shader_name)
    {
        match translate_we_shader_pair(&vert_src, &frag_src, &combos, |inc| {
            assets.read_shader_include(inc)
        }) {
            Ok((vs, fs)) => {
                let all_fs_varyings_provided = fs
                    .varying_locations
                    .keys()
                    .all(|k| vs.varying_locations.contains_key(k));
                if all_fs_varyings_provided {
                    return Ok((vs, fs, true, vert_uses_mvp_in_main(&vert_src)));
                }
                tracing::warn!(
                    shader = %shader_name,
                    "WE shader pair has unmatched FS varying inputs; falling back to built-in sprite shader"
                );
            }
            Err(err) => {
                tracing::warn!(
                    shader = %shader_name,
                    error = %err,
                    "WE shader translation failed; falling back to built-in sprite shader"
                );
            }
        }
    }

    let (vs, fs) = translate_we_shader_pair(
        FALLBACK_SPRITE_VERT_WE,
        FALLBACK_SPRITE_FRAG_WE,
        &combos,
        |_| None,
    )
    .map_err(|e| RenderError::ShaderCompile(format!("fallback sprite shader failed: {e}")))?;
    Ok((vs, fs, false, true))
}

pub(super) fn load_object_model_and_pass(
    obj: &SceneObject,
    assets: &SceneAssetSource,
) -> (Option<ModelDefinition>, MaterialPass) {
    let model = obj
        .image
        .as_deref()
        .and_then(|p| assets.read_text(p))
        .and_then(|txt| ModelDefinition::parse_str(&txt).ok());
    let mat_ref = model
        .as_ref()
        .and_then(|m| m.material.as_deref())
        .or(obj.sprite.as_deref());
    let mut pass = mat_ref
        .and_then(|p| assets.read_text(p))
        .and_then(|txt| MaterialDefinition::parse_str(&txt).ok())
        .and_then(|mat| mat.passes.into_iter().next());

    // Wallpaper Engine editor saves per-layer solid background clones as virtual instance paths
    // like `materials/util/solidlayer_instance_4.json` (with `"solidlayer": true` on the model)
    // that are not emitted into `.pkg`; resolve them to stock `materials/util/solidlayer.json`
    // (`flat` shader reading `g_Color` / `g_Alpha`) instead of falling back to an untinted white quad!
    if pass.is_none() {
        let is_solid_fallback = model.as_ref().is_some_and(|m| m.solidlayer == Some(true))
            || mat_ref.is_some_and(|p| p.to_ascii_lowercase().contains("solidlayer"))
            || obj
                .image
                .as_deref()
                .is_some_and(|p| p.to_ascii_lowercase().contains("solid_instance_model"));
        if is_solid_fallback {
            pass = assets
                .read_text("materials/util/solidlayer.json")
                .and_then(|txt| MaterialDefinition::parse_str(&txt).ok())
                .and_then(|mat| mat.passes.into_iter().next())
                .or_else(|| {
                    Some(MaterialPass {
                        shader: Some("flat".to_string()),
                        blending: Some("translucent".to_string()),
                        cullmode: Some("nocull".to_string()),
                        depthtest: Some("disabled".to_string()),
                        depthwrite: Some("disabled".to_string()),
                        ..MaterialPass::default()
                    })
                });
        }
    }

    (model, pass.unwrap_or_default())
}

