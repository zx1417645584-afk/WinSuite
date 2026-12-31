use super::*;

impl SceneRenderer {
    /// Returns `true` if any compiled SceneScript exports cursor interaction callbacks
    /// (`cursorDown`, `cursorUp`, `cursorClick`, `cursorMove`, `cursorEnter`, or `cursorLeave`).
    #[must_use]
    pub fn has_cursor_scripts(&self) -> bool {
        self.script_engine
            .as_ref()
            .is_some_and(|se| se.borrow().has_cursor_handlers())
    }

    /// Returns `true` if this scene benefits from hardware-latched primary mouse button tracking
    /// (either interactive SceneScript cursor callbacks or `g_PointerState` shaders such as `cursorripple`).
    #[must_use]
    pub fn needs_pointer_buttons(&self) -> bool {
        self.uses_pointer_buttons || self.has_cursor_scripts()
    }

    /// Returns `true` if this scene reads live cursor position (via scripts, pointer uniforms,
    /// camera parallax, or cursor-locked particle control points). Non-interactive scenes skip
    /// per-frame `GetCursorPos` / `WindowFromPoint` / `GetClassNameW` syscalls completely.
    #[must_use]
    pub fn needs_cursor_tracking(&self) -> bool {
        self.script_engine.is_some()
            || self.uses_pointer_position
            || self.uses_pointer_buttons
            || (self.parallax_enabled && self.parallax_mouse_influence.abs() > 1e-6)
    }

    /// Triggers an immediate QuickJS GC pass if this scene owns a SceneScript engine.
    pub fn run_script_gc(&self) {
        if let Some(se_cell) = &self.script_engine {
            se_cell.borrow().run_gc();
        }
    }

    /// Whether something on screen samples this video. Scenes with several versions stack them and
    /// leave all but one fully transparent; decoding those is wasted work.
    pub(super) fn is_video_shown(&self, video: &Arc<GpuTexture>) -> bool {
        let mut layers = self
            .nodes
            .iter()
            .filter_map(|node| match node {
                SceneNode::Image(layer) => Some(layer),
                _ => None,
            })
            .filter(|layer| {
                layer
                    .passes
                    .iter()
                    .any(|pass| pass.textures.iter().any(|t| Arc::ptr_eq(t, video)))
            })
            .peekable();
        // Sampled by something other than an image layer: assume it is visible.
        layers.peek().is_none()
            || layers.any(|layer| {
                layer.visible.get()
                    && (layer.fullscreen || layer.passes.len() > 1 || layer.alpha.get() > 1e-4)
            })
    }

    /// Conservatively returns `true` only when the scene has no scripts, video textures,
    /// parallax, camera path, audio/media/pointer reactivity, 3D/particle/text nodes,
    /// puppets, spritesheets, timelines, multi-pass effects, or time/pointer uniforms.
    /// When `true`, painting a single frame is identical to continuous rendering.
    #[must_use]
    pub fn is_strictly_static(&self) -> bool {
        if self.script_engine.is_some()
            || !self.video_textures.is_empty()
            || !self.dynamic_nodes.borrow().is_empty()
            || self.parallax_enabled
            || self.camera_path.is_some()
            || self.uses_audio
            || self.uses_media
            || self.uses_pointer_buttons
            || self.reflection_target.is_some()
            || self.shadow_map.is_some()
            || self.ssao_pass.is_some()
            || self.scene_bloom.is_some()
        {
            return false;
        }
        let is_dynamic_uniform = |name: &str| {
            matches!(
                name,
                "g_Time"
                    | "g_TimeOfDay"
                    | "g_Daytime"
                    | "g_Frametime"
                    | "g_PointerPosition"
                    | "g_PointerPositionLast"
                    | "g_PointerState"
            ) || name.starts_with("g_AudioSpectrum")
        };
        self.nodes.iter().all(|node| {
            let SceneNode::Image(layer) = node else {
                return false;
            };
            if layer.puppet_rig.is_some()
                || !layer.secondary_puppets.is_empty()
                || layer.spritesheet.is_some()
                || layer.text_source.is_some()
                || layer.timelines.has_any()
                || layer.passes.len() > 1
            {
                return false;
            }
            layer.passes.iter().all(|pass| {
                pass.animated_constants.is_empty()
                    && pass.scripted_constants.is_empty()
                    && !pass
                        .vs_uniforms
                        .uniforms
                        .iter()
                        .any(|u| is_dynamic_uniform(&u.name))
                    && !pass
                        .fs_uniforms
                        .uniforms
                        .iter()
                        .any(|u| is_dynamic_uniform(&u.name))
            })
        })
    }

    /// Updates live pointer button state for `g_PointerState` (`[leftDown, rightDown, leftClicked, rightClicked]`).
    pub fn set_pointer_buttons(&self, left_down: bool, left_clicked: bool) {
        let mut st = self.pointer_state.get();
        st[0] = if left_down { 1.0 } else { 0.0 };
        if left_clicked {
            st[2] = 1.0;
        }
        self.pointer_state.set(st);
    }

    /// Drains any one-shot sound layer names triggered by SceneScript `layer.play()` calls.
    pub fn take_sound_triggers(&self) -> Vec<String> {
        std::mem::take(&mut *self.pending_sound_triggers.borrow_mut())
    }

    /// Drains ordered SceneScript sound control commands (`play` / `stop` / `pause`).
    pub fn take_sound_ops(&self) -> Vec<ScriptSoundOp> {
        self.pending_sound_triggers.borrow_mut().clear();
        std::mem::take(&mut *self.pending_sound_ops.borrow_mut())
    }

    /// Dispatches live Windows SMTC media metadata and playback state to SceneScript listeners.
    pub fn dispatch_media(&self, snapshot: &MediaMetadataSnapshot) {
        if let Some(se_cell) = &self.script_engine {
            let mut se = se_cell.borrow_mut();
            se.dispatch_media(snapshot);
            let ops = se.take_scene_ops();
            self.pending_layer_ops.borrow_mut().extend(ops.layer_ops);
            self.pending_sound_triggers
                .borrow_mut()
                .extend(ops.sound_triggers);
            self.pending_sound_ops.borrow_mut().extend(ops.sound_ops);
            apply_effect_ops(&self.nodes, &ops.effect_ops);
            apply_anim_ops(&self.nodes, &ops.anim_ops);
            let muts = se.take_layer_mutations();
            apply_layer_mutations(
                &self.nodes,
                &mut self.dynamic_nodes.borrow_mut(),
                &self.transform_entries,
                &self.transform_by_id,
                &muts,
            );
        }
    }

    pub(super) fn cursor_world_pos(&self, norm_x: f32, norm_y: f32) -> [f32; 3] {
        match self.camera_mode {
            SceneCameraMode::Ortho => [
                norm_x * self.ortho_width,
                (1.0 - norm_y) * self.ortho_height,
                0.0,
            ],
            SceneCameraMode::Perspective { center, .. } => [
                center[0] + (norm_x - 0.5) * self.ortho_width,
                center[1] + (0.5 - norm_y) * self.ortho_height,
                center[2],
            ],
        }
    }

    /// Dispatches a desktop primary-button click (`cursorDown` / `cursorClick`) to interactive
    /// SceneScript handlers and immediately synchronizes any resulting cross-layer mutations.
    pub fn dispatch_cursor_down(&self, norm_x: f32, norm_y: f32) {
        if let Some(se_cell) = &self.script_engine {
            let world = self.cursor_world_pos(norm_x, norm_y);
            let mut se = se_cell.borrow_mut();
            se.dispatch_cursor_down(world);
            let ops = se.take_scene_ops();
            self.pending_layer_ops.borrow_mut().extend(ops.layer_ops);
            self.pending_sound_triggers
                .borrow_mut()
                .extend(ops.sound_triggers);
            self.pending_sound_ops.borrow_mut().extend(ops.sound_ops);
            apply_effect_ops(&self.nodes, &ops.effect_ops);
            apply_anim_ops(&self.nodes, &ops.anim_ops);
            let muts = se.take_layer_mutations();
            apply_layer_mutations(
                &self.nodes,
                &mut self.dynamic_nodes.borrow_mut(),
                &self.transform_entries,
                &self.transform_by_id,
                &muts,
            );
        }
    }

    /// Dispatches a desktop primary-button release (`cursorUp`) to interactive SceneScript handlers.
    pub fn dispatch_cursor_up(&self, norm_x: f32, norm_y: f32) {
        if let Some(se_cell) = &self.script_engine {
            let world = self.cursor_world_pos(norm_x, norm_y);
            let mut se = se_cell.borrow_mut();
            se.dispatch_cursor_up(world);
            let ops = se.take_scene_ops();
            self.pending_layer_ops.borrow_mut().extend(ops.layer_ops);
            self.pending_sound_triggers
                .borrow_mut()
                .extend(ops.sound_triggers);
            self.pending_sound_ops.borrow_mut().extend(ops.sound_ops);
            apply_effect_ops(&self.nodes, &ops.effect_ops);
            apply_anim_ops(&self.nodes, &ops.anim_ops);
            let muts = se.take_layer_mutations();
            apply_layer_mutations(
                &self.nodes,
                &mut self.dynamic_nodes.borrow_mut(),
                &self.transform_entries,
                &self.transform_by_id,
                &muts,
            );
        }
    }

    /// Dispatches desktop cursor movement (`cursorMove`) to interactive SceneScript handlers.
    pub fn dispatch_cursor_move(&self, norm_x: f32, norm_y: f32) {
        if let Some(se_cell) = &self.script_engine {
            let world = self.cursor_world_pos(norm_x, norm_y);
            let mut se = se_cell.borrow_mut();
            if !se.has_cursor_handlers() {
                return;
            }
            se.dispatch_cursor_move(world);
            let ops = se.take_scene_ops();
            self.pending_layer_ops.borrow_mut().extend(ops.layer_ops);
            self.pending_sound_triggers
                .borrow_mut()
                .extend(ops.sound_triggers);
            self.pending_sound_ops.borrow_mut().extend(ops.sound_ops);
            apply_effect_ops(&self.nodes, &ops.effect_ops);
            apply_anim_ops(&self.nodes, &ops.anim_ops);
            let muts = se.take_layer_mutations();
            apply_layer_mutations(
                &self.nodes,
                &mut self.dynamic_nodes.borrow_mut(),
                &self.transform_entries,
                &self.transform_by_id,
                &muts,
            );
        }
    }

    pub(super) fn apply_layer_ops(&self, gpu: &GpuContext, ops: Vec<ScriptLayerOp>, time_sec: f32) {
        if ops.is_empty() {
            return;
        }
        let mut dyn_nodes = self.dynamic_nodes.borrow_mut();
        for op in ops {
            match op {
                ScriptLayerOp::Create { name, asset } => {
                    let key = normalize_asset_key(&asset);
                    let Some(tpl) = self.dynamic_templates.get(&key) else {
                        continue;
                    };
                    match tpl {
                        DynamicAssetTemplate::Image(img_tpl) => {
                            let (vs_ubo, vs_bind_group) = if !img_tpl.pass.vs_has_samplers
                                && img_tpl.pass.vs_ubo.is_some()
                                && img_tpl.pass.vs_uniforms.buffer_size > 0
                            {
                                let size = u64::from(img_tpl.pass.vs_uniforms.buffer_size.max(16));
                                let ubo = gpu.device().create_buffer(&wgpu::BufferDescriptor {
                                    label: Some(&format!("dyn-vs-ubo-{name}")),
                                    size,
                                    usage: wgpu::BufferUsages::UNIFORM
                                        | wgpu::BufferUsages::COPY_DST,
                                    mapped_at_creation: false,
                                });
                                let bg =
                                    gpu.device().create_bind_group(&wgpu::BindGroupDescriptor {
                                        label: Some(&format!("dyn-vs-bg-{name}")),
                                        layout: &img_tpl.pass.vs_layout,
                                        entries: &[wgpu::BindGroupEntry {
                                            binding: 0,
                                            resource: ubo.as_entire_binding(),
                                        }],
                                    });
                                (Some(ubo), Some(bg))
                            } else {
                                (None, None)
                            };
                            dyn_nodes.push(DynamicSceneNode::Image(DynamicImageInstance {
                                name,
                                template_key: key,
                                sort_index: None,
                                visible: true,
                                origin: [0.0, 0.0, 0.0],
                                scale: [1.0, 1.0, 1.0],
                                angles: [0.0, 0.0, 0.0],
                                color: [1.0, 1.0, 1.0],
                                alpha: 1.0,
                                vs_ubo,
                                vs_bind_group,
                            }));
                        }
                        DynamicAssetTemplate::Particle(ptpl) => {
                            let seed = self.dyn_seed_counter.get().wrapping_add(1);
                            self.dyn_seed_counter.set(seed);
                            let inst = ptpl.spawn_instance(gpu, name.clone(), time_sec, seed);
                            dyn_nodes.push(DynamicSceneNode::Particle(DynamicParticleInstance {
                                name,
                                sort_index: None,
                                visible: true,
                                layer: Box::new(inst),
                            }));
                        }
                    }
                }
                ScriptLayerOp::Destroy { name } => {
                    dyn_nodes.retain(|n| n.name() != name);
                }
                ScriptLayerOp::Sort { name, index } => {
                    if let Some(n) = dyn_nodes.iter_mut().find(|n| n.name() == name) {
                        n.set_sort_index(index);
                    }
                }
            }
        }
    }

    pub(super) fn step_layer_timelines(&self, time_sec: f32) {
        for node in &self.nodes {
            match node {
                SceneNode::Image(layer) => layer.timelines.apply_to(
                    time_sec,
                    &layer.visible,
                    &layer.alpha,
                    &layer.color,
                    &layer.origin,
                    &layer.scale,
                    &layer.angles,
                ),
                SceneNode::Model3D(m3d) => m3d.timelines.apply_to(
                    time_sec,
                    &m3d.visible,
                    &m3d.alpha,
                    &m3d.color,
                    &m3d.origin,
                    &m3d.scale,
                    &m3d.angles,
                ),
                SceneNode::Text(tl) => tl.timelines.apply_to(
                    time_sec,
                    &tl.visible,
                    &tl.alpha,
                    &tl.color,
                    &tl.origin,
                    &tl.scale,
                    &tl.angles,
                ),
                SceneNode::Particle(pn) => pn.timelines.apply_to(
                    time_sec,
                    &pn.visible,
                    &pn.alpha,
                    &pn.color,
                    &pn.origin,
                    &pn.scale,
                    &pn.angles,
                ),
                SceneNode::ScriptController(sc) => sc.timelines.apply_to(
                    time_sec,
                    &sc.visible,
                    &sc.alpha,
                    &sc.color,
                    &sc.origin,
                    &sc.scale,
                    &sc.angles,
                ),
            }
        }
    }

    /// Re-evaluates only script-overridden timeline tracks so SceneScript `getAnimation().play()/setFrame()`
    /// updates take effect on the exact same frame with zero 1-frame lag before parent transforms are resolved.
    pub(super) fn step_overridden_layer_timelines(&self, time_sec: f32) {
        for node in &self.nodes {
            match node {
                SceneNode::Image(layer) => layer.timelines.apply_overridden_to(
                    time_sec,
                    &layer.visible,
                    &layer.alpha,
                    &layer.color,
                    &layer.origin,
                    &layer.scale,
                    &layer.angles,
                ),
                SceneNode::Model3D(m3d) => m3d.timelines.apply_overridden_to(
                    time_sec,
                    &m3d.visible,
                    &m3d.alpha,
                    &m3d.color,
                    &m3d.origin,
                    &m3d.scale,
                    &m3d.angles,
                ),
                SceneNode::Text(tl) => tl.timelines.apply_overridden_to(
                    time_sec,
                    &tl.visible,
                    &tl.alpha,
                    &tl.color,
                    &tl.origin,
                    &tl.scale,
                    &tl.angles,
                ),
                SceneNode::Particle(pn) => pn.timelines.apply_overridden_to(
                    time_sec,
                    &pn.visible,
                    &pn.alpha,
                    &pn.color,
                    &pn.origin,
                    &pn.scale,
                    &pn.angles,
                ),
                SceneNode::ScriptController(sc) => sc.timelines.apply_overridden_to(
                    time_sec,
                    &sc.visible,
                    &sc.alpha,
                    &sc.color,
                    &sc.origin,
                    &sc.scale,
                    &sc.angles,
                ),
            }
        }
    }

    /// Recomputes live `parent_transform` matrices for every parented node in the scene,
    /// including dynamic parent transforms and `.mdl` `MDAT` animated puppet bone attachments.
    pub(super) fn update_parent_transforms(&self, time_sec: f32, parallax_dx: f32, parallax_dy: f32) {
        if !self.has_parented_nodes {
            return;
        }
        let mut sc = self.transform_scratch.borrow_mut();
        sc.visit_state.fill(0);

        fn eval_attachment(
            nodes: &[SceneNode],
            parent_entry: &SceneTransformEntry,
            att_name: Option<&str>,
            time_sec: f32,
            blend_overrides: &mut Vec<Option<f32>>,
        ) -> Mat4 {
            let Some(name) = att_name else {
                return Mat4::identity();
            };
            let Some(ni) = parent_entry.node_index else {
                return Mat4::identity();
            };
            let (rig, puppet_blends) = match &nodes[ni] {
                SceneNode::Image(layer) => (&layer.puppet_rig, &layer.scripts.puppet_blends),
                SceneNode::Model3D(m3d) => (&m3d.puppet_rig, &m3d.scripts.puppet_blends),
                _ => return Mat4::identity(),
            };
            let Some(rig) = rig.as_ref() else {
                return Mat4::identity();
            };
            if !rig.has_attachments() {
                return Mat4::identity();
            }
            blend_overrides.clear();
            if !puppet_blends.is_empty() {
                blend_overrides.resize(rig.layer_source_indices().len(), None);
                for (rig_idx, s) in puppet_blends {
                    if let Some(slot) = blend_overrides.get_mut(*rig_idx) {
                        *slot = Some(s.current.get());
                    }
                }
            }
            rig.evaluate_attachment_mat4(name, time_sec, blend_overrides)
                .map_or(Mat4::identity(), Mat4)
        }

        fn eval_local(
            nodes: &[SceneNode],
            entry: &SceneTransformEntry,
            parallax_dx: f32,
            parallax_dy: f32,
        ) -> Mat4 {
            let Some(ni) = entry.node_index else {
                return entry.static_local.get();
            };
            let (o, s, a, pd) = match &nodes[ni] {
                SceneNode::Image(l) => (
                    l.origin.get(),
                    l.scale.get(),
                    l.angles.get(),
                    l.parallax_depth,
                ),
                SceneNode::Model3D(m) => (
                    m.origin.get(),
                    m.scale.get(),
                    m.angles.get(),
                    m.parallax_depth,
                ),
                SceneNode::Text(t) => (
                    t.origin.get(),
                    t.scale.get(),
                    t.angles.get(),
                    t.parallax_depth,
                ),
                SceneNode::Particle(p) => (
                    p.origin.get(),
                    p.scale.get(),
                    p.angles.get(),
                    p.layer.parallax_depth,
                ),
                SceneNode::ScriptController(c) => {
                    (c.origin.get(), c.scale.get(), c.angles.get(), [0.0, 0.0])
                }
            };
            let px = o[0] + parallax_dx * pd[0];
            let py = o[1] + parallax_dy * pd[1];
            Mat4::mul(
                Mat4::translate(px, py, o[2]),
                Mat4::mul(
                    Mat4::rotate_euler_xyz(a[0], a[1], a[2]),
                    Mat4::scale(s[0], s[1], s[2]),
                ),
            )
        }

        #[allow(clippy::too_many_arguments)]
        fn resolve_world(
            idx: usize,
            entries: &[SceneTransformEntry],
            by_id: &HashMap<u64, usize>,
            nodes: &[SceneNode],
            sc: &mut TransformEvalScratch,
            time_sec: f32,
            parallax_dx: f32,
            parallax_dy: f32,
        ) -> Mat4 {
            if sc.visit_state[idx] == 2 {
                return sc.world_mats[idx];
            }
            let local = eval_local(nodes, &entries[idx], parallax_dx, parallax_dy);
            if sc.visit_state[idx] == 1 {
                return local;
            }
            sc.visit_state[idx] = 1;
            let world = if let Some(pid) = entries[idx].parent_id
                && let Some(&pidx) = by_id.get(&pid)
                && pidx != idx
            {
                let pw = resolve_world(
                    pidx,
                    entries,
                    by_id,
                    nodes,
                    sc,
                    time_sec,
                    parallax_dx,
                    parallax_dy,
                );
                let att = eval_attachment(
                    nodes,
                    &entries[pidx],
                    entries[idx].attachment.as_deref(),
                    time_sec,
                    &mut sc.blend_overrides,
                );
                Mat4::mul(Mat4::mul(pw, att), local)
            } else {
                local
            };
            sc.world_mats[idx] = world;
            sc.visit_state[idx] = 2;
            world
        }

        for (ni, parent_spec) in self.node_parents.iter().enumerate() {
            let Some((pid, att_opt)) = parent_spec else {
                continue;
            };
            let Some(&pidx) = self.transform_by_id.get(pid) else {
                continue;
            };
            let pw = resolve_world(
                pidx,
                &self.transform_entries,
                &self.transform_by_id,
                &self.nodes,
                &mut sc,
                time_sec,
                parallax_dx,
                parallax_dy,
            );
            let att = eval_attachment(
                &self.nodes,
                &self.transform_entries[pidx],
                att_opt.as_deref(),
                time_sec,
                &mut sc.blend_overrides,
            );
            let pt = Mat4::mul(pw, att);
            match &self.nodes[ni] {
                SceneNode::Image(l) => l.parent_transform.set(pt),
                SceneNode::Model3D(m) => m.parent_transform.set(pt),
                SceneNode::Text(t) => t.parent_transform.set(pt),
                SceneNode::Particle(p) => p.parent_transform.set(pt),
                SceneNode::ScriptController(_) => {}
            }
        }
    }

    pub(super) fn step_layer_scripts(&self, gpu: &GpuContext, se: &mut SceneScriptEngine, time_sec: f32) {
        for node in &self.nodes {
            match node {
                SceneNode::Particle(pn) => {
                    if let Some(s) = &pn.scripts.visible {
                        let v = se.update_bool(s.handle, pn.visible.get());
                        s.current.set(v);
                        pn.visible.set(v);
                    }
                    if let Some(s) = &pn.scripts.alpha {
                        let v = se.update_f32(s.handle, pn.alpha.get());
                        s.current.set(v);
                        pn.alpha.set(v);
                    }
                    if let Some(s) = &pn.scripts.color {
                        let v = se.update_vec3(s.handle, pn.color.get());
                        s.current.set(v);
                        pn.color.set(v);
                    }
                    if let Some(s) = &pn.scripts.origin {
                        let v = se.update_vec3(s.handle, pn.origin.get());
                        s.current.set(v);
                        pn.origin.set(v);
                    }
                    if let Some(s) = &pn.scripts.scale {
                        let v = se.update_vec3(s.handle, pn.scale.get());
                        s.current.set(v);
                        pn.scale.set(v);
                    }
                    if let Some(s) = &pn.scripts.angles {
                        let a = pn.angles.get();
                        let cur_deg = [a[0].to_degrees(), a[1].to_degrees(), a[2].to_degrees()];
                        let v = se.update_vec3(s.handle, cur_deg);
                        s.current.set(v);
                        pn.angles
                            .set([v[0].to_radians(), v[1].to_radians(), v[2].to_radians()]);
                    }
                }
                SceneNode::ScriptController(sc) => {
                    if let Some(s) = &sc.scripts.visible {
                        let v = se.update_bool(s.handle, sc.visible.get());
                        s.current.set(v);
                        sc.visible.set(v);
                    }
                    if let Some(s) = &sc.scripts.alpha {
                        let v = se.update_f32(s.handle, sc.alpha.get());
                        s.current.set(v);
                        sc.alpha.set(v);
                    }
                    if let Some(s) = &sc.scripts.color {
                        let v = se.update_vec3(s.handle, sc.color.get());
                        s.current.set(v);
                        sc.color.set(v);
                    }
                    if let Some(s) = &sc.scripts.origin {
                        let v = se.update_vec3(s.handle, sc.origin.get());
                        s.current.set(v);
                        sc.origin.set(v);
                    }
                    if let Some(s) = &sc.scripts.scale {
                        let v = se.update_vec3(s.handle, sc.scale.get());
                        s.current.set(v);
                        sc.scale.set(v);
                    }
                    if let Some(s) = &sc.scripts.angles {
                        let a = sc.angles.get();
                        let cur_deg = [a[0].to_degrees(), a[1].to_degrees(), a[2].to_degrees()];
                        let v = se.update_vec3(s.handle, cur_deg);
                        s.current.set(v);
                        sc.angles
                            .set([v[0].to_radians(), v[1].to_radians(), v[2].to_radians()]);
                    }
                }
                SceneNode::Text(tl) => {
                    if let Some(s) = &tl.scripts.visible {
                        let v = se.update_bool(s.handle, tl.visible.get());
                        s.current.set(v);
                        tl.visible.set(v);
                    }
                    if let Some(s) = &tl.scripts.alpha {
                        let v = se.update_f32(s.handle, tl.alpha.get());
                        s.current.set(v);
                        tl.alpha.set(v);
                    }
                    if let Some(s) = &tl.scripts.color {
                        let v = se.update_vec3(s.handle, tl.color.get());
                        s.current.set(v);
                        tl.color.set(v);
                    }
                    if let Some(s) = &tl.scripts.origin {
                        let v = se.update_vec3(s.handle, tl.origin.get());
                        s.current.set(v);
                        tl.origin.set(v);
                    }
                    if let Some(s) = &tl.scripts.scale {
                        let v = se.update_vec3(s.handle, tl.scale.get());
                        s.current.set(v);
                        tl.scale.set(v);
                    }
                    if let Some(s) = &tl.scripts.angles {
                        let a = tl.angles.get();
                        let cur_deg = [a[0].to_degrees(), a[1].to_degrees(), a[2].to_degrees()];
                        let v = se.update_vec3(s.handle, cur_deg);
                        s.current.set(v);
                        tl.angles
                            .set([v[0].to_radians(), v[1].to_radians(), v[2].to_radians()]);
                    }
                    if let Some(s) = &tl.scripts.text {
                        let cur = tl
                            .runtime_text
                            .borrow()
                            .clone()
                            .unwrap_or_else(|| s.current.borrow().clone());
                        let next = se.update_string(s.handle, &cur);
                        *s.current.borrow_mut() = next.clone();
                        *tl.runtime_text.borrow_mut() = Some(next);
                    }
                }
                SceneNode::Model3D(m3d) => {
                    if let Some(s) = &m3d.scripts.visible {
                        let v = se.update_bool(s.handle, m3d.visible.get());
                        s.current.set(v);
                        m3d.visible.set(v);
                    }
                    if let Some(s) = &m3d.scripts.alpha {
                        let v = se.update_f32(s.handle, m3d.alpha.get());
                        s.current.set(v);
                        m3d.alpha.set(v);
                    }
                    if let Some(s) = &m3d.scripts.color {
                        let v = se.update_vec3(s.handle, m3d.color.get());
                        s.current.set(v);
                        m3d.color.set(v);
                    }
                    if let Some(s) = &m3d.scripts.origin {
                        let v = se.update_vec3(s.handle, m3d.origin.get());
                        s.current.set(v);
                        m3d.origin.set(v);
                    }
                    if let Some(s) = &m3d.scripts.scale {
                        let v = se.update_vec3(s.handle, m3d.scale.get());
                        s.current.set(v);
                        m3d.scale.set(v);
                    }
                    if let Some(s) = &m3d.scripts.angles {
                        let a = m3d.angles.get();
                        let cur_deg = [a[0].to_degrees(), a[1].to_degrees(), a[2].to_degrees()];
                        let v = se.update_vec3(s.handle, cur_deg);
                        s.current.set(v);
                        m3d.angles
                            .set([v[0].to_radians(), v[1].to_radians(), v[2].to_radians()]);
                    }
                    for (_, s) in &m3d.scripts.puppet_blends {
                        let v = se.update_f32(s.handle, s.current.get());
                        s.current.set(v);
                    }
                }
                SceneNode::Image(layer) => {
                    if let Some(s) = &layer.scripts.visible {
                        let v = se.update_bool(s.handle, layer.visible.get());
                        s.current.set(v);
                        layer.visible.set(v);
                    }
                    if let Some(s) = &layer.scripts.alpha {
                        let v = se.update_f32(s.handle, layer.alpha.get());
                        s.current.set(v);
                        layer.alpha.set(v);
                    }
                    if let Some(s) = &layer.scripts.color {
                        let v = se.update_vec3(s.handle, layer.color.get());
                        s.current.set(v);
                        layer.color.set(v);
                    }
                    if let Some(s) = &layer.scripts.origin {
                        let v = se.update_vec3(s.handle, layer.origin.get());
                        s.current.set(v);
                        layer.origin.set(v);
                    }
                    if let Some(s) = &layer.scripts.scale {
                        let v = se.update_vec3(s.handle, layer.scale.get());
                        s.current.set(v);
                        layer.scale.set(v);
                    }
                    if let Some(s) = &layer.scripts.angles {
                        let a = layer.angles.get();
                        let cur_deg = [a[0].to_degrees(), a[1].to_degrees(), a[2].to_degrees()];
                        let v = se.update_vec3(s.handle, cur_deg);
                        s.current.set(v);
                        layer
                            .angles
                            .set([v[0].to_radians(), v[1].to_radians(), v[2].to_radians()]);
                    }
                    for (_, s) in &layer.scripts.puppet_blends {
                        let v = se.update_f32(s.handle, s.current.get());
                        s.current.set(v);
                    }
                    if let Some(s) = &layer.scripts.text
                        && let Some((_, rt)) = &layer.text_source
                    {
                        let cur = s.current.borrow().clone();
                        let v = se.update_string(s.handle, &cur);
                        *s.current.borrow_mut() = v.clone();
                        *rt.borrow_mut() = Some(v);
                    }
                }
            }
        }
        let ops = se.take_scene_ops();
        let mut all_ops = std::mem::take(&mut *self.pending_layer_ops.borrow_mut());
        all_ops.extend(ops.layer_ops);
        self.pending_sound_triggers
            .borrow_mut()
            .extend(ops.sound_triggers);
        self.pending_sound_ops.borrow_mut().extend(ops.sound_ops);
        apply_effect_ops(&self.nodes, &ops.effect_ops);
        apply_anim_ops(&self.nodes, &ops.anim_ops);
        self.apply_layer_ops(gpu, all_ops, time_sec);
        let muts = se.take_layer_mutations();
        apply_layer_mutations(
            &self.nodes,
            &mut self.dynamic_nodes.borrow_mut(),
            &self.transform_entries,
            &self.transform_by_id,
            &muts,
        );
    }

    /// Extracts all loaded `kind=Sound` audio specs once for handoff to `SceneSoundPlayer`.
    pub fn take_sound_specs(&mut self) -> Vec<SoundLayerSpec> {
        std::mem::take(&mut self.sound_specs)
    }

    /// Updates the live stereo audio spectrum snapshot consumed by `g_AudioSpectrum*` shader uniforms.
    pub fn set_audio_spectrum(&self, snapshot: AudioSpectrumSnapshot) {
        *self.audio_spectrum.borrow_mut() = snapshot;
    }

    /// Returns the load summary report (layers, textures, compiled effects, skipped items).
    #[must_use]
    pub const fn report(&self) -> &SceneLoadReport {
        &self.report
    }

    /// Returns the `wgpu::TextureFormat` this renderer targets.
    #[must_use]
    pub const fn target_format(&self) -> wgpu::TextureFormat {
        self.target_format
    }

}

/// Returns `true` when any SceneScript in `doc` references cross-layer APIs (`getLayer` or
/// `applyUserProperties`), indicating initially-hidden layers must still be loaded so scripts can
/// toggle them visible at runtime (e.g. jump sprites, alternate characters, level backgrounds).
pub(super) fn scene_has_dynamic_layer_scripts(doc: &SceneDocument) -> bool {
    let check = |dv: Option<&DynamicValue>| -> bool {
        dv.and_then(DynamicValue::script_binding)
            .is_some_and(|(src, _)| src.contains("getLayer") || src.contains("applyUserProperties"))
    };
    doc.objects.iter().any(|o| {
        check(o.visible.as_ref())
            || check(o.origin.as_ref())
            || check(o.scale.as_ref())
            || check(o.angles.as_ref())
            || check(o.alpha.as_ref())
            || check(o.color.as_ref())
            || check(o.text.as_ref())
    })
}

/// Returns `true` when `obj.visible` can change at runtime via a SceneScript or timeline animation.
pub(super) fn obj_can_become_visible(obj: &SceneObject) -> bool {
    obj.visible
        .as_ref()
        .is_some_and(|d| d.has_script() || d.has_animation())
}

/// Returns `true` when `obj` carries any SceneScript on its transform, visibility, appearance,
/// text, or effect parameters (even if `visible: false`, so hidden controller layers keep running!).
pub(super) fn obj_has_any_script(obj: &SceneObject) -> bool {
    obj.visible.as_ref().is_some_and(DynamicValue::has_script)
        || obj.origin.as_ref().is_some_and(DynamicValue::has_script)
        || obj.scale.as_ref().is_some_and(DynamicValue::has_script)
        || obj.angles.as_ref().is_some_and(DynamicValue::has_script)
        || obj.alpha.as_ref().is_some_and(DynamicValue::has_script)
        || obj.color.as_ref().is_some_and(DynamicValue::has_script)
        || obj.text.as_ref().is_some_and(DynamicValue::has_script)
        || obj.effects.iter().any(|eff| {
            eff.visible.as_ref().is_some_and(DynamicValue::has_script)
                || eff.passes.iter().any(|p| {
                    p.constantshadervalues
                        .values()
                        .any(|v| v.get("script").and_then(Value::as_str).is_some())
                })
        })
}

/// Extracts a timeline-animated shader constant from a raw `constantshadervalues` JSON value.
pub(super) fn extract_animated_constant(
    key: &str,
    raw_v: &Value,
    resolved: &Value,
) -> Option<AnimatedConstant> {
    let anim = raw_v.get("animation")?;
    let track = TimelineTrack::from_animation_json(anim)?;
    if track.mode() == TimelineMode::Single
        && raw_v
            .get("script")
            .and_then(Value::as_str)
            .is_some_and(|s| s.contains("getAnimation"))
    {
        return None;
    }
    let base = json_value_to_vec4(resolved);
    Some(AnimatedConstant {
        key: key.to_string(),
        track,
        base,
    })
}

pub(super) fn json_value_to_vec4(v: &Value) -> [f32; 4] {
    match v {
        Value::Number(n) => {
            let f = n.as_f64().unwrap_or(0.0) as f32;
            [f, f, f, f]
        }
        Value::Bool(b) => {
            let f = if *b { 1.0 } else { 0.0 };
            [f, f, f, f]
        }
        Value::String(s) => {
            let mut out = [0.0f32; 4];
            let mut count = 0usize;
            for tok in s.split_whitespace().take(4) {
                if let Ok(f) = tok.parse::<f32>() {
                    out[count] = f;
                    count += 1;
                }
            }
            if count == 1 {
                [out[0], out[0], out[0], out[0]]
            } else {
                out
            }
        }
        Value::Array(arr) => {
            let mut out = [0.0f32; 4];
            for (i, item) in arr.iter().take(4).enumerate() {
                out[i] = item.as_f64().unwrap_or(0.0) as f32;
            }
            out
        }
        _ => [0.0; 4],
    }
}

pub(super) fn normalize_asset_key(path: &str) -> String {
    path.trim()
        .replace('\\', "/")
        .trim_start_matches('/')
        .to_ascii_lowercase()
}

/// Extracts all relative asset paths passed to `engine.registerAsset('...')` across scene scripts.
pub(super) fn collect_registered_assets(doc: &SceneDocument) -> Vec<String> {
    let mut out = Vec::new();
    let mut scan_script = |dv: Option<&DynamicValue>| {
        let Some((src, _)) = dv.and_then(DynamicValue::script_binding) else {
            return;
        };
        let mut rest = src;
        while let Some(pos) = rest.find("registerAsset") {
            rest = &rest[pos + "registerAsset".len()..];
            let trimmed = rest.trim_start();
            let Some(after_paren) = trimmed.strip_prefix('(') else {
                continue;
            };
            let arg = after_paren.trim_start();
            let Some(quote) = arg.chars().next().filter(|&c| c == '\'' || c == '"') else {
                continue;
            };
            let after_q = &arg[quote.len_utf8()..];
            if let Some(end_q) = after_q.find(quote) {
                let path = after_q[..end_q].trim();
                if !path.is_empty() && !out.iter().any(|p: &String| p.eq_ignore_ascii_case(path)) {
                    out.push(path.to_string());
                }
            }
        }
    };
    for o in &doc.objects {
        scan_script(o.visible.as_ref());
        scan_script(o.origin.as_ref());
        scan_script(o.scale.as_ref());
        scan_script(o.angles.as_ref());
        scan_script(o.alpha.as_ref());
        scan_script(o.color.as_ref());
        scan_script(o.text.as_ref());
    }
    out
}

#[allow(clippy::too_many_arguments)]
pub(super) fn load_dynamic_asset_template(
    gpu: &GpuContext,
    assets: &SceneAssetSource,
    asset_path: &str,
    user_props: &BTreeMap<String, Value>,
    ortho_w: u32,
    ortho_h: u32,
    perspective_fov_deg: f32,
    scene_draw_format: wgpu::TextureFormat,
    has_depth: bool,
    max_uncompressed_tex_dim: Option<u32>,
    tex_cache: &mut HashMap<String, Arc<GpuTexture>>,
    fallback_white: &Arc<GpuTexture>,
    fallback_particle: &Arc<GpuTexture>,
    pipeline_cache: &mut PipelineCachePool,
    stats: &mut LoadStats,
) -> Option<DynamicAssetTemplate> {
    let lower = normalize_asset_key(asset_path);
    if lower.starts_with("particles/") {
        let (pl, used_bc) = ParticleLayer::load(
            gpu,
            assets,
            format!("dyn-tpl-{asset_path}"),
            asset_path,
            [0.0, 0.0, 0.0],
            [1.0, 1.0, 1.0],
            [0.0, 0.0, 0.0],
            Mat4::identity().0,
            [0.0, 0.0],
            [1.0, 1.0, 1.0],
            1.0,
            1.0,
            None,
            user_props,
            ortho_h as f32,
            perspective_fov_deg,
            scene_draw_format,
            make_depth_stencil(has_depth, false, wgpu::CompareFunction::LessEqual),
            fallback_white,
            fallback_particle,
            tex_cache,
            max_uncompressed_tex_dim,
            None,
            1.0,
            777,
            pipeline_cache,
        )?;
        stats.particles_loaded += 1;
        if used_bc {
            stats.bc_textures += 1;
        } else {
            stats.uncompressed_textures += 1;
        }
        return Some(DynamicAssetTemplate::Particle(Box::new(pl)));
    }

    // Load a model JSON (`models/*.json`) into a reusable `DynamicImageTemplate`.
    let model_text = assets.read_text(asset_path)?;
    let model_def = ModelDefinition::parse_str(&model_text).ok()?;
    let mat_path = model_def.material.as_deref()?;
    let mat_text = assets.read_text(mat_path)?;
    let mat_def = MaterialDefinition::parse_str(&mat_text).ok()?;
    let mut mat_pass = mat_def.passes.into_iter().next()?;

    let mut base_textures: Vec<Arc<GpuTexture>> = Vec::new();
    let mut spritesheet_anim: Option<SpriteSheetAnim> = None;
    let mut spritesheet_pages: Vec<Arc<GpuTexture>> = Vec::new();
    for (slot_idx, tex_slot) in mat_pass.textures.iter().enumerate() {
        if let Some(tex_ref) = tex_slot {
            if slot_idx == 0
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
                        &format!("{resolved}#p{p}"),
                        max_uncompressed_tex_dim,
                    ) {
                        if ptex.is_bc_compressed {
                            stats.bc_textures += 1;
                        } else {
                            stats.uncompressed_textures += 1;
                        }
                        page_sizes.push(ptex.texture_size);
                        pages.push(Arc::new(ptex));
                    }
                }
                if !pages.is_empty() {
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
                    base_textures.push(Arc::clone(&pages[0]));
                    spritesheet_pages = pages.clone();
                    spritesheet_anim = Some(SpriteSheetAnim {
                        frames: sheet.frames.clone(),
                        total_duration,
                        page_sizes,
                        frame_override: Cell::new(None),
                        _page_textures: pages,
                    });
                    mat_pass
                        .combos
                        .entry("SPRITESHEET".to_string())
                        .or_insert_with(|| Value::from(1));
                    continue;
                }
            }
            base_textures.push(load_or_cache_texture(
                gpu,
                assets,
                tex_ref,
                tex_cache,
                fallback_white,
                max_uncompressed_tex_dim,
                stats,
            ));
        } else {
            base_textures.push(Arc::clone(fallback_white));
        }
    }
    if base_textures.is_empty() {
        base_textures.push(Arc::clone(fallback_white));
    }

    let primary_tex = &base_textures[0];
    let quad_size = if let (Some(w), Some(h)) = (model_def.width, model_def.height)
        && w > 0.0
        && h > 0.0
    {
        [w as f32, h as f32]
    } else if let Some(ref ss) = spritesheet_anim
        && let Some(f0) = ss.frames.first()
    {
        [
            f0.width.abs().max(f0.width_y.abs()).max(1.0),
            f0.height.abs().max(f0.height_x.abs()).max(1.0),
        ]
    } else {
        [
            primary_tex.image_size.0.max(1) as f32,
            primary_tex.image_size.1.max(1) as f32,
        ]
    };
    let (x0, x1, y0, y1) = aligned_bounds(quad_size[0], quad_size[1], Some("center"));
    let quad_uv_scale = if spritesheet_anim.is_some() {
        [1.0, 1.0]
    } else {
        primary_tex.uv_scale
    };
    let quad_verts = build_quad_from_bounds(x0, x1, y0, y1, quad_uv_scale);
    let vertex_buffer = gpu.device().create_buffer(&wgpu::BufferDescriptor {
        label: Some(&format!("dyn-tpl-vb-{asset_path}")),
        size: (quad_verts.len() * size_of::<SceneVertex>()) as u64,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    gpu.queue()
        .write_buffer(&vertex_buffer, 0, SceneVertex::slice_as_bytes(&quad_verts));

    let blend = blend_state_from_we(mat_pass.blending.as_deref());
    let depth = make_depth_stencil(has_depth, false, wgpu::CompareFunction::LessEqual);
    let _ = (ortho_w, ortho_h);
    let pass = compile_material_pass(
        gpu,
        assets,
        &format!("dyn-tpl-{asset_path}"),
        &mat_pass,
        base_textures,
        &spritesheet_pages,
        user_props,
        scene_draw_format,
        blend,
        depth,
        PassTarget::SceneOutput,
        None,
        tex_cache,
        fallback_white,
        pipeline_cache,
        stats,
    )
    .ok()?;

    Some(DynamicAssetTemplate::Image(Box::new(
        DynamicImageTemplate {
            vertex_buffer,
            spritesheet: spritesheet_anim,
            pass,
        },
    )))
}

/// Applies runtime timeline animation frame overrides emitted by SceneScript `layer.getAnimation(name)`.
pub(super) fn apply_anim_ops(nodes: &[SceneNode], ops: &[ScriptAnimOp]) {
    if ops.is_empty() {
        return;
    }
    for op in ops {
        for node in nodes {
            match node {
                SceneNode::Image(l) if l.name == op.layer => {
                    l.timelines.set_animation_frame(&op.anim, op.frame);
                }
                SceneNode::ScriptController(sc) if sc.name == op.layer => {
                    sc.timelines.set_animation_frame(&op.anim, op.frame);
                }
                SceneNode::Text(tl) if tl.name == op.layer => {
                    tl.timelines.set_animation_frame(&op.anim, op.frame);
                }
                SceneNode::Model3D(m3d) if m3d.name == op.layer => {
                    m3d.timelines.set_animation_frame(&op.anim, op.frame);
                }
                SceneNode::Particle(pn) if pn.name == op.layer => {
                    pn.timelines.set_animation_frame(&op.anim, op.frame);
                }
                _ => {}
            }
        }
    }
}

/// Applies runtime effect visibility and uniform overrides emitted by SceneScript
/// (`layer.getEffect(name).visible = ...` and `effect.setMaterialProperty(key, val)`).
pub(super) fn apply_effect_ops(nodes: &[SceneNode], ops: &[ScriptEffectOp]) {
    if ops.is_empty() {
        return;
    }
    for op in ops {
        let (layer_name, effect_key) = match op {
            ScriptEffectOp::SetVisible { layer, effect, .. }
            | ScriptEffectOp::SetMaterialProperty { layer, effect, .. } => {
                (layer.as_str(), effect.as_str())
            }
        };
        for node in nodes {
            let SceneNode::Image(layer) = node else {
                continue;
            };
            if layer.name != layer_name {
                continue;
            }
            for pass in &layer.passes {
                let matched = match &pass.effect_name {
                    Some(en) => en == effect_key || en.ends_with(effect_key),
                    None => effect_key.is_empty(),
                };
                if !matched {
                    continue;
                }
                match op {
                    ScriptEffectOp::SetVisible { visible, .. } => {
                        pass.effect_visible.set(*visible);
                    }
                    ScriptEffectOp::SetMaterialProperty { prop, value, .. } => {
                        pass.runtime_constants
                            .borrow_mut()
                            .insert(prop.clone(), *value);
                    }
                }
            }
        }
    }
}

/// Applies cross-layer property mutations produced by `thisScene.getLayer(name)` / `thisLayer`
/// assignments onto both static `SceneNode`s, non-node transform containers, and `DynamicSceneNode`s.
pub(super) fn apply_layer_mutations(
    nodes: &[SceneNode],
    dynamic_nodes: &mut [DynamicSceneNode],
    transform_entries: &[SceneTransformEntry],
    transform_by_id: &HashMap<u64, usize>,
    muts: &HashMap<String, ScriptLayerInfo>,
) {
    if muts.is_empty() {
        return;
    }
    for m in muts.values() {
        if let Some(id) = m.id
            && let Some(&entry_idx) = transform_by_id.get(&id)
            && transform_entries[entry_idx].node_index.is_none()
        {
            let o = m.origin;
            let s = m.scale;
            let a = [
                m.angles[0].to_radians(),
                m.angles[1].to_radians(),
                m.angles[2].to_radians(),
            ];
            let local = Mat4::mul(
                Mat4::translate(o[0], o[1], o[2]),
                Mat4::mul(
                    Mat4::rotate_euler_xyz(a[0], a[1], a[2]),
                    Mat4::scale(s[0], s[1], s[2]),
                ),
            );
            transform_entries[entry_idx].static_local.set(local);
        }
    }
    for dn in dynamic_nodes {
        let Some(m) = muts.get(dn.name()) else {
            continue;
        };
        match dn {
            DynamicSceneNode::Image(di) => {
                di.visible = m.visible;
                di.origin = m.origin;
                di.scale = m.scale;
                di.angles = [
                    m.angles[0].to_radians(),
                    m.angles[1].to_radians(),
                    m.angles[2].to_radians(),
                ];
                di.alpha = m.alpha;
                di.color = m.color;
            }
            DynamicSceneNode::Particle(dp) => {
                dp.visible = m.visible;
                dp.layer.origin = m.origin;
                dp.layer.scale = m.scale;
                dp.layer.angles = [
                    m.angles[0].to_radians(),
                    m.angles[1].to_radians(),
                    m.angles[2].to_radians(),
                ];
                dp.layer.alpha = m.alpha;
                dp.layer.color = m.color;
            }
        }
    }
    for node in nodes {
        match node {
            SceneNode::Particle(pn) => {
                if let Some(m) = muts.get(&pn.name) {
                    pn.visible.set(m.visible);
                    pn.origin.set(m.origin);
                    pn.scale.set(m.scale);
                    pn.angles.set([
                        m.angles[0].to_radians(),
                        m.angles[1].to_radians(),
                        m.angles[2].to_radians(),
                    ]);
                    pn.alpha.set(m.alpha);
                    pn.color.set(m.color);
                }
            }
            SceneNode::ScriptController(sc) => {
                if let Some(m) = muts.get(&sc.name) {
                    sc.visible.set(m.visible);
                    sc.origin.set(m.origin);
                    sc.scale.set(m.scale);
                    sc.angles.set([
                        m.angles[0].to_radians(),
                        m.angles[1].to_radians(),
                        m.angles[2].to_radians(),
                    ]);
                    sc.alpha.set(m.alpha);
                    sc.color.set(m.color);
                }
            }
            SceneNode::Image(layer) => {
                if let Some(m) = muts.get(&layer.name) {
                    layer.visible.set(m.visible);
                    layer.origin.set(m.origin);
                    layer.scale.set(m.scale);
                    layer.angles.set([
                        m.angles[0].to_radians(),
                        m.angles[1].to_radians(),
                        m.angles[2].to_radians(),
                    ]);
                    layer.alpha.set(m.alpha);
                    layer.color.set(m.color);
                    if let (Some(frame), Some(ss)) = (m.tex_frame, &layer.spritesheet) {
                        ss.frame_override.set(Some(frame));
                    }
                    if let Some((_, rt)) = &layer.text_source {
                        *rt.borrow_mut() = Some(m.text.clone());
                    }
                    if let Some(s) = &layer.scripts.text {
                        *s.current.borrow_mut() = m.text.clone();
                    }
                    if let Some(s) = &layer.scripts.visible {
                        s.current.set(m.visible);
                    }
                    if let Some(s) = &layer.scripts.origin {
                        s.current.set(m.origin);
                    }
                    if let Some(s) = &layer.scripts.scale {
                        s.current.set(m.scale);
                    }
                    if let Some(s) = &layer.scripts.angles {
                        s.current.set(m.angles);
                    }
                    if let Some(s) = &layer.scripts.alpha {
                        s.current.set(m.alpha);
                    }
                    if let Some(s) = &layer.scripts.color {
                        s.current.set(m.color);
                    }
                }
            }
            SceneNode::Text(tl) => {
                if let Some(m) = muts.get(&tl.name) {
                    tl.visible.set(m.visible);
                    tl.origin.set(m.origin);
                    tl.scale.set(m.scale);
                    tl.angles.set([
                        m.angles[0].to_radians(),
                        m.angles[1].to_radians(),
                        m.angles[2].to_radians(),
                    ]);
                    tl.alpha.set(m.alpha);
                    tl.color.set(m.color);
                    *tl.runtime_text.borrow_mut() = Some(m.text.clone());
                    if let Some(s) = &tl.scripts.visible {
                        s.current.set(m.visible);
                    }
                    if let Some(s) = &tl.scripts.origin {
                        s.current.set(m.origin);
                    }
                    if let Some(s) = &tl.scripts.scale {
                        s.current.set(m.scale);
                    }
                    if let Some(s) = &tl.scripts.angles {
                        s.current.set(m.angles);
                    }
                    if let Some(s) = &tl.scripts.alpha {
                        s.current.set(m.alpha);
                    }
                    if let Some(s) = &tl.scripts.color {
                        s.current.set(m.color);
                    }
                    if let Some(s) = &tl.scripts.text {
                        *s.current.borrow_mut() = m.text.clone();
                    }
                }
            }
            SceneNode::Model3D(m3d) => {
                if let Some(m) = muts.get(&m3d.name) {
                    m3d.visible.set(m.visible);
                    m3d.origin.set(m.origin);
                    m3d.scale.set(m.scale);
                    m3d.angles.set([
                        m.angles[0].to_radians(),
                        m.angles[1].to_radians(),
                        m.angles[2].to_radians(),
                    ]);
                    m3d.alpha.set(m.alpha);
                    m3d.color.set(m.color);
                    if let Some(s) = &m3d.scripts.visible {
                        s.current.set(m.visible);
                    }
                    if let Some(s) = &m3d.scripts.origin {
                        s.current.set(m.origin);
                    }
                    if let Some(s) = &m3d.scripts.scale {
                        s.current.set(m.scale);
                    }
                    if let Some(s) = &m3d.scripts.angles {
                        s.current.set(m.angles);
                    }
                    if let Some(s) = &m3d.scripts.alpha {
                        s.current.set(m.alpha);
                    }
                    if let Some(s) = &m3d.scripts.color {
                        s.current.set(m.color);
                    }
                }
            }
        }
    }
}

pub(super) fn ensure_script_engine<'a>(
    e: &'a mut Option<SceneScriptEngine>,
    canvas_size: (u32, u32),
    user_props: &BTreeMap<String, Value>,
    all_objects: &[SceneObject],
) -> Option<&'a mut SceneScriptEngine> {
    if e.is_none() {
        match SceneScriptEngine::new(canvas_size, user_props) {
            Ok(mut se) => {
                // Pre-register every scene object (with name or id) so `thisScene.getLayer(name)`
                // and `thisScene.getLayerByID(id)` work during both `init()` and `update()`.
                for obj in all_objects {
                    if obj.name.is_empty() && obj.id.is_none() {
                        continue;
                    }
                    let origin = obj
                        .origin
                        .as_ref()
                        .and_then(|d| dynamic_to_vec3(d, user_props))
                        .unwrap_or_else(|| {
                            if obj.parent.is_some() {
                                [0.0, 0.0, 0.0]
                            } else {
                                [canvas_size.0 as f32 * 0.5, canvas_size.1 as f32 * 0.5, 0.0]
                            }
                        });
                    let scale = obj
                        .scale
                        .as_ref()
                        .and_then(|d| dynamic_to_vec3(d, user_props))
                        .unwrap_or([1.0, 1.0, 1.0]);
                    let angles = obj
                        .angles
                        .as_ref()
                        .and_then(|d| dynamic_to_vec3(d, user_props))
                        .unwrap_or([0.0, 0.0, 0.0]);
                    let color = obj
                        .color
                        .as_ref()
                        .and_then(|d| dynamic_to_vec3(d, user_props))
                        .unwrap_or([1.0, 1.0, 1.0]);
                    let alpha = obj
                        .alpha
                        .as_ref()
                        .and_then(|d| dynamic_to_f32(d, user_props))
                        .unwrap_or(1.0);
                    let visible = obj
                        .visible
                        .as_ref()
                        .and_then(|d| dynamic_to_bool(d, user_props))
                        .unwrap_or(true);
                    let size = obj
                        .size
                        .as_deref()
                        .and_then(parse_vec2_str)
                        .unwrap_or([0.0, 0.0]);
                    let text = obj
                        .text
                        .as_ref()
                        .and_then(|d| d.resolve_value(user_props))
                        .and_then(|v| match v {
                            Value::String(s) => Some(s),
                            Value::Number(n) => Some(n.to_string()),
                            _ => None,
                        })
                        .unwrap_or_default();
                    let mut animations = Vec::new();
                    for prop in [
                        obj.origin.as_ref(),
                        obj.scale.as_ref(),
                        obj.angles.as_ref(),
                        obj.alpha.as_ref(),
                        obj.color.as_ref(),
                        obj.visible.as_ref(),
                    ] {
                        if let Some(opts) = prop
                            .and_then(DynamicValue::animation_json)
                            .and_then(|a| a.get("options"))
                            && let Some(aname) = opts.get("name").and_then(Value::as_str)
                        {
                            let afps = opts
                                .get("fps")
                                .and_then(Value::as_f64)
                                .unwrap_or(30.0) as f32;
                            let alen = opts
                                .get("length")
                                .and_then(Value::as_f64)
                                .unwrap_or(0.0) as f32;
                            let amode = opts
                                .get("mode")
                                .and_then(Value::as_str)
                                .unwrap_or("loop")
                                .to_string();
                            animations.push((aname.to_string(), afps, alen, amode));
                        }
                    }
                    se.register_layer_snapshot(&ScriptLayerInfo {
                        id: obj.id,
                        parent_id: obj.parent,
                        name: obj.name.clone(),
                        size,
                        solid: obj.solid.unwrap_or(false),
                        origin,
                        scale,
                        angles: [
                            angles[0].to_degrees(),
                            angles[1].to_degrees(),
                            angles[2].to_degrees(),
                        ],
                        alpha,
                        visible,
                        color,
                        text,
                        tex_frame: None,
                        animations,
                    });
                }
                *e = Some(se);
            }
            Err(err) => {
                tracing::warn!("Failed to initialize SceneScriptEngine: {err}");
                return None;
            }
        }
    }
    e.as_mut()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn compile_layer_scripts(
    engine: &mut Option<SceneScriptEngine>,
    canvas_size: (u32, u32),
    user_props: &BTreeMap<String, Value>,
    all_objects: &[SceneObject],
    obj: &SceneObject,
    initial_visible: bool,
    origin: [f32; 3],
    scale: [f32; 3],
    angles: [f32; 3],
    color: [f32; 3],
    alpha: f32,
    initial_text: &str,
    puppet_rig: Option<&PuppetRig>,
    stats: &mut LoadStats,
) -> LayerScripts {
    let mut out = LayerScripts::default();
    let angles_deg = [
        angles[0].to_degrees(),
        angles[1].to_degrees(),
        angles[2].to_degrees(),
    ];
    let layer_info = ScriptLayerInfo {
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
        angles: angles_deg,
        alpha,
        visible: initial_visible,
        color,
        text: initial_text.to_string(),
        tex_frame: None,
        animations: Vec::new(),
    };

    if let Some((src, sp)) = obj.visible.as_ref().and_then(DynamicValue::script_binding)
        && let Some(se) = ensure_script_engine(engine, canvas_size, user_props, all_objects)
    {
        match se.compile_property(
            &format!("{}.visible", obj.name),
            src,
            sp,
            user_props,
            &ScriptValue::Bool(initial_visible),
            &layer_info,
        ) {
            Ok((handle, init_val)) => {
                let init_b = matches!(init_val, ScriptValue::Bool(true));
                out.visible = Some(ScriptedBool {
                    handle,
                    current: Cell::new(init_b),
                });
                stats.scripts_loaded += 1;
            }
            Err(err) => tracing::warn!("{err}"),
        }
    }

    if let Some((src, sp)) = obj.alpha.as_ref().and_then(DynamicValue::script_binding)
        && let Some(se) = ensure_script_engine(engine, canvas_size, user_props, all_objects)
    {
        match se.compile_property(
            &format!("{}.alpha", obj.name),
            src,
            sp,
            user_props,
            &ScriptValue::Float(alpha),
            &layer_info,
        ) {
            Ok((handle, init_val)) => {
                let init_f = match init_val {
                    ScriptValue::Float(v) => v,
                    _ => alpha,
                };
                out.alpha = Some(ScriptedF32 {
                    handle,
                    current: Cell::new(init_f),
                });
                stats.scripts_loaded += 1;
            }
            Err(err) => tracing::warn!("{err}"),
        }
    }

    if let Some((src, sp)) = obj.color.as_ref().and_then(DynamicValue::script_binding)
        && let Some(se) = ensure_script_engine(engine, canvas_size, user_props, all_objects)
    {
        match se.compile_property(
            &format!("{}.color", obj.name),
            src,
            sp,
            user_props,
            &ScriptValue::Vec3(color),
            &layer_info,
        ) {
            Ok((handle, init_val)) => {
                let init_v = match init_val {
                    ScriptValue::Vec3(v) => v,
                    _ => color,
                };
                out.color = Some(ScriptedVec3 {
                    handle,
                    current: Cell::new(init_v),
                });
                stats.scripts_loaded += 1;
            }
            Err(err) => tracing::warn!("{err}"),
        }
    }

    if let Some((src, sp)) = obj.origin.as_ref().and_then(DynamicValue::script_binding)
        && let Some(se) = ensure_script_engine(engine, canvas_size, user_props, all_objects)
    {
        match se.compile_property(
            &format!("{}.origin", obj.name),
            src,
            sp,
            user_props,
            &ScriptValue::Vec3(origin),
            &layer_info,
        ) {
            Ok((handle, init_val)) => {
                let init_v = match init_val {
                    ScriptValue::Vec3(v) => v,
                    _ => origin,
                };
                out.origin = Some(ScriptedVec3 {
                    handle,
                    current: Cell::new(init_v),
                });
                stats.scripts_loaded += 1;
            }
            Err(err) => tracing::warn!("{err}"),
        }
    }

    if let Some((src, sp)) = obj.scale.as_ref().and_then(DynamicValue::script_binding)
        && let Some(se) = ensure_script_engine(engine, canvas_size, user_props, all_objects)
    {
        match se.compile_property(
            &format!("{}.scale", obj.name),
            src,
            sp,
            user_props,
            &ScriptValue::Vec3(scale),
            &layer_info,
        ) {
            Ok((handle, init_val)) => {
                let init_v = match init_val {
                    ScriptValue::Vec3(v) => v,
                    _ => scale,
                };
                out.scale = Some(ScriptedVec3 {
                    handle,
                    current: Cell::new(init_v),
                });
                stats.scripts_loaded += 1;
            }
            Err(err) => tracing::warn!("{err}"),
        }
    }

    if let Some((src, sp)) = obj.angles.as_ref().and_then(DynamicValue::script_binding)
        && let Some(se) = ensure_script_engine(engine, canvas_size, user_props, all_objects)
    {
        match se.compile_property(
            &format!("{}.angles", obj.name),
            src,
            sp,
            user_props,
            &ScriptValue::Vec3(angles_deg),
            &layer_info,
        ) {
            Ok((handle, init_val)) => {
                let init_v = match init_val {
                    ScriptValue::Vec3(v) => v,
                    _ => angles_deg,
                };
                out.angles = Some(ScriptedVec3 {
                    handle,
                    current: Cell::new(init_v),
                });
                stats.scripts_loaded += 1;
            }
            Err(err) => tracing::warn!("{err}"),
        }
    }

    if let Some((src, sp)) = obj.text.as_ref().and_then(DynamicValue::script_binding)
        && let Some(se) = ensure_script_engine(engine, canvas_size, user_props, all_objects)
    {
        match se.compile_property(
            &format!("{}.text", obj.name),
            src,
            sp,
            user_props,
            &ScriptValue::String(initial_text.to_string()),
            &layer_info,
        ) {
            Ok((handle, init_val)) => {
                let init_s = match init_val {
                    ScriptValue::String(s) => s,
                    _ => initial_text.to_string(),
                };
                out.text = Some(ScriptedString {
                    handle,
                    current: RefCell::new(init_s),
                });
                stats.scripts_loaded += 1;
            }
            Err(err) => tracing::warn!("{err}"),
        }
    }

    if let Some(rig) = puppet_rig {
        for (rig_idx, src_idx) in rig.layer_source_indices().into_iter().enumerate() {
            let Some(anim_obj) = obj.animationlayers.get(src_idx).and_then(Value::as_object) else {
                continue;
            };
            let Some(blend_obj) = anim_obj.get("blend").and_then(Value::as_object) else {
                continue;
            };
            let Some(src) = blend_obj.get("script").and_then(Value::as_str) else {
                continue;
            };
            let sp = blend_obj.get("scriptproperties");
            let base = blend_obj
                .get("value")
                .and_then(Value::as_f64)
                .unwrap_or(1.0) as f32;
            let anim_name = anim_obj
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("anim");
            if let Some(se) = ensure_script_engine(engine, canvas_size, user_props, all_objects) {
                match se.compile_property(
                    &format!("{}.{anim_name}.blend", obj.name),
                    src,
                    sp,
                    user_props,
                    &ScriptValue::Float(base),
                    &layer_info,
                ) {
                    Ok((handle, init_val)) => {
                        let init_f = match init_val {
                            ScriptValue::Float(v) => v,
                            _ => base,
                        };
                        out.puppet_blends.push((
                            rig_idx,
                            ScriptedF32 {
                                handle,
                                current: Cell::new(init_f),
                            },
                        ));
                        stats.scripts_loaded += 1;
                    }
                    Err(err) => tracing::warn!("{err}"),
                }
            }
        }
    }

    out
}

