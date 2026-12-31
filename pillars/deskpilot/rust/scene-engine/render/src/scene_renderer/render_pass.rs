use super::*;

impl SceneRenderer {
    /// Encodes and submits one full scene frame (including all multi-pass effect graphs) into `target_view`.
    pub fn render_to_view(
        &self,
        gpu: &GpuContext,
        target_view: &wgpu::TextureView,
        viewport_width: u32,
        viewport_height: u32,
        time_sec: f32,
        cursor_norm: Option<(f32, f32)>,
    ) {
        let _ = self.render_to_view_with_glass_capture(
            gpu,
            target_view,
            viewport_width,
            viewport_height,
            time_sec,
            cursor_norm,
            None,
        );
    }

    /// Encodes and submits one full scene frame into `target_view`, optionally piggybacking a
    /// non-blocking asynchronous Glass SHM downsample + staging readback onto the exact same
    /// render pass sequence and single `queue.submit()` (zero double render / zero script double-tick).
    ///
    /// Returns `Ok(true)` if a new async Glass SHM readback was started on this frame, or
    /// `Ok(false)` if `glass_capture` was `None` or a prior async readback is still in-flight.
    #[allow(clippy::too_many_arguments)]
    pub fn render_to_view_with_glass_capture(
        &self,
        gpu: &GpuContext,
        target_view: &wgpu::TextureView,
        viewport_width: u32,
        viewport_height: u32,
        time_sec: f32,
        cursor_norm: Option<(f32, f32)>,
        glass_capture: Option<(u32, u32)>,
    ) -> Result<bool> {
        let glass_cache_guard = if let Some((gw, gh)) = glass_capture {
            let _is_rgba = self.glass_shm_format_is_rgba()?;
            let mut guard = self.glass_shm_cache.borrow_mut();
            if guard.as_ref().is_some_and(|c| c.pending.is_some()) {
                None
            } else {
                let cache = Self::ensure_glass_shm_cache(
                    gpu,
                    self.target_format,
                    &mut guard,
                    gw.max(1),
                    gh.max(1),
                );
                if self.scene_blit.is_none() {
                    let vw_u32 = viewport_width.max(1);
                    let vh_u32 = viewport_height.max(1);
                    let need_dc = cache
                        .direct_capture
                        .as_ref()
                        .is_none_or(|dc| dc.width != vw_u32 || dc.height != vh_u32);
                    if need_dc {
                        let rt = GpuTexture::render_target(
                            gpu,
                            vw_u32,
                            vh_u32,
                            self.target_format,
                            "scene-glass-direct-capture-rt",
                        );
                        let blit = create_scene_blit_pass(
                            gpu.device(),
                            &rt,
                            self.target_format,
                            ColorAdjustments::default(),
                        );
                        cache.direct_capture = Some(DirectCaptureIntermediate {
                            width: vw_u32,
                            height: vh_u32,
                            rt,
                            blit,
                        });
                    }
                }
                Some(guard)
            }
        } else {
            None
        };

        {
            let render_target_view = if self.scene_blit.is_none()
                && let Some(guard) = glass_cache_guard.as_ref()
                && let Some(cache) = guard.as_ref()
                && let Some(dc) = cache.direct_capture.as_ref()
            {
                &dc.rt.view
            } else {
                target_view
            };

            self.step_layer_timelines(time_sec);

            let (scene_view, scene_w, scene_h) = if let Some(rt) = &self.scene_rt {
                (&rt.view, rt.texture_size.0, rt.texture_size.1)
            } else {
                (
                    render_target_view,
                    viewport_width.max(1),
                    viewport_height.max(1),
                )
            };

        let vw = scene_w as f32;
        let vh = scene_h as f32;

        // Compute orthographic framing according to the per-wallpaper alignment mode (`Cover`,
        // `Contain`, `Stretch`, or `Center`) against the final display aspect ratio so blitting
        // `scene_rt` onto any monitor (landscape, portrait, or ultrawide) preserves user intent.
        let scene_aspect = self.ortho_width / self.ortho_height;
        let view_aspect = (viewport_width.max(1) as f32) / (viewport_height.max(1) as f32);
        let (mut vis_w, mut vis_h) = match self.alignment {
            SceneAlignment::Cover => {
                if view_aspect > scene_aspect {
                    (self.ortho_width, self.ortho_width / view_aspect)
                } else {
                    (self.ortho_height * view_aspect, self.ortho_height)
                }
            }
            SceneAlignment::Contain => {
                if view_aspect > scene_aspect {
                    (self.ortho_height * view_aspect, self.ortho_height)
                } else {
                    (self.ortho_width, self.ortho_width / view_aspect)
                }
            }
            SceneAlignment::Stretch => (self.ortho_width, self.ortho_height),
            SceneAlignment::Center => (viewport_width.max(1) as f32, viewport_height.max(1) as f32),
        };
        vis_w /= self.zoom;
        vis_h /= self.zoom;

        let cx = self.ortho_width * 0.5;
        let cy = self.ortho_height * 0.5;
        let (mouse_x, mouse_y) = cursor_norm.unwrap_or((0.5, 0.5));
        let frametime = match self.last_time_sec.replace(Some(time_sec)) {
            Some(prev) => (time_sec - prev).clamp(1.0 / 240.0, 0.1),
            None => 1.0 / 60.0,
        };
        let cur_ptr = [mouse_x, mouse_y];
        let prev_ptr = self.last_pointer.replace(Some(cur_ptr)).unwrap_or(cur_ptr);
        let ptr_state = self.pointer_state.get();
        if ptr_state[2] != 0.0 || ptr_state[3] != 0.0 {
            self.pointer_state
                .set([ptr_state[0], ptr_state[1], 0.0, 0.0]);
        }
        let mut parallax_position = [0.5, 0.5];
        let (parallax_dx, parallax_dy) = if self.parallax_enabled {
            let prev_p = self.parallax_cursor.get();
            let smooth = if self.parallax_delay <= 1e-3 {
                1.0
            } else {
                (1.0 - (-frametime / self.parallax_delay).exp()).clamp(0.01, 1.0)
            };
            let sx = prev_p[0] + (mouse_x - prev_p[0]) * smooth;
            let sy = prev_p[1] + (mouse_y - prev_p[1]) * smooth;
            self.parallax_cursor.set([sx, sy]);
            // World space points up, the cursor's Y points down.
            parallax_position = [
                0.5 + (sx - 0.5) * self.parallax_mouse_influence,
                0.5 + (0.5 - sy) * self.parallax_mouse_influence,
            ];
            let gain = self.parallax_amount * self.parallax_mouse_influence * 0.65;
            (
                (sx - 0.5) * gain * self.ortho_width,
                (0.5 - sy) * gain * self.ortho_height,
            )
        } else {
            (0.0, 0.0)
        };

        let mut persp_cam_frame = None;
        let (vp, eye_position) = match self.camera_mode {
            SceneCameraMode::Ortho => (
                Mat4::ortho_wgpu(
                    cx - vis_w * 0.5,
                    cx + vis_w * 0.5,
                    cy - vis_h * 0.5,
                    cy + vis_h * 0.5,
                    -10000.0,
                    10000.0,
                ),
                [cx, cy, 1000.0],
            ),
            SceneCameraMode::Perspective {
                eye,
                center,
                up,
                fov_deg,
                near_z,
                far_z,
            } => {
                let (act_eye, act_center, act_up) = self
                    .camera_path
                    .as_ref()
                    .map_or((eye, center, up), |path| path.evaluate(time_sec));
                let eff_fov = (fov_deg / self.zoom).clamp(5.0, 160.0).to_radians();
                let proj = Mat4::perspective_wgpu_rh(eff_fov, view_aspect, near_z, far_z);
                let view = Mat4::look_at_rh(act_eye, act_center, act_up);
                persp_cam_frame = Some((proj, act_eye, act_center, act_up));
                (Mat4::mul(proj, view), act_eye)
            }
        };

        let (view_right, view_up, view_forward) = if let Some((_, act_eye, act_center, act_up)) =
            persp_cam_frame
        {
            let f_raw = [
                act_center[0] - act_eye[0],
                act_center[1] - act_eye[1],
                act_center[2] - act_eye[2],
            ];
            let f_len = (f_raw[0] * f_raw[0] + f_raw[1] * f_raw[1] + f_raw[2] * f_raw[2]).sqrt();
            let f = if f_len > 1e-6 {
                [f_raw[0] / f_len, f_raw[1] / f_len, f_raw[2] / f_len]
            } else {
                [0.0, 0.0, -1.0]
            };
            let s_raw = [
                f[1] * act_up[2] - f[2] * act_up[1],
                f[2] * act_up[0] - f[0] * act_up[2],
                f[0] * act_up[1] - f[1] * act_up[0],
            ];
            let s_len = (s_raw[0] * s_raw[0] + s_raw[1] * s_raw[1] + s_raw[2] * s_raw[2]).sqrt();
            let s = if s_len > 1e-6 {
                [s_raw[0] / s_len, s_raw[1] / s_len, s_raw[2] / s_len]
            } else {
                [1.0, 0.0, 0.0]
            };
            let u = [
                s[1] * f[2] - s[2] * f[1],
                s[2] * f[0] - s[0] * f[2],
                s[0] * f[1] - s[1] * f[0],
            ];
            (s, u, f)
        } else {
            ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, -1.0])
        };

        if self.shadow_map.is_some() || self.ssao_pass.is_some() || self.reflection_target.is_some()
        {
            self.update_parent_transforms(time_sec, parallax_dx, parallax_dy);
        }

        // On-demand multi-light 3D shadow atlas pass (up to 4 `castshadow: true` lights;
        // single-light uses 1024x1024, 2-4 lights use a 2x2 2048x2048 atlas in one RenderPass).
        let mut shadow_matrices = [Mat4::identity(); 4];
        let mut shadow_atlas_info = [1.0_f32, 1.0, 0.0, 1.0 / SHADOW_TILE_DIM as f32];
        // Batch shadow, SSAO, and planar reflection passes into one lazy command encoder
        // submitted before the main pass (their UBOs are mutually disjoint, while reflection
        // shares `sub.pass.vs_ubo`/`fs_ubo` with the main pass and therefore stays separate).
        let mut pre_encoder: Option<wgpu::CommandEncoder> = None;
        if let Some(ref sm) = self.shadow_map {
            let focus = persp_cam_frame.map_or([0.0, 0.0, 0.0], |(_, _, c, _)| c);
            let tile_scale = sm.tile_dim as f32 / sm.atlas_dim as f32;
            let mut active_mask: u32 = 0;
            let mut per_light_draws: [Vec<(&PreparedModelSubmesh, u32)>; 4] =
                [Vec::new(), Vec::new(), Vec::new(), Vec::new()];
            let mut slot_cursor: usize = 0;

            for (light_idx, light) in self.lights.iter().take(4).enumerate() {
                if !light.cast_shadow {
                    continue;
                }
                let light_eye = light.position;
                let (s_eye, s_center, s_up) = if light.angles.iter().any(|a| a.abs() > 1e-4) {
                    camera_object_look_at(light_eye, light.angles)
                } else {
                    let to_focus = [
                        focus[0] - light_eye[0],
                        focus[1] - light_eye[1],
                        focus[2] - light_eye[2],
                    ];
                    let up = if to_focus[0].abs() + to_focus[2].abs() < 1e-3 {
                        [0.0, 0.0, 1.0]
                    } else {
                        [0.0, 1.0, 0.0]
                    };
                    (light_eye, focus, up)
                };
                let far_z = (light.radius * 2.5).clamp(25.0, 5000.0);
                let near_z = (far_z * 0.002).clamp(0.05, 2.0);
                let s_proj = Mat4::perspective_wgpu_rh(90.0_f32.to_radians(), 1.0, near_z, far_z);
                let s_view = Mat4::look_at_rh(s_eye, s_center, s_up);
                let light_mat = Mat4::mul(s_proj, s_view);
                shadow_matrices[light_idx] = light_mat;
                active_mask |= 1u32 << light_idx;

                for node in &self.nodes {
                    let SceneNode::Model3D(m3d) = node else {
                        continue;
                    };
                    if !m3d.cast_shadow || !m3d.visible.get() || m3d.alpha.get() <= 1e-4 {
                        continue;
                    }
                    let o = m3d.origin.get();
                    let a = m3d.angles.get();
                    let s = m3d.scale.get();
                    let local = Mat4::mul(
                        Mat4::translate(o[0], o[1], o[2]),
                        Mat4::mul(
                            Mat4::rotate_euler_xyz(a[0], a[1], a[2]),
                            Mat4::scale(s[0], s[1], s[2]),
                        ),
                    );
                    let model = Mat4::mul(m3d.parent_transform.get(), local);
                    let mvp = Mat4::mul(light_mat, model);
                    for sub in &m3d.submeshes {
                        if slot_cursor >= SHADOW_MAX_DRAWS {
                            break;
                        }
                        let offset = (slot_cursor as u64) * SHADOW_UBO_STRIDE;
                        slot_cursor += 1;
                        gpu.queue().write_buffer(&sm.ubo, offset, mvp.as_bytes());
                        per_light_draws[light_idx].push((sub, offset as u32));
                    }
                }
            }

            shadow_atlas_info = [
                tile_scale,
                tile_scale,
                active_mask as f32,
                1.0 / sm.atlas_dim as f32,
            ];

            if active_mask != 0 {
                let s_enc = pre_encoder.get_or_insert_with(|| {
                    gpu.device()
                        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                            label: Some("scene-prepass-encoder"),
                        })
                });
                {
                    let mut rp = s_enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("scene-shadow-map-pass"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &sm.depth_tex.view,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color {
                                    r: 1.0,
                                    g: 1.0,
                                    b: 1.0,
                                    a: 1.0,
                                }),
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                            view: &sm.depth_attach.view,
                            depth_ops: Some(wgpu::Operations {
                                load: wgpu::LoadOp::Clear(1.0),
                                store: wgpu::StoreOp::Discard,
                            }),
                            stencil_ops: None,
                        }),
                        timestamp_writes: None,
                        occlusion_query_set: None,
                        multiview_mask: None,
                    });
                    rp.set_pipeline(&sm.pipeline);
                    let td = sm.tile_dim;
                    for (light_idx, draws) in per_light_draws.iter().enumerate() {
                        if (active_mask & (1u32 << light_idx)) == 0 || draws.is_empty() {
                            continue;
                        }
                        let vx = ((light_idx & 1) as u32) * td;
                        let vy = (((light_idx >> 1) & 1) as u32) * td;
                        rp.set_viewport(vx as f32, vy as f32, td as f32, td as f32, 0.0, 1.0);
                        rp.set_scissor_rect(vx, vy, td, td);
                        for (sub, dyn_off) in draws {
                            rp.set_bind_group(0, &sm.bind_group, &[*dyn_off]);
                            rp.set_vertex_buffer(0, sub.vertex_buffer.slice(..));
                            rp.set_index_buffer(
                                sub.index_buffer.slice(..),
                                wgpu::IndexFormat::Uint16,
                            );
                            rp.draw_indexed(0..sub.index_count, 0, 0..1);
                        }
                    }
                }
            }
        }

        // On-demand half-res screen-space ambient occlusion pass (`SCENESSAO=1`, 0 cost when off).
        let ssao_texel = if let Some(ref ssao) = self.ssao_pass {
            let mut ssao_draws: Vec<(&PreparedModelSubmesh, u32)> = Vec::new();
            for node in &self.nodes {
                let SceneNode::Model3D(m3d) = node else {
                    continue;
                };
                if !m3d.visible.get() || m3d.alpha.get() <= 1e-4 {
                    continue;
                }
                let o = m3d.origin.get();
                let a = m3d.angles.get();
                let s = m3d.scale.get();
                let px = o[0] + parallax_dx * m3d.parallax_depth[0];
                let py = o[1] + parallax_dy * m3d.parallax_depth[1];
                let local = Mat4::mul(
                    Mat4::translate(px, py, o[2]),
                    Mat4::mul(
                        Mat4::rotate_euler_xyz(a[0], a[1], a[2]),
                        Mat4::scale(s[0], s[1], s[2]),
                    ),
                );
                let model = Mat4::mul(m3d.parent_transform.get(), local);
                let mvp = Mat4::mul(vp, model);
                for sub in &m3d.submeshes {
                    let slot = ssao_draws.len();
                    if slot >= SHADOW_MAX_DRAWS {
                        break;
                    }
                    let offset = (slot as u64) * SHADOW_UBO_STRIDE;
                    gpu.queue()
                        .write_buffer(&ssao.depth_ubo, offset, mvp.as_bytes());
                    ssao_draws.push((sub, offset as u32));
                }
            }
            let ao_enc = pre_encoder.get_or_insert_with(|| {
                gpu.device()
                    .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                        label: Some("scene-prepass-encoder"),
                    })
            });
            {
                let mut rp = ao_enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("scene-ssao-depth-pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &ssao.depth_tex.view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color {
                                r: 100000.0,
                                g: 0.0,
                                b: 0.0,
                                a: 1.0,
                            }),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &ssao.depth_attach.view,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(1.0),
                            store: wgpu::StoreOp::Discard,
                        }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                rp.set_pipeline(&ssao.depth_pipeline);
                for (sub, dyn_off) in &ssao_draws {
                    rp.set_bind_group(0, &ssao.depth_bg, &[*dyn_off]);
                    rp.set_vertex_buffer(0, sub.vertex_buffer.slice(..));
                    rp.set_index_buffer(sub.index_buffer.slice(..), wgpu::IndexFormat::Uint16);
                    rp.draw_indexed(0..sub.index_count, 0, 0..1);
                }
            }
            {
                // SAFETY: Fullscreen triangle (`0..3`) covers 100% of `ssao.ao_tex` with `REPLACE`.
                let ao_load = wgpu::LoadOp::DontCare(unsafe { wgpu::LoadOpDontCare::enabled() });
                let mut rp = ao_enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("scene-ssao-compute-pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &ssao.ao_tex.view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: ao_load,
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                rp.set_pipeline(&ssao.ao_pipeline);
                rp.set_bind_group(0, &ssao.ao_bg, &[]);
                rp.draw(0..3, 0..1);
            }
            let ao_w = ssao.size.0 as f32;
            let ao_h = ssao.size.1 as f32;
            [ao_w, ao_h, vw / ao_w.max(1.0), vh / ao_h.max(1.0)]
        } else {
            [1.0, 1.0, 1.0, 1.0]
        };

        // On-demand planar Y=0 floor reflection pass (only for 3D scenes with `"reflected": true` meshes).
        if let Some((ref ref_rt, ref ref_depth)) = self.reflection_target
            && let Some((proj, act_eye, act_center, act_up)) = persp_cam_frame
        {
            // Flip projection Y so wgpu's top-down texture V matches OpenGL-convention
            // `screenUV = (v_ScreenPos.xy / v_ScreenPos.z) * 0.5 + 0.5` in WE reflection shaders (`grid.frag`),
            // and mirror each reflected object across Y=0 while keeping the camera above the floor.
            let mut ref_proj = proj;
            ref_proj.0[5] = -ref_proj.0[5];
            let ref_vp = Mat4::mul(ref_proj, Mat4::look_at_rh(act_eye, act_center, act_up));
            let mirror_y = Mat4::scale(1.0, -1.0, 1.0);
            let audio_snap_ref = *self.audio_spectrum.borrow();
            let mut ref_ubo_buf = self.ubo_scratch.borrow_mut();
            let ref_encoder = pre_encoder.get_or_insert_with(|| {
                gpu.device()
                    .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                        label: Some("scene-prepass-encoder"),
                    })
            });
            let mut ref_draws: Vec<&PreparedModelSubmesh> = Vec::new();
            for node in &self.nodes {
                let SceneNode::Model3D(m3d) = node else {
                    continue;
                };
                let m3d_alpha = m3d.alpha.get();
                if !m3d.reflected || !m3d.visible.get() || m3d_alpha <= 1e-4 {
                    continue;
                }
                let m3d_origin = m3d.origin.get();
                let m3d_angles = m3d.angles.get();
                let m3d_scale = m3d.scale.get();
                let local = Mat4::mul(
                    Mat4::translate(m3d_origin[0], m3d_origin[1], m3d_origin[2]),
                    Mat4::mul(
                        Mat4::rotate_euler_xyz(m3d_angles[0], m3d_angles[1], m3d_angles[2]),
                        Mat4::scale(m3d_scale[0], m3d_scale[1], m3d_scale[2]),
                    ),
                );
                let model = Mat4::mul(mirror_y, Mat4::mul(m3d.parent_transform.get(), local));
                let normal_mat3 = model.normal_mat3_std140();
                let world_mvp = Mat4::mul(ref_vp, model);
                for sub in &m3d.submeshes {
                    let ctx = UniformEvalContext {
                        mvp: world_mvp,
                        effect_mvp: world_mvp,
                        model,
                        normal_mat3,
                        vp: ref_vp,
                        eye_position: act_eye,
                        view_right,
                        view_up,
                        view_forward,
                        color: m3d.color.get(),
                        brightness: m3d.brightness,
                        alpha: m3d_alpha,
                        time_sec,
                        frametime,
                        viewport: [ref_rt.texture_size.0 as f32, ref_rt.texture_size.1 as f32],
                        texel_viewport: [
                            ref_rt.texture_size.0 as f32,
                            ref_rt.texture_size.1 as f32,
                        ],
                        pointer: cur_ptr,
                        pointer_last: prev_ptr,
                        parallax_position,
                        pointer_state: ptr_state,
                        effect_tex_proj: Mat4::identity(),
                        effect_tex_proj_inv: Mat4::identity(),
                        textures: &sub.pass.textures,
                        constants: &sub.pass.constants,
                        scripted_constants: &[],
                        animated_constants: &[],
                        ambient_color: self.ambient_color,
                        skylight_color: self.skylight_color,
                        fog_distance_color: self.fog_distance_color,
                        fog_distance_params: self.fog_distance_params,
                        tex0_translation: [0.0, 0.0],
                        tex0_rotation: [1.0, 0.0, 0.0, 1.0],
                        lights: &self.lights,
                        shadow_matrices,
                        shadow_atlas_info,
                        ssao_texel,
                        bones_std140: None,
                        bone_alphas: None,
                        blend_weights: &[],
                        audio: &audio_snap_ref,
                    };
                    if let Some(ubo) = &sub.pass.vs_ubo {
                        pack_uniform_buffer_into(
                            &sub.pass.vs_uniforms.uniforms,
                            sub.pass.vs_uniforms.buffer_size,
                            &ctx,
                            &mut ref_ubo_buf,
                        );
                        upload_ubo_if_changed(
                            gpu.queue(),
                            ubo,
                            &sub.pass.last_vs_ubo,
                            &ref_ubo_buf,
                        );
                    }
                    if let Some(ubo) = &sub.pass.fs_ubo {
                        pack_uniform_buffer_into(
                            &sub.pass.fs_uniforms.uniforms,
                            sub.pass.fs_uniforms.buffer_size,
                            &ctx,
                            &mut ref_ubo_buf,
                        );
                        upload_ubo_if_changed(
                            gpu.queue(),
                            ubo,
                            &sub.pass.last_fs_ubo,
                            &ref_ubo_buf,
                        );
                    }
                    ref_draws.push(sub);
                }
            }
            drop(ref_ubo_buf);
            {
                let mut rp = ref_encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("scene-reflection-pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &ref_rt.view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(self.clear_color),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                        view: &ref_depth.view,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(1.0),
                            store: wgpu::StoreOp::Discard,
                        }),
                        stencil_ops: None,
                    }),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                for sub in &ref_draws {
                    rp.set_pipeline(&sub.pass.pipeline);
                    rp.set_bind_group(0, &sub.pass.vs_bind_group, &[]);
                    rp.set_bind_group(1, &sub.pass.fs_bind_group, &[]);
                    rp.set_vertex_buffer(0, sub.vertex_buffer.slice(..));
                    rp.set_index_buffer(sub.index_buffer.slice(..), wgpu::IndexFormat::Uint16);
                    rp.draw_indexed(0..sub.index_count, 0, 0..1);
                }
            }
        }

        if let Some(pre) = pre_encoder {
            gpu.queue().submit(std::iter::once(pre.finish()));
        }

        let mut encoder = gpu
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("scene-render-encoder"),
            });

        // Wake all video texture workers first so multiple streams seek/decode in parallel, then upload.
        for (tex, player) in &self.video_textures {
            if !player.has_started() || self.is_video_shown(tex) {
                player.request_time(time_sec);
            }
        }
        for (tex, player) in &self.video_textures {
            player.upload_ready(gpu, &mut encoder, tex);
        }

        // Advance SceneScript engine once per frame if this scene has active scripts.
        let audio_snap = *self.audio_spectrum.borrow();
        let cursor_world = self.cursor_world_pos(mouse_x, mouse_y);
        if let Some(se_cell) = &self.script_engine {
            let mut se = se_cell.borrow_mut();
            se.begin_frame(frametime, time_sec, &audio_snap, cursor_world);
            self.step_layer_scripts(gpu, &mut se, time_sec);
            self.step_overridden_layer_timelines(time_sec);
        }
        self.update_parent_transforms(time_sec, parallax_dx, parallax_dy);

        // Ensure on-demand `Depth32Float` attachment matches `(scene_w, scene_h)` for 3D scenes only.
        if self.has_depth {
            let mut dt = self.depth_target.borrow_mut();
            let needs_alloc = dt
                .as_ref()
                .is_none_or(|d| d.size != (scene_w.max(1), scene_h.max(1)));
            if needs_alloc {
                let w = scene_w.max(1);
                let h = scene_h.max(1);
                let texture = gpu.device().create_texture(&wgpu::TextureDescriptor {
                    label: Some("scene-depth-buffer"),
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
                let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
                *dt = Some(DepthTarget {
                    size: (w, h),
                    _texture: texture,
                    view,
                });
            }
        }
        let depth_ref = self.depth_target.borrow();
        let depth_view_opt = if self.has_depth {
            depth_ref.as_ref().map(|d| &d.view)
        } else {
            None
        };

        // Batch consecutive `SceneOutput` draws (direct layers, 3D meshes, particles, text) into ONE `RenderPass`
        // to eliminate redundant color-target load/store flushes on the iGPU.
        enum SceneOutputDraw<'a> {
            Particle {
                layer: &'a ParticleLayer,
                count: u32,
            },
            Text {
                layer: &'a PreparedTextLayer,
            },
            ModelSubmesh {
                submesh: &'a PreparedModelSubmesh,
            },
            ImagePass {
                layer: &'a PreparedLayer,
                pass: &'a CompiledPass,
                fs_page: usize,
            },
            DynamicImage {
                template: &'a DynamicImageTemplate,
                vs_bg: &'a wgpu::BindGroup,
                fs_page: usize,
            },
        }

        let mut pending_draws: Vec<SceneOutputDraw<'_>> = Vec::with_capacity(self.nodes.len());
        let mut scene_cleared = !self.clear_enabled;
        let mut depth_cleared = false;
        let mut ubo_buf = self.ubo_scratch.borrow_mut();
        let mut pass_scripted_consts: Vec<(&str, f32)> = Vec::new();
        let mut pass_anim_consts: Vec<(&str, [f32; 4])> = Vec::new();

        let flush_scene_draws = |draws: &mut Vec<SceneOutputDraw<'_>>,
                                 enc: &mut wgpu::CommandEncoder,
                                 cleared: &mut bool,
                                 d_cleared: &mut bool,
                                 clear_color: wgpu::Color| {
            if draws.is_empty() && *cleared {
                return;
            }
            let load_op = if !*cleared {
                *cleared = true;
                wgpu::LoadOp::Clear(clear_color)
            } else {
                wgpu::LoadOp::Load
            };
            let depth_attachment = depth_view_opt.map(|dview| {
                let d_load = if !*d_cleared {
                    *d_cleared = true;
                    wgpu::LoadOp::Clear(1.0)
                } else {
                    wgpu::LoadOp::Load
                };
                wgpu::RenderPassDepthStencilAttachment {
                    view: dview,
                    depth_ops: Some(wgpu::Operations {
                        load: d_load,
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }
            });
            let mut rpass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("scene-batched-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: scene_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: load_op,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: depth_attachment,
                occlusion_query_set: None,
                timestamp_writes: None,
                multiview_mask: None,
            });
            for draw in draws.drain(..) {
                match draw {
                    SceneOutputDraw::Particle { layer, count } => {
                        layer.record_draw(&mut rpass, count);
                    }
                    SceneOutputDraw::Text { layer } => {
                        layer.renderer.record_draw(&mut rpass);
                    }
                    SceneOutputDraw::ModelSubmesh { submesh } => {
                        rpass.set_pipeline(&submesh.pass.pipeline);
                        rpass.set_bind_group(0, &submesh.pass.vs_bind_group, &[]);
                        rpass.set_bind_group(1, &submesh.pass.fs_bind_group, &[]);
                        rpass.set_vertex_buffer(0, submesh.vertex_buffer.slice(..));
                        rpass.set_index_buffer(
                            submesh.index_buffer.slice(..),
                            wgpu::IndexFormat::Uint16,
                        );
                        rpass.draw_indexed(0..submesh.index_count, 0, 0..1);
                    }
                    SceneOutputDraw::ImagePass {
                        layer,
                        pass,
                        fs_page,
                    } => {
                        let fs_bg = pass
                            .page_fs_bind_groups
                            .get(fs_page)
                            .unwrap_or(&pass.fs_bind_group);
                        rpass.set_pipeline(&pass.pipeline);
                        rpass.set_bind_group(0, &pass.vs_bind_group, &[]);
                        rpass.set_bind_group(1, fs_bg, &[]);
                        match pass.geometry {
                            PassGeometry::PuppetMesh => {
                                if let (Some(pvb), Some(pib)) = (&layer.puppet_vb, &layer.puppet_ib)
                                {
                                    rpass.set_vertex_buffer(0, pvb.slice(..));
                                    rpass
                                        .set_index_buffer(pib.slice(..), wgpu::IndexFormat::Uint16);
                                    rpass.draw_indexed(0..layer.puppet_index_count, 0, 0..1);
                                }
                            }
                            PassGeometry::LayerQuad | PassGeometry::LocalComposeCapture => {
                                rpass.set_vertex_buffer(0, layer.vertex_buffer.slice(..));
                                rpass.draw(0..6, 0..1);
                            }
                            PassGeometry::LayerQuadUnpadded => {
                                let vb = layer
                                    .unpadded_vertex_buffer
                                    .as_ref()
                                    .unwrap_or(&layer.vertex_buffer);
                                rpass.set_vertex_buffer(0, vb.slice(..));
                                rpass.draw(0..6, 0..1);
                            }
                            PassGeometry::NdcQuad => {
                                rpass.set_vertex_buffer(0, self.ndc_quad_vb.slice(..));
                                rpass.draw(0..6, 0..1);
                            }
                        }
                    }
                    SceneOutputDraw::DynamicImage {
                        template,
                        vs_bg,
                        fs_page,
                    } => {
                        let pass = &template.pass;
                        let fs_bg = pass
                            .page_fs_bind_groups
                            .get(fs_page)
                            .unwrap_or(&pass.fs_bind_group);
                        rpass.set_pipeline(&pass.pipeline);
                        rpass.set_bind_group(0, vs_bg, &[]);
                        rpass.set_bind_group(1, fs_bg, &[]);
                        rpass.set_vertex_buffer(0, template.vertex_buffer.slice(..));
                        rpass.draw(0..6, 0..1);
                    }
                }
            }
        };

        let dyn_nodes_ref = self.dynamic_nodes.borrow();
        let mut dyn_drawn: Vec<bool> = vec![false; dyn_nodes_ref.len()];
        let prepare_dynamic_draw = |di_idx: usize,
                                    ubo_buf: &mut Vec<u8>|
         -> Option<SceneOutputDraw<'_>> {
            match &dyn_nodes_ref[di_idx] {
                DynamicSceneNode::Particle(dp) => {
                    if !dp.visible || dp.layer.alpha <= 1e-4 {
                        return None;
                    }
                    let pl = &dp.layer;
                    let local = Mat4::mul(
                        Mat4::translate(pl.origin[0], pl.origin[1], pl.origin[2]),
                        Mat4::mul(
                            Mat4::rotate_euler_xyz(pl.angles[0], pl.angles[1], pl.angles[2]),
                            Mat4::scale(pl.scale[0], pl.scale[1], pl.scale[2]),
                        ),
                    );
                    let world_mvp = Mat4::mul(vp, local);
                    let p_ctx = ParticleFrameContext {
                        mvp: world_mvp.0,
                        model: local.0,
                        vp: vp.0,
                        eye_position,
                        view_right,
                        view_up,
                        view_forward,
                        cursor_world: cursor_norm.map(|_| cursor_world),
                    };
                    let inst_count = pl.update_and_upload(gpu, &p_ctx, time_sec);
                    (inst_count > 0).then_some(SceneOutputDraw::Particle {
                        layer: pl,
                        count: inst_count,
                    })
                }
                DynamicSceneNode::Image(di) => {
                    if !di.visible || di.alpha <= 1e-4 {
                        return None;
                    }
                    let Some(DynamicAssetTemplate::Image(tpl)) =
                        self.dynamic_templates.get(&di.template_key)
                    else {
                        return None;
                    };
                    let model = Mat4::mul(
                        Mat4::translate(di.origin[0], di.origin[1], di.origin[2]),
                        Mat4::mul(
                            Mat4::rotate_euler_xyz(di.angles[0], di.angles[1], di.angles[2]),
                            Mat4::scale(di.scale[0], di.scale[1], di.scale[2]),
                        ),
                    );
                    let world_mvp = Mat4::mul(vp, model);
                    let normal_mat3 = model.normal_mat3_std140();
                    let (ss_trans, ss_rot, ss_page) = tpl
                        .spritesheet
                        .as_ref()
                        .map_or(([0.0, 0.0], [1.0, 0.0, 0.0, 1.0], 0), |ss| {
                            ss.evaluate(time_sec)
                        });
                    let ctx = UniformEvalContext {
                        mvp: world_mvp,
                        effect_mvp: world_mvp,
                        model,
                        normal_mat3,
                        vp,
                        eye_position,
                        view_right,
                        view_up,
                        view_forward,
                        color: di.color,
                        brightness: 1.0,
                        alpha: di.alpha,
                        time_sec,
                        frametime,
                        viewport: [vw, vh],
                        texel_viewport: [vw, vh],
                        pointer: cur_ptr,
                        pointer_last: prev_ptr,
                        parallax_position,
                        pointer_state: ptr_state,
                        effect_tex_proj: Mat4::identity(),
                        effect_tex_proj_inv: Mat4::identity(),
                        textures: &tpl.pass.textures,
                        constants: &tpl.pass.constants,
                        scripted_constants: &[],
                        animated_constants: &[],
                        ambient_color: self.ambient_color,
                        skylight_color: self.skylight_color,
                        fog_distance_color: self.fog_distance_color,
                        fog_distance_params: self.fog_distance_params,
                        tex0_translation: ss_trans,
                        tex0_rotation: ss_rot,
                        lights: &self.lights,
                        shadow_matrices,
                        shadow_atlas_info,
                        ssao_texel,
                        bones_std140: None,
                        bone_alphas: None,
                        blend_weights: &[],
                        audio: &audio_snap,
                    };
                    let vs_bg = if let (Some(ubo), Some(bg)) = (&di.vs_ubo, &di.vs_bind_group) {
                        pack_uniform_buffer_into(
                            &tpl.pass.vs_uniforms.uniforms,
                            tpl.pass.vs_uniforms.buffer_size,
                            &ctx,
                            ubo_buf,
                        );
                        gpu.queue().write_buffer(ubo, 0, ubo_buf);
                        bg
                    } else {
                        if let Some(ubo) = &tpl.pass.vs_ubo {
                            pack_uniform_buffer_into(
                                &tpl.pass.vs_uniforms.uniforms,
                                tpl.pass.vs_uniforms.buffer_size,
                                &ctx,
                                ubo_buf,
                            );
                            upload_ubo_if_changed(gpu.queue(), ubo, &tpl.pass.last_vs_ubo, ubo_buf);
                        }
                        &tpl.pass.vs_bind_group
                    };
                    if let Some(ubo) = &tpl.pass.fs_ubo {
                        pack_uniform_buffer_into(
                            &tpl.pass.fs_uniforms.uniforms,
                            tpl.pass.fs_uniforms.buffer_size,
                            &ctx,
                            ubo_buf,
                        );
                        upload_ubo_if_changed(gpu.queue(), ubo, &tpl.pass.last_fs_ubo, ubo_buf);
                    }
                    Some(SceneOutputDraw::DynamicImage {
                        template: tpl,
                        vs_bg,
                        fs_page: ss_page,
                    })
                }
            }
        };

        // Update all pass UBOs and record passes/particles/text in strict scene z-order.
        for (node_idx, node) in self.nodes.iter().enumerate() {
            if !dyn_nodes_ref.is_empty() {
                let doc_i = self
                    .node_doc_indices
                    .get(node_idx)
                    .copied()
                    .unwrap_or(node_idx);
                for (di_idx, dn) in dyn_nodes_ref.iter().enumerate() {
                    if !dyn_drawn[di_idx] && dn.sort_index().is_some_and(|s| s <= doc_i) {
                        dyn_drawn[di_idx] = true;
                        if let Some(draw) = prepare_dynamic_draw(di_idx, &mut ubo_buf) {
                            pending_draws.push(draw);
                        }
                    }
                }
            }
            let layer = match node {
                SceneNode::ScriptController(_) => continue,
                SceneNode::Particle(pn) => {
                    if !pn.visible.get() || pn.alpha.get() <= 1e-4 {
                        continue;
                    }
                    let pl = &pn.layer;
                    if pl.needs_scene_capture()
                        && let (Some(src_rt), Some(dst_rt)) = (&self.scene_rt, &self.refract_bg_rt)
                        && src_rt.texture_size == dst_rt.texture_size
                    {
                        flush_scene_draws(
                            &mut pending_draws,
                            &mut encoder,
                            &mut scene_cleared,
                            &mut depth_cleared,
                            self.clear_color,
                        );
                        encoder.copy_texture_to_texture(
                            wgpu::TexelCopyTextureInfo {
                                texture: &src_rt.texture,
                                mip_level: 0,
                                origin: wgpu::Origin3d::ZERO,
                                aspect: wgpu::TextureAspect::All,
                            },
                            wgpu::TexelCopyTextureInfo {
                                texture: &dst_rt.texture,
                                mip_level: 0,
                                origin: wgpu::Origin3d::ZERO,
                                aspect: wgpu::TextureAspect::All,
                            },
                            wgpu::Extent3d {
                                width: src_rt.texture_size.0,
                                height: src_rt.texture_size.1,
                                depth_or_array_layers: 1,
                            },
                        );
                    }
                    let origin = pn.origin.get();
                    let scale = pn.scale.get();
                    let angles = pn.angles.get();
                    let px = origin[0] + parallax_dx * pl.parallax_depth[0];
                    let py = origin[1] + parallax_dy * pl.parallax_depth[1];
                    let local = Mat4::mul(
                        Mat4::translate(px, py, origin[2]),
                        Mat4::mul(
                            Mat4::rotate_euler_xyz(angles[0], angles[1], angles[2]),
                            Mat4::scale(scale[0], scale[1], scale[2]),
                        ),
                    );
                    let model = Mat4::mul(pn.parent_transform.get(), local);
                    let world_mvp = Mat4::mul(vp, model);
                    let p_ctx = ParticleFrameContext {
                        mvp: world_mvp.0,
                        model: model.0,
                        vp: vp.0,
                        eye_position,
                        view_right,
                        view_up,
                        view_forward,
                        cursor_world: cursor_norm.map(|_| cursor_world),
                    };
                    let inst_count = pl.update_and_upload(gpu, &p_ctx, time_sec);
                    if inst_count > 0 {
                        pending_draws.push(SceneOutputDraw::Particle {
                            layer: pl,
                            count: inst_count,
                        });
                    }
                    continue;
                }
                SceneNode::Text(tl) => {
                    if self.skip_text {
                        continue;
                    }
                    let visible = tl.visible.get();
                    let alpha = tl.alpha.get();
                    if !visible || alpha <= 1e-4 {
                        continue;
                    }
                    let color = tl.color.get();
                    let origin = tl.origin.get();
                    let scale = tl.scale.get();
                    let angles = tl.angles.get();
                    let runtime_txt = tl.runtime_text.borrow();
                    let has_pixels = match runtime_txt.as_deref() {
                        Some(s) => tl.renderer.sync_text_if_changed(gpu, s),
                        None => tl
                            .renderer
                            .sync_text_if_changed(gpu, tl.renderer.initial_text()),
                    };
                    drop(runtime_txt);
                    if !has_pixels {
                        continue;
                    }

                    let px = origin[0] + parallax_dx * tl.parallax_depth[0];
                    let py = origin[1] + parallax_dy * tl.parallax_depth[1];
                    let local = Mat4::mul(
                        Mat4::translate(px, py, origin[2]),
                        Mat4::mul(
                            Mat4::rotate_euler_xyz(angles[0], angles[1], angles[2]),
                            Mat4::scale(scale[0], scale[1], scale[2]),
                        ),
                    );
                    let model = Mat4::mul(tl.parent_transform.get(), local);
                    let world_mvp = Mat4::mul(vp, model);
                    tl.renderer
                        .upload_uniforms(gpu, world_mvp.0, color, tl.brightness, alpha);
                    pending_draws.push(SceneOutputDraw::Text { layer: tl });
                    continue;
                }
                SceneNode::Model3D(m3d) => {
                    let visible = m3d.visible.get();
                    let alpha = m3d.alpha.get();
                    if !visible || alpha <= 1e-4 {
                        continue;
                    }
                    let color = m3d.color.get();
                    let origin = m3d.origin.get();
                    let scale = m3d.scale.get();
                    let angles = m3d.angles.get();
                    let mut rig_blends: Vec<Option<f32>> = Vec::new();
                    if !m3d.scripts.puppet_blends.is_empty()
                        && let Some(rig) = &m3d.puppet_rig
                    {
                        rig_blends.resize(rig.layer_source_indices().len(), None);
                        for (rig_idx, s) in &m3d.scripts.puppet_blends {
                            if let Some(slot) = rig_blends.get_mut(*rig_idx) {
                                *slot = Some(s.current.get());
                            }
                        }
                    }

                    let px = origin[0] + parallax_dx * m3d.parallax_depth[0];
                    let py = origin[1] + parallax_dy * m3d.parallax_depth[1];
                    let local = Mat4::mul(
                        Mat4::translate(px, py, origin[2]),
                        Mat4::mul(
                            Mat4::rotate_euler_xyz(angles[0], angles[1], angles[2]),
                            Mat4::scale(scale[0], scale[1], scale[2]),
                        ),
                    );
                    let model = Mat4::mul(m3d.parent_transform.get(), local);
                    let world_mvp = Mat4::mul(vp, model);
                    let normal_mat3 = model.normal_mat3_std140();

                    let mut upload_submeshes = |bones_slice: Option<&[u8]>| {
                        for sub in &m3d.submeshes {
                            pass_scripted_consts.clear();
                            if !sub.pass.scripted_constants.is_empty()
                                && let Some(se_cell) = &self.script_engine
                            {
                                let mut se = se_cell.borrow_mut();
                                for (key, handle, cell) in &sub.pass.scripted_constants {
                                    let v = se.update_f32(*handle, cell.get());
                                    cell.set(v);
                                    pass_scripted_consts.push((key.as_str(), v));
                                }
                            }
                            pass_anim_consts.clear();
                            for ac in &sub.pass.animated_constants {
                                pass_anim_consts
                                    .push((ac.key.as_str(), ac.track.eval_vec4(time_sec, ac.base)));
                            }
                            let ctx = UniformEvalContext {
                                mvp: world_mvp,
                                effect_mvp: world_mvp,
                                model,
                                normal_mat3,
                                vp,
                                eye_position,
                                view_right,
                                view_up,
                                view_forward,
                                color,
                                brightness: m3d.brightness,
                                alpha,
                                time_sec,
                                frametime,
                                viewport: [vw, vh],
                                texel_viewport: [vw, vh],
                                pointer: cur_ptr,
                                pointer_last: prev_ptr,
                                parallax_position,
                                pointer_state: ptr_state,
                                effect_tex_proj: Mat4::identity(),
                                effect_tex_proj_inv: Mat4::identity(),
                                textures: &sub.pass.textures,
                                constants: &sub.pass.constants,
                                scripted_constants: &pass_scripted_consts,
                                animated_constants: &pass_anim_consts,
                                ambient_color: self.ambient_color,
                                skylight_color: self.skylight_color,
                                fog_distance_color: self.fog_distance_color,
                                fog_distance_params: self.fog_distance_params,
                                tex0_translation: [0.0, 0.0],
                                tex0_rotation: [1.0, 0.0, 0.0, 1.0],
                                lights: &self.lights,
                                shadow_matrices,
                                shadow_atlas_info,
                                ssao_texel,
                                bones_std140: bones_slice,
                                bone_alphas: None,
                                blend_weights: &[],
                                audio: &audio_snap,
                            };
                            if let Some(ubo) = &sub.pass.vs_ubo {
                                pack_uniform_buffer_into(
                                    &sub.pass.vs_uniforms.uniforms,
                                    sub.pass.vs_uniforms.buffer_size,
                                    &ctx,
                                    &mut ubo_buf,
                                );
                                upload_ubo_if_changed(
                                    gpu.queue(),
                                    ubo,
                                    &sub.pass.last_vs_ubo,
                                    &ubo_buf,
                                );
                            }
                            if let Some(ubo) = &sub.pass.fs_ubo {
                                pack_uniform_buffer_into(
                                    &sub.pass.fs_uniforms.uniforms,
                                    sub.pass.fs_uniforms.buffer_size,
                                    &ctx,
                                    &mut ubo_buf,
                                );
                                upload_ubo_if_changed(
                                    gpu.queue(),
                                    ubo,
                                    &sub.pass.last_fs_ubo,
                                    &ubo_buf,
                                );
                            }
                            pending_draws.push(SceneOutputDraw::ModelSubmesh { submesh: sub });
                        }
                    };

                    if let Some(rig) = &m3d.puppet_rig {
                        rig.evaluate_bones_std140_into(time_sec, &rig_blends, |bones| {
                            upload_submeshes(Some(bones));
                        });
                    } else {
                        upload_submeshes(None);
                    }
                    continue;
                }
                SceneNode::Image(layer) => layer,
            };

            if layer.skip_when_silent && audio_snap.is_silent() {
                // Keep any effect uniform scripts (e.g., fade-in/out opacity timers) ticking
                // even while skipping the GPU draw during audio silence.
                if let Some(se_cell) = &self.script_engine {
                    let mut se = se_cell.borrow_mut();
                    for cpass in &layer.passes {
                        for (_, handle, cell) in &cpass.scripted_constants {
                            let v = se.update_f32(*handle, cell.get());
                            cell.set(v);
                        }
                    }
                }
                continue;
            }

            // Skip a composite source while no visible layer samples it.
            if let Some((_, shared)) = &layer.composite_into
                && !self.nodes.iter().any(|node| {
                    matches!(node, SceneNode::Image(user) if user.visible.get()
                    && user.passes.iter().any(|pass| {
                        pass.textures.iter().any(|t| Arc::ptr_eq(t, shared))
                    }))
                })
            {
                continue;
            }

            let layer_visible = layer.visible.get();
            let layer_alpha = layer.alpha.get();
            // Opacity applies to the layer's own image, before its effects. Effects that write their
            // own alpha (light shafts) stay visible on a fully transparent layer.
            let has_effects = layer.passes.len() > 1;
            if !layer_visible || (!layer.fullscreen && !has_effects && layer_alpha <= 1e-4) {
                continue;
            }
            if let Some((text_renderer, runtime_text)) = &layer.text_source {
                let rt = runtime_text.borrow();
                let has_pixels = match rt.as_deref() {
                    Some(s) => text_renderer.sync_text_if_changed(gpu, s),
                    None => text_renderer.sync_text_if_changed(gpu, text_renderer.initial_text()),
                };
                if !has_pixels {
                    continue;
                }
            }
            let layer_color = layer.color.get();
            let layer_origin = layer.origin.get();
            let layer_scale = layer.scale.get();
            let layer_angles = layer.angles.get();
            let mut puppet_blend_overrides: Vec<Option<f32>> = Vec::new();
            if !layer.scripts.puppet_blends.is_empty()
                && let Some(rig) = &layer.puppet_rig
            {
                puppet_blend_overrides.resize(rig.layer_source_indices().len(), None);
                for (rig_idx, s) in &layer.scripts.puppet_blends {
                    if let Some(slot) = puppet_blend_overrides.get_mut(*rig_idx) {
                        *slot = Some(s.current.get());
                    }
                }
            }

            let model = if layer.fullscreen {
                Mat4::mul(
                    Mat4::translate(cx, cy, 0.0),
                    Mat4::scale(
                        vis_w / self.ortho_width.max(1.0),
                        vis_h / self.ortho_height.max(1.0),
                        1.0,
                    ),
                )
            } else if layer.is_billboard_sprite {
                let bx = layer_origin[0]
                    + if layer.camera_relative {
                        eye_position[0]
                    } else {
                        0.0
                    };
                let by = layer_origin[1]
                    + if layer.camera_relative {
                        eye_position[1]
                    } else {
                        0.0
                    };
                let bz = layer_origin[2]
                    + if layer.camera_relative {
                        eye_position[2]
                    } else {
                        0.0
                    };
                let sx = layer_scale[0];
                let sy = layer_scale[1];
                let sz = layer_scale[2];
                let billboard = Mat4([
                    view_right[0] * sx,
                    view_right[1] * sx,
                    view_right[2] * sx,
                    0.0,
                    view_up[0] * sy,
                    view_up[1] * sy,
                    view_up[2] * sy,
                    0.0,
                    view_forward[0] * sz,
                    view_forward[1] * sz,
                    view_forward[2] * sz,
                    0.0,
                    bx,
                    by,
                    bz,
                    1.0,
                ]);
                Mat4::mul(layer.parent_transform.get(), billboard)
            } else {
                let px = layer_origin[0] + parallax_dx * layer.parallax_depth[0];
                let py = layer_origin[1] + parallax_dy * layer.parallax_depth[1];
                let local = Mat4::mul(
                    Mat4::translate(px, py, layer_origin[2]),
                    Mat4::mul(
                        Mat4::rotate_euler_xyz(layer_angles[0], layer_angles[1], layer_angles[2]),
                        Mat4::scale(layer_scale[0], layer_scale[1], layer_scale[2]),
                    ),
                );
                Mat4::mul(layer.parent_transform.get(), local)
            };
            let world_mvp = Mat4::mul(vp, model);

            // Composition layer snapshot: flush prior scene draws before GPU-to-GPU copy.
            if let (Some(src_rt), Some(dst_rt)) = (&self.scene_rt, &layer.capture_scene_into)
                && src_rt.texture_size == dst_rt.texture_size
            {
                flush_scene_draws(
                    &mut pending_draws,
                    &mut encoder,
                    &mut scene_cleared,
                    &mut depth_cleared,
                    self.clear_color,
                );
                encoder.copy_texture_to_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &src_rt.texture,
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    wgpu::TexelCopyTextureInfo {
                        texture: &dst_rt.texture,
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    wgpu::Extent3d {
                        width: src_rt.texture_size.0,
                        height: src_rt.texture_size.1,
                        depth_or_array_layers: 1,
                    },
                );
            }

            // Local non-fullscreen compose layer clear before executing its effect chain.
            if let Some((rt, clear_col)) = &layer.clear_rt_before_passes {
                flush_scene_draws(
                    &mut pending_draws,
                    &mut encoder,
                    &mut scene_cleared,
                    &mut depth_cleared,
                    self.clear_color,
                );
                let _rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("scene-local-compose-clear"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &rt.view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(*clear_col),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    occlusion_query_set: None,
                    timestamp_writes: None,
                    multiview_mask: None,
                });
            }

            let normal_mat3 = model.normal_mat3_std140();
            let final_vw = viewport_width.max(1) as f32;
            let final_vh = viewport_height.max(1) as f32;
            let (ss_trans, ss_rot, ss_page) = layer
                .spritesheet
                .as_ref()
                .map_or(([0.0, 0.0], [1.0, 0.0, 0.0, 1.0], 0), |ss| {
                    ss.evaluate(time_sec)
                });

            let mut run_passes = |bones_slice: Option<&[u8]>, bone_alphas_slice: Option<&[f32]>| {
                for (pass_idx, cpass) in layer.passes.iter().enumerate() {
                    if !cpass.pre_copies.is_empty() {
                        flush_scene_draws(
                            &mut pending_draws,
                            &mut encoder,
                            &mut scene_cleared,
                            &mut depth_cleared,
                            self.clear_color,
                        );
                        for (src, dst) in &cpass.pre_copies {
                            if src.texture_size == dst.texture_size {
                                encoder.copy_texture_to_texture(
                                    wgpu::TexelCopyTextureInfo {
                                        texture: &src.texture,
                                        mip_level: 0,
                                        origin: wgpu::Origin3d::ZERO,
                                        aspect: wgpu::TextureAspect::All,
                                    },
                                    wgpu::TexelCopyTextureInfo {
                                        texture: &dst.texture,
                                        mip_level: 0,
                                        origin: wgpu::Origin3d::ZERO,
                                        aspect: wgpu::TextureAspect::All,
                                    },
                                    wgpu::Extent3d {
                                        width: src.texture_size.0,
                                        height: src.texture_size.1,
                                        depth_or_array_layers: 1,
                                    },
                                );
                            }
                        }
                    }

                    if !cpass.effect_visible.get() {
                        if let PassTarget::Offscreen(dst_rt) = &cpass.target
                            && let Some(src_rt) = cpass.textures.first()
                            && src_rt.texture_size == dst_rt.texture_size
                            && !Arc::ptr_eq(src_rt, dst_rt)
                        {
                            encoder.copy_texture_to_texture(
                                wgpu::TexelCopyTextureInfo {
                                    texture: &src_rt.texture,
                                    mip_level: 0,
                                    origin: wgpu::Origin3d::ZERO,
                                    aspect: wgpu::TextureAspect::All,
                                },
                                wgpu::TexelCopyTextureInfo {
                                    texture: &dst_rt.texture,
                                    mip_level: 0,
                                    origin: wgpu::Origin3d::ZERO,
                                    aspect: wgpu::TextureAspect::All,
                                },
                                wgpu::Extent3d {
                                    width: src_rt.texture_size.0,
                                    height: src_rt.texture_size.1,
                                    depth_or_array_layers: 1,
                                },
                            );
                            continue;
                        }
                    }

                    pass_scripted_consts.clear();
                    if !cpass.scripted_constants.is_empty()
                        && let Some(se_cell) = &self.script_engine
                    {
                        let mut se = se_cell.borrow_mut();
                        for (key, handle, cell) in &cpass.scripted_constants {
                            let v = se.update_f32(*handle, cell.get());
                            cell.set(v);
                            pass_scripted_consts.push((key.as_str(), v));
                        }
                    }
                    let runtime_consts_ref = cpass.runtime_constants.borrow();
                    let mut merged_scripted_consts: Vec<(&str, f32)> = Vec::new();
                    let effective_scripted_consts: &[(&str, f32)] = if runtime_consts_ref.is_empty() {
                        &pass_scripted_consts
                    } else {
                        merged_scripted_consts.extend_from_slice(&pass_scripted_consts);
                        for (key, val) in runtime_consts_ref.iter() {
                            merged_scripted_consts.push((key.as_str(), *val));
                        }
                        &merged_scripted_consts
                    };
                    pass_anim_consts.clear();
                    for ac in &cpass.animated_constants {
                        pass_anim_consts
                            .push((ac.key.as_str(), ac.track.eval_vec4(time_sec, ac.base)));
                    }

                    let (pass_mvp, pass_viewport) = match (&cpass.target, cpass.geometry) {
                        (
                            PassTarget::Offscreen(rt),
                            PassGeometry::LayerQuad
                            | PassGeometry::LayerQuadUnpadded
                            | PassGeometry::PuppetMesh,
                        ) => (
                            layer.local_ortho,
                            [rt.texture_size.0 as f32, rt.texture_size.1 as f32],
                        ),
                        (PassTarget::Offscreen(rt), PassGeometry::LocalComposeCapture) => (
                            world_mvp,
                            [rt.texture_size.0 as f32, rt.texture_size.1 as f32],
                        ),
                        (PassTarget::Offscreen(rt), PassGeometry::NdcQuad) => (
                            Mat4::identity(),
                            [rt.texture_size.0 as f32, rt.texture_size.1 as f32],
                        ),
                        (
                            PassTarget::SceneOutput,
                            PassGeometry::LayerQuad
                            | PassGeometry::LayerQuadUnpadded
                            | PassGeometry::LocalComposeCapture
                            | PassGeometry::PuppetMesh,
                        ) => (
                            if layer.fullscreen
                                && matches!(self.camera_mode, SceneCameraMode::Perspective { .. })
                            {
                                layer.local_ortho
                            } else {
                                world_mvp
                            },
                            [vw, vh],
                        ),
                        (PassTarget::SceneOutput, PassGeometry::NdcQuad) => {
                            (Mat4::identity(), [vw, vh])
                        }
                        (
                            PassTarget::FinalSwapchain,
                            PassGeometry::LayerQuad
                            | PassGeometry::LayerQuadUnpadded
                            | PassGeometry::LocalComposeCapture
                            | PassGeometry::PuppetMesh,
                        ) => (layer.local_ortho, [final_vw, final_vh]),
                        (PassTarget::FinalSwapchain, PassGeometry::NdcQuad) => {
                            (Mat4::identity(), [final_vw, final_vh])
                        }
                    };

                    // In Wallpaper Engine, `g_TexelSize` always equals `1 / full_layer_or_scene_size`
                    // (never `1 / downscaled_fbo_size`; e.g. built-in `blur_h_bloom` and Workshop
                    // `bokeh_blur` explicitly scale offsets relative to full resolution).
                    let pass_texel_viewport = match &cpass.target {
                        PassTarget::Offscreen(_) => {
                            if layer.fullscreen {
                                [vw, vh]
                            } else {
                                layer.rt_size
                            }
                        }
                        PassTarget::SceneOutput => [vw, vh],
                        PassTarget::FinalSwapchain => [final_vw, final_vh],
                    };

                    let effect_tex_proj = layer
                        .local_ortho
                        .invert()
                        .map_or(Mat4::identity(), |inv_lo| Mat4::mul(world_mvp, inv_lo));
                    let effect_tex_proj_inv = effect_tex_proj.invert().unwrap_or(Mat4::identity());
                    let ctx = UniformEvalContext {
                        mvp: pass_mvp,
                        effect_mvp: world_mvp,
                        model,
                        normal_mat3,
                        vp,
                        eye_position,
                        view_right,
                        view_up,
                        view_forward,
                        color: layer_color,
                        brightness: layer.brightness,
                        alpha: layer_alpha,
                        time_sec,
                        frametime,
                        viewport: pass_viewport,
                        texel_viewport: pass_texel_viewport,
                        pointer: cur_ptr,
                        pointer_last: prev_ptr,
                        parallax_position,
                        pointer_state: ptr_state,
                        effect_tex_proj,
                        effect_tex_proj_inv,
                        textures: &cpass.textures,
                        constants: &cpass.constants,
                        scripted_constants: effective_scripted_consts,
                        animated_constants: &pass_anim_consts,
                        ambient_color: self.ambient_color,
                        skylight_color: self.skylight_color,
                        fog_distance_color: self.fog_distance_color,
                        fog_distance_params: self.fog_distance_params,
                        tex0_translation: if pass_idx == 0 { ss_trans } else { [0.0, 0.0] },
                        tex0_rotation: if pass_idx == 0 {
                            ss_rot
                        } else {
                            [1.0, 0.0, 0.0, 1.0]
                        },
                        lights: &self.lights,
                        shadow_matrices,
                        shadow_atlas_info,
                        ssao_texel,
                        bones_std140: bones_slice,
                        bone_alphas: bone_alphas_slice,
                        blend_weights: &[],
                        audio: &audio_snap,
                    };

                    if let Some(ubo) = &cpass.vs_ubo {
                        pack_uniform_buffer_into(
                            &cpass.vs_uniforms.uniforms,
                            cpass.vs_uniforms.buffer_size,
                            &ctx,
                            &mut ubo_buf,
                        );
                        upload_ubo_if_changed(gpu.queue(), ubo, &cpass.last_vs_ubo, &ubo_buf);
                    }
                    if let Some(ubo) = &cpass.fs_ubo {
                        pack_uniform_buffer_into(
                            &cpass.fs_uniforms.uniforms,
                            cpass.fs_uniforms.buffer_size,
                            &ctx,
                            &mut ubo_buf,
                        );
                        upload_ubo_if_changed(gpu.queue(), ubo, &cpass.last_fs_ubo, &ubo_buf);
                    }

                    let active_fs_page = if pass_idx == 0 { ss_page } else { 0 };
                    let active_fs_bg = cpass
                        .page_fs_bind_groups
                        .get(active_fs_page)
                        .unwrap_or(&cpass.fs_bind_group);
                    match &cpass.target {
                        PassTarget::SceneOutput => {
                            pending_draws.push(SceneOutputDraw::ImagePass {
                                layer,
                                pass: cpass,
                                fs_page: active_fs_page,
                            });
                        }
                        PassTarget::FinalSwapchain => {
                            flush_scene_draws(
                                &mut pending_draws,
                                &mut encoder,
                                &mut scene_cleared,
                                &mut depth_cleared,
                                self.clear_color,
                            );
                            // SAFETY: `PassTarget::FinalSwapchain` is only assigned to a trailing
                            // unconditional fullscreen compose pass using `BlendState::REPLACE` and
                            // covering `[-1..+1]` NDC, overwriting 100% of `target_view`.
                            let final_load =
                                wgpu::LoadOp::DontCare(unsafe { wgpu::LoadOpDontCare::enabled() });
                            let mut rpass =
                                encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                                    label: Some("scene-direct-swapchain-pass"),
                                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                                        view: render_target_view,
                                        depth_slice: None,
                                        resolve_target: None,
                                        ops: wgpu::Operations {
                                            load: final_load,
                                            store: wgpu::StoreOp::Store,
                                        },
                                    })],
                                    depth_stencil_attachment: None,
                                    occlusion_query_set: None,
                                    timestamp_writes: None,
                                    multiview_mask: None,
                                });
                            rpass.set_pipeline(&cpass.pipeline);
                            rpass.set_bind_group(0, &cpass.vs_bind_group, &[]);
                            rpass.set_bind_group(1, active_fs_bg, &[]);
                            match cpass.geometry {
                                PassGeometry::PuppetMesh => {
                                    if let (Some(pvb), Some(pib)) =
                                        (&layer.puppet_vb, &layer.puppet_ib)
                                    {
                                        rpass.set_vertex_buffer(0, pvb.slice(..));
                                        rpass.set_index_buffer(
                                            pib.slice(..),
                                            wgpu::IndexFormat::Uint16,
                                        );
                                        rpass.draw_indexed(0..layer.puppet_index_count, 0, 0..1);
                                    }
                                }
                                PassGeometry::LayerQuad | PassGeometry::LocalComposeCapture => {
                                    rpass.set_vertex_buffer(0, layer.vertex_buffer.slice(..));
                                    rpass.draw(0..6, 0..1);
                                }
                                PassGeometry::LayerQuadUnpadded => {
                                    let vb = layer
                                        .unpadded_vertex_buffer
                                        .as_ref()
                                        .unwrap_or(&layer.vertex_buffer);
                                    rpass.set_vertex_buffer(0, vb.slice(..));
                                    rpass.draw(0..6, 0..1);
                                }
                                PassGeometry::NdcQuad => {
                                    rpass.set_vertex_buffer(0, self.ndc_quad_vb.slice(..));
                                    rpass.draw(0..6, 0..1);
                                }
                            }
                        }
                        PassTarget::Offscreen(rt) => {
                            flush_scene_draws(
                                &mut pending_draws,
                                &mut encoder,
                                &mut scene_cleared,
                                &mut depth_cleared,
                                self.clear_color,
                            );
                            let offscreen_load = if matches!(
                                cpass.geometry,
                                PassGeometry::NdcQuad | PassGeometry::LocalComposeCapture
                            ) {
                                // SAFETY: `PassGeometry::NdcQuad` covers 100% of the offscreen RT
                                // (`[-1..+1]`) with `BlendState::REPLACE`, overwriting every pixel
                                // without reading previous attachment contents.
                                wgpu::LoadOp::DontCare(unsafe { wgpu::LoadOpDontCare::enabled() })
                            } else {
                                wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT)
                            };
                            let mut rpass =
                                encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                                    label: Some("scene-offscreen-pass"),
                                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                                        view: &rt.view,
                                        depth_slice: None,
                                        resolve_target: None,
                                        ops: wgpu::Operations {
                                            load: offscreen_load,
                                            store: wgpu::StoreOp::Store,
                                        },
                                    })],
                                    depth_stencil_attachment: None,
                                    occlusion_query_set: None,
                                    timestamp_writes: None,
                                    multiview_mask: None,
                                });
                            rpass.set_pipeline(&cpass.pipeline);
                            rpass.set_bind_group(0, &cpass.vs_bind_group, &[]);
                            rpass.set_bind_group(1, active_fs_bg, &[]);
                            match cpass.geometry {
                                PassGeometry::PuppetMesh => {
                                    if let (Some(pvb), Some(pib)) =
                                        (&layer.puppet_vb, &layer.puppet_ib)
                                    {
                                        rpass.set_vertex_buffer(0, pvb.slice(..));
                                        rpass.set_index_buffer(
                                            pib.slice(..),
                                            wgpu::IndexFormat::Uint16,
                                        );
                                        rpass.draw_indexed(0..layer.puppet_index_count, 0, 0..1);
                                    }
                                }
                                PassGeometry::LayerQuad | PassGeometry::LocalComposeCapture => {
                                    rpass.set_vertex_buffer(0, layer.vertex_buffer.slice(..));
                                    rpass.draw(0..6, 0..1);
                                }
                                PassGeometry::LayerQuadUnpadded => {
                                    let vb = layer
                                        .unpadded_vertex_buffer
                                        .as_ref()
                                        .unwrap_or(&layer.vertex_buffer);
                                    rpass.set_vertex_buffer(0, vb.slice(..));
                                    rpass.draw(0..6, 0..1);
                                }
                                PassGeometry::NdcQuad => {
                                    rpass.set_vertex_buffer(0, self.ndc_quad_vb.slice(..));
                                    rpass.draw(0..6, 0..1);
                                }
                            }
                            drop(rpass);
                            // Composite `puppettexturechannels` onto `ping_a` immediately after
                            // pass 0 (`base_pass`) and before downstream effects / skeletal warp.
                            if pass_idx == 0 && !layer.secondary_puppets.is_empty() {
                                let mut blend_weights_buf: Vec<f32> = Vec::new();
                                if let Some(rig) = &layer.puppet_rig {
                                    rig.evaluate_blend_weights(
                                        time_sec,
                                        &puppet_blend_overrides,
                                        &mut blend_weights_buf,
                                    );
                                }
                                if blend_weights_buf.iter().any(|&w| w > 1e-4) {
                                    for ch in &layer.secondary_puppets {
                                        let sub = &ch.submesh;
                                        let cm_vp = [
                                            ch.target_rt.texture_size.0 as f32,
                                            ch.target_rt.texture_size.1 as f32,
                                        ];
                                        let sub_ctx = UniformEvalContext {
                                            mvp: ch.ortho,
                                            effect_mvp: ch.ortho,
                                            model: Mat4::identity(),
                                            normal_mat3: Mat4::identity().normal_mat3_std140(),
                                            vp: ch.ortho,
                                            eye_position,
                                            view_right,
                                            view_up,
                                            view_forward,
                                            color: [1.0, 1.0, 1.0],
                                            brightness: 1.0,
                                            alpha: 1.0,
                                            time_sec,
                                            frametime,
                                            viewport: cm_vp,
                                            texel_viewport: cm_vp,
                                            pointer: cur_ptr,
                                            pointer_last: prev_ptr,
                                            parallax_position,
                                            pointer_state: ptr_state,
                                            effect_tex_proj: Mat4::identity(),
                                            effect_tex_proj_inv: Mat4::identity(),
                                            textures: &sub.pass.textures,
                                            constants: &sub.pass.constants,
                                            scripted_constants: &[],
                                            animated_constants: &[],
                                            ambient_color: self.ambient_color,
                                            skylight_color: self.skylight_color,
                                            fog_distance_color: self.fog_distance_color,
                                            fog_distance_params: self.fog_distance_params,
                                            tex0_translation: [0.0, 0.0],
                                            tex0_rotation: [1.0, 0.0, 0.0, 1.0],
                                            lights: &self.lights,
                                            shadow_matrices,
                                            shadow_atlas_info,
                                            ssao_texel,
                                            bones_std140: None,
                                            bone_alphas: None,
                                            blend_weights: &blend_weights_buf,
                                            audio: &audio_snap,
                                        };
                                        if let Some(ubo) = &sub.pass.vs_ubo {
                                            pack_uniform_buffer_into(
                                                &sub.pass.vs_uniforms.uniforms,
                                                sub.pass.vs_uniforms.buffer_size,
                                                &sub_ctx,
                                                &mut ubo_buf,
                                            );
                                            upload_ubo_if_changed(
                                                gpu.queue(),
                                                ubo,
                                                &sub.pass.last_vs_ubo,
                                                &ubo_buf,
                                            );
                                        }
                                        if let Some(ubo) = &sub.pass.fs_ubo {
                                            pack_uniform_buffer_into(
                                                &sub.pass.fs_uniforms.uniforms,
                                                sub.pass.fs_uniforms.buffer_size,
                                                &sub_ctx,
                                                &mut ubo_buf,
                                            );
                                            upload_ubo_if_changed(
                                                gpu.queue(),
                                                ubo,
                                                &sub.pass.last_fs_ubo,
                                                &ubo_buf,
                                            );
                                        }
                                        let mut cm_pass = encoder.begin_render_pass(
                                            &wgpu::RenderPassDescriptor {
                                                label: Some("scene-puppet-channelmap-pass"),
                                                color_attachments: &[Some(
                                                    wgpu::RenderPassColorAttachment {
                                                        view: &ch.target_rt.view,
                                                        depth_slice: None,
                                                        resolve_target: None,
                                                        ops: wgpu::Operations {
                                                            load: wgpu::LoadOp::Load,
                                                            store: wgpu::StoreOp::Store,
                                                        },
                                                    },
                                                )],
                                                depth_stencil_attachment: None,
                                                occlusion_query_set: None,
                                                timestamp_writes: None,
                                                multiview_mask: None,
                                            },
                                        );
                                        cm_pass.set_pipeline(&sub.pass.pipeline);
                                        cm_pass.set_bind_group(0, &sub.pass.vs_bind_group, &[]);
                                        cm_pass.set_bind_group(1, &sub.pass.fs_bind_group, &[]);
                                        cm_pass.set_vertex_buffer(0, sub.vertex_buffer.slice(..));
                                        cm_pass.set_index_buffer(
                                            sub.index_buffer.slice(..),
                                            wgpu::IndexFormat::Uint16,
                                        );
                                        cm_pass.draw_indexed(0..sub.index_count, 0, 0..1);
                                    }
                                }
                            }
                        }
                    }
                }
            };

            if let Some(rig) = &layer.puppet_rig {
                let mut bone_alphas_buf = Vec::new();
                if rig.has_bone_alpha() {
                    rig.evaluate_bone_alphas(
                        time_sec,
                        &puppet_blend_overrides,
                        &mut bone_alphas_buf,
                    );
                }
                let alphas_opt =
                    (!bone_alphas_buf.is_empty()).then_some(bone_alphas_buf.as_slice());
                rig.evaluate_bones_std140_into(time_sec, &puppet_blend_overrides, |bones| {
                    run_passes(Some(bones), alphas_opt);
                });
            } else {
                run_passes(None, None);
            }

            if let Some((output, shared)) = &layer.composite_into {
                encoder.copy_texture_to_texture(
                    output.texture.as_image_copy(),
                    shared.texture.as_image_copy(),
                    wgpu::Extent3d {
                        width: output.texture_size.0,
                        height: output.texture_size.1,
                        depth_or_array_layers: 1,
                    },
                );
            }
        }

        // Draw any dynamic nodes that were not explicitly sorted before a static layer.
        for (di_idx, drawn) in dyn_drawn.iter_mut().enumerate() {
            if !*drawn {
                *drawn = true;
                if let Some(draw) = prepare_dynamic_draw(di_idx, &mut ubo_buf) {
                    pending_draws.push(draw);
                }
            }
        }

        // Flush any remaining batched `SceneOutput` draws (and ensure clear runs even for empty scenes).
        flush_scene_draws(
            &mut pending_draws,
            &mut encoder,
            &mut scene_cleared,
            &mut depth_cleared,
            self.clear_color,
        );

        // If the scene rendered into `scene_rt` for composition layers, blit to `target_view`.
        if let Some(blit) = &self.scene_blit {
            // SAFETY: Fullscreen triangle (`0..3`) covers 100% of `target_view` with `REPLACE`
            // blending, unconditionally overwriting every pixel.
            let blit_load = wgpu::LoadOp::DontCare(unsafe { wgpu::LoadOpDontCare::enabled() });
            let mut rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("scene-final-blit-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: blit_load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                occlusion_query_set: None,
                timestamp_writes: None,
                multiview_mask: None,
            });
            rpass.set_pipeline(&blit.pipeline);
            rpass.set_bind_group(0, &blit.bind_group, &[]);
            rpass.draw(0..3, 0..1);
        }

        // Optional lightweight quarter-res separable scene bloom (`general.bloom == true`).
        if let Some(bloom) = &self.scene_bloom {
            {
                // SAFETY: Fullscreen triangle (`0..3`) covers 100% of `bloom_rt` with `REPLACE`.
                let h_load = wgpu::LoadOp::DontCare(unsafe { wgpu::LoadOpDontCare::enabled() });
                let mut rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("scene-bloom-extract-h"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &bloom.bloom_rt.view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: h_load,
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    occlusion_query_set: None,
                    timestamp_writes: None,
                    multiview_mask: None,
                });
                rpass.set_pipeline(&bloom.extract_h_pipeline);
                rpass.set_bind_group(0, &bloom.extract_h_bg, &[]);
                rpass.draw(0..3, 0..1);
            }
            self.bloom_rt_populated.set(true);
            {
                let mut rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("scene-bloom-blur-v-add"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: target_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Load,
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    occlusion_query_set: None,
                    timestamp_writes: None,
                    multiview_mask: None,
                });
                rpass.set_pipeline(&bloom.blur_v_add_pipeline);
                rpass.set_bind_group(0, &bloom.blur_v_add_bg, &[]);
                rpass.draw(0..3, 0..1);
            }
        }

        // Piggyback the Glass SHM 1280x720 downsample + readback copy onto the exact same
        // command encoder and single `queue.submit()` — never re-renders the scene a second time.
        if let Some(guard) = glass_cache_guard.as_ref()
            && let Some(cache) = guard.as_ref()
        {
            if let Some(blit) = &self.scene_blit {
                {
                    let blit_load =
                        wgpu::LoadOp::DontCare(unsafe { wgpu::LoadOpDontCare::enabled() });
                    let mut rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("scene-glass-shm-downsample-blit"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &cache.view,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: blit_load,
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        depth_stencil_attachment: None,
                        occlusion_query_set: None,
                        timestamp_writes: None,
                        multiview_mask: None,
                    });
                    rpass.set_pipeline(&blit.pipeline);
                    rpass.set_bind_group(0, &blit.bind_group, &[]);
                    rpass.draw(0..3, 0..1);
                }
                if let Some(bloom) = &self.scene_bloom {
                    let mut rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("scene-glass-shm-bloom-blur-v-add"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &cache.view,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Load,
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        depth_stencil_attachment: None,
                        occlusion_query_set: None,
                        timestamp_writes: None,
                        multiview_mask: None,
                    });
                    rpass.set_pipeline(&bloom.blur_v_add_pipeline);
                    rpass.set_bind_group(0, &bloom.blur_v_add_bg, &[]);
                    rpass.draw(0..3, 0..1);
                }
            } else if let Some(dc) = cache.direct_capture.as_ref() {
                // Direct-to-swapchain / `direct_swapchain_final` scene rendered once into `dc.rt`.
                // Blit 1:1 to `target_view` (swapchain) AND downsample to `&cache.view` in the same submit.
                let blit_load =
                    wgpu::LoadOp::DontCare(unsafe { wgpu::LoadOpDontCare::enabled() });
                {
                    let mut rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("scene-glass-direct-to-swapchain-blit"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: target_view,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: blit_load,
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        depth_stencil_attachment: None,
                        occlusion_query_set: None,
                        timestamp_writes: None,
                        multiview_mask: None,
                    });
                    rpass.set_pipeline(&dc.blit.pipeline);
                    rpass.set_bind_group(0, &dc.blit.bind_group, &[]);
                    rpass.draw(0..3, 0..1);
                }
                {
                    let mut rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("scene-glass-direct-downsample-blit"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &cache.view,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: blit_load,
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        depth_stencil_attachment: None,
                        occlusion_query_set: None,
                        timestamp_writes: None,
                        multiview_mask: None,
                    });
                    rpass.set_pipeline(&dc.blit.pipeline);
                    rpass.set_bind_group(0, &dc.blit.bind_group, &[]);
                    rpass.draw(0..3, 0..1);
                }
            }

            encoder.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture: &cache.target,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyBufferInfo {
                    buffer: &cache.readback,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(cache.padded_bpr),
                        rows_per_image: Some(cache.height),
                    },
                },
                wgpu::Extent3d {
                    width: cache.width,
                    height: cache.height,
                    depth_or_array_layers: 1,
                },
            );
        }

        gpu.queue().submit(Some(encoder.finish()));
        }

        if let Some(mut guard) = glass_cache_guard
            && let Some(cache) = guard.as_mut()
        {
            let (tx, rx) = std::sync::mpsc::channel();
            cache
                .readback
                .slice(..)
                .map_async(wgpu::MapMode::Read, move |res| {
                    let _ = tx.send(res);
                });
            cache.pending = Some(PendingGlassReadback {
                width: cache.width,
                height: cache.height,
                padded_bpr: cache.padded_bpr,
                rx,
            });
            return Ok(true);
        }

        Ok(false)
    }

    /// Renders a single headless frame into an off-screen `Rgba8Unorm` texture and reads back
    /// tightly packed `width * height * 4` RGBA8 pixels.
    pub fn render_to_rgba(
        &self,
        gpu: &GpuContext,
        width: u32,
        height: u32,
        time_sec: f32,
        cursor_norm: Option<(f32, f32)>,
    ) -> Result<Vec<u8>> {
        if self.target_format != wgpu::TextureFormat::Rgba8Unorm {
            return Err(RenderError::Io(format!(
                "render_to_rgba requires SceneRenderer built for Rgba8Unorm, got {:?}",
                self.target_format
            )));
        }
        let w = width.max(1);
        let h = height.max(1);
        let extent = wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        };
        let target = gpu.device().create_texture(&wgpu::TextureDescriptor {
            label: Some("scene-offscreen-target"),
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let view = target.create_view(&wgpu::TextureViewDescriptor::default());

        self.render_to_view(gpu, &view, w, h, time_sec, cursor_norm);

        let unpadded_bpr = w * 4;
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let padded_bpr = unpadded_bpr.div_ceil(align) * align;
        let buf_size = u64::from(padded_bpr) * u64::from(h);

        let readback = gpu.device().create_buffer(&wgpu::BufferDescriptor {
            label: Some("scene-offscreen-readback"),
            size: buf_size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });

        let mut encoder = gpu
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("scene-readback-encoder"),
            });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &target,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_bpr),
                    rows_per_image: Some(h),
                },
            },
            extent,
        );
        gpu.queue().submit(Some(encoder.finish()));

        let slice = readback.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        let _ = gpu.device().poll(wgpu::PollType::wait_indefinitely());
        rx.recv()
            .map_err(|e| RenderError::Io(format!("readback channel error: {e}")))?
            .map_err(|e| RenderError::Io(format!("readback buffer map failed: {e}")))?;

        let mapped = slice
            .get_mapped_range()
            .map_err(|e| RenderError::Io(format!("get_mapped_range failed: {e}")))?;
        let mut rgba = Vec::with_capacity((unpadded_bpr as usize) * (h as usize));
        for row in 0..(h as usize) {
            let start = row * (padded_bpr as usize);
            rgba.extend_from_slice(&mapped[start..start + (unpadded_bpr as usize)]);
        }
        drop(mapped);
        readback.unmap();
        Ok(rgba)
    }

    /// Renders a downsampled offscreen BGRA8 frame matching `self.target_format` (for cross-process
    /// Liquid Glass refraction sharing). Swaps R/B automatically when `target_format` is RGBA.
    pub fn render_to_bgra(
        &self,
        gpu: &GpuContext,
        width: u32,
        height: u32,
        time_sec: f32,
        cursor_norm: Option<(f32, f32)>,
    ) -> Result<Vec<u8>> {
        let fmt = self.target_format;
        let is_bgra = matches!(
            fmt,
            wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb
        );
        let is_rgba = matches!(
            fmt,
            wgpu::TextureFormat::Rgba8Unorm | wgpu::TextureFormat::Rgba8UnormSrgb
        );
        if !is_bgra && !is_rgba {
            return Err(RenderError::Io(format!(
                "render_to_bgra unsupported target format: {fmt:?}"
            )));
        }
        let w = width.max(1);
        let h = height.max(1);
        let extent = wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        };
        let target = gpu.device().create_texture(&wgpu::TextureDescriptor {
            label: Some("scene-glass-shm-target"),
            size: extent,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: fmt,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let view = target.create_view(&wgpu::TextureViewDescriptor::default());
        self.render_to_view(gpu, &view, w, h, time_sec, cursor_norm);

        let unpadded_bpr = w * 4;
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let padded_bpr = unpadded_bpr.div_ceil(align) * align;
        let buf_size = u64::from(padded_bpr) * u64::from(h);

        let readback = gpu.device().create_buffer(&wgpu::BufferDescriptor {
            label: Some("scene-glass-shm-readback"),
            size: buf_size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = gpu
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("scene-glass-shm-encoder"),
            });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &target,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_bpr),
                    rows_per_image: Some(h),
                },
            },
            extent,
        );
        gpu.queue().submit(Some(encoder.finish()));

        let slice = readback.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        let _ = gpu.device().poll(wgpu::PollType::wait_indefinitely());
        rx.recv()
            .map_err(|e| RenderError::Io(format!("readback channel error: {e}")))?
            .map_err(|e| RenderError::Io(format!("readback buffer map failed: {e}")))?;

        let mapped = slice
            .get_mapped_range()
            .map_err(|e| RenderError::Io(format!("get_mapped_range failed: {e}")))?;
        let mut bgra = Vec::with_capacity((unpadded_bpr as usize) * (h as usize));
        for row in 0..(h as usize) {
            let start = row * (padded_bpr as usize);
            bgra.extend_from_slice(&mapped[start..start + (unpadded_bpr as usize)]);
        }
        drop(mapped);
        readback.unmap();
        if is_rgba {
            for px in bgra.chunks_exact_mut(4) {
                px.swap(0, 2);
            }
        }
        Ok(bgra)
    }

    pub(super) fn glass_shm_format_is_rgba(&self) -> Result<bool> {
        match self.target_format {
            wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb => Ok(false),
            wgpu::TextureFormat::Rgba8Unorm | wgpu::TextureFormat::Rgba8UnormSrgb => Ok(true),
            fmt => Err(RenderError::Io(format!(
                "glass SHM capture unsupported target format: {fmt:?}"
            ))),
        }
    }

    pub(super) fn ensure_glass_shm_cache<'a>(
        gpu: &GpuContext,
        fmt: wgpu::TextureFormat,
        cache_guard: &'a mut Option<GlassShmReadbackCache>,
        w: u32,
        h: u32,
    ) -> &'a mut GlassShmReadbackCache {
        let unpadded_bpr = w * 4;
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let padded_bpr = unpadded_bpr.div_ceil(align) * align;
        let extent = wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        };
        let need_alloc = cache_guard
            .as_ref()
            .is_none_or(|c| c.width != w || c.height != h);
        if need_alloc {
            let prev_direct_capture = cache_guard
                .as_mut()
                .and_then(|c| c.direct_capture.take());
            let prev_scratch = cache_guard
                .as_mut()
                .map(|c| std::mem::take(&mut c.scratch_bgra))
                .unwrap_or_default();
            let target = gpu.device().create_texture(&wgpu::TextureDescriptor {
                label: Some("scene-glass-shm-cached-target"),
                size: extent,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: fmt,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
                texture_binding_view_dimension: None,
            });
            let view = target.create_view(&wgpu::TextureViewDescriptor::default());
            let buf_size = u64::from(padded_bpr) * u64::from(h);
            let readback = gpu.device().create_buffer(&wgpu::BufferDescriptor {
                label: Some("scene-glass-shm-cached-readback"),
                size: buf_size,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            *cache_guard = Some(GlassShmReadbackCache {
                width: w,
                height: h,
                padded_bpr,
                target,
                view,
                readback,
                direct_capture: prev_direct_capture,
                scratch_bgra: prev_scratch,
                pending: None,
            });
        }
        cache_guard.as_mut().expect("glass_shm_cache initialized")
    }

    pub(super) fn encode_and_submit_glass_shm_capture(
        &self,
        gpu: &GpuContext,
        cache: &GlassShmReadbackCache,
        time_sec: f32,
    ) {
        let w = cache.width;
        let h = cache.height;
        let extent = wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        };
        let mut encoder = gpu
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("scene-glass-shm-fast-encoder"),
            });

        if let Some(blit) = &self.scene_blit {
            {
                let blit_load = wgpu::LoadOp::DontCare(unsafe { wgpu::LoadOpDontCare::enabled() });
                let mut rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("scene-glass-shm-downsample-blit"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &cache.view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: blit_load,
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    occlusion_query_set: None,
                    timestamp_writes: None,
                    multiview_mask: None,
                });
                rpass.set_pipeline(&blit.pipeline);
                rpass.set_bind_group(0, &blit.bind_group, &[]);
                rpass.draw(0..3, 0..1);
            }
            // Mirror `render_to_view`'s `scene_bloom` additive vertical blur pass onto `cache.view`
            // reusing the already-populated `bloom.bloom_rt` so bloom wallpapers match 100% in glass.
            if let Some(bloom) = &self.scene_bloom {
                if !self.bloom_rt_populated.get() {
                    // SAFETY: Fullscreen triangle (`0..3`) covers 100% of `bloom_rt` with `REPLACE`.
                    let h_load =
                        wgpu::LoadOp::DontCare(unsafe { wgpu::LoadOpDontCare::enabled() });
                    let mut rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("scene-glass-shm-bloom-extract-h"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &bloom.bloom_rt.view,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: h_load,
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        depth_stencil_attachment: None,
                        occlusion_query_set: None,
                        timestamp_writes: None,
                        multiview_mask: None,
                    });
                    rpass.set_pipeline(&bloom.extract_h_pipeline);
                    rpass.set_bind_group(0, &bloom.extract_h_bg, &[]);
                    rpass.draw(0..3, 0..1);
                    self.bloom_rt_populated.set(true);
                }
                let mut rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("scene-glass-shm-bloom-blur-v-add"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &cache.view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Load,
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    occlusion_query_set: None,
                    timestamp_writes: None,
                    multiview_mask: None,
                });
                rpass.set_pipeline(&bloom.blur_v_add_pipeline);
                rpass.set_bind_group(0, &bloom.blur_v_add_bg, &[]);
                rpass.draw(0..3, 0..1);
            }
        } else {
            // Simple direct-to-swapchain scene without `scene_rt`: render into cached target.
            self.render_to_view(gpu, &cache.view, w, h, time_sec, None);
        }

        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &cache.target,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &cache.readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(cache.padded_bpr),
                    rows_per_image: Some(h),
                },
            },
            extent,
        );
        gpu.queue().submit(Some(encoder.finish()));
    }

    /// Starts a strictly non-blocking asynchronous BGRA8 capture for cross-process Liquid Glass
    /// SHM sharing immediately after a main-screen frame has rendered.
    ///
    /// - Returns `Ok(false)` immediately if a prior async readback is still in-flight (zero stall).
    /// - Never calls `gpu.device().poll(PollType::wait_indefinitely())`; complete via
    ///   [`Self::poll_glass_shm_capture`] on subsequent frames.
    pub fn begin_glass_shm_capture(
        &self,
        gpu: &GpuContext,
        width: u32,
        height: u32,
        time_sec: f32,
    ) -> Result<bool> {
        let _is_rgba = self.glass_shm_format_is_rgba()?;
        let w = width.max(1);
        let h = height.max(1);
        let mut cache_guard = self.glass_shm_cache.borrow_mut();
        if cache_guard.as_ref().is_some_and(|c| c.pending.is_some()) {
            return Ok(false);
        }
        let cache =
            Self::ensure_glass_shm_cache(gpu, self.target_format, &mut cache_guard, w, h);
        self.encode_and_submit_glass_shm_capture(gpu, cache, time_sec);

        let (tx, rx) = std::sync::mpsc::channel();
        cache
            .readback
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |res| {
                let _ = tx.send(res);
            });
        cache.pending = Some(PendingGlassReadback {
            width: w,
            height: h,
            padded_bpr: cache.padded_bpr,
            rx,
        });
        Ok(true)
    }

    /// Returns `true` when an async Glass SHM GPU readback is currently in-flight.
    #[must_use]
    pub fn has_pending_glass_shm_capture(&self) -> bool {
        self.glass_shm_cache
            .borrow()
            .as_ref()
            .is_some_and(|c| c.pending.is_some())
    }

    /// Safely releases the lazily-allocated Glass SHM readback cache (including any
    /// `DirectCaptureIntermediate` render target, staging `readback` buffer, and `scratch_bgra`
    /// CPU vector) so paused wallpapers reclaim memory without touching the presentation swapchain.
    ///
    /// Callers should invoke `gpu.wait_idle()` first so any in-flight async readback finishes
    /// cleanly before unmapping and dropping the staging buffer. All cache resources are
    /// recreated automatically on the next glass capture (zero flicker / zero black screen).
    pub fn release_glass_shm_cache(&mut self) {
        if let Some(mut cache) = self.glass_shm_cache.get_mut().take() {
            if let Some(pending) = cache.pending.take() {
                let _ = pending.rx.try_recv();
                cache.readback.unmap();
            }
            cache.scratch_bgra.clear();
            cache.scratch_bgra.shrink_to_fit();
            cache.direct_capture = None;
            drop(cache);
        }
    }

    /// Polls an in-flight async Glass SHM capture without blocking and passes the raw mapped
    /// readback slice `(mapped_bytes, width, height, padded_bpr, is_rgba)` directly to `on_mapped`
    /// with ZERO intermediate heap allocation and ZERO double memcpy.
    ///
    /// Returns `true` when a completed readback was delivered to `on_mapped`.
    pub fn poll_glass_shm_capture_mapped<F>(&self, gpu: &GpuContext, on_mapped: F) -> bool
    where
        F: FnOnce(&[u8], u32, u32, usize, bool),
    {
        let Ok(is_rgba) = self.glass_shm_format_is_rgba() else {
            return false;
        };
        let mut cache_guard = self.glass_shm_cache.borrow_mut();
        let Some(cache) = cache_guard.as_mut() else {
            return false;
        };
        if cache.pending.is_none() {
            return false;
        }
        let _ = gpu.device().poll(wgpu::PollType::Poll);
        let recv_res = cache
            .pending
            .as_ref()
            .expect("pending checked")
            .rx
            .try_recv();
        match recv_res {
            Err(std::sync::mpsc::TryRecvError::Empty) => false,
            Ok(Ok(())) => {
                let pending = cache.pending.take().expect("pending checked");
                let padded_bpr = pending.padded_bpr as usize;
                let delivered = match cache.readback.slice(..).get_mapped_range() {
                    Ok(mapped) => {
                        on_mapped(&mapped, pending.width, pending.height, padded_bpr, is_rgba);
                        drop(mapped);
                        true
                    }
                    Err(_) => false,
                };
                cache.readback.unmap();
                delivered
            }
            Ok(Err(_)) | Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                cache.pending = None;
                cache.readback.unmap();
                false
            }
        }
    }

    /// Polls an in-flight async Glass SHM capture without blocking and delivers tightly-packed
    /// BGRA8 pixels via a persistent reusable scratch buffer inside `GlassShmReadbackCache`
    /// (zero per-capture 3.68 MiB heap allocation / `VirtualFree` churn).
    ///
    /// Returns `true` when a completed readback was delivered to `on_bgra`.
    pub fn poll_glass_shm_capture_with<F>(&self, gpu: &GpuContext, on_bgra: F) -> bool
    where
        F: FnOnce(&[u8], u32, u32),
    {
        let Ok(is_rgba) = self.glass_shm_format_is_rgba() else {
            return false;
        };
        let mut cache_guard = self.glass_shm_cache.borrow_mut();
        let Some(cache) = cache_guard.as_mut() else {
            return false;
        };
        if cache.pending.is_none() {
            return false;
        }
        let _ = gpu.device().poll(wgpu::PollType::Poll);
        let recv_res = cache
            .pending
            .as_ref()
            .expect("pending checked")
            .rx
            .try_recv();
        match recv_res {
            Err(std::sync::mpsc::TryRecvError::Empty) => false,
            Ok(Ok(())) => {
                let pending = cache.pending.take().expect("pending checked");
                let unpadded_bpr = (pending.width * 4) as usize;
                let padded_bpr = pending.padded_bpr as usize;
                let total_bytes = unpadded_bpr * (pending.height as usize);
                let unpacked = match cache.readback.slice(..).get_mapped_range() {
                    Ok(mapped) => {
                        cache.scratch_bgra.clear();
                        if cache.scratch_bgra.capacity() < total_bytes {
                            cache
                                .scratch_bgra
                                .reserve(total_bytes - cache.scratch_bgra.len());
                        }
                        if padded_bpr == unpadded_bpr {
                            cache
                                .scratch_bgra
                                .extend_from_slice(&mapped[..total_bytes]);
                        } else {
                            for row in 0..(pending.height as usize) {
                                let start = row * padded_bpr;
                                cache
                                    .scratch_bgra
                                    .extend_from_slice(&mapped[start..start + unpadded_bpr]);
                            }
                        }
                        drop(mapped);
                        if is_rgba {
                            for px in cache.scratch_bgra.chunks_exact_mut(4) {
                                px.swap(0, 2);
                            }
                        }
                        true
                    }
                    Err(_) => false,
                };
                cache.readback.unmap();
                if unpacked {
                    on_bgra(&cache.scratch_bgra, pending.width, pending.height);
                }
                unpacked
            }
            Ok(Err(_)) | Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                cache.pending = None;
                cache.readback.unmap();
                false
            }
        }
    }

    /// Polls an in-flight async Glass SHM capture without blocking the render thread.
    ///
    /// - Returns `None` immediately (zero GPU poll) when no capture is pending.
    /// - Issues a strictly non-blocking `PollType::Poll` when pending and unpacks the BGRA8 pixels
    ///   once the GPU readback finishes.
    pub fn poll_glass_shm_capture(&self, gpu: &GpuContext) -> Option<(Vec<u8>, u32, u32)> {
        let mut out = None;
        self.poll_glass_shm_capture_with(gpu, |bgra, w, h| {
            out = Some((bgra.to_vec(), w, h));
        });
        out
    }

    /// Fast-path BGRA8 capture for cross-process Liquid Glass SHM sharing immediately after a
    /// main-screen frame has rendered.
    ///
    /// - Reuses cached GPU target texture & staging readback buffer (zero per-publish DX12 churn).
    /// - When `scene_blit` is active (multi-layer/effect/bloom/script scenes), downsamples the
    ///   already-rendered `scene_rt` in 1 fullscreen triangle blit pass instead of re-executing
    ///   hundreds of layers and SceneScripts a second time.
    pub fn capture_glass_shm_bgra(
        &self,
        gpu: &GpuContext,
        width: u32,
        height: u32,
        time_sec: f32,
    ) -> Result<Vec<u8>> {
        let is_rgba = self.glass_shm_format_is_rgba()?;
        let w = width.max(1);
        let h = height.max(1);
        let unpadded_bpr = w * 4;

        let mut cache_guard = self.glass_shm_cache.borrow_mut();
        if let Some(cache) = cache_guard.as_mut()
            && let Some(pending) = cache.pending.take()
        {
            let _ = gpu.device().poll(wgpu::PollType::wait_indefinitely());
            let _ = pending.rx.recv();
            cache.readback.unmap();
        }
        let cache =
            Self::ensure_glass_shm_cache(gpu, self.target_format, &mut cache_guard, w, h);
        self.encode_and_submit_glass_shm_capture(gpu, cache, time_sec);

        let slice = cache.readback.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        let _ = gpu.device().poll(wgpu::PollType::wait_indefinitely());
        rx.recv()
            .map_err(|e| RenderError::Io(format!("readback channel error: {e}")))?
            .map_err(|e| RenderError::Io(format!("readback buffer map failed: {e}")))?;

        let mapped = slice
            .get_mapped_range()
            .map_err(|e| RenderError::Io(format!("get_mapped_range failed: {e}")))?;
        let mut bgra = Vec::with_capacity((unpadded_bpr as usize) * (h as usize));
        for row in 0..(h as usize) {
            let start = row * (cache.padded_bpr as usize);
            bgra.extend_from_slice(&mapped[start..start + (unpadded_bpr as usize)]);
        }
        drop(mapped);
        cache.readback.unmap();
        if is_rgba {
            for px in bgra.chunks_exact_mut(4) {
                px.swap(0, 2);
            }
        }
        Ok(bgra)
    }

    /// Renders a headless frame and saves it to `out_path` as an 8-bit RGBA PNG.
    pub fn render_to_png(
        &self,
        gpu: &GpuContext,
        width: u32,
        height: u32,
        time_sec: f32,
        cursor_norm: Option<(f32, f32)>,
        out_path: &Path,
    ) -> Result<()> {
        let rgba = self.render_to_rgba(gpu, width, height, time_sec, cursor_norm)?;
        if let Some(parent) = out_path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)
                .map_err(|e| RenderError::Io(format!("create output dir: {e}")))?;
        }
        let img = image::RgbaImage::from_raw(width.max(1), height.max(1), rgba)
            .ok_or_else(|| RenderError::Io("RGBA image buffer dimension mismatch".to_string()))?;
        img.save(out_path)
            .map_err(|e| RenderError::Io(format!("save PNG `{}`: {e}", out_path.display())))
    }
}

pub(super) enum SceneSurfaceInner {
    Wgpu {
        surface: wgpu::Surface<'static>,
        config: wgpu::SurfaceConfiguration,
    },
    #[cfg(windows)]
    D3d11Blt(crate::d3d11_blt::D3d11BltSurface),
}

/// Manages one monitor's presentation surface configured for `Unorm` WE scene rendering.
pub struct SceneMonitorSurface {
    pub(super) inner: SceneSurfaceInner,
}

impl SceneMonitorSurface {
    /// Configures `surface` on `gpu` with a non-sRGB `Unorm` swapchain format.
    pub fn new(
        gpu: &GpuContext,
        surface: wgpu::Surface<'static>,
        width: u32,
        height: u32,
    ) -> Result<Self> {
        let config = gpu.build_unorm_surface_config(&surface, width, height)?;
        surface.configure(gpu.device(), &config);
        Ok(Self {
            inner: SceneSurfaceInner::Wgpu { surface, config },
        })
    }

    /// Configures a zero-copy D3D11 Blt-model (`DXGI_SWAP_EFFECT_DISCARD`) swapchain bound to
    /// `hwnd_isize` on the same GPU adapter as `gpu` (issue #30 DirectFlip-free path).
    #[cfg(windows)]
    pub fn new_d3d11_blt(
        gpu: &GpuContext,
        hwnd_isize: isize,
        width: u32,
        height: u32,
    ) -> Result<Self> {
        let blt = crate::d3d11_blt::D3d11BltSurface::new(gpu, hwnd_isize, width, height)?;
        Ok(Self {
            inner: SceneSurfaceInner::D3d11Blt(blt),
        })
    }

    /// Returns the active swapchain texture format.
    #[must_use]
    pub const fn format(&self) -> wgpu::TextureFormat {
        match &self.inner {
            SceneSurfaceInner::Wgpu { config, .. } => config.format,
            #[cfg(windows)]
            SceneSurfaceInner::D3d11Blt(blt) => blt.format(),
        }
    }

    /// Reconfigures the swapchain after a resize or DPI change.
    pub fn resize(&mut self, gpu: &GpuContext, width: u32, height: u32) {
        match &mut self.inner {
            SceneSurfaceInner::Wgpu { surface, config } => {
                let w = width.max(1);
                let h = height.max(1);
                if config.width == w && config.height == h {
                    return;
                }
                config.width = w;
                config.height = h;
                surface.configure(gpu.device(), config);
            }
            #[cfg(windows)]
            SceneSurfaceInner::D3d11Blt(blt) => blt.resize(gpu, width, height),
        }
    }

    /// Reconfigures the swapchain with its current dimensions.
    pub fn reconfigure(&self, gpu: &GpuContext) {
        match &self.inner {
            SceneSurfaceInner::Wgpu { surface, config } => {
                surface.configure(gpu.device(), config);
            }
            #[cfg(windows)]
            SceneSurfaceInner::D3d11Blt(_) => {}
        }
    }

    pub(super) fn with_frame_view<F>(&self, gpu: &GpuContext, draw: F) -> Result<()>
    where
        F: FnOnce(&wgpu::TextureView, u32, u32),
    {
        match &self.inner {
            #[cfg(windows)]
            SceneSurfaceInner::D3d11Blt(blt) => blt.render_and_present(gpu, draw),
            SceneSurfaceInner::Wgpu { surface, config } => {
                let (frame, reconfigure_after_present) = match surface.get_current_texture() {
                    wgpu::CurrentSurfaceTexture::Success(tex) => (tex, false),
                    wgpu::CurrentSurfaceTexture::Suboptimal(tex) => (tex, true),
                    wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                        surface.configure(gpu.device(), config);
                        match surface.get_current_texture() {
                            wgpu::CurrentSurfaceTexture::Success(tex) => (tex, false),
                            wgpu::CurrentSurfaceTexture::Suboptimal(tex) => (tex, true),
                            wgpu::CurrentSurfaceTexture::Timeout
                            | wgpu::CurrentSurfaceTexture::Occluded => {
                                return Err(RenderError::SurfaceAcquire(
                                    SurfaceAcquireFailure::Timeout,
                                ));
                            }
                            wgpu::CurrentSurfaceTexture::Outdated => {
                                return Err(RenderError::SurfaceAcquire(
                                    SurfaceAcquireFailure::Outdated,
                                ));
                            }
                            wgpu::CurrentSurfaceTexture::Lost => {
                                return Err(RenderError::SurfaceAcquire(
                                    SurfaceAcquireFailure::Lost,
                                ));
                            }
                            wgpu::CurrentSurfaceTexture::Validation => {
                                return Err(RenderError::SurfaceAcquire(
                                    SurfaceAcquireFailure::Validation,
                                ));
                            }
                        }
                    }
                    wgpu::CurrentSurfaceTexture::Timeout
                    | wgpu::CurrentSurfaceTexture::Occluded => {
                        return Err(RenderError::SurfaceAcquire(SurfaceAcquireFailure::Timeout));
                    }
                    wgpu::CurrentSurfaceTexture::Validation => {
                        return Err(RenderError::SurfaceAcquire(
                            SurfaceAcquireFailure::Validation,
                        ));
                    }
                };

                let view = frame
                    .texture
                    .create_view(&wgpu::TextureViewDescriptor::default());
                draw(&view, config.width, config.height);
                gpu.queue().present(frame);
                if reconfigure_after_present {
                    surface.configure(gpu.device(), config);
                }
                Ok(())
            }
        }
    }

    /// Presents one scene frame onto this monitor's swapchain.
    pub fn render_scene_frame(
        &self,
        gpu: &GpuContext,
        renderer: &SceneRenderer,
        time_sec: f32,
        cursor_norm: Option<(f32, f32)>,
    ) -> Result<()> {
        self.with_frame_view(gpu, |view, w, h| {
            renderer.render_to_view(gpu, view, w, h, time_sec, cursor_norm);
        })
    }

    /// Presents one scene frame onto this monitor's swapchain, optionally capturing a
    /// non-blocking asynchronous Glass SHM downsample in the exact same render pass & submit.
    ///
    /// Returns `Ok(true)` if an async Glass SHM capture was initiated on this frame.
    pub fn render_scene_frame_with_glass_capture(
        &self,
        gpu: &GpuContext,
        renderer: &SceneRenderer,
        time_sec: f32,
        cursor_norm: Option<(f32, f32)>,
        glass_capture: Option<(u32, u32)>,
    ) -> Result<bool> {
        let mut capture_res: Result<bool> = Ok(false);
        self.with_frame_view(gpu, |view, w, h| {
            capture_res = renderer.render_to_view_with_glass_capture(
                gpu,
                view,
                w,
                h,
                time_sec,
                cursor_norm,
                glass_capture,
            );
        })?;
        capture_res
    }

    /// Presents one Live2D frame onto this monitor's swapchain.
    pub fn render_live2d_frame(
        &self,
        gpu: &GpuContext,
        renderer: &mut crate::live2d::Live2DRenderer,
    ) -> Result<()> {
        self.with_frame_view(gpu, |view, w, h| {
            renderer.render_to_view(gpu, view, w, h);
        })
    }

    /// Presents one native Now Playing / Music wallpaper frame onto this monitor's swapchain.
    pub fn render_music_frame(
        &self,
        gpu: &GpuContext,
        renderer: &mut crate::music::MusicRenderer,
        time_sec: f32,
    ) -> Result<()> {
        self.with_frame_view(gpu, |view, w, h| {
            renderer.render_to_view(gpu, view, w, h, time_sec);
        })
    }

    /// Presents one decoded video texture frame onto this monitor's swapchain.
    pub fn render_video_frame(
        &self,
        gpu: &GpuContext,
        quad: &crate::video_tex::VideoQuadRenderer,
        player: Option<&crate::video_tex::VideoTexturePlayer>,
        texture: &GpuTexture,
        alignment: SceneAlignment,
    ) -> Result<()> {
        self.with_frame_view(gpu, |view, w, h| {
            quad.render_to_view(gpu, player, texture, view, w, h, alignment);
        })
    }
}

