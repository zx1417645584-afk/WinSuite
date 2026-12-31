use super::*;


impl SceneRenderer {
    /// Convenience constructor for headless off-screen rendering (`Rgba8Unorm`).
    pub fn load_offscreen(gpu: &GpuContext, assets: &SceneAssetSource) -> Result<Self> {
        Self::load_offscreen_for_viewport(gpu, assets, None)
    }

    /// Headless off-screen loader (`Rgba8Unorm`) sized to a known target viewport so `scene_rt`
    /// matches the final output resolution and aspect ratio cleanly.
    pub fn load_offscreen_for_viewport(
        gpu: &GpuContext,
        assets: &SceneAssetSource,
        max_viewport: Option<(u32, u32)>,
    ) -> Result<Self> {
        Self::load_offscreen_for_viewport_with_quality(
            gpu,
            assets,
            max_viewport,
            SceneQualityConfig::default(),
        )
    }

    /// Headless off-screen loader (`Rgba8Unorm`) with explicit [`SceneQualityConfig`] (e.g.
    /// `skip_text: true` for static Windows desktop/lock-screen still exports).
    pub fn load_offscreen_for_viewport_with_quality(
        gpu: &GpuContext,
        assets: &SceneAssetSource,
        max_viewport: Option<(u32, u32)>,
        quality: SceneQualityConfig,
    ) -> Result<Self> {
        let mut renderer = Self::load_for_viewport_with_quality(
            gpu,
            assets,
            wgpu::TextureFormat::Rgba8Unorm,
            max_viewport,
            quality,
        )?;
        // Headless PNG export never plays ambient audio; release encoded track bytes immediately.
        renderer.sound_specs.clear();
        renderer.sound_specs.shrink_to_fit();
        Ok(renderer)
    }

    /// Loads `scene.json`, models, materials, textures, effects, and WE shaders from `assets`
    /// and prepares all GPU pipelines, render targets, and bind groups for `target_format`.
    pub fn load(
        gpu: &GpuContext,
        assets: &SceneAssetSource,
        target_format: wgpu::TextureFormat,
    ) -> Result<Self> {
        Self::load_for_viewport(gpu, assets, target_format, None)
    }

    /// Loads a scene sized to `max_viewport` with default (`100%`) quality settings.
    pub fn load_for_viewport(
        gpu: &GpuContext,
        assets: &SceneAssetSource,
        target_format: wgpu::TextureFormat,
        max_viewport: Option<(u32, u32)>,
    ) -> Result<Self> {
        Self::load_for_viewport_with_quality(
            gpu,
            assets,
            target_format,
            max_viewport,
            SceneQualityConfig::default(),
        )
    }

    /// Loads a scene sized to `max_viewport` while honoring [`SceneQualityConfig`] knobs
    /// (render resolution scale, particle density, bloom, 3D shadow resolution, reflections, SSAO).
    pub fn load_for_viewport_with_quality(
        gpu: &GpuContext,
        assets: &SceneAssetSource,
        target_format: wgpu::TextureFormat,
        max_viewport: Option<(u32, u32)>,
        quality: SceneQualityConfig,
    ) -> Result<Self> {
        let scale_f = f32::from(quality.render_scale_percent.clamp(50, 100)) / 100.0;
        let scaled_viewport = max_viewport.map(|(w, h)| {
            (
                ((w as f32 * scale_f).round() as u32).max(256),
                ((h as f32 * scale_f).round() as u32).max(144),
            )
        });
        let rt_max_dim = scaled_viewport.map_or(
            ((MAX_RT_DIM as f32 * scale_f).round() as u32).clamp(256, MAX_RT_DIM),
            |(w, h)| w.max(h).clamp(256, MAX_RT_DIM),
        );
        // Keep static uncompressed textures at full native resolution (up to `MAX_RT_DIM = 4096`)
        // at 100% render scale so zoomed-in character layers (e.g. 2474x2560 at scale 1.95 on a
        // 1080p screen) are never crushed before scaling up, while keeping embedded `.tex` video
        // decode capped to the monitor's scaled viewport for low VRAM usage.
        let max_video_tex_dim =
            scaled_viewport.map(|(w, h)| w.max(h).max((1920.0 * scale_f).round() as u32));
        let max_uncompressed_tex_dim = if quality.render_scale_percent >= 100 {
            scaled_viewport.map(|(w, h)| w.max(h).max(MAX_RT_DIM))
        } else {
            max_video_tex_dim
        };
        let particle_density_scale =
            f32::from(quality.particle_density_percent.clamp(25, 100)) / 100.0;
        let scene_text = assets
            .read_scene_json()
            .ok_or_else(|| RenderError::SceneAsset("scene.json not found".to_string()))?;
        let mut doc = SceneDocument::parse_str(&scene_text)
            .map_err(|e| RenderError::SceneAsset(format!("parse scene.json: {e}")))?;
        let mut user_props = assets.load_user_property_defaults();
        for (k, v) in &quality.user_prop_overrides {
            user_props.insert(k.clone(), v.clone());
        }
        let composite_sources = insert_composite_sources(&mut doc, &user_props);
        let doc = doc;

        let ortho_w = doc
            .general
            .orthogonalprojection
            .as_ref()
            .map_or(1920, |o| o.width.max(1));
        let ortho_h = doc
            .general
            .orthogonalprojection
            .as_ref()
            .map_or(1080, |o| o.height.max(1));
        let is_cam_visible = |o: &&SceneObject| {
            o.visible
                .as_ref()
                .and_then(|d| dynamic_to_bool(d, &user_props))
                .unwrap_or(true)
        };
        let active_cam_obj = doc
            .objects
            .iter()
            .find(|o| o.camera.as_deref() == Some("default") && is_cam_visible(&o))
            .or_else(|| doc.objects.iter().find(|o| o.camera.is_some() && is_cam_visible(&o)));

        let mut camera_path_files: Vec<String> = Vec::new();
        if let Some(cam_obj) = active_cam_obj
            && let Some(ref p) = cam_obj.path
            && !p.trim().is_empty()
        {
            camera_path_files.push(p.clone());
        }
        for p in &doc.camera.paths {
            if !p.trim().is_empty() && !camera_path_files.iter().any(|existing| existing == p) {
                camera_path_files.push(p.clone());
            }
        }
        let camera_path = CompiledCameraPath::load(assets, &camera_path_files);

        let camera_mode = if doc.general.orthogonalprojection.is_some() {
            SceneCameraMode::Ortho
        } else if let Some(cam_obj) = active_cam_obj {
            let cam_origin = cam_obj
                .origin
                .as_ref()
                .and_then(|d| dynamic_to_vec3(d, &user_props))
                .or_else(|| doc.camera.eye.as_deref().and_then(parse_vec3_str))
                .unwrap_or([0.0, 0.0, 100.0]);
            let cam_angles = cam_obj
                .angles
                .as_ref()
                .and_then(|d| dynamic_to_vec3(d, &user_props))
                .unwrap_or([0.0, 0.0, 0.0]);
            let (eye, center, up) = camera_object_look_at(cam_origin, cam_angles);
            SceneCameraMode::Perspective {
                eye,
                center,
                up,
                fov_deg: cam_obj
                    .fov
                    .or(doc.general.fov)
                    .unwrap_or(50.0)
                    .clamp(5.0, 160.0),
                near_z: doc.general.nearz.unwrap_or(0.01).max(1e-4),
                far_z: doc.general.farz.unwrap_or(10000.0),
            }
        } else {
            let eye = doc
                .camera
                .eye
                .as_deref()
                .and_then(parse_vec3_str)
                .unwrap_or([0.0, 0.0, 100.0]);
            let center = doc
                .camera
                .center
                .as_deref()
                .and_then(parse_vec3_str)
                .unwrap_or([0.0, 0.0, 0.0]);
            let up = doc
                .camera
                .up
                .as_deref()
                .and_then(parse_vec3_str)
                .unwrap_or([0.0, 1.0, 0.0]);
            SceneCameraMode::Perspective {
                eye,
                center,
                up,
                fov_deg: doc.general.fov.unwrap_or(50.0).clamp(5.0, 160.0),
                near_z: doc.general.nearz.unwrap_or(0.01).max(1e-4),
                far_z: doc.general.farz.unwrap_or(10000.0),
            }
        };
        let zoom = active_cam_obj
            .and_then(|o| o.zoom)
            .or(doc.general.zoom)
            .unwrap_or(1.0)
            .max(0.01);
        let ambient_color = doc
            .general
            .ambientcolor
            .as_ref()
            .and_then(|d| dynamic_to_vec3(d, &user_props))
            .unwrap_or([0.5, 0.5, 0.5]);
        let skylight_color = doc
            .general
            .skylightcolor
            .as_ref()
            .and_then(|d| dynamic_to_vec3(d, &user_props))
            .unwrap_or([0.5, 0.5, 0.5]);
        let fog_distance_enabled = doc.general.fogdistance.unwrap_or(false);
        let fog_distance_color = doc
            .general
            .fogdistancecolor
            .as_ref()
            .and_then(|d| dynamic_to_vec3(d, &user_props))
            .unwrap_or([0.0, 0.0, 0.0]);
        let fog_start = doc.general.fogdistancestart.unwrap_or(0.0);
        let fog_end = doc.general.fogdistanceend.unwrap_or(500.0);
        let fog_start_density = doc.general.fogdistancestartdensity.unwrap_or(0.0);
        let fog_end_density = doc.general.fogdistanceenddensity.unwrap_or(1.0);
        let fog_distance_params = [
            fog_start,
            (fog_end - fog_start).max(1e-3),
            fog_start_density,
            fog_end_density - fog_start_density,
        ];
        let has_depth = doc
            .objects
            .iter()
            .any(|o| o.kind() == SceneObjectKind::Model3D);
        let clear_rgb = doc
            .general
            .clearcolor
            .as_ref()
            .and_then(|d| dynamic_to_vec3(d, &user_props))
            .unwrap_or([0.0, 0.0, 0.0]);
        let clear_color = wgpu::Color {
            r: f64::from(clear_rgb[0]),
            g: f64::from(clear_rgb[1]),
            b: f64::from(clear_rgb[2]),
            a: 1.0,
        };
        let clear_enabled = doc.general.clearenabled.unwrap_or(true);
        let parallax_enabled = doc
            .general
            .cameraparallax
            .as_ref()
            .and_then(|d| dynamic_to_bool(d, &user_props))
            .unwrap_or(false);
        let parallax_amount = doc
            .general
            .cameraparallaxamount
            .as_ref()
            .and_then(|d| dynamic_to_f32(d, &user_props))
            .unwrap_or(0.5);
        let parallax_delay = doc
            .general
            .cameraparallaxdelay
            .as_ref()
            .and_then(|d| dynamic_to_f32(d, &user_props))
            .unwrap_or(0.1)
            .clamp(0.0, 2.0);
        let parallax_mouse_influence = doc
            .general
            .cameraparallaxmouseinfluence
            .as_ref()
            .and_then(|d| dynamic_to_f32(d, &user_props))
            .unwrap_or(0.5);

        let ndc_verts = build_ndc_quad();
        let ndc_quad_vb = gpu.device().create_buffer(&wgpu::BufferDescriptor {
            label: Some("scene-ndc-quad-vb"),
            size: (ndc_verts.len() * size_of::<SceneVertex>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        gpu.queue()
            .write_buffer(&ndc_quad_vb, 0, SceneVertex::slice_as_bytes(&ndc_verts));

        let bloom_enabled = doc
            .general
            .bloom
            .as_ref()
            .and_then(|d| dynamic_to_bool(d, &user_props))
            .unwrap_or(false);
        let bloom_strength = doc
            .general
            .bloomstrength
            .as_ref()
            .and_then(|d| dynamic_to_f32(d, &user_props))
            .unwrap_or(0.0)
            .clamp(0.0, 4.0);
        let bloom_threshold = doc
            .general
            .bloomthreshold
            .as_ref()
            .and_then(|d| dynamic_to_f32(d, &user_props))
            .unwrap_or(0.65)
            .clamp(0.0, 2.0);
        let bloom_tint = doc
            .general
            .bloomtint
            .as_ref()
            .and_then(|d| dynamic_to_vec3(d, &user_props))
            .unwrap_or([1.0, 1.0, 1.0]);
        let active_bloom = quality.bloom_enabled && bloom_enabled && bloom_strength > 0.01;

        let needs_reflection = quality.reflections_enabled
            && doc
                .objects
                .iter()
                .any(|o| o.kind() == SceneObjectKind::Model3D && o.reflected == Some(true));

        let needs_refract_particles = doc.objects.iter().any(|obj| {
            let visible = obj
                .visible
                .as_ref()
                .and_then(|d| dynamic_to_bool(d, &user_props))
                .unwrap_or(true);
            if !visible || obj.kind() != SceneObjectKind::Particle {
                return false;
            }
            obj.particle
                .as_deref()
                .and_then(|p| assets.read_text(p))
                .and_then(|txt| frame_scene::ParticleDefinition::parse_str(&txt).ok())
                .and_then(|def| def.material)
                .and_then(|m| assets.read_text(&m))
                .and_then(|txt| MaterialDefinition::parse_str(&txt).ok())
                .and_then(|mat| mat.passes.into_iter().next())
                .is_some_and(|pass| {
                    pass.combos.iter().any(|(k, v)| {
                        k.eq_ignore_ascii_case("REFRACT")
                            && match v {
                                Value::Number(n) => n.as_i64().unwrap_or(0) != 0,
                                Value::Bool(b) => *b,
                                Value::String(s) => s.trim().parse::<i64>().unwrap_or(0) != 0,
                                _ => false,
                            }
                    })
                })
        });

        let has_color_adjust = !quality.color.is_identity();
        // Determine if any visible fullscreen composition layer (or scene bloom / color grading / planar reflection / refractive particle) requires `scene_rt`.
        let needs_scene_rt = active_bloom
            || has_color_adjust
            || needs_reflection
            || needs_refract_particles
            || doc.objects.iter().any(|obj| {
                let visible = obj
                    .visible
                    .as_ref()
                    .and_then(|d| dynamic_to_bool(d, &user_props))
                    .unwrap_or(true);
                if !visible || obj.kind() != SceneObjectKind::ImageOrModel {
                    return false;
                }
                let has_visible_effects = obj.effects.iter().any(|e| {
                    e.visible
                        .as_ref()
                        .and_then(|d| dynamic_to_bool(d, &user_props))
                        .unwrap_or(true)
                });
                let is_passthrough_local_compose = is_compose_object(obj)
                    && obj.copybackground != Some(false)
                    && obj
                        .config
                        .as_ref()
                        .and_then(|c| c.get("passthrough"))
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                (is_fullscreen_compose_object(obj, ortho_w, ortho_h)
                    || is_passthrough_local_compose)
                    && has_visible_effects
            });

        let (scene_rt, scene_draw_format) = if needs_scene_rt {
            // Size `scene_rt` to match the target viewport aspect ratio rather than ultrawide
            // multi-monitor scene canvases (e.g. `5760x1080` on a `16:9` monitor) so `scene_blit`
            // never squishes circular particles/geometry horizontally.
            let (rt_w, rt_h) = if let Some((mw, mh)) = scaled_viewport {
                cap_rt_dimensions_to(mw, mh, rt_max_dim)
            } else if (ortho_w as f32 / ortho_h.max(1) as f32) > 2.4 {
                let target_w = ((ortho_h as f32) * (16.0 / 9.0)).round() as u32;
                cap_rt_dimensions_to(target_w.max(64), ortho_h, rt_max_dim)
            } else {
                cap_rt_dimensions_to(ortho_w, ortho_h, rt_max_dim)
            };
            let rt = Arc::new(GpuTexture::render_target(
                gpu,
                rt_w,
                rt_h,
                OFFSCREEN_FORMAT,
                "scene-full-framebuffer",
            ));
            (Some(rt), OFFSCREEN_FORMAT)
        } else {
            (None, target_format)
        };

        let refract_bg_rt = if needs_refract_particles && let Some(ref rt) = scene_rt {
            Some(Arc::new(GpuTexture::render_target(
                gpu,
                rt.texture_size.0,
                rt.texture_size.1,
                OFFSCREEN_FORMAT,
                "scene-refract-bg-snapshot",
            )))
        } else {
            None
        };

        // On-demand half-res planar floor reflection target (allocated ONLY for scenes with `"reflected": true` 3D meshes).
        let reflection_target = if needs_reflection && let Some(ref rt) = scene_rt {
            let rw = (rt.texture_size.0 / 2).max(256);
            let rh = (rt.texture_size.1 / 2).max(144);
            let ref_rt = Arc::new(GpuTexture::render_target(
                gpu,
                rw,
                rh,
                OFFSCREEN_FORMAT,
                "scene-planar-reflection",
            ));
            let depth_tex = gpu.device().create_texture(&wgpu::TextureDescriptor {
                label: Some("scene-reflection-depth"),
                size: wgpu::Extent3d {
                    width: rw,
                    height: rh,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: DEPTH_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
                texture_binding_view_dimension: None,
            });
            let depth_view = depth_tex.create_view(&wgpu::TextureViewDescriptor::default());
            Some((
                ref_rt,
                DepthTarget {
                    size: (rw, rh),
                    _texture: depth_tex,
                    view: depth_view,
                },
            ))
        } else {
            None
        };

        let shadow_light_count = doc
            .objects
            .iter()
            .filter(|o| o.kind() == SceneObjectKind::Light && o.castshadow == Some(true))
            .count();
        let shadow_map = if has_depth && shadow_light_count > 0 && quality.shadow_tile_dim > 0 {
            Some(create_shadow_map_pass(
                gpu,
                shadow_light_count,
                quality.shadow_tile_dim,
            ))
        } else {
            None
        };

        let ssao_enabled = has_depth
            && quality.ssao_enabled
            && doc
                .general
                .ssao
                .as_ref()
                .and_then(|d| dynamic_to_bool(d, &user_props))
                .unwrap_or(false);
        let ssao_pass = if ssao_enabled {
            let (base_w, base_h) = scaled_viewport.unwrap_or((ortho_w, ortho_h));
            let ao_w = (base_w / 2).clamp(64, 960);
            let ao_h = (base_h / 2).clamp(64, 540);
            let strength = doc
                .general
                .ssaostrength
                .as_ref()
                .and_then(|d| dynamic_to_f32(d, &user_props))
                .unwrap_or(1.0)
                .clamp(0.0, 4.0);
            let radius_px = doc
                .general
                .ssaoradius
                .as_ref()
                .and_then(|d| dynamic_to_f32(d, &user_props))
                .map(|r| (r * 0.25).clamp(4.0, 24.0))
                .unwrap_or(12.0);
            let bias = doc
                .general
                .ssaobias
                .as_ref()
                .and_then(|d| dynamic_to_f32(d, &user_props))
                .unwrap_or(0.02)
                .clamp(0.001, 1.0);
            Some(create_ssao_pass(
                gpu,
                (ao_w, ao_h),
                strength,
                radius_px,
                bias,
            ))
        } else {
            None
        };

        let has_dynamic_layer_scripts = scene_has_dynamic_layer_scripts(&doc);

        // Index objects by ID so parent-child transform and visibility chains can be resolved cleanly.
        let obj_by_id: HashMap<u64, &SceneObject> = doc
            .objects
            .iter()
            .filter_map(|o| o.id.map(|id| (id, o)))
            .collect();

        // Identify the last visible drawable object index so a trailing unconditional fullscreen
        // compose layer can target `PassTarget::FinalSwapchain` directly and skip `scene_blit`.
        let last_drawable_idx = doc.objects.iter().enumerate().rev().find_map(|(i, obj)| {
            let vis = has_dynamic_layer_scripts
                || (obj
                    .visible
                    .as_ref()
                    .and_then(|d| dynamic_to_bool(d, &user_props))
                    .unwrap_or(true)
                    && is_ancestor_visible(obj.parent, &obj_by_id, &user_props));
            if !vis {
                return None;
            }
            match obj.kind() {
                SceneObjectKind::ImageOrModel
                | SceneObjectKind::Model3D
                | SceneObjectKind::Particle
                | SceneObjectKind::Text => Some(i),
                SceneObjectKind::Sound
                | SceneObjectKind::Light
                | SceneObjectKind::Camera
                | SceneObjectKind::Other => None,
            }
        });

        let mut rt_pool = RenderTargetPool::default();
        let mut pipeline_cache = PipelineCachePool::default();
        let mut font_cache: HashMap<String, Arc<fontdue::Font>> = HashMap::new();

        let fallback_white = Arc::new(GpuTexture::solid_rgba(
            gpu,
            [255, 255, 255, 255],
            "we-fallback-white",
        ));
        let fallback_particle = Arc::new(GpuTexture::soft_radial_glow(
            gpu,
            64,
            "we-fallback-particle",
        ));
        let fallback_transparent = Arc::new(GpuTexture::solid_rgba(
            gpu,
            [0, 0, 0, 0],
            "we-fallback-transparent",
        ));
        let mut tex_cache: HashMap<String, Arc<GpuTexture>> = HashMap::new();
        let mut stats = LoadStats {
            max_video_tex_dim,
            ..LoadStats::default()
        };
        preload_scene_textures_parallel(
            gpu,
            assets,
            &doc,
            &obj_by_id,
            &user_props,
            has_dynamic_layer_scripts,
            max_uncompressed_tex_dim,
            &mut tex_cache,
            &mut stats,
        );
        let mut skipped_layers = Vec::new();
        let mut nodes: Vec<SceneNode> = Vec::new();
        let mut node_doc_indices: Vec<usize> = Vec::new();
        // `scene.json` object index of each node. `node_doc_indices` counts only named objects
        // (dynamic-layer ordering), so it cannot be used to look objects up.
        let mut node_obj_indices: Vec<usize> = Vec::new();
        let mut lights: Vec<SceneLight> = Vec::new();
        let mut sound_specs: Vec<SoundLayerSpec> = Vec::new();
        let mut script_engine: Option<SceneScriptEngine> = None;
        let mut used_direct_swapchain_final = false;
        let mut named_layer_cursor = 0usize;

        for (idx, obj) in doc.objects.iter().enumerate() {
            let doc_layer_idx = named_layer_cursor;
            if !obj.name.is_empty() {
                named_layer_cursor += 1;
            }
            let composite_source = composite_sources.get(&idx);
            let visible = obj
                .visible
                .as_ref()
                .and_then(|d| dynamic_to_bool(d, &user_props))
                .unwrap_or(true);
            let initial_visible = composite_source.is_some()
                || (visible && is_ancestor_visible(obj.parent, &obj_by_id, &user_props));
            let ancestor_statically_hidden = composite_source.is_none()
                && is_ancestor_statically_hidden(obj.parent, &obj_by_id, &user_props);
            let can_become_visible = !ancestor_statically_hidden && obj_can_become_visible(obj);
            if !initial_visible {
                let keep_drawable = !ancestor_statically_hidden
                    && (has_dynamic_layer_scripts || can_become_visible)
                    && matches!(
                        obj.kind(),
                        SceneObjectKind::ImageOrModel
                            | SceneObjectKind::Text
                            | SceneObjectKind::Model3D
                            | SceneObjectKind::Particle
                    );
                if !keep_drawable {
                    if !ancestor_statically_hidden && obj_has_any_script(obj) {
                        let origin = obj
                            .origin
                            .as_ref()
                            .and_then(|d| dynamic_to_vec3(d, &user_props))
                            .unwrap_or([0.0, 0.0, 0.0]);
                        let scale = obj
                            .scale
                            .as_ref()
                            .and_then(|d| dynamic_to_vec3(d, &user_props))
                            .unwrap_or([1.0, 1.0, 1.0]);
                        let angles = obj
                            .angles
                            .as_ref()
                            .and_then(|d| dynamic_to_vec3(d, &user_props))
                            .unwrap_or([0.0, 0.0, 0.0]);
                        let color = obj
                            .color
                            .as_ref()
                            .and_then(|d| dynamic_to_vec3(d, &user_props))
                            .unwrap_or([1.0, 1.0, 1.0]);
                        let alpha = obj
                            .alpha
                            .as_ref()
                            .and_then(|d| dynamic_to_f32(d, &user_props))
                            .unwrap_or(1.0);
                        let timelines = LayerTimelines::from_object(
                            obj,
                            initial_visible,
                            origin,
                            scale,
                            angles,
                            color,
                            alpha,
                        );
                        let scripts = compile_layer_scripts(
                            &mut script_engine,
                            (ortho_w, ortho_h),
                            &user_props,
                            &doc.objects,
                            obj,
                            initial_visible,
                            origin,
                            scale,
                            angles,
                            color,
                            alpha,
                            "",
                            None,
                            &mut stats,
                        );
                        node_doc_indices.push(doc_layer_idx);
                        node_obj_indices.push(idx);
                        nodes.push(SceneNode::ScriptController(Box::new(
                            PreparedScriptController {
                                name: obj.name.clone(),
                                visible: Cell::new(initial_visible),
                                origin: Cell::new(origin),
                                scale: Cell::new(scale),
                                angles: Cell::new(angles),
                                color: Cell::new(color),
                                alpha: Cell::new(alpha),
                                timelines,
                                scripts,
                            },
                        )));
                    } else {
                        skipped_layers.push(format!("[{idx}] {:?} (visible=false)", obj.name));
                    }
                    continue;
                }
            }
            if obj.kind() == SceneObjectKind::Model3D {
                let Some(mdl_path) = obj.model.as_deref() else {
                    skipped_layers.push(format!("[{idx}] {:?} (missing model path)", obj.name));
                    continue;
                };
                let Some(bytes) = assets.read_bytes(mdl_path) else {
                    skipped_layers.push(format!(
                        "[{idx}] {:?} (3D model `{mdl_path}` not found)",
                        obj.name
                    ));
                    continue;
                };
                let mdl = match MdlFile::from_bytes(&bytes) {
                    Ok(m) => m,
                    Err(err) => {
                        skipped_layers.push(format!(
                            "[{idx}] {:?} (3D model `{mdl_path}` parse error: {err})",
                            obj.name
                        ));
                        continue;
                    }
                };

                let origin = obj
                    .origin
                    .as_ref()
                    .and_then(|d| dynamic_to_vec3(d, &user_props))
                    .unwrap_or([0.0, 0.0, 0.0]);
                let scale = obj
                    .scale
                    .as_ref()
                    .and_then(|d| dynamic_to_vec3(d, &user_props))
                    .unwrap_or([1.0, 1.0, 1.0]);
                let angles = obj
                    .angles
                    .as_ref()
                    .and_then(|d| dynamic_to_vec3(d, &user_props))
                    .unwrap_or([0.0, 0.0, 0.0]);
                let parent_transform =
                    compute_parent_transform(obj.parent, &obj_by_id, &user_props);
                let parallax_depth = obj
                    .parallax_depth_camel
                    .as_deref()
                    .or(obj.parallax_depth.as_deref())
                    .and_then(parse_vec2_str)
                    .unwrap_or([0.0, 0.0]);
                let color = obj
                    .color
                    .as_ref()
                    .and_then(|d| dynamic_to_vec3(d, &user_props))
                    .unwrap_or([1.0, 1.0, 1.0]);
                let brightness = obj
                    .brightness
                    .as_ref()
                    .and_then(|d| dynamic_to_f32(d, &user_props))
                    .unwrap_or(1.0);
                let alpha = obj
                    .alpha
                    .as_ref()
                    .and_then(|d| dynamic_to_f32(d, &user_props))
                    .unwrap_or(1.0);

                let any_skinned = mdl
                    .submeshes
                    .iter()
                    .any(|s| s.submesh_kind == 0 && s.is_skinned());
                let rig = if any_skinned || !mdl.attachments.is_empty() {
                    PuppetRig::from_mdl(&mdl, &obj.animationlayers, &user_props)
                } else {
                    None
                };

                let model_layer_info = ScriptLayerInfo {
                    id: obj.id,
                    parent_id: obj.parent,
                    name: obj.name.clone(),
                    size: obj
                        .size
                        .as_deref()
                        .and_then(parse_vec2_str)
                        .unwrap_or([0.0, 0.0]),
                    solid: obj.solid.unwrap_or(false),
                    origin,
                    scale,
                    angles: [
                        angles[0].to_degrees(),
                        angles[1].to_degrees(),
                        angles[2].to_degrees(),
                    ],
                    alpha,
                    visible: initial_visible,
                    color,
                    text: String::new(),
                    tex_frame: None,
                    animations: Vec::new(),
                };

                let mut submeshes = Vec::new();
                for (sub_idx, sub) in mdl.submeshes.iter().enumerate() {
                    if sub.submesh_kind != 0 || sub.vertices.is_empty() || sub.indices.is_empty() {
                        continue;
                    }
                    let mat_pass = assets
                        .read_text(&sub.material_path)
                        .and_then(|txt| MaterialDefinition::parse_str(&txt).ok())
                        .and_then(|mat| mat.passes.into_iter().next())
                        .unwrap_or_default();

                    let mut sub_textures: Vec<Arc<GpuTexture>> = Vec::new();
                    for tex_slot in &mat_pass.textures {
                        if let Some(tex_ref) = tex_slot {
                            if tex_ref.eq_ignore_ascii_case("_rt_Reflection")
                                && let Some((ref ref_rt, _)) = reflection_target
                            {
                                sub_textures.push(Arc::clone(ref_rt));
                                continue;
                            }
                            sub_textures.push(load_or_cache_texture(
                                gpu,
                                assets,
                                tex_ref,
                                &mut tex_cache,
                                &fallback_white,
                                max_uncompressed_tex_dim,
                                &mut stats,
                            ));
                        } else {
                            sub_textures.push(Arc::clone(&fallback_white));
                        }
                    }
                    if sub_textures.is_empty() {
                        sub_textures.push(Arc::clone(&fallback_white));
                    }

                    let uv_scale = sub_textures[0].uv_scale;
                    let verts: Vec<SceneVertex> = sub
                        .vertices
                        .iter()
                        .map(|v| SceneVertex {
                            pos: v.position,
                            uv: [v.tex_coord[0] * uv_scale[0], v.tex_coord[1] * uv_scale[1]],
                            normal: v.normal,
                            color: [1.0, 1.0, 1.0, 1.0],
                            blend_indices: v.blend_indices,
                            blend_weights: v.blend_weights,
                            tangent: v.tangent,
                            uv4: [
                                v.tex_coord[0] * uv_scale[0],
                                v.tex_coord[1] * uv_scale[1],
                                v.tex_coord_extra[0],
                                v.tex_coord_extra[1],
                            ],
                        })
                        .collect();

                    let vb = gpu.device().create_buffer(&wgpu::BufferDescriptor {
                        label: Some(&format!("mdl3d-vb-{}-{sub_idx}", obj.name)),
                        size: (verts.len() * size_of::<SceneVertex>()) as u64,
                        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    });
                    gpu.queue()
                        .write_buffer(&vb, 0, SceneVertex::slice_as_bytes(&verts));

                    let mut padded_indices = sub.indices.clone();
                    if padded_indices.len() % 2 != 0 {
                        padded_indices.push(0);
                    }
                    let ib_bytes: Vec<u8> = padded_indices
                        .iter()
                        .flat_map(|i| i.to_le_bytes())
                        .collect();
                    let ib = gpu.device().create_buffer(&wgpu::BufferDescriptor {
                        label: Some(&format!("mdl3d-ib-{}-{sub_idx}", obj.name)),
                        size: ib_bytes.len() as u64,
                        usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    });
                    gpu.queue().write_buffer(&ib, 0, &ib_bytes);

                    if let Some(ref sm) = shadow_map {
                        while sub_textures.len() <= 7 {
                            sub_textures.push(Arc::clone(&fallback_white));
                        }
                        sub_textures[7] = Arc::clone(&sm.depth_tex);
                    }
                    if let Some(ref ssao) = ssao_pass {
                        while sub_textures.len() <= 8 {
                            sub_textures.push(Arc::clone(&fallback_white));
                        }
                        sub_textures[8] = Arc::clone(&ssao.ao_tex);
                    }

                    match compile_model3d_submesh_pass(
                        gpu,
                        assets,
                        &format!("mdl3d-{}-{sub_idx}", obj.name),
                        &mat_pass,
                        sub_textures,
                        &user_props,
                        &doc.objects,
                        (ortho_w, ortho_h),
                        &model_layer_info,
                        &mut script_engine,
                        scene_draw_format,
                        has_depth,
                        fog_distance_enabled,
                        shadow_map.is_some(),
                        ssao_pass.is_some(),
                        if sub.is_skinned() { rig.as_ref() } else { None },
                        &fallback_white,
                        &mut pipeline_cache,
                        &mut stats,
                    ) {
                        Ok(pass) => submeshes.push(PreparedModelSubmesh {
                            vertex_buffer: vb,
                            index_buffer: ib,
                            index_count: sub.indices.len() as u32,
                            pass,
                        }),
                        Err(err) => {
                            tracing::warn!(
                                layer = %obj.name,
                                submesh = sub_idx,
                                material = %sub.material_path,
                                error = %err,
                                "failed to compile 3D model submesh pass"
                            );
                        }
                    }
                }

                if submeshes.is_empty() {
                    skipped_layers.push(format!(
                        "[{idx}] {:?} (3D model `{mdl_path}` had 0 renderable submeshes)",
                        obj.name
                    ));
                    continue;
                }

                let scripts = compile_layer_scripts(
                    &mut script_engine,
                    (ortho_w, ortho_h),
                    &user_props,
                    &doc.objects,
                    obj,
                    initial_visible,
                    origin,
                    scale,
                    angles,
                    color,
                    alpha,
                    "",
                    rig.as_ref(),
                    &mut stats,
                );
                let init_vis = scripts
                    .visible
                    .as_ref()
                    .map_or(initial_visible, |s| s.current.get());
                let timelines =
                    LayerTimelines::from_object(obj, init_vis, origin, scale, angles, color, alpha);
                stats.models_3d_loaded += 1;
                node_doc_indices.push(doc_layer_idx);
                node_obj_indices.push(idx);
                nodes.push(SceneNode::Model3D(Box::new(PreparedModel3D {
                    name: obj.name.clone(),
                    visible: Cell::new(init_vis),
                    origin: Cell::new(origin),
                    scale: Cell::new(scale),
                    angles: Cell::new(angles),
                    parent_transform: Cell::new(parent_transform),
                    parallax_depth,
                    color: Cell::new(color),
                    brightness,
                    alpha: Cell::new(alpha),
                    reflected: obj.reflected == Some(true),
                    cast_shadow: obj.castshadow.unwrap_or(true),
                    puppet_rig: rig,
                    timelines,
                    scripts,
                    submeshes,
                })));
                continue;
            }
            if obj.kind() == SceneObjectKind::Particle {
                let Some(particle_path) = obj.particle.as_deref() else {
                    skipped_layers.push(format!("[{idx}] {:?} (missing particle path)", obj.name));
                    continue;
                };
                let origin = obj
                    .origin
                    .as_ref()
                    .and_then(|d| dynamic_to_vec3(d, &user_props))
                    .unwrap_or_else(|| default_object_origin(obj, ortho_w as f32, ortho_h as f32));
                let scale = obj
                    .scale
                    .as_ref()
                    .and_then(|d| dynamic_to_vec3(d, &user_props))
                    .unwrap_or([1.0, 1.0, 1.0]);
                let angles = obj
                    .angles
                    .as_ref()
                    .and_then(|d| dynamic_to_vec3(d, &user_props))
                    .unwrap_or([0.0, 0.0, 0.0]);
                let parent_transform =
                    compute_parent_transform(obj.parent, &obj_by_id, &user_props);
                let parallax_depth = obj
                    .parallax_depth_camel
                    .as_deref()
                    .or(obj.parallax_depth.as_deref())
                    .and_then(parse_vec2_str)
                    .unwrap_or([0.0, 0.0]);
                let color = obj
                    .color
                    .as_ref()
                    .and_then(|d| dynamic_to_vec3(d, &user_props))
                    .unwrap_or([1.0, 1.0, 1.0]);
                let brightness = obj
                    .brightness
                    .as_ref()
                    .and_then(|d| dynamic_to_f32(d, &user_props))
                    .unwrap_or(1.0);
                let alpha = obj
                    .alpha
                    .as_ref()
                    .and_then(|d| dynamic_to_f32(d, &user_props))
                    .unwrap_or(1.0);
                let seed = obj.id.unwrap_or(idx as u64 + 1);
                let perspective_fov_deg = doc
                    .general
                    .perspectiveoverridefov
                    .or(doc.general.fov)
                    .unwrap_or(50.0)
                    .clamp(10.0, 160.0);
                if let Some((pl, used_bc)) = ParticleLayer::load(
                    gpu,
                    assets,
                    obj.name.clone(),
                    particle_path,
                    origin,
                    scale,
                    angles,
                    parent_transform.0,
                    parallax_depth,
                    color,
                    brightness,
                    alpha,
                    obj.instanceoverride.as_ref(),
                    &user_props,
                    ortho_h as f32,
                    perspective_fov_deg,
                    scene_draw_format,
                    make_depth_stencil(has_depth, false, wgpu::CompareFunction::LessEqual),
                    &fallback_white,
                    &fallback_particle,
                    &mut tex_cache,
                    max_uncompressed_tex_dim,
                    refract_bg_rt.as_ref(),
                    particle_density_scale,
                    seed,
                    &mut pipeline_cache,
                ) {
                    stats.particles_loaded += 1;
                    if used_bc {
                        stats.bc_textures += 1;
                    } else {
                        stats.uncompressed_textures += 1;
                    }
                    let scripts = compile_layer_scripts(
                        &mut script_engine,
                        (ortho_w, ortho_h),
                        &user_props,
                        &doc.objects,
                        obj,
                        initial_visible,
                        origin,
                        scale,
                        angles,
                        color,
                        alpha,
                        "",
                        None,
                        &mut stats,
                    );
                    let init_vis = scripts
                        .visible
                        .as_ref()
                        .map_or(initial_visible, |s| s.current.get());
                    let timelines = LayerTimelines::from_object(
                        obj, init_vis, origin, scale, angles, color, alpha,
                    );
                    node_doc_indices.push(doc_layer_idx);
                    node_obj_indices.push(idx);
                    nodes.push(SceneNode::Particle(Box::new(PreparedParticleNode {
                        name: obj.name.clone(),
                        visible: Cell::new(init_vis),
                        origin: Cell::new(origin),
                        scale: Cell::new(scale),
                        angles: Cell::new(angles),
                        parent_transform: Cell::new(parent_transform),
                        color: Cell::new(color),
                        alpha: Cell::new(alpha),
                        timelines,
                        scripts,
                        layer: Box::new(pl),
                    })));
                } else {
                    skipped_layers.push(format!(
                        "[{idx}] {:?} (particle preset `{particle_path}` unavailable or empty)",
                        obj.name
                    ));
                }
                continue;
            }
            if obj.kind() == SceneObjectKind::Text {
                let origin = obj
                    .origin
                    .as_ref()
                    .and_then(|d| dynamic_to_vec3(d, &user_props))
                    .unwrap_or_else(|| default_object_origin(obj, ortho_w as f32, ortho_h as f32));
                let scale = obj
                    .scale
                    .as_ref()
                    .and_then(|d| dynamic_to_vec3(d, &user_props))
                    .unwrap_or([1.0, 1.0, 1.0]);
                let angles = obj
                    .angles
                    .as_ref()
                    .and_then(|d| dynamic_to_vec3(d, &user_props))
                    .unwrap_or([0.0, 0.0, 0.0]);
                let parent_transform =
                    compute_parent_transform(obj.parent, &obj_by_id, &user_props);
                let parallax_depth = obj
                    .parallax_depth_camel
                    .as_deref()
                    .or(obj.parallax_depth.as_deref())
                    .and_then(parse_vec2_str)
                    .unwrap_or([0.0, 0.0]);
                let color = obj
                    .color
                    .as_ref()
                    .and_then(|d| dynamic_to_vec3(d, &user_props))
                    .unwrap_or([1.0, 1.0, 1.0]);
                let brightness = obj
                    .brightness
                    .as_ref()
                    .and_then(|d| dynamic_to_f32(d, &user_props))
                    .unwrap_or(1.0);
                let alpha = obj
                    .alpha
                    .as_ref()
                    .and_then(|d| dynamic_to_f32(d, &user_props))
                    .unwrap_or(1.0);
                let initial_text = obj
                    .text
                    .as_ref()
                    .and_then(|d| d.resolve_value(&user_props))
                    .and_then(|v| match v {
                        Value::String(s) => Some(s),
                        Value::Number(n) => Some(n.to_string()),
                        _ => None,
                    })
                    .unwrap_or_default();

                let scripts = compile_layer_scripts(
                    &mut script_engine,
                    (ortho_w, ortho_h),
                    &user_props,
                    &doc.objects,
                    obj,
                    initial_visible,
                    origin,
                    scale,
                    angles,
                    color,
                    alpha,
                    &initial_text,
                    None,
                    &mut stats,
                );
                let init_vis = scripts
                    .visible
                    .as_ref()
                    .map_or(initial_visible, |s| s.current.get());
                let effective_text = scripts
                    .text
                    .as_ref()
                    .map(|s| s.current.borrow().clone())
                    .unwrap_or(initial_text);

                let visible_text_effects: Vec<&frame_scene::SceneEffect> = obj
                    .effects
                    .iter()
                    .filter(|eff| {
                        !eff.file.is_empty()
                            && eff
                                .visible
                                .as_ref()
                                .and_then(|d| dynamic_to_bool(d, &user_props))
                                .unwrap_or(true)
                    })
                    .collect();

                if !visible_text_effects.is_empty() {
                    match TextQuadRenderer::new_for_effects_with_font_cache(
                        gpu,
                        scene_draw_format,
                        make_depth_stencil(has_depth, false, wgpu::CompareFunction::LessEqual),
                        assets,
                        obj,
                        effective_text.clone(),
                        &user_props,
                        &mut font_cache,
                    ) {
                        Ok(renderer) => {
                            let text_tex = renderer.gpu_texture();
                            let (x0, x1, y0, y1) = renderer.quad_bounds();
                            let (rt_w, rt_h) = cap_rt_dimensions_to(
                                text_tex.texture_size.0,
                                text_tex.texture_size.1,
                                rt_max_dim,
                            );
                            let eff_layer_info = ScriptLayerInfo {
                                id: obj.id,
                                parent_id: obj.parent,
                                name: obj.name.clone(),
                                size: obj
                                    .size
                                    .as_deref()
                                    .and_then(parse_vec2_str)
                                    .unwrap_or([0.0, 0.0]),
                                solid: obj.solid.unwrap_or(false),
                                origin,
                                scale,
                                angles,
                                alpha,
                                visible: init_vis,
                                color,
                                text: effective_text,
                                tex_frame: None,
                                animations: Vec::new(),
                            };
                            let (eff_passes, _final_rt, _used_direct) = build_layer_effect_passes(
                                gpu,
                                assets,
                                &obj.name,
                                &visible_text_effects,
                                Some(&text_tex),
                                &mut rt_pool,
                                rt_max_dim,
                                scene_rt.as_ref(),
                                (rt_w, rt_h),
                                PassTarget::SceneOutput,
                                scene_draw_format,
                                make_depth_stencil(
                                    has_depth,
                                    false,
                                    wgpu::CompareFunction::LessEqual,
                                ),
                                Some("translucent"),
                                false,
                                false,
                                &user_props,
                                &doc.objects,
                                (ortho_w, ortho_h),
                                &eff_layer_info,
                                &mut script_engine,
                                &mut tex_cache,
                                &fallback_white,
                                max_uncompressed_tex_dim,
                                &mut pipeline_cache,
                                &mut stats,
                            );
                            if !eff_passes.is_empty() {
                                let quad_verts = build_quad_from_bounds(x0, x1, y0, y1, [1.0, 1.0]);
                                let vertex_buffer =
                                    gpu.device().create_buffer(&wgpu::BufferDescriptor {
                                        label: Some(&format!("text-eff-vb-{}", obj.name)),
                                        size: (quad_verts.len() * size_of::<SceneVertex>()) as u64,
                                        usage: wgpu::BufferUsages::VERTEX
                                            | wgpu::BufferUsages::COPY_DST,
                                        mapped_at_creation: false,
                                    });
                                gpu.queue().write_buffer(
                                    &vertex_buffer,
                                    0,
                                    SceneVertex::slice_as_bytes(&quad_verts),
                                );
                                let local_ortho = Mat4::ortho_wgpu(x0, x1, y0, y1, -10.0, 10.0);
                                let timelines = LayerTimelines::from_object(
                                    obj, init_vis, origin, scale, angles, color, alpha,
                                );
                                stats.texts_loaded += 1;
                                node_doc_indices.push(doc_layer_idx);
                                node_obj_indices.push(idx);
                                nodes.push(SceneNode::Image(Box::new(PreparedLayer {
                                    name: obj.name.clone(),
                                    visible: Cell::new(init_vis),
                                    origin: Cell::new(origin),
                                    scale: Cell::new(scale),
                                    angles: Cell::new(angles),
                                    parent_transform: Cell::new(parent_transform),
                                    local_ortho,
                                    parallax_depth,
                                    color: Cell::new(color),
                                    brightness,
                                    alpha: Cell::new(alpha),
                                    fullscreen: false,
                                    is_billboard_sprite: false,
                                    camera_relative: obj.camerarelative.unwrap_or(false),
                                    skip_when_silent: false,
                                    capture_scene_into: None,
                                    clear_rt_before_passes: None,
                                    composite_into: None,
                                    vertex_buffer,
                                    unpadded_vertex_buffer: None,
                                    rt_size: [rt_w as f32, rt_h as f32],
                                    puppet_vb: None,
                                    puppet_ib: None,
                                    puppet_index_count: 0,
                                    puppet_rig: None,
                                    secondary_puppets: Vec::new(),
                                    spritesheet: None,
                                    text_source: Some((renderer, RefCell::new(None))),
                                    timelines,
                                    scripts,
                                    passes: eff_passes,
                                })));
                                continue;
                            }
                            // If all effects failed to compile, fall back gracefully to plain Text draw.
                            let timelines = LayerTimelines::from_object(
                                obj, init_vis, origin, scale, angles, color, alpha,
                            );
                            stats.texts_loaded += 1;
                            node_doc_indices.push(doc_layer_idx);
                            node_obj_indices.push(idx);
                            nodes.push(SceneNode::Text(Box::new(PreparedTextLayer {
                                name: obj.name.clone(),
                                visible: Cell::new(init_vis),
                                origin: Cell::new(origin),
                                scale: Cell::new(scale),
                                angles: Cell::new(angles),
                                parent_transform: Cell::new(parent_transform),
                                parallax_depth,
                                color: Cell::new(color),
                                brightness,
                                alpha: Cell::new(alpha),
                                runtime_text: RefCell::new(None),
                                renderer,
                                timelines,
                                scripts,
                            })));
                        }
                        Err(err) => {
                            skipped_layers
                                .push(format!("[{idx}] {:?} (Text load failed: {err})", obj.name));
                        }
                    }
                    continue;
                }

                match TextQuadRenderer::new_with_font_cache(
                    gpu,
                    scene_draw_format,
                    make_depth_stencil(has_depth, false, wgpu::CompareFunction::LessEqual),
                    assets,
                    obj,
                    effective_text,
                    &user_props,
                    &mut font_cache,
                ) {
                    Ok(renderer) => {
                        let timelines = LayerTimelines::from_object(
                            obj, init_vis, origin, scale, angles, color, alpha,
                        );
                        stats.texts_loaded += 1;
                        node_doc_indices.push(doc_layer_idx);
                        node_obj_indices.push(idx);
                        nodes.push(SceneNode::Text(Box::new(PreparedTextLayer {
                            name: obj.name.clone(),
                            visible: Cell::new(init_vis),
                            origin: Cell::new(origin),
                            scale: Cell::new(scale),
                            angles: Cell::new(angles),
                            parent_transform: Cell::new(parent_transform),
                            parallax_depth,
                            color: Cell::new(color),
                            brightness,
                            alpha: Cell::new(alpha),
                            runtime_text: RefCell::new(None),
                            renderer,
                            timelines,
                            scripts,
                        })));
                    }
                    Err(err) => {
                        skipped_layers
                            .push(format!("[{idx}] {:?} (Text load failed: {err})", obj.name));
                    }
                }
                continue;
            }
            if obj.kind() == SceneObjectKind::Sound {
                let mut tracks = Vec::with_capacity(obj.sound.len());
                for path in &obj.sound {
                    if let Some(track) = assets.resolve_sound_track_source(path) {
                        tracks.push(track);
                    }
                }
                if tracks.is_empty() {
                    skipped_layers.push(format!(
                        "[{idx}] {:?} (Sound files missing in archive)",
                        obj.name
                    ));
                } else {
                    let volume = obj
                        .volume
                        .as_ref()
                        .and_then(|d| dynamic_to_f32(d, &user_props))
                        .unwrap_or(1.0);
                    let mode = SoundPlaybackMode::parse_str(obj.playbackmode.as_deref());
                    let start_silent = obj.startsilent.unwrap_or(false);
                    let min_delay = obj.mintime.unwrap_or(1.0).max(0.0);
                    let max_delay = obj.maxtime.unwrap_or(5.0).max(min_delay);
                    sound_specs.push(SoundLayerSpec {
                        name: obj.name.clone(),
                        tracks,
                        volume,
                        mode,
                        start_silent,
                        delay_range: (min_delay, max_delay),
                    });
                    stats.sounds_loaded += 1;
                }
                continue;
            }
            if obj.kind() == SceneObjectKind::Light {
                let position = obj
                    .origin
                    .as_ref()
                    .and_then(|d| dynamic_to_vec3(d, &user_props))
                    .unwrap_or([0.0, 0.0, 100.0]);
                let color = obj
                    .color
                    .as_ref()
                    .and_then(|d| dynamic_to_vec3(d, &user_props))
                    .unwrap_or([1.0, 1.0, 1.0]);
                let intensity = obj
                    .intensity
                    .as_ref()
                    .and_then(|d| dynamic_to_f32(d, &user_props))
                    .unwrap_or(1.0)
                    .max(0.0);
                let radius = obj
                    .radius
                    .as_ref()
                    .and_then(|d| dynamic_to_f32(d, &user_props))
                    .unwrap_or(500.0)
                    .max(1.0);
                let angles = obj
                    .angles
                    .as_ref()
                    .and_then(|d| dynamic_to_vec3(d, &user_props))
                    .unwrap_or([0.0, 0.0, 0.0]);
                let cast_shadow = obj.castshadow == Some(true);
                if lights.len() < 4 {
                    lights.push(SceneLight {
                        position,
                        angles,
                        color,
                        intensity,
                        radius,
                        cast_shadow,
                    });
                } else if cast_shadow && !lights[0].cast_shadow {
                    lights[0] = SceneLight {
                        position,
                        angles,
                        color,
                        intensity,
                        radius,
                        cast_shadow,
                    };
                }
                stats.lights_loaded += 1;
                continue;
            }
            if obj.kind() == SceneObjectKind::Camera {
                continue;
            }
            if obj.kind() != SceneObjectKind::ImageOrModel {
                skipped_layers.push(format!("[{idx}] {:?} (kind={:?})", obj.name, obj.kind()));
                continue;
            }

            let (model_def, mat_pass) = load_object_model_and_pass(obj, assets);
            let is_compose = is_compose_object(obj)
                || mat_pass
                    .textures
                    .first()
                    .and_then(|t| t.as_deref())
                    .is_some_and(|t| t.starts_with("_rt_") || t.starts_with("_alias_"));
            let is_fullscreen_compose =
                is_compose && is_fullscreen_compose_object(obj, ortho_w, ortho_h);

            // Collect visible effects on this layer.
            let visible_effects: Vec<&frame_scene::SceneEffect> = obj
                .effects
                .iter()
                .filter(|eff| {
                    !eff.file.is_empty()
                        && eff
                            .visible
                            .as_ref()
                            .and_then(|d| dynamic_to_bool(d, &user_props))
                            .unwrap_or(true)
                })
                .collect();

            // Empty `"solid": true` group containers (no `image`, no `sprite`, no `size`, no
            // active effects) are transform-only parent folders or pure-script controllers in WE,
            // never visible white quads. If they carry SceneScripts or timelines, keep them as a
            // zero-GPU `ScriptController` node so controllers (e.g. scene switchers) still run!
            if obj.solid == Some(true)
                && obj.image.is_none()
                && obj.sprite.is_none()
                && obj.size.is_none()
                && visible_effects.is_empty()
            {
                if obj_has_any_script(obj) || obj.origin.as_ref().is_some_and(DynamicValue::has_animation) || obj.scale.as_ref().is_some_and(DynamicValue::has_animation) || obj.angles.as_ref().is_some_and(DynamicValue::has_animation) || obj.alpha.as_ref().is_some_and(DynamicValue::has_animation) || obj.visible.as_ref().is_some_and(DynamicValue::has_animation) {
                    let origin = obj
                        .origin
                        .as_ref()
                        .and_then(|d| dynamic_to_vec3(d, &user_props))
                        .unwrap_or([0.0, 0.0, 0.0]);
                    let scale = obj
                        .scale
                        .as_ref()
                        .and_then(|d| dynamic_to_vec3(d, &user_props))
                        .unwrap_or([1.0, 1.0, 1.0]);
                    let angles = obj
                        .angles
                        .as_ref()
                        .and_then(|d| dynamic_to_vec3(d, &user_props))
                        .unwrap_or([0.0, 0.0, 0.0]);
                    let color = obj
                        .color
                        .as_ref()
                        .and_then(|d| dynamic_to_vec3(d, &user_props))
                        .unwrap_or([1.0, 1.0, 1.0]);
                    let alpha = obj
                        .alpha
                        .as_ref()
                        .and_then(|d| dynamic_to_f32(d, &user_props))
                        .unwrap_or(1.0);
                    let timelines = LayerTimelines::from_object(
                        obj,
                        initial_visible,
                        origin,
                        scale,
                        angles,
                        color,
                        alpha,
                    );
                    let scripts = compile_layer_scripts(
                        &mut script_engine,
                        (ortho_w, ortho_h),
                        &user_props,
                        &doc.objects,
                        obj,
                        initial_visible,
                        origin,
                        scale,
                        angles,
                        color,
                        alpha,
                        "",
                        None,
                        &mut stats,
                    );
                    node_doc_indices.push(doc_layer_idx);
                    node_obj_indices.push(idx);
                    nodes.push(SceneNode::ScriptController(Box::new(
                        PreparedScriptController {
                            name: obj.name.clone(),
                            visible: Cell::new(initial_visible),
                            origin: Cell::new(origin),
                            scale: Cell::new(scale),
                            angles: Cell::new(angles),
                            color: Cell::new(color),
                            alpha: Cell::new(alpha),
                            timelines,
                            scripts,
                        },
                    )));
                }
                continue;
            }

            // True compose/fullscreen/project layers with zero visible effects must be skipped
            // (never draw a blank fallback quad over the scene). Non-compose custom background
            // models (e.g. `models/cloudsbg.json`) that merely list `_rt_FullFrameBuffer` in slot 0
            // still run their own custom base shader.
            if (is_compose_object(obj)
                || is_compose
                    && mat_pass.shader.as_deref().is_none_or(|s| {
                        s.is_empty()
                            || s.eq_ignore_ascii_case("genericimage")
                            || s.eq_ignore_ascii_case("genericimage2")
                            || s.eq_ignore_ascii_case("genericimage3")
                            || s.eq_ignore_ascii_case("genericimage4")
                            || s.eq_ignore_ascii_case("passthrough")
                            || s.eq_ignore_ascii_case("solidlayer")
                    }))
                && visible_effects.is_empty()
            {
                skipped_layers.push(format!(
                    "[{idx}] {:?} (empty composition layer with no active effects)",
                    obj.name
                ));
                continue;
            }

            // Apply per-object `instance` material overrides (`textures`, `combos`, `constantshadervalues`),
            // e.g. Workshop `solid_instance_model` layers that swap `util/white` for a custom icon `.tex`.
            let mut mat_pass = mat_pass;
            if let Some(inst) = obj.instance.as_ref().and_then(Value::as_object) {
                if let Some(tex_arr) = inst.get("textures").and_then(Value::as_array) {
                    if mat_pass.textures.len() < tex_arr.len() {
                        mat_pass.textures.resize(tex_arr.len(), None);
                    }
                    for (slot_idx, tv) in tex_arr.iter().enumerate() {
                        if let Some(s) = tv.as_str()
                            && !s.is_empty()
                        {
                            mat_pass.textures[slot_idx] = Some(s.to_string());
                        }
                    }
                }
                if let Some(combos_obj) = inst.get("combos").and_then(Value::as_object) {
                    for (k, v) in combos_obj {
                        mat_pass.combos.insert(k.clone(), v.clone());
                    }
                }
                if let Some(csv_obj) = inst.get("constantshadervalues").and_then(Value::as_object) {
                    for (k, v) in csv_obj {
                        mat_pass.constantshadervalues.insert(k.clone(), v.clone());
                    }
                }
            }
            let mut base_textures: Vec<Arc<GpuTexture>> = Vec::new();
            let mut spritesheet_anim: Option<SpriteSheetAnim> = None;
            let mut spritesheet_pages: Vec<Arc<GpuTexture>> = Vec::new();
            for (slot_idx, tex_slot) in mat_pass.textures.iter().enumerate() {
                if let Some(tex_ref) = tex_slot {
                    if slot_idx == 0
                        && !is_compose
                        && let Some((resolved, bytes)) = assets.read_texture_bytes(tex_ref)
                        && let Ok(parsed_tex) = TexFile::from_bytes(&bytes)
                        && let Some(sheet) = parsed_tex.spritesheet.as_ref()
                        && !sheet.frames.is_empty()
                    {
                        let max_page = sheet
                            .frames
                            .iter()
                            .map(|f| f.image_id as usize)
                            .max()
                            .unwrap_or(0)
                            .min(parsed_tex.images.len().saturating_sub(1));
                        let mut pages = Vec::with_capacity(max_page + 1);
                        let mut page_sizes = Vec::with_capacity(max_page + 1);
                        for p in 0..=max_page {
                            if let Ok(ptex) = GpuTexture::from_tex_image_capped(
                                gpu,
                                &parsed_tex,
                                p,
                                &format!("{resolved}#page{p}"),
                                None,
                            ) {
                                if p == 0 {
                                    if ptex.is_bc_compressed {
                                        stats.bc_textures += 1;
                                    } else {
                                        stats.uncompressed_textures += 1;
                                    }
                                }
                                page_sizes.push(ptex.texture_size);
                                pages.push(Arc::new(ptex));
                            }
                        }
                        if let Some(first_page) = pages.first() {
                            base_textures.push(Arc::clone(first_page));
                            let total_duration: f32 = sheet
                                .frames
                                .iter()
                                .map(|f| {
                                    if f.frame_time > 1e-4 {
                                        f.frame_time
                                    } else {
                                        1.0 / 30.0
                                    }
                                })
                                .sum();
                            mat_pass
                                .combos
                                .insert("SPRITESHEET".to_string(), Value::from(1));
                            spritesheet_pages = pages.clone();
                            spritesheet_anim = Some(SpriteSheetAnim {
                                frames: sheet.frames.clone(),
                                total_duration: total_duration.max(1.0 / 30.0),
                                page_sizes,
                                frame_override: Cell::new(None),
                                _page_textures: pages,
                            });
                            continue;
                        }
                    }
                    base_textures.push(load_or_cache_texture(
                        gpu,
                        assets,
                        tex_ref,
                        &mut tex_cache,
                        &fallback_white,
                        max_uncompressed_tex_dim,
                        &mut stats,
                    ));
                } else {
                    base_textures.push(Arc::clone(&fallback_white));
                }
            }
            let is_procedural_quad = obj
                .shape
                .as_deref()
                .is_some_and(|s| s.eq_ignore_ascii_case("quad"))
                && obj.image.is_none()
                && obj.sprite.is_none()
                && obj.solid != Some(true);
            if base_textures.is_empty() {
                if is_procedural_quad {
                    base_textures.push(Arc::clone(&fallback_transparent));
                } else {
                    base_textures.push(Arc::clone(&fallback_white));
                }
            }

            let primary_tex = &base_textures[0];
            let quad_size = if is_fullscreen_compose {
                [ortho_w as f32, ortho_h as f32]
            } else if let Some(ref ss) = spritesheet_anim {
                // If `scene.json` / `models/*.json` didn't give explicit size, use frame dimensions
                // rather than the entire packed spritesheet atlas dimensions.
                if let Some(sz) = obj
                    .size
                    .as_deref()
                    .and_then(parse_vec2_str)
                    .filter(|s| s[0] > 0.0 && s[1] > 0.0)
                {
                    sz
                } else if let Some(m) = model_def.as_ref()
                    && let (Some(w), Some(h)) = (m.width, m.height)
                    && w > 0.0
                    && h > 0.0
                {
                    [w as f32, h as f32]
                } else if let Some(f0) = ss.frames.first() {
                    [
                        f0.width.abs().max(f0.width_y.abs()).max(1.0),
                        f0.height.abs().max(f0.height_x.abs()).max(1.0),
                    ]
                } else {
                    resolve_layer_size(obj, model_def.as_ref(), primary_tex, ortho_w, ortho_h)
                }
            } else {
                resolve_layer_size(obj, model_def.as_ref(), primary_tex, ortho_w, ortho_h)
            };
            let (x0, x1, y0, y1) =
                aligned_bounds(quad_size[0], quad_size[1], obj.alignment.as_deref());
            let local_ortho = Mat4::ortho_wgpu(x0, x1, y0, y1, -1000.0, 1000.0);
            // Spritesheet layers transform normalized `[0..1]` UVs via `g_Texture0Translation` / `g_Texture0Rotation`.
            let quad_uv_scale = if spritesheet_anim.is_some() {
                [1.0, 1.0]
            } else {
                primary_tex.uv_scale
            };
            let quad_verts = build_quad_from_bounds(x0, x1, y0, y1, quad_uv_scale);
            let vertex_buffer = gpu.device().create_buffer(&wgpu::BufferDescriptor {
                label: Some(&format!("layer-vb-{}", obj.name)),
                size: (quad_verts.len() * size_of::<SceneVertex>()) as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            gpu.queue()
                .write_buffer(&vertex_buffer, 0, SceneVertex::slice_as_bytes(&quad_verts));
            let unpadded_vertex_buffer =
                if (quad_uv_scale[0] - 1.0).abs() > 1e-4 || (quad_uv_scale[1] - 1.0).abs() > 1e-4 {
                    let uverts = build_quad_from_bounds(x0, x1, y0, y1, [1.0, 1.0]);
                    let uvb = gpu.device().create_buffer(&wgpu::BufferDescriptor {
                        label: Some(&format!("layer-vb-unpadded-{}", obj.name)),
                        size: (uverts.len() * size_of::<SceneVertex>()) as u64,
                        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    });
                    gpu.queue()
                        .write_buffer(&uvb, 0, SceneVertex::slice_as_bytes(&uverts));
                    Some(uvb)
                } else {
                    None
                };

            // Load optional `.mdl` puppet mesh & skeletal rig (Stage S5).
            let loaded_puppet = if !is_compose
                && let Some(mdl_path) = model_def.as_ref().and_then(|m| m.puppet.as_deref())
            {
                assets
                    .read_bytes(mdl_path)
                    .and_then(|bytes| match MdlFile::from_bytes(&bytes) {
                        Ok(mdl) => {
                            let sub = mdl.primary_submesh()?.clone();
                            if sub.vertices.is_empty() || sub.indices.is_empty() {
                                None
                            } else {
                                let rig = if sub.is_skinned() || !mdl.attachments.is_empty() {
                                    PuppetRig::from_mdl(&mdl, &obj.animationlayers, &user_props)
                                } else {
                                    None
                                };
                                let extras: Vec<frame_pkg::MdlSubmesh> = mdl
                                    .submeshes
                                    .iter()
                                    .skip(1)
                                    .filter(|s| !s.vertices.is_empty() && !s.indices.is_empty())
                                    .cloned()
                                    .collect();
                                Some((sub, extras, rig))
                            }
                        }
                        Err(err) => {
                            tracing::warn!(
                                layer = %obj.name,
                                mdl = %mdl_path,
                                error = %err,
                                "failed to parse .mdl puppet mesh; falling back to flat quad"
                            );
                            None
                        }
                    })
            } else {
                None
            };
            // A composite source is the layer's flat image, before any puppet deformation.
            let loaded_puppet = loaded_puppet.filter(|_| composite_source.is_none());
            let has_puppet = loaded_puppet.is_some();
            let mut composite_output: Option<Arc<GpuTexture>> = None;
            let has_channelmaps = loaded_puppet
                .as_ref()
                .is_some_and(|(_, extra, _)| !extra.is_empty());

            // Attempt to build multi-pass effect graph if the layer has visible effects.
            let (rt_w, rt_h) = if is_fullscreen_compose {
                scene_rt.as_ref().map_or_else(
                    || cap_rt_dimensions_to(ortho_w, ortho_h, rt_max_dim),
                    |rt| rt.texture_size,
                )
            } else {
                // Multi-part puppet sprite atlases pack small facial/hand regions inside a large
                // texture sheet; preserve up to `MAX_RT_DIM` detail instead of downscaling to a
                // smaller preview viewport before skinning.
                let eff_cap = if has_puppet { MAX_RT_DIM } else { rt_max_dim };
                cap_rt_dimensions_to(
                    quad_size[0].round().max(1.0) as u32,
                    quad_size[1].round().max(1.0) as u32,
                    eff_cap,
                )
            };

            let origin = obj
                .origin
                .as_ref()
                .and_then(|d| dynamic_to_vec3(d, &user_props))
                .unwrap_or_else(|| default_object_origin(obj, ortho_w as f32, ortho_h as f32));
            let scale = obj
                .scale
                .as_ref()
                .and_then(|d| dynamic_to_vec3(d, &user_props))
                .unwrap_or([1.0, 1.0, 1.0]);
            let angles = obj
                .angles
                .as_ref()
                .and_then(|d| dynamic_to_vec3(d, &user_props))
                .unwrap_or([0.0, 0.0, 0.0]);
            let parent_transform = compute_parent_transform(obj.parent, &obj_by_id, &user_props);
            let parallax_depth = obj
                .parallax_depth_camel
                .as_deref()
                .or(obj.parallax_depth.as_deref())
                .and_then(parse_vec2_str)
                .unwrap_or([0.0, 0.0]);
            let color = obj
                .color
                .as_ref()
                .and_then(|d| dynamic_to_vec3(d, &user_props))
                .unwrap_or([1.0, 1.0, 1.0]);
            let brightness = obj
                .brightness
                .as_ref()
                .and_then(|d| dynamic_to_f32(d, &user_props))
                .unwrap_or(1.0);
            let alpha = obj
                .alpha
                .as_ref()
                .and_then(|d| dynamic_to_f32(d, &user_props))
                .unwrap_or(1.0);

            let mut prepared_passes: Vec<CompiledPass> = Vec::new();
            let mut capture_scene_into: Option<Arc<GpuTexture>> = None;
            let mut clear_rt_before_passes: Option<(Arc<GpuTexture>, wgpu::Color)> = None;
            let mut puppet_effect_output_rt: Option<Arc<GpuTexture>> = None;
            let mut puppet_channelmap_rt: Option<Arc<GpuTexture>> = None;

            // If this is the very last visible drawable node and is an unconditional fullscreen
            // compose layer (and scene bloom does not need to sample final `scene_rt`), target
            // `PassTarget::FinalSwapchain` directly to eliminate `scene_blit`!
            // Never bypass `scene_blit` if this layer (or an ancestor) starts invisible or can
            // be toggled invisible at runtime via dynamic layer scripts!
            let direct_swapchain_final = scene_rt.is_some()
                && !active_bloom
                && !has_color_adjust
                && initial_visible
                && !has_dynamic_layer_scripts
                && last_drawable_idx == Some(idx)
                && is_fullscreen_compose
                && !has_puppet
                && !obj.visible.as_ref().is_some_and(DynamicValue::has_script)
                && !obj.alpha.as_ref().is_some_and(DynamicValue::has_script);

            if !visible_effects.is_empty() {
                let simple_base_shader = mat_pass.shader.as_deref().is_none_or(|s| {
                    s.eq_ignore_ascii_case("genericimage2")
                        || s.eq_ignore_ascii_case("genericimage4")
                });
                let identity_tint = (color[0] - 1.0).abs() < 1e-3
                    && (color[1] - 1.0).abs() < 1e-3
                    && (color[2] - 1.0).abs() < 1e-3
                    && (brightness - 1.0).abs() < 1e-3
                    && (alpha - 1.0).abs() < 1e-3
                    && !obj.color.as_ref().is_some_and(DynamicValue::has_script)
                    && !obj.alpha.as_ref().is_some_and(DynamicValue::has_script);
                let can_skip_base_pass = !is_compose
                    && !has_channelmaps
                    && spritesheet_anim.is_none()
                    && simple_base_shader
                    && identity_tint
                    && (primary_tex.uv_scale[0] - 1.0).abs() < 1e-4
                    && (primary_tex.uv_scale[1] - 1.0).abs() < 1e-4
                    && mat_pass.constantshadervalues.is_empty();

                let eff_layer_info = ScriptLayerInfo {
                    id: obj.id,
                    parent_id: obj.parent,
                    name: composite_source
                        .map_or(&obj.name, |source| &source.layer_name)
                        .clone(),
                    size: obj
                        .size
                        .as_deref()
                        .and_then(parse_vec2_str)
                        .unwrap_or([0.0, 0.0]),
                    solid: obj.solid.unwrap_or(false),
                    origin,
                    scale,
                    angles,
                    alpha,
                    visible: true,
                    color,
                    text: String::new(),
                    tex_frame: None,
                    animations: Vec::new(),
                };
                let (eff_final_target, eff_final_format) = if direct_swapchain_final {
                    (PassTarget::FinalSwapchain, target_format)
                } else {
                    (PassTarget::SceneOutput, scene_draw_format)
                };
                let eff_scene_depth = if is_fullscreen_compose {
                    make_depth_stencil(has_depth, false, wgpu::CompareFunction::Always)
                } else {
                    make_depth_stencil(has_depth, false, wgpu::CompareFunction::LessEqual)
                };

                // Compile all valid effects into passes targeting shared ping-pong RTs.
                // - Non-compose layers with identity tint & unpadded UVs sample `primary_tex` directly
                //   in pass 0 (eliminating a full-size copy `base_pass` every frame!).
                // - Multi-pass fullscreen compose layers sample `scene_rt` directly in pass 0
                //   (eliminating a fullscreen `copy_texture_to_texture` copy every frame!).
                let has_directdraw_effect = visible_effects.iter().any(|eff| {
                    eff.passes.iter().any(|p| {
                        p.combos.iter().any(|(k, v)| {
                            k.eq_ignore_ascii_case("DIRECTDRAW")
                                && match v {
                                    Value::Number(n) => n.as_i64().unwrap_or(0) != 0,
                                    Value::Bool(b) => *b,
                                    Value::String(s) => s.trim().parse::<i64>().unwrap_or(0) != 0,
                                    _ => false,
                                }
                        })
                    })
                });
                let eff_composite_blending = if is_procedural_quad
                    && obj.color_blend_mode.is_none()
                    && mat_pass.blending.is_none()
                    && has_directdraw_effect
                {
                    Some("additive")
                } else {
                    effective_we_blending(obj.color_blend_mode, mat_pass.blending.as_deref())
                };
                let (mut eff_passes, final_rt, used_direct_input) = build_layer_effect_passes(
                    gpu,
                    assets,
                    &obj.name,
                    &visible_effects,
                    if can_skip_base_pass {
                        Some(primary_tex)
                    } else {
                        None
                    },
                    &mut rt_pool,
                    rt_max_dim,
                    scene_rt.as_ref(),
                    (rt_w, rt_h),
                    eff_final_target,
                    eff_final_format,
                    eff_scene_depth,
                    eff_composite_blending,
                    is_fullscreen_compose,
                    has_puppet || composite_source.is_some(),
                    &user_props,
                    &doc.objects,
                    (ortho_w, ortho_h),
                    &eff_layer_info,
                    &mut script_engine,
                    &mut tex_cache,
                    &fallback_white,
                    max_uncompressed_tex_dim,
                    &mut pipeline_cache,
                    &mut stats,
                );

                if !eff_passes.is_empty() {
                    if eff_passes
                        .last()
                        .is_some_and(|p| matches!(p.target, PassTarget::FinalSwapchain))
                    {
                        used_direct_swapchain_final = true;
                    }
                    if is_fullscreen_compose {
                        if !used_direct_input {
                            // Single-pass compose layer: snapshot `scene_rt` -> `ping_a` before draw.
                            let ping_a = rt_pool.get_or_alloc(gpu, rt_w, rt_h, 0);
                            capture_scene_into = Some(ping_a);
                        }
                    } else if is_compose {
                        let ping_a = rt_pool.get_or_alloc(gpu, rt_w, rt_h, 0);
                        let is_passthrough = obj.copybackground != Some(false)
                            && obj
                                .config
                                .as_ref()
                                .and_then(|c| c.get("passthrough"))
                                .and_then(Value::as_bool)
                                .unwrap_or(false);
                        if is_passthrough
                            && let Some(srt) = scene_rt.as_ref()
                            && let Ok((vs_meta, fs_meta)) = translate_we_shader_pair(
                                LOCAL_COMPOSE_CAPTURE_VERT_WE,
                                LOCAL_COMPOSE_CAPTURE_FRAG_WE,
                                &BTreeMap::new(),
                                |_| None,
                            )
                            && let Ok(cap_pass) = build_compiled_pass(
                                gpu.device(),
                                &format!("compose-cap-{}", obj.name),
                                vs_meta,
                                fs_meta,
                                vec![Arc::clone(srt)],
                                &[],
                                BTreeMap::new(),
                                Vec::new(),
                                Vec::new(),
                                OFFSCREEN_FORMAT,
                                wgpu::BlendState::REPLACE,
                                wgpu::ColorWrites::ALL,
                                None,
                                Some("nocull"),
                                PassGeometry::LocalComposeCapture,
                                PassTarget::Offscreen(Arc::clone(&ping_a)),
                                Vec::new(),
                                &fallback_white,
                                &mut pipeline_cache,
                            )
                        {
                            prepared_passes.push(cap_pass);
                        } else {
                            clear_rt_before_passes =
                                Some((ping_a, wgpu::Color::TRANSPARENT));
                        }
                    } else if !used_direct_input {
                        // Draw base layer (unskinned atlas quad) into `ping_a` first.
                        let ping_a = rt_pool.get_or_alloc(gpu, rt_w, rt_h, 0);
                        let base_pass = compile_material_pass(
                            gpu,
                            assets,
                            &format!("base-{}", obj.name),
                            &mat_pass,
                            base_textures.clone(),
                            &spritesheet_pages,
                            &user_props,
                            OFFSCREEN_FORMAT,
                            wgpu::BlendState::REPLACE,
                            None,
                            PassTarget::Offscreen(Arc::clone(&ping_a)),
                            None,
                            &mut tex_cache,
                            &fallback_white,
                            &mut pipeline_cache,
                            &mut stats,
                        )?;
                        prepared_passes.push(base_pass);
                        if has_channelmaps {
                            puppet_channelmap_rt = Some(ping_a);
                        }
                    }
                    prepared_passes.append(&mut eff_passes);
                    if has_puppet {
                        puppet_effect_output_rt = final_rt;
                    } else if composite_source.is_some() {
                        composite_output = final_rt;
                    }
                } else if is_compose {
                    skipped_layers.push(format!(
                        "[{idx}] {:?} (composition layer had no compilable effect passes)",
                        obj.name
                    ));
                    continue;
                }
            }

            // If this puppet carries texture channelmaps (`submeshes[1..]`) but had no effects
            // (or effects failed to compile), allocate an offscreen atlas RT so channelmaps can
            // composite onto the unskinned base texture before skeletal deformation.
            if has_channelmaps && puppet_channelmap_rt.is_none() {
                let ping_a = rt_pool.get_or_alloc(gpu, rt_w, rt_h, 0);
                let base_pass = compile_material_pass(
                    gpu,
                    assets,
                    &format!("base-{}", obj.name),
                    &mat_pass,
                    base_textures.clone(),
                    &spritesheet_pages,
                    &user_props,
                    OFFSCREEN_FORMAT,
                    wgpu::BlendState::REPLACE,
                    None,
                    PassTarget::Offscreen(Arc::clone(&ping_a)),
                    None,
                    &mut tex_cache,
                    &fallback_white,
                    &mut pipeline_cache,
                    &mut stats,
                )?;
                prepared_passes.insert(0, base_pass);
                puppet_channelmap_rt = Some(Arc::clone(&ping_a));
                puppet_effect_output_rt = Some(ping_a);
            }

            // Hand the finished image of this layer to the effects that sample it by layer ID.
            let mut composite_into: Option<(Arc<GpuTexture>, Arc<GpuTexture>)> = None;
            if let Some(CompositeSource { key, .. }) = composite_source {
                let output = match composite_output {
                    Some(rt) => rt,
                    None if is_compose => continue,
                    None => {
                        let ping_a = rt_pool.get_or_alloc(gpu, rt_w, rt_h, 0);
                        prepared_passes.push(compile_material_pass(
                            gpu,
                            assets,
                            &format!("base-{}", obj.name),
                            &mat_pass,
                            base_textures.clone(),
                            &spritesheet_pages,
                            &user_props,
                            OFFSCREEN_FORMAT,
                            wgpu::BlendState::REPLACE,
                            None,
                            PassTarget::Offscreen(Arc::clone(&ping_a)),
                            None,
                            &mut tex_cache,
                            &fallback_white,
                            &mut pipeline_cache,
                            &mut stats,
                        )?);
                        ping_a
                    }
                };
                let (w, h) = output.texture_size;
                let shared = Arc::new(GpuTexture::render_target(gpu, w, h, OFFSCREEN_FORMAT, key));
                tex_cache.insert(key.clone(), Arc::clone(&shared));
                composite_into = Some((output, shared));
            }

            let mut puppet_vb: Option<wgpu::Buffer> = None;
            let mut puppet_ib: Option<wgpu::Buffer> = None;
            let mut puppet_index_count: u32 = 0;
            let mut puppet_rig: Option<PuppetRig> = None;
            let mut secondary_puppets: Vec<PreparedPuppetChannelmap> = Vec::new();

            if let Some((submesh, extra_submeshes, rig)) = loaded_puppet {
                // If effects ran into an offscreen RT, that RT is already unpadded `[0..1]`;
                // otherwise apply `primary_tex.uv_scale` directly to puppet UVs.
                let uv_scale = if puppet_effect_output_rt.is_some() {
                    [1.0, 1.0]
                } else {
                    primary_tex.uv_scale
                };
                let pverts: Vec<SceneVertex> = submesh
                    .vertices
                    .iter()
                    .map(|v| SceneVertex {
                        pos: v.position,
                        uv: [v.tex_coord[0] * uv_scale[0], v.tex_coord[1] * uv_scale[1]],
                        normal: v.normal,
                        color: [1.0, 1.0, 1.0, 1.0],
                        blend_indices: v.blend_indices,
                        blend_weights: v.blend_weights,
                        tangent: v.tangent,
                        uv4: [
                            v.tex_coord[0] * uv_scale[0],
                            v.tex_coord[1] * uv_scale[1],
                            v.tex_coord_extra[0],
                            v.tex_coord_extra[1],
                        ],
                    })
                    .collect();

                let pvb = gpu.device().create_buffer(&wgpu::BufferDescriptor {
                    label: Some(&format!("puppet-vb-{}", obj.name)),
                    size: (pverts.len() * size_of::<SceneVertex>()) as u64,
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                gpu.queue()
                    .write_buffer(&pvb, 0, SceneVertex::slice_as_bytes(&pverts));

                // `wgpu::Queue::write_buffer` requires 4-byte aligned byte slice length.
                let mut padded_indices = submesh.indices.clone();
                if padded_indices.len() % 2 != 0 {
                    padded_indices.push(0);
                }
                let ib_bytes: Vec<u8> = padded_indices
                    .iter()
                    .flat_map(|i| i.to_le_bytes())
                    .collect();
                let pib = gpu.device().create_buffer(&wgpu::BufferDescriptor {
                    label: Some(&format!("puppet-ib-{}", obj.name)),
                    size: ib_bytes.len() as u64,
                    usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                gpu.queue().write_buffer(&pib, 0, &ib_bytes);

                let mut puppet_mat = mat_pass.clone();
                puppet_mat.cullmode = Some("nocull".to_string());
                if let Some(ref r) = rig {
                    puppet_mat
                        .combos
                        .insert("SKINNING".to_string(), Value::from(1));
                    puppet_mat
                        .combos
                        .insert("BONECOUNT".to_string(), Value::from(r.bone_count() as u64));
                    if r.has_bone_alpha() {
                        puppet_mat
                            .combos
                            .insert("SKINNING_ALPHA".to_string(), Value::from(1));
                    }
                }

                let base_unskinned_tex = Arc::clone(&base_textures[0]);
                let mut final_puppet_textures = base_textures;
                if let Some(eff_rt) = puppet_effect_output_rt {
                    if final_puppet_textures.is_empty() {
                        final_puppet_textures.push(eff_rt);
                    } else {
                        final_puppet_textures[0] = eff_rt;
                    }
                }
                let base_puppet_tex0 = final_puppet_textures
                    .first()
                    .cloned()
                    .unwrap_or_else(|| Arc::clone(&fallback_white));

                let eff_blending =
                    effective_we_blending(obj.color_blend_mode, mat_pass.blending.as_deref());
                let alpha_mode = alpha_output_mode_for_blending(eff_blending);
                if alpha_mode != 0 {
                    puppet_mat.combos.insert(
                        "FRAME_ALPHA_OUTPUT_MODE".to_string(),
                        Value::from(alpha_mode),
                    );
                }
                let blend = blend_state_from_we(eff_blending);
                let puppet_pass = match compile_material_pass(
                    gpu,
                    assets,
                    &format!("puppet-{}", obj.name),
                    &puppet_mat,
                    final_puppet_textures,
                    &[],
                    &user_props,
                    scene_draw_format,
                    blend,
                    make_depth_stencil(has_depth, false, wgpu::CompareFunction::LessEqual),
                    PassTarget::SceneOutput,
                    Some(PassGeometry::PuppetMesh),
                    &mut tex_cache,
                    &fallback_white,
                    &mut pipeline_cache,
                    &mut stats,
                ) {
                    Ok(pass) => pass,
                    Err(err) => {
                        tracing::warn!(
                            layer = %obj.name,
                            error = %err,
                            "skipping puppet layer whose material failed to compile"
                        );
                        skipped_layers
                            .push(format!("[{idx}] {:?} (puppet compile: {err})", obj.name));
                        continue;
                    }
                };
                prepared_passes.push(puppet_pass);

                // Compile secondary puppet channelmap submeshes (`puppettexturechannels`)
                // targeting the unskinned texture-space `puppet_channelmap_rt` (`[0..w, 0..h]`).
                let channelmap_ortho =
                    Mat4::ortho_wgpu(0.0, quad_size[0], 0.0, quad_size[1], -1000.0, 1000.0);
                if let Some(ref cm_rt) = puppet_channelmap_rt {
                    for (sub_i, extra_sub) in extra_submeshes.iter().enumerate() {
                        let Some(mat_text) = (!extra_sub.material_path.trim().is_empty())
                            .then(|| assets.read_text(&extra_sub.material_path))
                            .flatten()
                        else {
                            continue;
                        };
                        let Ok(mat_def) = MaterialDefinition::parse_str(&mat_text) else {
                            continue;
                        };
                        let Some(mut extra_mat) = mat_def.passes.into_iter().next() else {
                            continue;
                        };
                        let mut extra_textures: Vec<Arc<GpuTexture>> = Vec::new();
                        for tex_slot in &extra_mat.textures {
                            if let Some(tex_ref) = tex_slot {
                                extra_textures.push(load_or_cache_texture(
                                    gpu,
                                    assets,
                                    tex_ref,
                                    &mut tex_cache,
                                    &fallback_white,
                                    max_uncompressed_tex_dim,
                                    &mut stats,
                                ));
                            } else {
                                extra_textures.push(Arc::clone(&fallback_white));
                            }
                        }
                        if extra_textures.is_empty() {
                            extra_textures.push(Arc::clone(&fallback_white));
                        }
                        if extra_textures.len() < 2 {
                            extra_textures.push(Arc::clone(&base_unskinned_tex));
                        }
                        let extra_uv_scale = extra_textures[0].uv_scale;
                        let everts: Vec<SceneVertex> = extra_sub
                            .vertices
                            .iter()
                            .map(|v| SceneVertex {
                                pos: v.position,
                                uv: [
                                    v.tex_coord[0] * extra_uv_scale[0],
                                    v.tex_coord[1] * extra_uv_scale[1],
                                ],
                                normal: v.normal,
                                color: [1.0, 1.0, 1.0, 1.0],
                                blend_indices: v.blend_indices,
                                blend_weights: v.blend_weights,
                                tangent: v.tangent,
                                uv4: [
                                    v.tex_coord[0] * extra_uv_scale[0],
                                    v.tex_coord[1] * extra_uv_scale[1],
                                    v.tex_coord_extra[0],
                                    v.tex_coord_extra[1],
                                ],
                            })
                            .collect();
                        let evb = gpu.device().create_buffer(&wgpu::BufferDescriptor {
                            label: Some(&format!("puppet-sub-vb-{}-{sub_i}", obj.name)),
                            size: (everts.len() * size_of::<SceneVertex>()) as u64,
                            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                            mapped_at_creation: false,
                        });
                        gpu.queue()
                            .write_buffer(&evb, 0, SceneVertex::slice_as_bytes(&everts));
                        let mut epadded = extra_sub.indices.clone();
                        if epadded.len() % 2 != 0 {
                            epadded.push(0);
                        }
                        let eib_bytes: Vec<u8> =
                            epadded.iter().flat_map(|i| i.to_le_bytes()).collect();
                        let eib = gpu.device().create_buffer(&wgpu::BufferDescriptor {
                            label: Some(&format!("puppet-sub-ib-{}-{sub_i}", obj.name)),
                            size: eib_bytes.len() as u64,
                            usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
                            mapped_at_creation: false,
                        });
                        gpu.queue().write_buffer(&eib, 0, &eib_bytes);

                        extra_mat.cullmode = Some("nocull".to_string());
                        let extra_blend = blend_state_from_we(extra_mat.blending.as_deref());
                        match compile_material_pass(
                            gpu,
                            assets,
                            &format!("puppet-sub-{}-{sub_i}", obj.name),
                            &extra_mat,
                            extra_textures,
                            &[],
                            &user_props,
                            OFFSCREEN_FORMAT,
                            extra_blend,
                            None,
                            PassTarget::Offscreen(Arc::clone(cm_rt)),
                            Some(PassGeometry::PuppetMesh),
                            &mut tex_cache,
                            &fallback_white,
                            &mut pipeline_cache,
                            &mut stats,
                        ) {
                            Ok(epass) => secondary_puppets.push(PreparedPuppetChannelmap {
                                submesh: PreparedModelSubmesh {
                                    vertex_buffer: evb,
                                    index_buffer: eib,
                                    index_count: extra_sub.indices.len() as u32,
                                    pass: epass,
                                },
                                target_rt: Arc::clone(cm_rt),
                                ortho: channelmap_ortho,
                            }),
                            Err(err) => {
                                tracing::warn!(
                                    layer = %obj.name,
                                    submesh = sub_i + 1,
                                    material = %extra_sub.material_path,
                                    error = %err,
                                    "failed to compile secondary puppet submesh"
                                );
                            }
                        }
                    }
                }
                let _ = base_puppet_tex0;

                puppet_vb = Some(pvb);
                puppet_ib = Some(pib);
                puppet_index_count = submesh.indices.len() as u32;
                puppet_rig = rig;
                stats.puppets_loaded += 1;
            } else if prepared_passes.is_empty() {
                // Non-puppet layer with 0 compiled effect passes: draw base quad straight to SceneOutput.
                let eff_blending =
                    effective_we_blending(obj.color_blend_mode, mat_pass.blending.as_deref());
                let alpha_mode = alpha_output_mode_for_blending(eff_blending);
                let mut base_mat_storage = None;
                let base_mat_ref: &MaterialPass = if alpha_mode != 0 {
                    let mut m = mat_pass.clone();
                    m.combos.insert(
                        "FRAME_ALPHA_OUTPUT_MODE".to_string(),
                        Value::from(alpha_mode),
                    );
                    base_mat_storage.insert(m)
                } else {
                    &mat_pass
                };
                let blend = blend_state_from_we(eff_blending);
                let layer_depth = if obj.fullscreen == Some(true)
                    || model_def.as_ref().and_then(|m| m.fullscreen) == Some(true)
                    || is_fullscreen_compose
                    || mat_pass.depthtest.as_deref() == Some("disabled")
                {
                    make_depth_stencil(has_depth, false, wgpu::CompareFunction::Always)
                } else {
                    make_depth_stencil(has_depth, false, wgpu::CompareFunction::LessEqual)
                };
                let base_pass = match compile_material_pass(
                    gpu,
                    assets,
                    &format!("base-{}", obj.name),
                    base_mat_ref,
                    base_textures,
                    &spritesheet_pages,
                    &user_props,
                    scene_draw_format,
                    blend,
                    layer_depth,
                    PassTarget::SceneOutput,
                    None,
                    &mut tex_cache,
                    &fallback_white,
                    &mut pipeline_cache,
                    &mut stats,
                ) {
                    Ok(pass) => pass,
                    Err(err) => {
                        tracing::warn!(
                            layer = %obj.name,
                            error = %err,
                            "skipping layer whose base material failed to compile"
                        );
                        skipped_layers
                            .push(format!("[{idx}] {:?} (base compile: {err})", obj.name));
                        continue;
                    }
                };
                prepared_passes.push(base_pass);
            }

            let fullscreen = obj.fullscreen.unwrap_or(false)
                || model_def
                    .as_ref()
                    .and_then(|m| m.fullscreen)
                    .unwrap_or(false)
                || is_fullscreen_compose;
            let layer_uses_audio = prepared_passes.iter().any(|p| {
                p.vs_uniforms
                    .uniforms
                    .iter()
                    .chain(p.fs_uniforms.uniforms.iter())
                    .any(|u| u.name.starts_with("g_AudioSpectrum"))
            });
            let skip_when_silent = is_compose && !fullscreen && layer_uses_audio;
            let scripts = if composite_source.is_some() {
                // The original layer already runs them.
                LayerScripts::default()
            } else {
                compile_layer_scripts(
                    &mut script_engine,
                    (ortho_w, ortho_h),
                    &user_props,
                    &doc.objects,
                    obj,
                    initial_visible,
                    origin,
                    scale,
                    angles,
                    color,
                    alpha,
                    "",
                    puppet_rig.as_ref(),
                    &mut stats,
                )
            };
            let init_vis = scripts
                .visible
                .as_ref()
                .map_or(initial_visible, |s| s.current.get());
            let timelines =
                LayerTimelines::from_object(obj, init_vis, origin, scale, angles, color, alpha);
            if let (Some(ss), Some(se)) = (&spritesheet_anim, script_engine.as_mut()) {
                se.set_layer_texture_animation(&obj.name, ss.frames.len(), ss.total_duration);
            }

            node_doc_indices.push(doc_layer_idx);
            node_obj_indices.push(idx);
            nodes.push(SceneNode::Image(Box::new(PreparedLayer {
                name: obj.name.clone(),
                visible: Cell::new(init_vis),
                origin: Cell::new(origin),
                scale: Cell::new(scale),
                angles: Cell::new(angles),
                parent_transform: Cell::new(parent_transform),
                local_ortho,
                parallax_depth,
                color: Cell::new(color),
                brightness,
                alpha: Cell::new(alpha),
                fullscreen,
                is_billboard_sprite: obj.sprite.is_some(),
                camera_relative: obj.camerarelative.unwrap_or(false),
                skip_when_silent,
                capture_scene_into,
                clear_rt_before_passes,
                composite_into,
                vertex_buffer,
                unpadded_vertex_buffer,
                rt_size: [rt_w as f32, rt_h as f32],
                puppet_vb,
                puppet_ib,
                puppet_index_count,
                puppet_rig,
                secondary_puppets,
                spritesheet: spritesheet_anim,
                text_source: None,
                timelines,
                scripts,
                passes: prepared_passes,
            })));
        }

        // Build live parent-child & `.mdl` `MDAT` puppet-attachment transform graph across all
        // `scene.json` objects with an `id`, linking each entry to its prepared `SceneNode` when present.
        let mut node_index_by_doc_idx: HashMap<usize, usize> =
            HashMap::with_capacity(node_obj_indices.len());
        for (ni, &doc_idx) in node_obj_indices.iter().enumerate() {
            node_index_by_doc_idx.insert(doc_idx, ni);
        }
        let mut transform_entries: Vec<SceneTransformEntry> = Vec::new();
        let mut transform_by_id: HashMap<u64, usize> = HashMap::new();
        for (doc_idx, obj) in doc.objects.iter().enumerate() {
            let Some(id) = obj.id else {
                continue;
            };
            let o = obj
                .origin
                .as_ref()
                .and_then(|d| dynamic_to_vec3(d, &user_props))
                .unwrap_or([0.0; 3]);
            let s = obj
                .scale
                .as_ref()
                .and_then(|d| dynamic_to_vec3(d, &user_props))
                .unwrap_or([1.0; 3]);
            let a = obj
                .angles
                .as_ref()
                .and_then(|d| dynamic_to_vec3(d, &user_props))
                .unwrap_or([0.0; 3]);
            let static_local = Mat4::mul(
                Mat4::translate(o[0], o[1], o[2]),
                Mat4::mul(
                    Mat4::rotate_euler_xyz(a[0], a[1], a[2]),
                    Mat4::scale(s[0], s[1], s[2]),
                ),
            );
            let entry_idx = transform_entries.len();
            transform_entries.push(SceneTransformEntry {
                parent_id: obj.parent,
                attachment: obj.attachment.clone(),
                node_index: node_index_by_doc_idx.get(&doc_idx).copied(),
                static_local: Cell::new(static_local),
            });
            transform_by_id.insert(id, entry_idx);
        }
        let node_parents: Vec<Option<(u64, Option<String>)>> = node_obj_indices
            .iter()
            .map(|&doc_idx| {
                doc.objects
                    .get(doc_idx)
                    .and_then(|o| o.parent.map(|pid| (pid, o.attachment.clone())))
            })
            .collect();
        let has_parented_nodes = node_parents.iter().any(Option::is_some);
        let transform_scratch = RefCell::new(TransformEvalScratch {
            world_mats: vec![Mat4::identity(); transform_entries.len()],
            visit_state: vec![0u8; transform_entries.len()],
            blend_overrides: Vec::new(),
        });

        // Place shadow-casting lights first (slots 0..4) so all up to 4 shadow lights fit in the atlas.
        lights.sort_by_key(|l| !l.cast_shadow);

        // Pre-compile any dynamic assets referenced by `engine.registerAsset('...')` so
        // `thisScene.createLayer(...)` spawns coins/sprites/particles at runtime with zero disk I/O
        // and without retaining `.pkg` archive bytes in RAM.
        let mut dynamic_templates: HashMap<String, DynamicAssetTemplate> = HashMap::new();
        for asset_path in collect_registered_assets(&doc) {
            let key = normalize_asset_key(&asset_path);
            if dynamic_templates.contains_key(&key) {
                continue;
            }
            if let Some(tpl) = load_dynamic_asset_template(
                gpu,
                assets,
                &asset_path,
                &user_props,
                ortho_w,
                ortho_h,
                doc.general
                    .perspectiveoverridefov
                    .or(doc.general.fov)
                    .unwrap_or(50.0)
                    .clamp(10.0, 160.0),
                scene_draw_format,
                has_depth,
                max_uncompressed_tex_dim,
                &mut tex_cache,
                &fallback_white,
                &fallback_particle,
                &mut pipeline_cache,
                &mut stats,
            ) {
                dynamic_templates.insert(key, tpl);
            }
        }

        // Apply any cross-layer writes made during `init()` / `applyUserProperties()`
        // (e.g. selecting active character/background variants and initializing score labels).
        let mut initial_layer_ops = Vec::new();
        let mut initial_sound_triggers = Vec::new();
        let mut initial_sound_ops = Vec::new();
        if let Some(ref mut se) = script_engine {
            let ops = se.take_scene_ops();
            initial_layer_ops = ops.layer_ops;
            initial_sound_triggers = ops.sound_triggers;
            initial_sound_ops = ops.sound_ops;
            apply_effect_ops(&nodes, &ops.effect_ops);
            apply_anim_ops(&nodes, &ops.anim_ops);
            let init_muts = se.take_layer_mutations();
            apply_layer_mutations(&nodes, &mut [], &transform_entries, &transform_by_id, &init_muts);
        }

        // Flush any remaining texture/buffer uploads and wait once so `wgpu` reclaims load-time staging buffers.
        gpu.flush_uploads();

        // Only allocate `scene_blit` if `scene_rt` is active AND no trailing fullscreen compose
        // pass wrote directly to `PassTarget::FinalSwapchain`.
        let scene_blit = if !used_direct_swapchain_final && let Some(rt) = &scene_rt {
            Some(create_scene_blit_pass(
                gpu.device(),
                rt,
                target_format,
                quality.color,
            ))
        } else {
            None
        };
        let scene_bloom = if active_bloom && let Some(rt) = &scene_rt {
            Some(create_scene_bloom_pass(
                gpu,
                rt,
                target_format,
                bloom_threshold,
                bloom_strength,
                bloom_tint,
            ))
        } else {
            None
        };

        #[cfg(not(windows))]
        if let Some(error) = stats.unsupported_video_texture {
            return Err(RenderError::TextureUpload(error));
        }

        let report = SceneLoadReport {
            ortho_size: (ortho_w, ortho_h),
            rendered_layers: nodes.len(),
            skipped_layers,
            bc_textures: stats.bc_textures,
            uncompressed_textures: stats.uncompressed_textures,
            we_shaders_compiled: stats.we_shaders_compiled,
            fallback_shaders_used: stats.fallback_shaders_used,
            effects_loaded: stats.effects_loaded,
            effect_passes_compiled: stats.effect_passes_compiled,
            particles_loaded: stats.particles_loaded,
            puppets_loaded: stats.puppets_loaded,
            models_3d_loaded: stats.models_3d_loaded,
            texts_loaded: stats.texts_loaded,
            scripts_loaded: stats.scripts_loaded,
            sounds_loaded: stats.sounds_loaded,
            lights_loaded: stats.lights_loaded,
            effects_skipped: stats.effects_skipped,
        };

        let shader_uses_audio = nodes.iter().any(|n| match n {
            SceneNode::Image(layer) => layer.passes.iter().any(|p| {
                p.vs_uniforms
                    .uniforms
                    .iter()
                    .chain(p.fs_uniforms.uniforms.iter())
                    .any(|u| u.name.starts_with("g_AudioSpectrum"))
            }),
            SceneNode::Model3D(m3d) => m3d.submeshes.iter().any(|s| {
                s.pass
                    .vs_uniforms
                    .uniforms
                    .iter()
                    .chain(s.pass.fs_uniforms.uniforms.iter())
                    .any(|u| u.name.starts_with("g_AudioSpectrum"))
            }),
            SceneNode::Particle(_) | SceneNode::Text(_) | SceneNode::ScriptController(_) => false,
        });
        let script_uses_audio = script_engine
            .as_ref()
            .is_some_and(SceneScriptEngine::uses_audio);
        let uses_audio = shader_uses_audio || script_uses_audio;
        let uses_media = script_engine
            .as_ref()
            .is_some_and(SceneScriptEngine::uses_media);
        let uses_pointer_buttons = nodes.iter().any(|n| match n {
            SceneNode::Image(layer) => layer.passes.iter().any(|p| {
                p.vs_uniforms
                    .uniforms
                    .iter()
                    .chain(p.fs_uniforms.uniforms.iter())
                    .any(|u| u.name == "g_PointerState")
            }),
            SceneNode::Model3D(m3d) => m3d.submeshes.iter().any(|s| {
                s.pass
                    .vs_uniforms
                    .uniforms
                    .iter()
                    .chain(s.pass.fs_uniforms.uniforms.iter())
                    .any(|u| u.name == "g_PointerState")
            }),
            SceneNode::Particle(_) | SceneNode::Text(_) | SceneNode::ScriptController(_) => false,
        });

        let uses_pointer_position = nodes.iter().any(|n| match n {
            SceneNode::Image(layer) => layer.passes.iter().any(|p| {
                p.vs_uniforms
                    .uniforms
                    .iter()
                    .chain(p.fs_uniforms.uniforms.iter())
                    .any(|u| u.name == "g_PointerPosition" || u.name == "g_PointerPositionLast")
            }),
            SceneNode::Model3D(m3d) => m3d.submeshes.iter().any(|s| {
                s.pass
                    .vs_uniforms
                    .uniforms
                    .iter()
                    .chain(s.pass.fs_uniforms.uniforms.iter())
                    .any(|u| u.name == "g_PointerPosition" || u.name == "g_PointerPositionLast")
            }),
            SceneNode::Particle(pl) => pl.layer.uses_cursor(),
            SceneNode::Text(_) | SceneNode::ScriptController(_) => false,
        });

        Ok(Self {
            ortho_width: ortho_w as f32,
            ortho_height: ortho_h as f32,
            alignment: quality.alignment,
            skip_text: quality.skip_text,
            camera_mode,
            camera_path,
            zoom,
            clear_color,
            clear_enabled,
            ambient_color,
            skylight_color,
            fog_distance_color,
            fog_distance_params,
            lights,
            parallax_enabled,
            parallax_amount,
            parallax_delay,
            parallax_mouse_influence,
            parallax_cursor: Cell::new([0.5, 0.5]),
            target_format,
            has_depth,
            depth_target: RefCell::new(None),
            reflection_target,
            shadow_map,
            ssao_pass,
            video_textures: stats.video_textures,
            ndc_quad_vb,
            scene_rt,
            refract_bg_rt,
            scene_blit,
            scene_bloom,
            bloom_rt_populated: Cell::new(false),
            nodes,
            node_doc_indices,
            transform_entries,
            transform_by_id,
            node_parents,
            has_parented_nodes,
            transform_scratch,
            dynamic_templates,
            dynamic_nodes: RefCell::new(Vec::new()),
            pending_layer_ops: RefCell::new(initial_layer_ops),
            pending_sound_triggers: RefCell::new(initial_sound_triggers),
            pending_sound_ops: RefCell::new(initial_sound_ops),
            dyn_seed_counter: Cell::new(1),
            sound_specs,
            uses_audio,
            uses_media,
            uses_pointer_buttons,
            uses_pointer_position,
            audio_spectrum: RefCell::new(AudioSpectrumSnapshot::SILENT),
            script_engine: script_engine.map(RefCell::new),
            last_time_sec: Cell::new(None),
            last_pointer: Cell::new(None),
            pointer_state: Cell::new([0.0; 4]),
            ubo_scratch: RefCell::new(Vec::with_capacity(2048)),
            glass_shm_cache: RefCell::new(None),
            report,
        })
    }

    /// Returns `true` if any compiled shader or script in this scene references audio data.
    #[must_use]
    pub const fn uses_audio(&self) -> bool {
        self.uses_audio
    }

    /// Returns `true` if any compiled SceneScript exports `mediaPropertiesChanged`
    /// or `mediaPlaybackChanged` (indicating Windows SMTC media monitoring should run).
    #[must_use]
    pub const fn uses_media(&self) -> bool {
        self.uses_media
    }

}

#[derive(Default)]
pub(super) struct LoadStats {
    pub(super) bc_textures: usize,
    pub(super) uncompressed_textures: usize,
    pub(super) we_shaders_compiled: usize,
    pub(super) fallback_shaders_used: usize,
    pub(super) effects_loaded: usize,
    pub(super) effect_passes_compiled: usize,
    pub(super) particles_loaded: usize,
    pub(super) puppets_loaded: usize,
    pub(super) models_3d_loaded: usize,
    pub(super) texts_loaded: usize,
    pub(super) scripts_loaded: usize,
    pub(super) sounds_loaded: usize,
    pub(super) lights_loaded: usize,
    pub(super) effects_skipped: Vec<String>,
    #[cfg(not(windows))]
    pub(super) unsupported_video_texture: Option<String>,
    pub(super) video_textures: Vec<(Arc<GpuTexture>, VideoTexturePlayer)>,
    pub(super) max_video_tex_dim: Option<u32>,
}

