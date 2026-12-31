use super::*;

#[allow(clippy::too_many_arguments)]
pub(super) fn build_layer_effect_passes(
    gpu: &GpuContext,
    assets: &SceneAssetSource,
    layer_name: &str,
    visible_effects: &[&frame_scene::SceneEffect],
    direct_base_tex: Option<&Arc<GpuTexture>>,
    rt_pool: &mut RenderTargetPool,
    rt_max_dim: u32,
    scene_rt: Option<&Arc<GpuTexture>>,
    layer_rt_size: (u32, u32),
    final_output_target: PassTarget,
    final_output_format: wgpu::TextureFormat,
    scene_depth_stencil: Option<wgpu::DepthStencilState>,
    layer_blending: Option<&str>,
    is_compose: bool,
    final_to_offscreen: bool,
    user_props: &BTreeMap<String, Value>,
    all_objects: &[SceneObject],
    canvas_size: (u32, u32),
    layer_info: &ScriptLayerInfo,
    script_engine: &mut Option<SceneScriptEngine>,
    tex_cache: &mut HashMap<String, Arc<GpuTexture>>,
    fallback_white: &Arc<GpuTexture>,
    max_uncompressed_tex_dim: Option<u32>,
    pipeline_cache: &mut PipelineCachePool,
    stats: &mut LoadStats,
) -> (Vec<CompiledPass>, Option<Arc<GpuTexture>>, bool) {
    // Parse all effect definitions upfront so we know which effect is truly the final one.
    let mut parsed_effects: Vec<(&frame_scene::SceneEffect, EffectDefinition)> = Vec::new();
    for &eff in visible_effects {
        let Some(text) = assets.read_text(&eff.file) else {
            stats.effects_skipped.push(format!(
                "{layer_name}: `{}` (effect.json not found)",
                eff.file
            ));
            continue;
        };
        match EffectDefinition::parse_str(&text) {
            Ok(def) if !def.passes.is_empty() => parsed_effects.push((eff, def)),
            Ok(_) => stats
                .effects_skipped
                .push(format!("{layer_name}: `{}` (0 passes)", eff.file)),
            Err(err) => stats
                .effects_skipped
                .push(format!("{layer_name}: `{}` (parse error: {err})", eff.file)),
        }
    }

    if parsed_effects.is_empty() {
        return (Vec::new(), None, false);
    }

    // Determine whether pass 0 can read directly from its source texture without an extra copy pass:
    // - Non-compose layers with an unpadded `direct_base_tex` sample `direct_base_tex` -> `ping_a`
    //   (always hazard-free because `direct_base_tex` is never a render target).
    // - Multi-effect fullscreen compose layers (`parsed_effects.len() >= 2`) sample `scene_rt` -> `ping_a`
    //   in effect 0, then switch `prev_rt` to `ping_a` before the final effect writes back to `scene_rt`!
    // `ping_a` (slot 0) and `ping_b` (slot 1) are lazily resolved from `rt_pool` ONLY on first use.
    let mut all_passes: Vec<CompiledPass> = Vec::new();
    let (mut prev_rt, mut next_rt, used_direct_input) = if let Some(base_tex) = direct_base_tex {
        (
            LazyRtRef::Concrete(Arc::clone(base_tex)),
            LazyRtRef::PoolSlot(0),
            true,
        )
    } else if is_compose
        && parsed_effects.len() >= 2
        && let Some(srt) = scene_rt
    {
        (
            LazyRtRef::Concrete(Arc::clone(srt)),
            LazyRtRef::PoolSlot(0),
            true,
        )
    } else {
        (LazyRtRef::PoolSlot(0), LazyRtRef::PoolSlot(1), false)
    };
    let spare_rt = LazyRtRef::PoolSlot(1);
    let mut first_direct_swap = used_direct_input;
    let total_effects = parsed_effects.len();

    for (eff_idx, (scene_eff, eff_def)) in parsed_effects.into_iter().enumerate() {
        let is_last_effect = eff_idx + 1 == total_effects;

        // Identify FBOs that carry persistent temporal state across frames (either explicitly marked
        // `unique: true` or read in a pass `bind` before any pass in this effect writes to them,
        // such as `cursorripple`'s `_rt_EightBuffer1` / `_rt_EightBuffer2` simulation ping-pong).
        let mut stateful_fbos: std::collections::HashSet<String> = std::collections::HashSet::new();
        {
            let mut written: std::collections::HashSet<String> = std::collections::HashSet::new();
            for p in &eff_def.passes {
                for b in &p.bind {
                    if !b.name.is_empty() && b.name != "previous" && !written.contains(&b.name) {
                        stateful_fbos.insert(b.name.clone());
                    }
                }
                if let Some(t) = p.target.as_deref()
                    && !t.is_empty()
                {
                    written.insert(t.to_string());
                }
            }
            if !stateful_fbos.is_empty() {
                // Keep all simulation buffers in a stateful effect dedicated so ping-pong never aliases.
                for fbo in &eff_def.fbos {
                    if !fbo.name.is_empty() {
                        stateful_fbos.insert(fbo.name.clone());
                    }
                }
            }
        }
        // Reuse shared named FBOs from `rt_pool` for stateless effects (`slot = 2 + fbo_idx`),
        // and allocate dedicated persistent RTs for stateful effects (`cursorripple`, fluid sim).
        let mut fbo_map: HashMap<String, Arc<GpuTexture>> = HashMap::new();
        for (fbo_idx, fbo) in eff_def.fbos.iter().enumerate() {
            if fbo.name.is_empty() {
                continue;
            }
            let (fw, fh) = if let Some(fit) = fbo.fit
                && fit > 0
            {
                let max_side = layer_rt_size.0.max(layer_rt_size.1).max(1) as f32;
                let target_max = fit.min(rt_max_dim) as f32;
                let s = (target_max / max_side).min(1.0);
                (
                    ((layer_rt_size.0 as f32 * s).round() as u32).clamp(1, rt_max_dim),
                    ((layer_rt_size.1 as f32 * s).round() as u32).clamp(1, rt_max_dim),
                )
            } else {
                let div = fbo.scale.unwrap_or(1.0).max(0.25);
                (
                    ((layer_rt_size.0 as f32 / div).round() as u32).clamp(1, rt_max_dim),
                    ((layer_rt_size.1 as f32 / div).round() as u32).clamp(1, rt_max_dim),
                )
            };
            let is_persistent = fbo.unique == Some(true) || stateful_fbos.contains(&fbo.name);
            let rt = if is_persistent {
                Arc::new(GpuTexture::render_target(
                    gpu,
                    fw,
                    fh,
                    OFFSCREEN_FORMAT,
                    &format!("rt-persist-{}-{}", layer_name, fbo.name),
                ))
            } else {
                rt_pool.get_or_alloc(gpu, fw, fh, 2 + fbo_idx)
            };
            fbo_map.insert(fbo.name.clone(), rt);
        }

        let mut effect_compiled_passes: Vec<CompiledPass> = Vec::new();
        let mut effect_failed_reason: Option<String> = None;
        let mut effect_wrote_ping_pong = false;
        let mut pending_copy: Option<(Arc<GpuTexture>, Arc<GpuTexture>)> = None;
        let pass_count = eff_def.passes.len();

        for (pass_idx, pass_spec) in eff_def.passes.iter().enumerate() {
            // Handle `command: "copy"` pass between named FBOs / previous.
            if pass_spec
                .command
                .as_deref()
                .is_some_and(|c| c.eq_ignore_ascii_case("copy"))
            {
                if let (Some(src_name), Some(dst_name)) =
                    (pass_spec.source.as_deref(), pass_spec.target.as_deref())
                {
                    let src = resolve_rt_ref(
                        src_name,
                        &prev_rt,
                        gpu,
                        rt_pool,
                        layer_rt_size,
                        scene_rt,
                        &fbo_map,
                    );
                    let dst = resolve_rt_ref(
                        dst_name,
                        &next_rt,
                        gpu,
                        rt_pool,
                        layer_rt_size,
                        scene_rt,
                        &fbo_map,
                    );
                    if let (Some(s), Some(d)) = (src, dst) {
                        pending_copy = Some((s, d));
                    }
                }
                continue;
            }

            let Some(mat_path) = pass_spec.material.as_deref() else {
                continue;
            };
            let Some(mat_text) = assets.read_effect_material_text(&scene_eff.file, mat_path) else {
                effect_failed_reason = Some(format!("missing material `{mat_path}`"));
                break;
            };
            let Ok(mat_def) = MaterialDefinition::parse_str(&mat_text) else {
                effect_failed_reason = Some(format!("invalid material JSON `{mat_path}`"));
                break;
            };
            let Some(mat_pass) = mat_def.passes.into_iter().next() else {
                effect_failed_reason = Some(format!("material `{mat_path}` has no passes"));
                break;
            };
            let Some(shader_name) = mat_pass.shader.as_deref() else {
                effect_failed_reason = Some(format!("material `{mat_path}` has no shader"));
                break;
            };
            let Some((vert_src, frag_src)) = assets.read_shader_pair(shader_name) else {
                effect_failed_reason = Some(format!("missing shader `{shader_name}`"));
                break;
            };

            let scene_override = scene_eff.passes.get(pass_idx);

            // Merge texture string references: material -> effect pass_spec -> scene_eff override.
            let max_tex_slots = mat_pass
                .textures
                .len()
                .max(pass_spec.textures.len())
                .max(scene_override.map_or(0, |o| o.textures.len()))
                .max(
                    pass_spec
                        .bind
                        .iter()
                        .map(|b| b.index + 1)
                        .max()
                        .unwrap_or(0),
                )
                .max(1);
            let mut tex_refs: Vec<Option<String>> = vec![None; max_tex_slots];
            for (i, t) in mat_pass.textures.iter().enumerate() {
                if t.is_some() {
                    tex_refs[i].clone_from(t);
                }
            }
            for (i, t) in pass_spec.textures.iter().enumerate() {
                if t.is_some() {
                    tex_refs[i].clone_from(t);
                }
            }
            if let Some(ov) = scene_override {
                for (i, t) in ov.textures.iter().enumerate() {
                    if t.is_some() {
                        tex_refs[i].clone_from(t);
                    }
                }
            }

            // Inspect shader sampler annotations (`combo`, `default`) before compiling.
            let sampler_annots = extract_sampler_annotations(&vert_src, &frag_src);
            let needed_slots = sampler_annots
                .iter()
                .map(|a| a.slot + 1)
                .max()
                .unwrap_or(0)
                .max(tex_refs.len());
            if tex_refs.len() < needed_slots {
                tex_refs.resize(needed_slots, None);
            }

            // Build merged combos.
            let mut combos: BTreeMap<String, i64> = BTreeMap::new();
            for (k, v) in &mat_pass.combos {
                combos.insert(k.clone(), json_to_combo_i64(v, user_props));
            }
            for (k, v) in &pass_spec.combos {
                combos.insert(k.clone(), json_to_combo_i64(v, user_props));
            }
            if let Some(ov) = scene_override {
                for (k, v) in &ov.combos {
                    combos.insert(k.clone(), json_to_combo_i64(v, user_props));
                }
            }

            // Resolve every texture slot into a concrete `Arc<GpuTexture>` (RT or static `.tex`).
            let mut resolved_textures: Vec<Arc<GpuTexture>> =
                vec![Arc::clone(fallback_white); tex_refs.len()];
            let mut slot_is_bound: Vec<bool> = vec![false; tex_refs.len()];

            // First, bind static texture refs / `_rt_*` refs from `tex_refs`.
            for (slot, opt_ref) in tex_refs.iter().enumerate() {
                if let Some(tref) = opt_ref {
                    if let Some(rt) = resolve_rt_ref(
                        tref,
                        &prev_rt,
                        gpu,
                        rt_pool,
                        layer_rt_size,
                        scene_rt,
                        &fbo_map,
                    ) {
                        resolved_textures[slot] = rt;
                        slot_is_bound[slot] = true;
                    } else if let Some(gpu_tex) = try_load_or_cache_texture(
                        gpu,
                        assets,
                        tref,
                        tex_cache,
                        max_uncompressed_tex_dim,
                        stats,
                    ) {
                        resolved_textures[slot] = gpu_tex;
                        slot_is_bound[slot] = true;
                    } else if tref.starts_with(COMPOSITE_KEY_PREFIX) {
                        // The source layer could not be prepared: blend with this layer itself.
                        resolved_textures[slot] = prev_rt.resolve(gpu, rt_pool, layer_rt_size);
                        slot_is_bound[slot] = true;
                    }
                }
            }

            // Next, apply explicit `pass_spec.bind` entries (e.g. `previous` -> slot 0/1, `_rt_*`).
            for b in &pass_spec.bind {
                if b.index >= resolved_textures.len() {
                    resolved_textures.resize(b.index + 1, Arc::clone(fallback_white));
                    slot_is_bound.resize(b.index + 1, false);
                }
                if let Some(rt) = resolve_rt_ref(
                    &b.name,
                    &prev_rt,
                    gpu,
                    rt_pool,
                    layer_rt_size,
                    scene_rt,
                    &fbo_map,
                ) {
                    resolved_textures[b.index] = rt;
                    slot_is_bound[b.index] = true;
                }
            }

            // Default slot 0 to `prev_rt` if nothing was bound to slot 0 yet (standard WE single-pass effects).
            if !slot_is_bound.is_empty() && !slot_is_bound[0] {
                resolved_textures[0] = prev_rt.resolve(gpu, rt_pool, layer_rt_size);
                slot_is_bound[0] = true;
            }

            // Fill remaining unbound slots from inline shader `"default"` texture annotations
            // (e.g. `util/noise`, `util/clouds_256`, `_rt_FullFrameBuffer`) and activate `"combo"` flags.
            // Note: fallback placeholder textures (`util/white`, `util/black`) do NOT activate
            // optional feature combos (such as `OPACITYMASK` or `MASK`) when the material/scene
            // pass did not bind a real texture to that slot.
            for annot in &sampler_annots {
                let slot = annot.slot;
                let was_explicitly_bound = slot < slot_is_bound.len() && slot_is_bound[slot];
                let mut bound_from_rt = false;
                if slot < slot_is_bound.len()
                    && !slot_is_bound[slot]
                    && let Some(def_tex) = annot.default_texture.as_deref()
                {
                    if let Some(rt) = resolve_rt_ref(
                        def_tex,
                        &prev_rt,
                        gpu,
                        rt_pool,
                        layer_rt_size,
                        scene_rt,
                        &fbo_map,
                    ) {
                        resolved_textures[slot] = rt;
                        slot_is_bound[slot] = true;
                        bound_from_rt = true;
                    } else if let Some(gpu_tex) = try_load_or_cache_texture(
                        gpu,
                        assets,
                        def_tex,
                        tex_cache,
                        max_uncompressed_tex_dim,
                        stats,
                    ) {
                        resolved_textures[slot] = gpu_tex;
                        slot_is_bound[slot] = true;
                    }
                }
                if let Some(combo_key) = &annot.combo_name {
                    let is_bound = was_explicitly_bound || bound_from_rt;
                    combos
                        .entry(combo_key.clone())
                        .or_insert(i64::from(is_bound));
                }
            }

            // Disable `COPYBG` unless `scene_rt` is available.
            if scene_rt.is_none() {
                combos.insert("COPYBG".to_string(), 0);
            }

            // Merge `usershadervalues` and `constantshadervalues` (resolving DynamicValue objects
            // against `user_props` and compiling any inline `constantshadervalues.*.script` SceneScripts).
            let mut constants: BTreeMap<String, Value> = BTreeMap::new();
            apply_user_shader_values(&mat_pass.usershadervalues, user_props, &mut constants);
            let mut raw_const_scripts: BTreeMap<String, Value> = BTreeMap::new();
            let mut raw_const_anims: BTreeMap<String, Value> = BTreeMap::new();
            for (k, v) in &mat_pass.constantshadervalues {
                constants.insert(k.clone(), resolve_maybe_dynamic(v, user_props));
                if v.get("script").and_then(Value::as_str).is_some() {
                    raw_const_scripts.insert(k.clone(), v.clone());
                }
                if v.get("animation").is_some() {
                    raw_const_anims.insert(k.clone(), v.clone());
                }
            }
            for (k, v) in &pass_spec.constantshadervalues {
                constants.insert(k.clone(), resolve_maybe_dynamic(v, user_props));
                if v.get("script").and_then(Value::as_str).is_some() {
                    raw_const_scripts.insert(k.clone(), v.clone());
                }
                if v.get("animation").is_some() {
                    raw_const_anims.insert(k.clone(), v.clone());
                }
            }
            if let Some(ov) = scene_override {
                for (k, v) in &ov.constantshadervalues {
                    constants.insert(k.clone(), resolve_maybe_dynamic(v, user_props));
                    if v.get("script").and_then(Value::as_str).is_some() {
                        raw_const_scripts.insert(k.clone(), v.clone());
                    }
                    if v.get("animation").is_some() {
                        raw_const_anims.insert(k.clone(), v.clone());
                    }
                }
            }

            let mut animated_constants: Vec<AnimatedConstant> = Vec::new();
            for (k, raw_v) in &raw_const_anims {
                if let Some(resolved) = constants.get(k)
                    && let Some(ac) = extract_animated_constant(k, raw_v, resolved)
                {
                    animated_constants.push(ac);
                }
            }

            let mut scripted_constants: Vec<(String, ScriptHandle, Cell<f32>)> = Vec::new();
            for (k, raw_v) in &raw_const_scripts {
                if let Some(src) = raw_v.get("script").and_then(Value::as_str)
                    && let Some(se) =
                        ensure_script_engine(script_engine, canvas_size, user_props, all_objects)
                {
                    let base_f = constants
                        .get(k)
                        .and_then(|v| match v {
                            Value::Number(n) => n.as_f64().map(|f| f as f32),
                            Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
                            Value::String(s) => s.trim().parse::<f32>().ok(),
                            _ => None,
                        })
                        .unwrap_or(1.0);
                    let sp = raw_v.get("scriptproperties");
                    match se.compile_property(
                        &format!("{layer_name}.{shader_name}.{k}"),
                        src,
                        sp,
                        user_props,
                        &ScriptValue::Float(base_f),
                        layer_info,
                    ) {
                        Ok((handle, init_val)) => {
                            let init_f = match init_val {
                                ScriptValue::Float(v) => v,
                                _ => base_f,
                            };
                            scripted_constants.push((k.clone(), handle, Cell::new(init_f)));
                            stats.scripts_loaded += 1;
                        }
                        Err(err) => tracing::warn!("{err}"),
                    }
                }
            }

            let is_last_pass_of_effect = pass_idx + 1 == pass_count;
            let composites_to_scene = pass_spec.target.is_none()
                && is_last_effect
                && is_last_pass_of_effect
                && !final_to_offscreen
                && !is_compose;
            if composites_to_scene {
                let alpha_mode = alpha_output_mode_for_blending(layer_blending);
                if alpha_mode != 0 {
                    combos.insert("FRAME_ALPHA_OUTPUT_MODE".to_string(), alpha_mode);
                }
            }

            // Translate the effect shader pair via `naga`.
            let (vs_meta, fs_meta) =
                match translate_we_shader_pair(&vert_src, &frag_src, &combos, |inc| {
                    assets.read_shader_include(inc)
                }) {
                    Ok((vs, fs)) => {
                        let varyings_ok = fs
                            .varying_locations
                            .keys()
                            .all(|k| vs.varying_locations.contains_key(k));
                        if !varyings_ok {
                            effect_failed_reason =
                                Some(format!("unmatched FS varyings in `{shader_name}`"));
                            break;
                        }
                        (vs, fs)
                    }
                    Err(err) => {
                        effect_failed_reason = Some(format!("shader `{shader_name}`: {err}"));
                        break;
                    }
                };

            // Decide output target, format, blend state, and geometry.
            let (pass_target, pass_format, pass_blend) = if let Some(target_name) =
                pass_spec.target.as_deref()
            {
                let Some(fbo_rt) = resolve_rt_ref(
                    target_name,
                    &next_rt,
                    gpu,
                    rt_pool,
                    layer_rt_size,
                    scene_rt,
                    &fbo_map,
                ) else {
                    effect_failed_reason = Some(format!("unknown FBO target `{target_name}`"));
                    break;
                };
                (
                    PassTarget::Offscreen(fbo_rt),
                    OFFSCREEN_FORMAT,
                    wgpu::BlendState::REPLACE,
                )
            } else if is_last_effect && is_last_pass_of_effect && !final_to_offscreen {
                let blend = if is_compose {
                    wgpu::BlendState::REPLACE
                } else {
                    blend_state_from_we(layer_blending)
                };
                (final_output_target.clone(), final_output_format, blend)
            } else {
                effect_wrote_ping_pong = true;
                let dst_rt = next_rt.resolve(gpu, rt_pool, layer_rt_size);
                (
                    PassTarget::Offscreen(dst_rt),
                    OFFSCREEN_FORMAT,
                    wgpu::BlendState::REPLACE,
                )
            };

            let geometry = if pass_spec.target.is_some() || !vert_uses_mvp_in_main(&vert_src) {
                PassGeometry::NdcQuad
            } else if eff_idx == 0 && pass_idx == 0 && used_direct_input && !is_compose {
                PassGeometry::LayerQuad
            } else {
                // Any effect pass reading from an offscreen RT (`ping_a`/`ping_b`/`scene_rt`) must
                // use unpadded `[0..1]` UVs so non-power-of-two `.tex` padding (`uv_scale`) is
                // never compounded across multi-pass effect chains.
                PassGeometry::LayerQuadUnpadded
            };

            let mut pass_pre_copies: Vec<(Arc<GpuTexture>, Arc<GpuTexture>)> =
                pending_copy.take().into_iter().collect();
            // Prevent wgpu read-write texture usage hazards (`RESOURCE` + `COLOR_TARGET` in the
            // same render pass, e.g. a final effect pass writing into `scene-full-framebuffer`
            // while sampling `_rt_FullFrameBuffer`): copy the target into a scratch RT first.
            let target_rt_opt: Option<Arc<GpuTexture>> = match &pass_target {
                PassTarget::SceneOutput => scene_rt.cloned(),
                PassTarget::Offscreen(rt) => Some(Arc::clone(rt)),
                PassTarget::FinalSwapchain => None,
            };
            if let Some(target_rt) = target_rt_opt
                && resolved_textures.iter().any(|t| Arc::ptr_eq(t, &target_rt))
            {
                let mut snap = None;
                for slot in 0..32usize {
                    let cand = rt_pool.get_or_alloc(
                        gpu,
                        target_rt.texture_size.0,
                        target_rt.texture_size.1,
                        slot,
                    );
                    if !Arc::ptr_eq(&cand, &target_rt)
                        && !resolved_textures.iter().any(|t| Arc::ptr_eq(t, &cand))
                    {
                        snap = Some(cand);
                        break;
                    }
                }
                if let Some(snap_rt) = snap {
                    for tex in &mut resolved_textures {
                        if Arc::ptr_eq(tex, &target_rt) {
                            *tex = Arc::clone(&snap_rt);
                        }
                    }
                    pass_pre_copies.push((target_rt, snap_rt));
                }
            }

            let pass_depth = if matches!(pass_target, PassTarget::SceneOutput) {
                scene_depth_stencil.clone()
            } else {
                None
            };
            let compiled = match build_compiled_pass(
                gpu.device(),
                &format!("eff-{layer_name}-{shader_name}"),
                vs_meta,
                fs_meta,
                resolved_textures,
                &[],
                constants,
                scripted_constants,
                animated_constants,
                pass_format,
                pass_blend,
                wgpu::ColorWrites::ALL,
                pass_depth,
                // 2D image/compose layers can be horizontally or vertically mirrored via negative
                // `scale` (e.g. `scale.x < 0`), flipping triangle winding — never backface-cull them.
                Some("nocull"),
                geometry,
                pass_target,
                pass_pre_copies,
                fallback_white,
                pipeline_cache,
            ) {
                Ok(mut c) => {
                    c.effect_name = scene_eff
                        .name
                        .clone()
                        .filter(|s| !s.is_empty())
                        .or_else(|| Some(scene_eff.file.clone()));
                    c
                }
                Err(err) => {
                    effect_failed_reason = Some(format!("wgpu pipeline `{shader_name}`: {err}"));
                    break;
                }
            };
            effect_compiled_passes.push(compiled);
        }

        if let Some(reason) = effect_failed_reason {
            stats
                .effects_skipped
                .push(format!("{layer_name}: `{}` ({reason})", scene_eff.file));
            continue;
        }

        if !effect_compiled_passes.is_empty() {
            stats.effects_loaded += 1;
            stats.effect_passes_compiled += effect_compiled_passes.len();
            stats.we_shaders_compiled += effect_compiled_passes.len();
            all_passes.append(&mut effect_compiled_passes);
            if effect_wrote_ping_pong {
                if first_direct_swap {
                    prev_rt = next_rt.clone();
                    next_rt = spare_rt.clone();
                    first_direct_swap = false;
                } else {
                    std::mem::swap(&mut prev_rt, &mut next_rt);
                }
            }
        }
    }

    // Safety guarantee: if a later effect failed after an earlier effect wrote to `prev_rt`
    // (ping-pong), ensure the last pass actually writes to `SceneOutput` (unless caller
    // requested `final_to_offscreen` for a downstream puppet mesh pass)!
    if !final_to_offscreen
        && let Some(last) = all_passes.last()
        && matches!(last.target, PassTarget::Offscreen(_))
    {
        // Append a lightweight passthrough sprite draw from `prev_rt` -> `SceneOutput`.
        let mut passthrough_combos = BTreeMap::new();
        if !is_compose {
            let alpha_mode = alpha_output_mode_for_blending(layer_blending);
            if alpha_mode != 0 {
                passthrough_combos.insert("FRAME_ALPHA_OUTPUT_MODE".to_string(), alpha_mode);
            }
        }
        if let Ok((vs_meta, fs_meta)) = translate_we_shader_pair(
            FALLBACK_SPRITE_VERT_WE,
            FALLBACK_SPRITE_FRAG_WE,
            &passthrough_combos,
            |_| None,
        ) {
            let blend = if is_compose {
                wgpu::BlendState::REPLACE
            } else {
                blend_state_from_we(layer_blending)
            };
            let final_depth = if matches!(final_output_target, PassTarget::SceneOutput) {
                scene_depth_stencil.clone()
            } else {
                None
            };
            if let Ok(passthrough) = build_compiled_pass(
                gpu.device(),
                &format!("eff-final-{layer_name}"),
                vs_meta,
                fs_meta,
                vec![prev_rt.resolve(gpu, rt_pool, layer_rt_size)],
                &[],
                BTreeMap::new(),
                Vec::new(),
                Vec::new(),
                final_output_format,
                blend,
                wgpu::ColorWrites::ALL,
                final_depth,
                Some("nocull"),
                if is_compose {
                    PassGeometry::NdcQuad
                } else {
                    PassGeometry::LayerQuad
                },
                final_output_target,
                Vec::new(),
                fallback_white,
                pipeline_cache,
            ) {
                all_passes.push(passthrough);
            }
        }
    }

    let final_rt = if final_to_offscreen && !all_passes.is_empty() {
        Some(prev_rt.resolve(gpu, rt_pool, layer_rt_size))
    } else {
        None
    };
    (all_passes, final_rt, used_direct_input)
}

pub(super) fn make_depth_stencil(
    enabled: bool,
    write: bool,
    compare: wgpu::CompareFunction,
) -> Option<wgpu::DepthStencilState> {
    if !enabled {
        return None;
    }
    Some(wgpu::DepthStencilState {
        format: DEPTH_FORMAT,
        depth_write_enabled: Some(write),
        depth_compare: Some(compare),
        stencil: wgpu::StencilState::default(),
        bias: wgpu::DepthBiasState::default(),
    })
}

#[allow(clippy::too_many_arguments)]
pub(super) fn compile_model3d_submesh_pass(
    gpu: &GpuContext,
    assets: &SceneAssetSource,
    label: &str,
    mat_pass: &MaterialPass,
    sub_textures: Vec<Arc<GpuTexture>>,
    user_props: &BTreeMap<String, Value>,
    all_objects: &[SceneObject],
    canvas_size: (u32, u32),
    layer_info: &ScriptLayerInfo,
    script_engine: &mut Option<SceneScriptEngine>,
    target_format: wgpu::TextureFormat,
    has_depth: bool,
    fog_distance_enabled: bool,
    shadow_map_enabled: bool,
    ssao_enabled: bool,
    rig: Option<&PuppetRig>,
    fallback_white: &Arc<GpuTexture>,
    pipeline_cache: &mut PipelineCachePool,
    stats: &mut LoadStats,
) -> Result<CompiledPass> {
    let mut combos: BTreeMap<String, i64> = BTreeMap::new();
    for (k, v) in &mat_pass.combos {
        combos.insert(k.to_ascii_uppercase(), json_to_combo_i64(v, user_props));
    }
    // Enable direct PBR lighting on 3D meshes unless explicitly disabled by the material.
    combos.entry("LIGHTING".to_string()).or_insert(1);
    combos.insert("REFLECTION".to_string(), 0);
    combos.insert("SCENESSAO".to_string(), i64::from(ssao_enabled));
    combos.insert("SOFTBLENDING".to_string(), 0);
    combos.insert("LIGHTS_SHADOW_MAPPING".to_string(), 0);
    combos.insert("LIGHTS_SHADOW_MAPPING_QUALITY".to_string(), 0);
    if shadow_map_enabled {
        combos.insert("FRAME_SHADOW_MAP".to_string(), 1);
    }
    combos.insert("LIGHTS_COOKIE".to_string(), 0);
    combos.insert("MORPHING".to_string(), 0);
    combos.insert("BLENDMODE".to_string(), 0);

    // Activate normal mapping & PBR component masks when the corresponding texture slots are bound
    // on modern `generic4`/`generic3`/`generic2` materials. Legacy `generic` explicitly declares its
    // own `NORMALMAP`/`LIGHTMAP` combos (where slot 1 can be a lightmap instead of a normalmap).
    let is_legacy_generic = mat_pass
        .shader
        .as_deref()
        .is_some_and(|s| s.eq_ignore_ascii_case("generic"));
    let has_lightmap = combos.get("LIGHTMAP").copied().unwrap_or(0) != 0;
    if !is_legacy_generic && !has_lightmap {
        if mat_pass
            .textures
            .get(1)
            .and_then(|t| t.as_deref())
            .is_some()
        {
            combos.entry("NORMALMAP".to_string()).or_insert(1);
        }
        if mat_pass
            .textures
            .get(2)
            .and_then(|t| t.as_deref())
            .is_some()
        {
            combos.entry("PBRMASKS".to_string()).or_insert(1);
            if mat_pass.constantshadervalues.contains_key("emissivecolor")
                || mat_pass
                    .constantshadervalues
                    .contains_key("emissivebrightness")
            {
                combos.entry("EMISSIVE_MAP".to_string()).or_insert(1);
            }
        }
    }
    for (slot, tex) in sub_textures.iter().enumerate() {
        combos
            .entry(format!("TEX{slot}FORMAT"))
            .or_insert(i64::from(tex.we_format_id));
    }
    if fog_distance_enabled && combos.get("FOG").copied().unwrap_or(1) != 0 {
        combos.entry("FOG_DIST".to_string()).or_insert(1);
    }
    if let Some(r) = rig {
        combos.insert("SKINNING".to_string(), 1);
        combos.insert("BONECOUNT".to_string(), r.bone_count() as i64);
    }

    let mut constants = BTreeMap::new();
    apply_user_shader_values(&mat_pass.usershadervalues, user_props, &mut constants);
    let mut scripted_constants: Vec<(String, ScriptHandle, Cell<f32>)> = Vec::new();
    let mut animated_constants: Vec<AnimatedConstant> = Vec::new();
    let shader_label = mat_pass.shader.as_deref().unwrap_or("generic4");
    for (k, v) in &mat_pass.constantshadervalues {
        let resolved = resolve_maybe_dynamic(v, user_props);
        if let Some(ac) = extract_animated_constant(k, v, &resolved) {
            animated_constants.push(ac);
        }
        if let Some(src) = v.get("script").and_then(Value::as_str)
            && let Some(se) =
                ensure_script_engine(script_engine, canvas_size, user_props, all_objects)
        {
            let base_f = match &resolved {
                Value::Number(n) => n.as_f64().unwrap_or(1.0) as f32,
                Value::Bool(b) => {
                    if *b {
                        1.0
                    } else {
                        0.0
                    }
                }
                Value::String(s) => s.trim().parse::<f32>().unwrap_or(1.0),
                _ => 1.0,
            };
            match se.compile_property(
                &format!("{label}.{shader_label}.{k}"),
                src,
                v.get("scriptproperties"),
                user_props,
                &ScriptValue::Float(base_f),
                layer_info,
            ) {
                Ok((handle, init_val)) => {
                    let init_f = match init_val {
                        ScriptValue::Float(f) => f,
                        _ => base_f,
                    };
                    scripted_constants.push((k.clone(), handle, Cell::new(init_f)));
                    stats.scripts_loaded += 1;
                }
                Err(err) => tracing::warn!("{err}"),
            }
        }
        constants.insert(k.clone(), resolved);
    }

    let (vs_meta, fs_meta, used_we) = if let Some(shader_name) = mat_pass.shader.as_deref()
        && let Some((vert_src, frag_src)) = assets.read_shader_pair(shader_name)
    {
        match translate_we_shader_pair(&vert_src, &frag_src, &combos, |inc| {
            assets.read_shader_include(inc)
        }) {
            Ok((vs, fs))
                if fs
                    .varying_locations
                    .keys()
                    .all(|k| vs.varying_locations.contains_key(k)) =>
            {
                (vs, fs, true)
            }
            Ok(_) => {
                tracing::warn!(
                    shader = %shader_name,
                    "3D WE shader pair had unmatched FS varyings; using lit 3D fallback"
                );
                let (vs, fs) = translate_we_shader_pair(
                    FALLBACK_MODEL3D_VERT_WE,
                    FALLBACK_MODEL3D_FRAG_WE,
                    &combos,
                    |_| None,
                )
                .map_err(|e| RenderError::ShaderCompile(format!("3D fallback failed: {e}")))?;
                (vs, fs, false)
            }
            Err(err) => {
                tracing::warn!(
                    shader = %shader_name,
                    error = %err,
                    "3D WE shader translation failed; using lit 3D fallback"
                );
                let (vs, fs) = translate_we_shader_pair(
                    FALLBACK_MODEL3D_VERT_WE,
                    FALLBACK_MODEL3D_FRAG_WE,
                    &combos,
                    |_| None,
                )
                .map_err(|e| RenderError::ShaderCompile(format!("3D fallback failed: {e}")))?;
                (vs, fs, false)
            }
        }
    } else {
        let (vs, fs) = translate_we_shader_pair(
            FALLBACK_MODEL3D_VERT_WE,
            FALLBACK_MODEL3D_FRAG_WE,
            &combos,
            |_| None,
        )
        .map_err(|e| RenderError::ShaderCompile(format!("3D fallback failed: {e}")))?;
        (vs, fs, false)
    };
    if used_we {
        stats.we_shaders_compiled += 1;
    } else {
        stats.fallback_shaders_used += 1;
    }

    let blending_lc = mat_pass
        .blending
        .as_deref()
        .unwrap_or("normal")
        .to_ascii_lowercase();
    let opaque_preserve_alpha = wgpu::BlendState {
        color: wgpu::BlendComponent::REPLACE,
        alpha: wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::Zero,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Add,
        },
    };
    let blend = match blending_lc.as_str() {
        // In Wallpaper Engine 3D materials, omitted or `"normal"` blending is OPAQUE (alpha often
        // stores roughness/detail/specular masks such as `DETAILINALPHA=1` in `arsenal`). Only
        // explicit `"translucent"`, `"additive"`, `"screen"`, etc. alpha-blend.
        "normal" | "opaque" | "none" => opaque_preserve_alpha,
        other => blend_state_from_we(Some(other)),
    };
    let depth_compare = match mat_pass.depthtest.as_deref() {
        Some("disabled") => wgpu::CompareFunction::Always,
        _ => wgpu::CompareFunction::LessEqual,
    };
    let depth_write = if matches!(blending_lc.as_str(), "translucent" | "additive") {
        false
    } else {
        match mat_pass.depthwrite.as_deref() {
            Some("disabled") => false,
            Some("enabled") => true,
            _ => matches!(blending_lc.as_str(), "normal" | "opaque" | "none"),
        }
    };
    let cull_str = mat_pass.cullmode.as_deref().or(Some("normal"));
    let write_mask = if mat_pass
        .alphawriting
        .as_deref()
        .is_some_and(|s| s.eq_ignore_ascii_case("disabled"))
    {
        wgpu::ColorWrites::COLOR
    } else {
        wgpu::ColorWrites::ALL
    };

    build_compiled_pass(
        gpu.device(),
        label,
        vs_meta,
        fs_meta,
        sub_textures,
        &[],
        constants,
        scripted_constants,
        animated_constants,
        target_format,
        blend,
        write_mask,
        make_depth_stencil(has_depth, depth_write, depth_compare),
        cull_str,
        PassGeometry::PuppetMesh,
        PassTarget::SceneOutput,
        Vec::new(),
        fallback_white,
        pipeline_cache,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn compile_material_pass(
    gpu: &GpuContext,
    assets: &SceneAssetSource,
    label: &str,
    mat_pass: &MaterialPass,
    layer_textures: Vec<Arc<GpuTexture>>,
    spritesheet_pages: &[Arc<GpuTexture>],
    user_props: &BTreeMap<String, Value>,
    target_format: wgpu::TextureFormat,
    blend: wgpu::BlendState,
    depth_stencil: Option<wgpu::DepthStencilState>,
    pass_target: PassTarget,
    geometry_override: Option<PassGeometry>,
    _tex_cache: &mut HashMap<String, Arc<GpuTexture>>,
    fallback_white: &Arc<GpuTexture>,
    pipeline_cache: &mut PipelineCachePool,
    stats: &mut LoadStats,
) -> Result<CompiledPass> {
    let (vs_meta, fs_meta, used_we_shader, uses_mvp) =
        compile_pass_shader_pair(mat_pass, assets, user_props)?;
    if used_we_shader {
        stats.we_shaders_compiled += 1;
    } else {
        stats.fallback_shaders_used += 1;
    }

    let mut constants = BTreeMap::new();
    let mut animated_constants = Vec::new();
    apply_user_shader_values(&mat_pass.usershadervalues, user_props, &mut constants);
    for (k, v) in &mat_pass.constantshadervalues {
        let resolved = resolve_maybe_dynamic(v, user_props);
        if let Some(ac) = extract_animated_constant(k, v, &resolved) {
            animated_constants.push(ac);
        }
        constants.insert(k.clone(), resolved);
    }

    let geometry = geometry_override.unwrap_or(if uses_mvp {
        PassGeometry::LayerQuad
    } else {
        PassGeometry::NdcQuad
    });

    let write_mask = if mat_pass
        .alphawriting
        .as_deref()
        .is_some_and(|s| s.eq_ignore_ascii_case("disabled"))
    {
        wgpu::ColorWrites::COLOR
    } else {
        wgpu::ColorWrites::ALL
    };

    build_compiled_pass(
        gpu.device(),
        label,
        vs_meta,
        fs_meta,
        layer_textures,
        spritesheet_pages,
        constants,
        Vec::new(),
        animated_constants,
        target_format,
        blend,
        write_mask,
        depth_stencil,
        mat_pass.cullmode.as_deref(),
        geometry,
        pass_target,
        Vec::new(),
        fallback_white,
        pipeline_cache,
    )
}

/// Applies WE `materials/*.json` `usershadervalues` (`{ "<user_prop_key>": "<shader_material_key>" }`).
/// Falls back to checking reversed keys if a community material stored `{ "<mat_key>": "<prop_key>" }`.
pub(super) fn apply_user_shader_values(
    usershadervalues: &BTreeMap<String, String>,
    user_props: &BTreeMap<String, Value>,
    constants: &mut BTreeMap<String, Value>,
) {
    for (k, v) in usershadervalues {
        if let Some(val) = user_props.get(k) {
            constants.insert(v.clone(), val.clone());
        } else if let Some(val) = user_props.get(v) {
            constants.insert(k.clone(), val.clone());
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_compiled_pass(
    device: &wgpu::Device,
    label: &str,
    vs_meta: TranslatedShader,
    fs_meta: TranslatedShader,
    textures: Vec<Arc<GpuTexture>>,
    spritesheet_pages: &[Arc<GpuTexture>],
    constants: BTreeMap<String, Value>,
    scripted_constants: Vec<(String, ScriptHandle, Cell<f32>)>,
    animated_constants: Vec<AnimatedConstant>,
    target_format: wgpu::TextureFormat,
    blend: wgpu::BlendState,
    write_mask: wgpu::ColorWrites,
    depth_stencil: Option<wgpu::DepthStencilState>,
    cullmode: Option<&str>,
    geometry: PassGeometry,
    target: PassTarget,
    pre_copies: Vec<(Arc<GpuTexture>, Arc<GpuTexture>)>,
    fallback_white: &Arc<GpuTexture>,
    pipeline_cache: &mut PipelineCachePool,
) -> Result<CompiledPass> {
    let error_scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let (vs_bgl_key, vs_layout, vs_ubo, vs_bind_group) = create_stage_bindings(
        device,
        &vs_meta,
        wgpu::ShaderStages::VERTEX,
        &textures,
        fallback_white,
        pipeline_cache,
    );
    let (fs_bgl_key, fs_layout, fs_ubo, fs_bind_group) = create_stage_bindings(
        device,
        &fs_meta,
        wgpu::ShaderStages::FRAGMENT,
        &textures,
        fallback_white,
        pipeline_cache,
    );
    let mut page_fs_bind_groups = Vec::new();
    if spritesheet_pages.len() > 1 {
        let mut page_tex_slots = textures.clone();
        if page_tex_slots.is_empty() {
            page_tex_slots.push(Arc::clone(fallback_white));
        }
        for page_tex in spritesheet_pages {
            page_tex_slots[0] = Arc::clone(page_tex);
            page_fs_bind_groups.push(create_stage_bind_group_with_layout(
                device,
                &fs_layout,
                &fs_meta,
                fs_ubo.as_ref(),
                &page_tex_slots,
                fallback_white,
            ));
        }
    }

    let safe_label: String = label
        .chars()
        .map(|c| if c.is_ascii_graphic() || c == ' ' { c } else { '_' })
        .take(96)
        .collect();

    let cull_mode = match cullmode {
        Some("normal") => Some(wgpu::Face::Back),
        _ => None,
    };
    let vert_attrs = SceneVertex::build_attributes(&vs_meta.attribute_locations);
    let vs_shader_key = ShaderKey::new(&vs_meta.wgsl);
    let fs_shader_key = ShaderKey::new(&fs_meta.wgsl);
    let layout_key = PipelineLayoutKey {
        layouts: vec![vs_bgl_key, fs_bgl_key],
    };
    let rp_key = RenderPipelineKey {
        vs_shader: vs_shader_key.clone(),
        fs_shader: fs_shader_key.clone(),
        vs_entry: "main",
        fs_entry: "main",
        vertex_stride: size_of::<SceneVertex>() as wgpu::BufferAddress,
        vertex_step_mode: wgpu::VertexStepMode::Vertex,
        vertex_attrs: vert_attrs
            .iter()
            .map(|a| (a.format, a.offset, a.shader_location))
            .collect(),
        layout_key: layout_key.clone(),
        target_format,
        blend: Some(blend),
        write_mask,
        cull_mode,
        front_face: wgpu::FrontFace::Ccw,
        depth_stencil: depth_stencil.as_ref().map(DepthStencilKey::from_state),
    };

    let (pipeline, created_vs_mod, created_fs_mod, was_cached_rp) =
        if let Some(cached_rp) = pipeline_cache.get_render_pipeline(&rp_key) {
            (cached_rp, None, None, true)
        } else {
            let (vs_module, new_vs) = if let Some(m) = pipeline_cache.get_shader_module(&vs_shader_key)
            {
                (m, None)
            } else {
                let m = Arc::new(device.create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some(&format!("vs-{safe_label}")),
                    source: wgpu::ShaderSource::Wgsl(vs_meta.wgsl.clone().into()),
                }));
                (Arc::clone(&m), Some(m))
            };
            let (fs_module, new_fs) = if vs_shader_key == fs_shader_key {
                (Arc::clone(&vs_module), None)
            } else if let Some(m) = pipeline_cache.get_shader_module(&fs_shader_key) {
                (m, None)
            } else {
                let m = Arc::new(device.create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some(&format!("fs-{safe_label}")),
                    source: wgpu::ShaderSource::Wgsl(fs_meta.wgsl.clone().into()),
                }));
                (Arc::clone(&m), Some(m))
            };
            let pipeline_layout = pipeline_cache.get_or_create_pipeline_layout(
                device,
                &layout_key,
                &format!("pl-{safe_label}"),
            );
            let vert_layout = wgpu::VertexBufferLayout {
                array_stride: size_of::<SceneVertex>() as wgpu::BufferAddress,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &vert_attrs,
            };
            let rp = Arc::new(device.create_render_pipeline(
                &wgpu::RenderPipelineDescriptor {
                    label: Some(&format!("rp-{safe_label}")),
                    layout: Some(pipeline_layout.as_ref()),
                    vertex: wgpu::VertexState {
                        module: vs_module.as_ref(),
                        entry_point: Some("main"),
                        buffers: &[Some(vert_layout)],
                        compilation_options: wgpu::PipelineCompilationOptions::default(),
                    },
                    fragment: Some(wgpu::FragmentState {
                        module: fs_module.as_ref(),
                        entry_point: Some("main"),
                        targets: &[Some(wgpu::ColorTargetState {
                            format: target_format,
                            blend: Some(blend),
                            write_mask,
                        })],
                        compilation_options: wgpu::PipelineCompilationOptions::default(),
                    }),
                    primitive: wgpu::PrimitiveState {
                        topology: wgpu::PrimitiveTopology::TriangleList,
                        strip_index_format: None,
                        front_face: wgpu::FrontFace::Ccw,
                        cull_mode,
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
            (rp, new_vs, new_fs, false)
        };

    if let Some(err) = pollster::block_on(error_scope.pop()) {
        return Err(RenderError::ShaderCompile(err.to_string()));
    }

    if !was_cached_rp {
        if let Some(m) = created_vs_mod {
            pipeline_cache.insert_shader_module(vs_shader_key, m);
        }
        if let Some(m) = created_fs_mod {
            pipeline_cache.insert_shader_module(fs_shader_key, m);
        }
        pipeline_cache.insert_render_pipeline(rp_key, Arc::clone(&pipeline));
    }

    Ok(CompiledPass {
        pipeline,
        vs_uniforms: CompactStageUniforms {
            uniforms: vs_meta.uniforms,
            buffer_size: vs_meta.uniform_buffer_size,
        },
        fs_uniforms: CompactStageUniforms {
            uniforms: fs_meta.uniforms,
            buffer_size: fs_meta.uniform_buffer_size,
        },
        vs_ubo,
        fs_ubo,
        last_vs_ubo: RefCell::new(Vec::new()),
        last_fs_ubo: RefCell::new(Vec::new()),
        vs_layout,
        vs_has_samplers: !vs_meta.samplers.is_empty(),
        vs_bind_group,
        fs_bind_group,
        page_fs_bind_groups,
        textures,
        constants,
        scripted_constants,
        runtime_constants: RefCell::new(BTreeMap::new()),
        effect_name: None,
        effect_visible: Cell::new(true),
        animated_constants,
        geometry,
        target,
        pre_copies,
    })
}

/// Uploads `packed` into `ubo` only when its exact byte contents differ from the previous frame,
/// avoiding redundant DX12/Vulkan staging-ring writes on static layers and meshes.
pub(super) fn upload_ubo_if_changed(
    queue: &wgpu::Queue,
    ubo: &wgpu::Buffer,
    cache: &RefCell<Vec<u8>>,
    packed: &[u8],
) {
    let mut prev = cache.borrow_mut();
    if prev.as_slice() == packed {
        return;
    }
    prev.clear();
    prev.extend_from_slice(packed);
    queue.write_buffer(ubo, 0, packed);
}

pub(super) fn create_shadow_map_pass(
    gpu: &GpuContext,
    shadow_light_count: usize,
    tile_dim: u32,
) -> ShadowMapPass {
    let device = gpu.device();
    let tile_dim = tile_dim.clamp(256, SHADOW_TILE_DIM);
    let atlas_dim = if shadow_light_count > 1 {
        tile_dim * 2
    } else {
        tile_dim
    };
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("scene-shadow-map-rt"),
        size: wgpu::Extent3d {
            width: atlas_dim,
            height: atlas_dim,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba16Float,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("scene-shadow-map-sampler"),
        mag_filter: wgpu::FilterMode::Nearest,
        min_filter: wgpu::FilterMode::Nearest,
        mipmap_filter: wgpu::MipmapFilterMode::Nearest,
        address_mode_u: wgpu::AddressMode::ClampToEdge,
        address_mode_v: wgpu::AddressMode::ClampToEdge,
        ..Default::default()
    });
    let depth_tex = Arc::new(GpuTexture {
        texture,
        view,
        sampler,
        texture_size: (atlas_dim, atlas_dim),
        image_size: (atlas_dim, atlas_dim),
        natural_size: (atlas_dim, atlas_dim),
        uv_scale: [1.0, 1.0],
        is_bc_compressed: false,
        format: wgpu::TextureFormat::Rgba16Float,
        we_format_id: 0,
    });

    let d_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("scene-shadow-map-depth"),
        size: wgpu::Extent3d {
            width: atlas_dim,
            height: atlas_dim,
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
    let d_view = d_tex.create_view(&wgpu::TextureViewDescriptor::default());
    let depth_attach = DepthTarget {
        size: (atlas_dim, atlas_dim),
        _texture: d_tex,
        view: d_view,
    };

    let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("scene-shadow-bgl"),
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::VERTEX,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: true,
                min_binding_size: std::num::NonZeroU64::new(64),
            },
            count: None,
        }],
    });
    let ubo = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("scene-shadow-ubo"),
        size: SHADOW_UBO_STRIDE * SHADOW_MAX_DRAWS as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("scene-shadow-bg"),
        layout: &bgl,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                buffer: &ubo,
                offset: 0,
                size: std::num::NonZeroU64::new(64),
            }),
        }],
    });
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("scene-shadow-shader"),
        source: wgpu::ShaderSource::Wgsl(SHADOW_DEPTH_WGSL.into()),
    });
    let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("scene-shadow-pl"),
        bind_group_layouts: &[Some(&bgl)],
        immediate_size: 0,
    });
    let vert_attrs = [wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x3,
        offset: 0,
        shader_location: 0,
    }];
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("scene-shadow-rp"),
        layout: Some(&pl),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: size_of::<SceneVertex>() as wgpu::BufferAddress,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &vert_attrs,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format: wgpu::TextureFormat::Rgba16Float,
                blend: Some(wgpu::BlendState::REPLACE),
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        }),
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            front_face: wgpu::FrontFace::Ccw,
            cull_mode: Some(wgpu::Face::Back),
            ..Default::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::LessEqual),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState {
                constant: 2,
                slope_scale: 2.0,
                clamp: 0.0,
            },
        }),
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    });
    ShadowMapPass {
        atlas_dim,
        tile_dim,
        depth_tex,
        depth_attach,
        pipeline,
        ubo,
        bind_group,
    }
}

pub(super) fn create_ssao_pass(
    gpu: &GpuContext,
    size: (u32, u32),
    strength: f32,
    radius_px: f32,
    bias: f32,
) -> SsaoPass {
    let device = gpu.device();
    let (w, h) = (size.0.max(1), size.1.max(1));

    let make_rg16_rt = |label: &str, filter: wgpu::FilterMode| -> Arc<GpuTexture> {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba16Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some(&format!("{label}-sampler")),
            mag_filter: filter,
            min_filter: filter,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });
        Arc::new(GpuTexture {
            texture,
            view,
            sampler,
            texture_size: (w, h),
            image_size: (w, h),
            natural_size: (w, h),
            uv_scale: [1.0, 1.0],
            is_bc_compressed: false,
            format: wgpu::TextureFormat::Rgba16Float,
            we_format_id: 0,
        })
    };

    let depth_tex = make_rg16_rt("scene-ssao-depth-rt", wgpu::FilterMode::Nearest);
    let ao_tex = make_rg16_rt("scene-ssao-ao-rt", wgpu::FilterMode::Linear);

    let d_tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("scene-ssao-zbuf"),
        size: wgpu::Extent3d {
            width: w,
            height: h,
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
    let d_view = d_tex.create_view(&wgpu::TextureViewDescriptor::default());
    let depth_attach = DepthTarget {
        size: (w, h),
        _texture: d_tex,
        view: d_view,
    };

    let depth_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("scene-ssao-depth-bgl"),
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::VERTEX,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: true,
                min_binding_size: std::num::NonZeroU64::new(64),
            },
            count: None,
        }],
    });
    let depth_ubo = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("scene-ssao-depth-ubo"),
        size: SHADOW_UBO_STRIDE * SHADOW_MAX_DRAWS as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let depth_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("scene-ssao-depth-bg"),
        layout: &depth_bgl,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                buffer: &depth_ubo,
                offset: 0,
                size: std::num::NonZeroU64::new(64),
            }),
        }],
    });
    let depth_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("scene-ssao-depth-shader"),
        source: wgpu::ShaderSource::Wgsl(SSAO_DEPTH_WGSL.into()),
    });
    let depth_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("scene-ssao-depth-pl"),
        bind_group_layouts: &[Some(&depth_bgl)],
        immediate_size: 0,
    });
    let vert_attrs = [wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x3,
        offset: 0,
        shader_location: 0,
    }];
    let depth_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("scene-ssao-depth-rp"),
        layout: Some(&depth_pl),
        vertex: wgpu::VertexState {
            module: &depth_shader,
            entry_point: Some("vs_main"),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: size_of::<SceneVertex>() as wgpu::BufferAddress,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &vert_attrs,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &depth_shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format: wgpu::TextureFormat::Rgba16Float,
                blend: Some(wgpu::BlendState::REPLACE),
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        }),
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            front_face: wgpu::FrontFace::Ccw,
            cull_mode: Some(wgpu::Face::Back),
            ..Default::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::LessEqual),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        }),
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    });

    let params_data: [f32; 8] = [
        1.0 / w as f32,
        1.0 / h as f32,
        strength,
        radius_px,
        bias,
        0.0,
        0.0,
        0.0,
    ];
    let params_bytes: Vec<u8> = params_data.iter().flat_map(|v| v.to_le_bytes()).collect();
    let params_ubo = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("scene-ssao-params-ubo"),
        size: params_bytes.len() as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    gpu.queue().write_buffer(&params_ubo, 0, &params_bytes);

    let ao_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("scene-ssao-ao-bgl"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 2,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: std::num::NonZeroU64::new(32),
                },
                count: None,
            },
        ],
    });
    let ao_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("scene-ssao-ao-bg"),
        layout: &ao_bgl,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&depth_tex.view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(&depth_tex.sampler),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: params_ubo.as_entire_binding(),
            },
        ],
    });
    let ao_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("scene-ssao-ao-shader"),
        source: wgpu::ShaderSource::Wgsl(SSAO_COMPUTE_WGSL.into()),
    });
    let ao_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("scene-ssao-ao-pl"),
        bind_group_layouts: &[Some(&ao_bgl)],
        immediate_size: 0,
    });
    let ao_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("scene-ssao-ao-rp"),
        layout: Some(&ao_pl),
        vertex: wgpu::VertexState {
            module: &ao_shader,
            entry_point: Some("vs_main"),
            buffers: &[],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &ao_shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format: wgpu::TextureFormat::Rgba16Float,
                blend: Some(wgpu::BlendState::REPLACE),
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    });

    SsaoPass {
        size: (w, h),
        depth_tex,
        depth_attach,
        depth_pipeline,
        depth_ubo,
        depth_bg,
        ao_tex,
        ao_pipeline,
        ao_bg,
    }
}

pub(super) fn create_scene_blit_pass(
    device: &wgpu::Device,
    scene_rt: &GpuTexture,
    target_format: wgpu::TextureFormat,
    color: ColorAdjustments,
) -> SceneBlitPass {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("scene-blit-shader"),
        source: wgpu::ShaderSource::Wgsl(SCENE_BLIT_WGSL.into()),
    });
    let color_floats = color.to_uniform_f32s();
    let mut color_bytes = [0u8; 32];
    for (i, f) in color_floats.iter().enumerate() {
        color_bytes[i * 4..(i + 1) * 4].copy_from_slice(&f.to_ne_bytes());
    }
    let color_buffer = wgpu::util::DeviceExt::create_buffer_init(
        device,
        &wgpu::util::BufferInitDescriptor {
            label: Some("scene-blit-color-ub"),
            contents: &color_bytes,
            usage: wgpu::BufferUsages::UNIFORM,
        },
    );
    let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("scene-blit-bgl"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 2,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
        ],
    });
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("scene-blit-bg"),
        layout: &bgl,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&scene_rt.view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(&scene_rt.sampler),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: color_buffer.as_entire_binding(),
            },
        ],
    });
    let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("scene-blit-pl"),
        bind_group_layouts: &[Some(&bgl)],
        immediate_size: 0,
    });
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("scene-blit-rp"),
        layout: Some(&pl),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            buffers: &[],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format: target_format,
                blend: Some(wgpu::BlendState::REPLACE),
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    });
    SceneBlitPass {
        pipeline,
        bind_group,
        _color_buffer: color_buffer,
    }
}

pub(super) fn create_scene_bloom_pass(
    gpu: &GpuContext,
    scene_rt: &GpuTexture,
    target_format: wgpu::TextureFormat,
    threshold: f32,
    strength: f32,
    tint: [f32; 3],
) -> SceneBloomPass {
    use wgpu::util::DeviceExt;

    let device = gpu.device();
    let bw = (scene_rt.texture_size.0 / 4).max(16);
    let bh = (scene_rt.texture_size.1 / 4).max(16);
    let bloom_rt = Arc::new(GpuTexture::render_target(
        gpu,
        bw,
        bh,
        OFFSCREEN_FORMAT,
        "scene-bloom-quarter-rt",
    ));

    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("scene-bloom-shader"),
        source: wgpu::ShaderSource::Wgsl(SCENE_BLOOM_WGSL.into()),
    });
    let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("scene-bloom-bgl"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 2,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
        ],
    });
    let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("scene-bloom-pl"),
        bind_group_layouts: &[Some(&bgl)],
        immediate_size: 0,
    });

    // Scale `strength` gently to match WE's soft-knee bloom glow without blowing out highlights.
    let eff_strength = (strength * 0.45).clamp(0.0, 2.0);
    let h_params: [f32; 8] = [
        1.5 / bw as f32,
        0.0,
        threshold,
        eff_strength,
        tint[0],
        tint[1],
        tint[2],
        1.0,
    ];
    let v_params: [f32; 8] = [
        0.0,
        1.5 / bh as f32,
        threshold,
        eff_strength,
        tint[0],
        tint[1],
        tint[2],
        1.0,
    ];
    let f32_bytes =
        |arr: &[f32; 8]| -> Vec<u8> { arr.iter().flat_map(|v| v.to_le_bytes()).collect() };
    let h_ubo = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("scene-bloom-h-ubo"),
        contents: &f32_bytes(&h_params),
        usage: wgpu::BufferUsages::UNIFORM,
    });
    let v_ubo = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("scene-bloom-v-ubo"),
        contents: &f32_bytes(&v_params),
        usage: wgpu::BufferUsages::UNIFORM,
    });

    let extract_h_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("scene-bloom-h-bg"),
        layout: &bgl,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&scene_rt.view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(&scene_rt.sampler),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: h_ubo.as_entire_binding(),
            },
        ],
    });
    let blur_v_add_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("scene-bloom-v-bg"),
        layout: &bgl,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&bloom_rt.view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(&bloom_rt.sampler),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: v_ubo.as_entire_binding(),
            },
        ],
    });

    let extract_h_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("scene-bloom-h-rp"),
        layout: Some(&pl),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            buffers: &[],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_extract_h"),
            targets: &[Some(wgpu::ColorTargetState {
                format: OFFSCREEN_FORMAT,
                blend: Some(wgpu::BlendState::REPLACE),
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    });

    let additive = wgpu::BlendState {
        color: wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Add,
        },
        alpha: wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::Zero,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Add,
        },
    };
    let blur_v_add_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("scene-bloom-v-rp"),
        layout: Some(&pl),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            buffers: &[],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_blur_v_add"),
            targets: &[Some(wgpu::ColorTargetState {
                format: target_format,
                blend: Some(additive),
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    });

    SceneBloomPass {
        bloom_rt,
        extract_h_pipeline,
        extract_h_bg,
        blur_v_add_pipeline,
        blur_v_add_bg,
    }
}

