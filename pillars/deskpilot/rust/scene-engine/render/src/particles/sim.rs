use std::f32::consts::TAU;

use serde_json::Value;

use crate::context::GpuContext;

use super::custom_shader::{
    ParticleCustomVertex, ParticleFrameContext, ParticleInstance, ParticleUniforms,
};
use super::helpers::{cross3, dot3, hsv_to_rgb, length3, mat4_mul, mat4_trs, rng_exp_range};
use super::{
    EmitterKind, FastRng, LiveParticle, ParticleLayer, ParticleSimState, RendererKind,
};

impl ParticleLayer {
    /// Returns the number of live instances ready to draw (including attached static children).
    pub fn update_and_upload(
        &self,
        gpu: &GpuContext,
        frame: &ParticleFrameContext,
        time_sec: f32,
    ) -> u32 {
        let self_count = self.update_and_upload_self(gpu, frame, time_sec);
        self.last_self_count.set(self_count);
        let mut total = self_count;
        for child in &self.children {
            let local_m = mat4_trs(child.local_origin, child.local_angles, child.local_scale);
            let child_model = mat4_mul(frame.model, local_m);
            let child_mvp = mat4_mul(frame.vp, child_model);
            let child_frame = ParticleFrameContext {
                mvp: child_mvp,
                model: child_model,
                vp: frame.vp,
                eye_position: frame.eye_position,
                view_right: frame.view_right,
                view_up: frame.view_up,
                view_forward: frame.view_forward,
                cursor_world: frame.cursor_world,
            };
            let c = child.layer.update_and_upload(gpu, &child_frame, time_sec);
            child.last_count.set(c);
            total = total.saturating_add(c);
        }
        total
    }

    fn update_and_upload_self(
        &self,
        gpu: &GpuContext,
        frame: &ParticleFrameContext,
        time_sec: f32,
    ) -> u32 {
        let dt_total = {
            let mut st = self.state.borrow_mut();
            let dt = match st.last_render_time {
                None => time_sec.clamp(0.0, 10.0),
                Some(prev) => {
                    if time_sec >= prev {
                        (time_sec - prev).min(0.25)
                    } else {
                        0.0
                    }
                }
            };
            st.last_render_time = Some(time_sec);
            dt
        };

        if dt_total > 0.0 {
            // Particle positions live in the layer's local space, so undo its full transform
            // (origin, rotation, scale and any parent) rather than just origin and scale.
            let cursor_local = frame.cursor_world.map(|c| {
                let inv = crate::puppet::invert_mat4(&frame.model);
                std::array::from_fn(|i| {
                    inv[i] * c[0] + inv[4 + i] * c[1] + inv[8 + i] * c[2] + inv[12 + i]
                })
            });
            self.advance_by(dt_total, cursor_local);
        }

        if let Some(ref custom) = self.custom_shader {
            let mut st = self.state.borrow_mut();
            let ParticleSimState {
                particles,
                scratch_custom_verts,
                scratch_ubo,
                ..
            } = &mut *st;
            scratch_custom_verts.clear();
            const CORNERS: [[f32; 2]; 6] = [
                [0.0, 0.0],
                [0.0, 1.0],
                [1.0, 1.0],
                [0.0, 0.0],
                [1.0, 1.0],
                [1.0, 0.0],
            ];
            let layer_alpha = self.alpha * self.alpha_mult;
            let mut live = 0usize;
            for p in particles.iter() {
                if live >= self.max_count || p.alpha <= 0.001 || p.size <= 1e-5 {
                    continue;
                }
                let p_size = p.size * 0.5;
                let age_frac = (p.age / p.lifetime.max(1e-4)).clamp(0.0, 1.0);
                let col = [
                    p.color[0] * self.color[0] * self.brightness,
                    p.color[1] * self.color[1] * self.brightness,
                    p.color[2] * self.color[2] * self.brightness,
                    p.alpha * layer_alpha,
                ];
                let tc4_c1 = [p.vel[0], p.vel[1], p.vel[2], age_frac];
                for c in CORNERS {
                    scratch_custom_verts.push(ParticleCustomVertex {
                        position: p.pos,
                        tc4: [c[0], c[1], p.rot_z, p_size],
                        color: col,
                        tc2: [0.0, 0.0],
                        tc4_c1,
                    });
                }
                live += 1;
            }
            if live > 0 {
                if let Some(ref vs_ubo) = custom.vs_ubo {
                    custom.pack_ubo(
                        true,
                        frame,
                        time_sec,
                        self.tex_aspect,
                        self.renderer_kind,
                        scratch_ubo,
                    );
                    gpu.queue().write_buffer(vs_ubo, 0, scratch_ubo);
                }
                if let Some(ref fs_ubo) = custom.fs_ubo {
                    custom.pack_ubo(
                        false,
                        frame,
                        time_sec,
                        self.tex_aspect,
                        self.renderer_kind,
                        scratch_ubo,
                    );
                    gpu.queue().write_buffer(fs_ubo, 0, scratch_ubo);
                }
                gpu.queue().write_buffer(
                    &custom.vertex_buffer,
                    0,
                    ParticleCustomVertex::slice_as_bytes(scratch_custom_verts),
                );
            }
            return live as u32;
        }

        let ubo = ParticleUniforms {
            model: frame.model,
            vp: frame.vp,
            tint: [
                self.color[0] * self.brightness,
                self.color[1] * self.brightness,
                self.color[2] * self.brightness,
                self.alpha * self.alpha_mult,
            ],
            params: [
                self.channel_mode,
                self.normal_mode,
                self.refract_amount,
                self.overbright,
            ],
        };

        let mut st = self.state.borrow_mut();
        let ubo_bytes = ubo.as_bytes();
        if st.last_ubo.as_ref().map(|b| b.as_slice()) != Some(ubo_bytes) {
            gpu.queue().write_buffer(&self.uniform_buffer, 0, ubo_bytes);
            if let Ok(arr) = ubo_bytes.try_into() {
                st.last_ubo = Some(arr);
            }
        }
        let ParticleSimState {
            particles,
            scratch_instances,
            ..
        } = &mut *st;
        scratch_instances.clear();

        let frame_count = self.sprite_uv_frames.len();
        if matches!(self.renderer_kind, RendererKind::Rope) {
            let base_uv = if frame_count > 0 {
                self.sprite_uv_frames[0]
            } else {
                self.default_uv_rect
            };
            let seg_count = particles.len().saturating_sub(1).max(1) as f32;
            for (seg_idx, pair) in particles.windows(2).enumerate() {
                let (p0, p1) = (&pair[0], &pair[1]);
                let alpha = (p0.alpha + p1.alpha) * 0.5;
                // In WE's `rope` renderer, `size` is the ribbon radius (half-width), so each end
                // spans `w0 = 2 * p0.size` -> `w1 = 2 * p1.size` as a smoothly tapered trapezoid.
                // Note: `particles` is ordered oldest-first (`p0` older/tip, `p1` newer/base),
                // and `dir` points `p0 -> p1` (`c.y = -0.5` is `p0`, `c.y = +0.5` is `p1`).
                let w0 = (p0.size * 1.4).max(1e-3);
                let w1 = (p1.size * 1.4).max(0.0);
                if alpha <= 0.001 || (w0 <= 1e-3 && w1 <= 1e-3) {
                    continue;
                }
                let dx_raw = p1.pos[0] - p0.pos[0];
                let dy_raw = p1.pos[1] - p0.pos[1];
                let seg_len = (dx_raw * dx_raw + dy_raw * dy_raw).sqrt();
                if seg_len <= 1e-3 {
                    continue;
                }
                let (dir_x, dir_y) = (dx_raw / seg_len, dy_raw / seg_len);
                let mid_x = (p0.pos[0] + p1.pos[0]) * 0.5;
                let mid_y = (p0.pos[1] + p1.pos[1]) * 0.5;
                let mid_z = (p0.pos[2] + p1.pos[2]) * 0.5;
                let avg_rgb = [
                    (p0.color[0] + p1.color[0]) * 0.5,
                    (p0.color[1] + p1.color[1]) * 0.5,
                    (p0.color[2] + p1.color[2]) * 0.5,
                ];
                let final_rgb = if let Some((c1, c2)) = self.user_color_blend {
                    let t = avg_rgb[0].clamp(0.0, 1.0);
                    [
                        c1[0] + (c2[0] - c1[0]) * t,
                        c1[1] + (c2[1] - c1[1]) * t,
                        c1[2] + (c2[2] - c1[2]) * t,
                    ]
                } else {
                    avg_rgb
                };
                let inst_alpha = if self.user_color_blend.is_some() {
                    alpha * 0.5
                } else {
                    alpha
                };
                // Slice V continuously along the full rope (`0..1` end-to-end) so beam textures
                // stay solid across internal joints and only fade smoothly at the rope endpoints.
                let t0 = seg_idx as f32 / seg_count;
                let t1 = (seg_idx + 1) as f32 / seg_count;
                let v0 = base_uv[1] + (base_uv[3] - base_uv[1]) * t0;
                let v1 = base_uv[1] + (base_uv[3] - base_uv[1]) * t1;
                let taper = (w1 / w0).clamp(0.0, 8.0);
                scratch_instances.push(ParticleInstance {
                    pos_rot: [mid_x, mid_y, mid_z, 2.0 + taper],
                    axis_size: [dir_x, dir_y, w0, seg_len * 1.04],
                    color_rgba: [final_rgb[0], final_rgb[1], final_rgb[2], inst_alpha],
                    uv_rect: [base_uv[0], v0, base_uv[2], v1],
                });
            }
        } else {
            for p in particles.iter() {
                if p.alpha <= 0.001 || p.size <= 1e-5 {
                    continue;
                }
                // In Wallpaper Engine, `sizerandom` specifies a half-scale particle size (`size * 0.5`)
                // in local emitter space; scaling by `0.5` aligns fog, light shafts, leaves, fireflies,
                // and raindrops with real WE proportions.
                let half_size = p.size * 0.5;
                let (dir_x, dir_y, mut width, mut height, is_trail_flag) = match self.renderer_kind
                {
                    RendererKind::Sprite | RendererKind::Rope => {
                        let (s, c) = p.rot_z.sin_cos();
                        (s, c, half_size, half_size * self.tex_aspect, 0.0f32)
                    }
                    RendererKind::SpriteTrail {
                        length,
                        min_length,
                        max_length,
                    } => {
                        let raw_speed = (p.vel[0] * p.vel[0] + p.vel[1] * p.vel[1]).sqrt();
                        let (dx, dy) = if raw_speed > 1e-3 {
                            (p.vel[0] / raw_speed, p.vel[1] / raw_speed)
                        } else {
                            (0.0, 1.0)
                        };
                        // WE `spritetrail` (`ComputeParticleTrailTangents` + `ComputeParticlePosition`):
                        // shares the same `in_ParticleSize = size * 0.5` basis as `Sprite`, stretching
                        // along the effective velocity (`raw_speed * speed_mult * length * tex_aspect`).
                        let eff_speed = raw_speed * self.speed_mult.max(0.0);
                        let up_scale = (eff_speed * length)
                            .min(max_length)
                            .max(min_length.max(1.0));
                        (
                            dx,
                            dy,
                            half_size,
                            half_size * up_scale * self.tex_aspect,
                            1.0f32,
                        )
                    }
                    RendererKind::RopeTrail {
                        length,
                        min_length,
                        max_length,
                    } => {
                        let raw_speed = (p.vel[0] * p.vel[0] + p.vel[1] * p.vel[1]).sqrt();
                        let (dx, dy) = if raw_speed > 1e-3 {
                            (p.vel[0] / raw_speed, p.vel[1] / raw_speed)
                        } else {
                            (0.0, 1.0)
                        };
                        // WE `ropetrail`/`rope` ribbons span full `p.size` across the trail normal
                        // (`±0.5 * size`) and stretch along velocity with half-duration integration
                        // (`0.5 * eff_speed * length`), scaled in the vertex shader by `u.model`.
                        let eff_speed = raw_speed * self.speed_mult.max(0.0);
                        let trail_len = (0.5 * eff_speed * length)
                            .clamp(min_length, max_length)
                            .max(p.size);
                        (dx, dy, p.size, trail_len, 1.0f32)
                    }
                };

                let mut inst_alpha = p.alpha;
                let (px, py, pz) = if self.perspective {
                    // True perspective projection using `camera_z = ortho_h / (2 * tan(fov_y / 2))`.
                    // Cull particles behind the camera near plane and apply a smooth near-plane fade
                    // instead of clamping behind-camera Z onto a flat plane.
                    let depth = self.camera_z - p.pos[2];
                    let near_clip = (self.camera_z * 0.08).max(24.0);
                    if depth <= near_clip {
                        continue;
                    }
                    let near_fade_end = near_clip * 2.75;
                    let near_fade = ((depth - near_clip) / (near_fade_end - near_clip).max(1.0))
                        .clamp(0.0, 1.0);
                    let persp = (self.camera_z / depth).clamp(0.25, 10.0);
                    width *= persp;
                    height *= persp;
                    inst_alpha *= near_fade;
                    (p.pos[0] * persp, p.pos[1] * persp, 0.0)
                } else {
                    (p.pos[0], p.pos[1], p.pos[2])
                };

                let uv_rect = if frame_count > 0 {
                    let idx = if self.random_frame {
                        p.frame_seed % frame_count
                    } else {
                        let frac = (p.age / p.lifetime.max(1e-4)) * self.seq_multiplier;
                        ((frac * frame_count as f32) as usize) % frame_count
                    };
                    self.sprite_uv_frames[idx]
                } else {
                    self.default_uv_rect
                };

                let final_rgb = if let Some((c1, c2)) = self.user_color_blend {
                    let t = p.color[0].clamp(0.0, 1.0);
                    [
                        c1[0] + (c2[0] - c1[0]) * t,
                        c1[1] + (c2[1] - c1[1]) * t,
                        c1[2] + (c2[2] - c1[2]) * t,
                    ]
                } else {
                    p.color
                };
                if self.user_color_blend.is_some() {
                    inst_alpha *= 0.5;
                }
                scratch_instances.push(ParticleInstance {
                    pos_rot: [px, py, pz, is_trail_flag],
                    axis_size: [dir_x, dir_y, width, height],
                    color_rgba: [final_rgb[0], final_rgb[1], final_rgb[2], inst_alpha],
                    uv_rect,
                });
            }
        }

        let count = scratch_instances.len().min(self.max_count);
        if count > 0 {
            gpu.queue().write_buffer(
                &self.instance_buffer,
                0,
                ParticleInstance::slice_as_bytes(&scratch_instances[..count]),
            );
        }
        count as u32
    }

    /// Records the instanced (or custom-shader) draw call into an active render pass.
    pub fn record_draw<'a>(&'a self, rpass: &mut wgpu::RenderPass<'a>, instance_count: u32) {
        if instance_count == 0 {
            return;
        }
        let self_count = if self.children.is_empty() {
            instance_count
        } else {
            self.last_self_count.get()
        };
        if self_count > 0 {
            if let Some(ref custom) = self.custom_shader {
                rpass.set_pipeline(&custom.pipeline);
                rpass.set_bind_group(0, &custom.vs_bind_group, &[]);
                rpass.set_bind_group(1, &custom.fs_bind_group, &[]);
                rpass.set_vertex_buffer(0, custom.vertex_buffer.slice(..));
                rpass.draw(0..(self_count * 6), 0..1);
            } else {
                rpass.set_pipeline(&self.pipeline);
                rpass.set_bind_group(0, &self.bind_group, &[]);
                rpass.set_vertex_buffer(0, self.instance_buffer.slice(..));
                rpass.draw(0..6, 0..self_count);
            }
        }
        for child in &self.children {
            let c = child.last_count.get();
            if c > 0 {
                child.layer.record_draw(rpass, c);
            }
        }
    }

    pub(super) fn advance_by(&self, total_dt: f32, cursor_local: Option<[f32; 3]>) {
        for_each_particle_substep(total_dt, |step| {
            self.step_once(step, cursor_local);
        });
    }

    /// Position of a control point in local space. `None` when it is locked to a pointer that is
    /// currently not over this wallpaper.
    fn resolve_control_point(
        &self,
        cp_id: u32,
        cursor_local: Option<[f32; 3]>,
    ) -> Option<[f32; 3]> {
        if let Some(&(_, lock_to_pointer, off)) =
            self.resolved_cps.iter().find(|&&(id, _, _)| id == cp_id)
        {
            if lock_to_pointer {
                return cursor_local.map(|c| [c[0] + off[0], c[1] + off[1], c[2] + off[2]]);
            }
            return Some(off);
        }
        Some([0.0; 3])
    }

    /// Rotates `v` by the (possibly animated) angles of a control point.
    fn control_point_rotate(&self, cp_id: u32, time_sec: f32, v: [f32; 3]) -> [f32; 3] {
        let Some((_, base, track)) = self.cp_angles.iter().find(|(id, _, _)| *id == cp_id) else {
            return v;
        };
        let angles = track
            .as_ref()
            .map_or(*base, |t| t.eval_vec3(time_sec, *base));
        let m = mat4_trs([0.0; 3], angles, [1.0; 3]);
        std::array::from_fn(|i| m[i] * v[0] + m[4 + i] * v[1] + m[8 + i] * v[2])
    }

    /// Where an emitter attached to `cp_id` spawns, relative to its own `origin`. Control point 0
    /// is the system origin (its offset is ignored) unless it is locked to the pointer, which makes
    /// the whole system follow the cursor (WE's `examplecursorfollow` and mouse trails).
    fn emitter_anchor(&self, cp_id: u32, cursor_local: Option<[f32; 3]>) -> Option<[f32; 3]> {
        let locked = self
            .resolved_cps
            .iter()
            .any(|&(id, lock, _)| id == cp_id && lock);
        if cp_id == 0 && !locked {
            return Some([0.0; 3]);
        }
        self.resolve_control_point(cp_id, cursor_local)
    }

    pub(super) fn step_once(&self, dt: f32, cursor_local: Option<[f32; 3]>) {
        if self.max_count == 0 {
            return;
        }
        let mut st = self.state.borrow_mut();
        // In Wallpaper Engine, `instanceoverride.speed` scales kinematic motion (velocity,
        // gravity, turbulence, vortex, oscillation), while emission rate and particle aging /
        // lifetime / alpha-fade run on unscaled simulation time (`rate` and `lifetime` have
        // their own dedicated override sliders). Keeping `age` unscaled ensures systems with
        // tiny `speed` (e.g. `0.001` for near-stationary twinkling stars) still emit and fade in.
        let motion_dt = dt * self.speed_mult.max(0.0);
        st.sim_time += motion_dt;
        let sim_time = st.sim_time;

        // 1. Emit new particles.
        let do_burst = !st.did_burst;
        st.did_burst = true;
        for (idx, emitter) in self.emitters.iter().enumerate() {
            let (rate, burst) = match emitter {
                EmitterKind::SphereRandom {
                    rate,
                    instantaneous,
                    ..
                }
                | EmitterKind::BoxRandom {
                    rate,
                    instantaneous,
                    ..
                } => {
                    // Scale emission rate by `count_mult` and cap steady-state rate to `max_count / avg_lifetime`
                    // so high-rate / low-maxcount systems (like `rainperspective` with `count=0.1`) stream
                    // continuously instead of bursting to full capacity and stalling into pulsing waves.
                    let desired = *rate * self.rate_mult * self.count_mult;
                    let steady_cap = (self.max_count as f32 / self.avg_lifetime.max(0.1)) * 0.98;
                    let eff_rate = desired.min(steady_cap.max(1.0));
                    (eff_rate, if do_burst { *instantaneous } else { 0 })
                }
            };
            let Some(anchor) = self.emitter_anchor(self.emitter_cps[idx], cursor_local) else {
                continue;
            };
            st.emit_accum[idx] += rate * dt;
            let to_spawn = (st.emit_accum[idx].floor() as u32).saturating_add(burst);
            st.emit_accum[idx] -= st.emit_accum[idx].floor();

            for _ in 0..to_spawn {
                if st.particles.len() >= self.max_count {
                    break;
                }
                let mut p = self.spawn_particle(emitter, &mut st.rng, sim_time);
                let (speed_min, speed_max) = self.emitter_speeds[idx];
                if speed_max > 0.0 {
                    // New particles leave the emitter center in a straight line.
                    let (EmitterKind::SphereRandom { origin, .. }
                    | EmitterKind::BoxRandom { origin, .. }) = emitter;
                    let mut away: [f32; 3] = std::array::from_fn(|i| p.pos[i] - origin[i]);
                    if length3(away) < 1e-3 {
                        let theta = st.rng.range(0.0, TAU);
                        away = [theta.cos(), theta.sin(), 0.0];
                    }
                    let speed = st.rng.range(speed_min.min(speed_max), speed_max) / length3(away);
                    for (vel, dir) in p.vel.iter_mut().zip(away) {
                        *vel += dir * speed;
                    }
                }
                for (pos, offset) in p.pos.iter_mut().zip(anchor) {
                    *pos += offset;
                }
                st.particles.push(p);
            }
        }

        // 2. Integrate operators & age particles.
        for p in &mut st.particles {
            p.age += dt;
            let u = (p.age / p.lifetime.max(1e-4)).clamp(0.0, 1.0);
            p.alpha = p.base_alpha;
            p.size = p.base_size;
            p.color = p.base_color;

            for op in &self.operators {
                match op.name.as_str() {
                    "movement" => {
                        let grav = op.get_vec3("gravity").unwrap_or([0.0; 3]);
                        let drag = op.get_f32("drag").unwrap_or(0.0).max(0.0);
                        let damp = (1.0 - drag * motion_dt).clamp(0.0, 1.0);
                        #[allow(clippy::needless_range_loop)]
                        for i in 0..3 {
                            p.vel[i] = (p.vel[i] + grav[i] * motion_dt) * damp;
                            p.pos[i] += p.vel[i] * motion_dt;
                        }
                    }
                    "angularmovement" => {
                        let force = op.get_vec3("force").unwrap_or([0.0; 3]);
                        let drag = op.get_f32("drag").unwrap_or(0.0).max(0.0);
                        let damp = (1.0 - drag * motion_dt).clamp(0.0, 1.0);
                        p.ang_vel_z = (p.ang_vel_z + force[2] * motion_dt) * damp;
                        p.rot_z += p.ang_vel_z * motion_dt;
                    }
                    "alphafade" => {
                        let fade_in = op.get_f32("fadeintime").unwrap_or(0.5);
                        let fade_out = op.get_f32("fadeouttime").unwrap_or(0.5);
                        let mut mult = 1.0f32;
                        if fade_in > 1e-4 && u < fade_in {
                            mult *= (u / fade_in).clamp(0.0, 1.0);
                        }
                        if fade_out < 1.0 - 1e-4 && u > fade_out {
                            mult *= ((1.0 - u) / (1.0 - fade_out)).clamp(0.0, 1.0);
                        }
                        p.alpha *= mult;
                    }
                    "sizechange" => {
                        let t0 = op.get_f32("starttime").unwrap_or(0.0);
                        let t1 = op.get_f32("endtime").unwrap_or(1.0).max(t0 + 1e-4);
                        let v0 = op.get_f32("startvalue").unwrap_or(1.0);
                        // In WE, omitted `endvalue` on `sizechange` defaults to `0.0` (shrink out).
                        let v1 = op.get_f32("endvalue").unwrap_or(0.0);
                        let k = ((u - t0) / (t1 - t0)).clamp(0.0, 1.0);
                        p.size *= v0 + (v1 - v0) * k;
                    }
                    "alphachange" => {
                        let t0 = op.get_f32("starttime").unwrap_or(0.0);
                        let t1 = op.get_f32("endtime").unwrap_or(1.0).max(t0 + 1e-4);
                        let v0 = op.get_f32("startvalue").unwrap_or(1.0);
                        let v1 = op.get_f32("endvalue").unwrap_or(0.0);
                        let k = ((u - t0) / (t1 - t0)).clamp(0.0, 1.0);
                        p.alpha *= v0 + (v1 - v0) * k;
                    }
                    "colorchange" => {
                        let t0 = op.get_f32("starttime").unwrap_or(0.0);
                        let t1 = op.get_f32("endtime").unwrap_or(1.0).max(t0 + 1e-4);
                        let c0 = op.get_color_rgb("startvalue").unwrap_or(p.base_color);
                        let c1 = op.get_color_rgb("endvalue").unwrap_or(p.base_color);
                        let k = ((u - t0) / (t1 - t0)).clamp(0.0, 1.0);
                        for i in 0..3 {
                            p.color[i] = c0[i] + (c1[i] - c0[i]) * k;
                        }
                    }
                    "oscillatealpha" => {
                        let fmin = op.get_f32("frequencymin").unwrap_or(1.0);
                        let fmax = op.get_f32("frequencymax").unwrap_or(fmin).max(fmin);
                        let smin = op.get_f32("scalemin").unwrap_or(0.0);
                        let smax = op.get_f32("scalemax").unwrap_or(1.0);
                        let freq = fmin + (fmax - fmin) * (p.seed * 7.13).fract();
                        let wave = 0.5 + 0.5 * (p.age * freq + p.seed * TAU).sin();
                        p.alpha *= smin + (smax - smin) * wave;
                    }
                    "oscillatesize" => {
                        let fmin = op.get_f32("frequencymin").unwrap_or(1.0);
                        let fmax = op.get_f32("frequencymax").unwrap_or(fmin).max(fmin);
                        let smin = op.get_f32("scalemin").unwrap_or(0.8);
                        let smax = op.get_f32("scalemax").unwrap_or(1.0);
                        let freq = fmin + (fmax - fmin) * (p.seed * 11.37).fract();
                        let wave = 0.5 + 0.5 * (p.age * freq + p.seed * TAU).sin();
                        p.size *= smin + (smax - smin) * wave;
                    }
                    "oscillateposition" => {
                        let fmin = op.get_f32("frequencymin").unwrap_or(0.5);
                        let fmax = op.get_f32("frequencymax").unwrap_or(fmin).max(fmin);
                        let smin = op.get_f32("scalemin").unwrap_or(10.0);
                        let smax = op.get_f32("scalemax").unwrap_or(smin).max(smin);
                        let mask = op.get_vec3("mask").unwrap_or([1.0, 1.0, 0.0]);
                        let freq = fmin + (fmax - fmin) * (p.seed * 5.71).fract();
                        let scale = smin + (smax - smin) * (p.seed * 13.19).fract();
                        let t = sim_time * freq + p.seed * TAU;
                        p.pos[0] += t.cos() * scale * mask[0] * motion_dt;
                        p.pos[1] += (t * 0.7).sin() * scale * mask[1] * motion_dt;
                        p.pos[2] += (t * 0.5).cos() * scale * mask[2] * motion_dt;
                    }
                    "turbulence" => {
                        let speed = op.get_f32("speedmin").unwrap_or(50.0);
                        let scale = op.get_f32("scale").unwrap_or(0.01);
                        let ts = op.get_f32("timescale").unwrap_or(1.0);
                        let nx = (p.pos[1] * scale + sim_time * ts + p.seed * 13.7).sin();
                        let ny = (p.pos[0] * scale - sim_time * ts + p.seed * 7.3).cos();
                        p.vel[0] += nx * speed * motion_dt;
                        p.vel[1] += ny * speed * motion_dt;
                    }
                    "vortex" | "vortex_v2" => {
                        let cp_id = op.get_f32("controlpoint").unwrap_or(0.0).max(0.0) as u32;
                        let Some(center) = self.emitter_anchor(cp_id, cursor_local) else {
                            continue;
                        };
                        let offset = op.get_vec3("offset").unwrap_or([0.0; 3]);
                        let axis = self.control_point_rotate(
                            cp_id,
                            sim_time,
                            op.get_vec3("axis").unwrap_or([0.0, 0.0, 1.0]),
                        );
                        let axis_len = length3(axis);
                        if axis_len < 1e-4 {
                            continue;
                        }
                        let axis = axis.map(|c| c / axis_len);
                        let flags = op.get_f32("flags").unwrap_or(0.0) as u32;
                        let to_particle: [f32; 3] =
                            std::array::from_fn(|i| p.pos[i] - center[i] - offset[i]);
                        let along = dot3(to_particle, axis);
                        let radial: [f32; 3] =
                            std::array::from_fn(|i| to_particle[i] - axis[i] * along);
                        // Flag 1 ("infinite axis") measures from the axis instead of the center.
                        let distance = length3(if flags & 1 != 0 { radial } else { to_particle });

                        let inner = op.get_f32("speedinner").unwrap_or(50.0);
                        let bounds = (op.get_f32("distanceinner"), op.get_f32("distanceouter"));
                        let speed = match (op.get_f32("speedouter"), bounds) {
                            (Some(outer), (near, Some(far))) => {
                                let near = near.unwrap_or(0.0);
                                let t =
                                    ((distance - near) / (far - near).max(1e-3)).clamp(0.0, 1.0);
                                inner + (outer - inner) * t * t * (3.0 - 2.0 * t)
                            }
                            _ => inner,
                        };
                        let tangent = cross3(axis, radial);
                        let radius = length3(radial).max(1.0);
                        for i in 0..3 {
                            p.vel[i] += tangent[i] / radius * speed * motion_dt;
                        }

                        // Flag 2 ("maintain distance to center"): turn the motion into an orbit.
                        let reach = length3(to_particle);
                        if flags & 2 != 0 && reach > 1e-3 {
                            let outward = to_particle.map(|c| c / reach);
                            let escaping = dot3(p.vel, outward);
                            for i in 0..3 {
                                p.vel[i] -= outward[i] * escaping;
                            }
                            let pull = dot3(p.vel, p.vel) / reach * motion_dt;
                            for i in 0..3 {
                                p.vel[i] -= outward[i] * pull;
                            }
                        }
                    }
                    "maintaindistancetocontrolpoint" => {
                        let cp_id = op.get_f32("controlpoint").unwrap_or(0.0).max(0.0) as u32;
                        let Some(center) = self.emitter_anchor(cp_id, cursor_local) else {
                            continue;
                        };
                        let target = op.get_f32("distance").unwrap_or(256.0).max(0.0);
                        // `0` keeps the exact distance; higher values drift toward it faster.
                        let strength = op.get_f32("variablestrength").unwrap_or(0.0).max(0.0);
                        let k = if strength > 0.0 {
                            1.0 - (-strength * motion_dt).exp()
                        } else {
                            1.0
                        };
                        let to_particle: [f32; 3] = std::array::from_fn(|i| p.pos[i] - center[i]);
                        let reach = length3(to_particle);
                        if reach > 1e-3 {
                            let scale = 1.0 + (target / reach - 1.0) * k;
                            for i in 0..3 {
                                p.pos[i] = center[i] + to_particle[i] * scale;
                            }
                        }
                    }
                    "controlpointattract" => {
                        let cp_id = op.get_f32("controlpoint").unwrap_or(0.0).max(0.0) as u32;
                        let Some(cp_pos) = self.resolve_control_point(cp_id, cursor_local) else {
                            continue;
                        };
                        let extra_orig = op.get_vec3("origin").unwrap_or([0.0; 3]);
                        let target = [
                            cp_pos[0] + extra_orig[0],
                            cp_pos[1] + extra_orig[1],
                            cp_pos[2] + extra_orig[2],
                        ];
                        let scale = op.get_f32("scale").unwrap_or(100.0);
                        let threshold = op.get_f32("threshold").unwrap_or(512.0).max(1.0);
                        let dx = target[0] - p.pos[0];
                        let dy = target[1] - p.pos[1];
                        let dz = target[2] - p.pos[2];
                        let dist = (dx * dx + dy * dy + dz * dz).sqrt();
                        if dist > 1e-3 && dist < threshold {
                            let inv_d = 1.0 / dist;
                            let falloff = 1.0 - (dist / threshold);
                            let accel = scale * falloff * motion_dt;
                            p.vel[0] += dx * inv_d * accel;
                            p.vel[1] += dy * inv_d * accel;
                            p.vel[2] += dz * inv_d * accel;
                        }
                    }
                    "capvelocity" => {
                        let max_spd = op.get_f32("maxspeed").unwrap_or(500.0).max(0.0);
                        let spd_sq =
                            p.vel[0] * p.vel[0] + p.vel[1] * p.vel[1] + p.vel[2] * p.vel[2];
                        if spd_sq > max_spd * max_spd && spd_sq > 1e-6 {
                            let factor = max_spd / spd_sq.sqrt();
                            p.vel[0] *= factor;
                            p.vel[1] *= factor;
                            p.vel[2] *= factor;
                        }
                    }
                    "collisionplane" => {
                        let plane_y = op.get_vec3("origin").map_or(0.0, |v| v[1]);
                        let bounce = op.get_f32("bouncefactor").unwrap_or(0.5).clamp(0.0, 2.0);
                        let behavior = op
                            .params
                            .get("behavior")
                            .and_then(Value::as_str)
                            .unwrap_or("bounce");
                        if p.pos[1] < plane_y {
                            if behavior.eq_ignore_ascii_case("delete") {
                                p.age = p.lifetime;
                            } else {
                                p.pos[1] = plane_y;
                                if p.vel[1] < 0.0 {
                                    p.vel[1] = -p.vel[1] * bounce;
                                }
                            }
                        }
                    }
                    "collisionbounds" => {
                        let bmin = op.get_vec3("min").unwrap_or([-1000.0, -1000.0, -1000.0]);
                        let bmax = op.get_vec3("max").unwrap_or([1000.0, 1000.0, 1000.0]);
                        let bounce = op.get_f32("bouncefactor").unwrap_or(0.8).clamp(0.0, 2.0);
                        for i in 0..3 {
                            if p.pos[i] < bmin[i] {
                                p.pos[i] = bmin[i];
                                if p.vel[i] < 0.0 {
                                    p.vel[i] = -p.vel[i] * bounce;
                                }
                            } else if p.pos[i] > bmax[i] {
                                p.pos[i] = bmax[i];
                                if p.vel[i] > 0.0 {
                                    p.vel[i] = -p.vel[i] * bounce;
                                }
                            }
                        }
                    }
                    "maintaindistance" => {
                        let cp_id = op.get_f32("controlpoint").unwrap_or(0.0).max(0.0) as u32;
                        let Some(target) = self.resolve_control_point(cp_id, cursor_local) else {
                            continue;
                        };
                        let min_d = op.get_f32("distancemin").unwrap_or(0.0).max(0.0);
                        let max_d = op.get_f32("distancemax").unwrap_or(512.0).max(min_d);
                        let dx = p.pos[0] - target[0];
                        let dy = p.pos[1] - target[1];
                        let dz = p.pos[2] - target[2];
                        let dist = (dx * dx + dy * dy + dz * dz).sqrt();
                        if dist > 1e-3 && (dist < min_d || dist > max_d) {
                            let clamped = dist.clamp(min_d, max_d);
                            let ratio = clamped / dist;
                            p.pos[0] = target[0] + dx * ratio;
                            p.pos[1] = target[1] + dy * ratio;
                            p.pos[2] = target[2] + dz * ratio;
                        }
                    }
                    _ => {}
                }
            }
        }

        // 3. Remove expired particles.
        st.particles.retain(|p| p.age < p.lifetime);
    }

    fn spawn_particle(
        &self,
        emitter: &EmitterKind,
        rng: &mut FastRng,
        sim_time: f32,
    ) -> LiveParticle {
        let pos = match emitter {
            EmitterKind::SphereRandom {
                origin,
                directions,
                dist_min,
                dist_max,
                ..
            } => {
                let theta = rng.range(0.0, TAU);
                // Uniform 3D spherical volume sampling when Z spread is active;
                // true uniform 2D disc sampling (`[cos(theta), sin(theta), 0] * sqrt(r)`)
                // for flat XY emitters so particles distribute evenly out to `dist_max`
                // instead of bunching into the center.
                let is_3d = directions[2].abs() > 1e-4 && dist_max[2].abs() > 1e-4;
                let (dir, r_frac) = if is_3d {
                    let u = rng.range(-1.0, 1.0);
                    let sin_phi = (1.0 - u * u).max(0.0).sqrt();
                    (
                        [sin_phi * theta.cos(), sin_phi * theta.sin(), u],
                        rng.f01().cbrt(),
                    )
                } else {
                    ([theta.cos(), theta.sin(), 0.0], rng.f01().sqrt())
                };
                [
                    origin[0]
                        + dir[0]
                            * directions[0]
                            * (dist_min[0] + (dist_max[0] - dist_min[0]) * r_frac),
                    origin[1]
                        + dir[1]
                            * directions[1]
                            * (dist_min[1] + (dist_max[1] - dist_min[1]) * r_frac),
                    origin[2]
                        + dir[2]
                            * directions[2]
                            * (dist_min[2] + (dist_max[2] - dist_min[2]) * r_frac),
                ]
            }
            EmitterKind::BoxRandom {
                origin,
                directions,
                dist_min,
                dist_max,
                ..
            } => {
                let mut out = *origin;
                for i in 0..3 {
                    let sign = if rng.f01() < 0.5 { -1.0 } else { 1.0 };
                    let mag = rng.range(dist_min[i], dist_max[i]);
                    out[i] += sign * mag * directions[i];
                }
                out
            }
        };

        let mut lifetime = 3.0f32;
        let mut size = 32.0f32;
        let mut alpha = 1.0f32;
        let mut color = [1.0f32; 3];
        let mut vel = [0.0f32; 3];
        let mut rot_z = 0.0f32;
        let mut ang_vel_z = 0.0f32;

        for init in &self.initializers {
            let exp = init.get_f32("exponent").unwrap_or(1.0).max(0.01);
            match init.name.as_str() {
                "lifetimerandom" => {
                    let lo = init.get_f32("min").unwrap_or(1.0);
                    let hi = init.get_f32("max").unwrap_or(lo);
                    lifetime = rng_exp_range(rng, lo, hi, exp).max(0.05);
                }
                "sizerandom" => {
                    let lo = init.get_f32("min").unwrap_or(20.0);
                    let hi = init.get_f32("max").unwrap_or(lo);
                    size = rng_exp_range(rng, lo, hi, exp).max(1e-4);
                }
                "alpharandom" => {
                    let lo = init.get_f32("min").unwrap_or(0.0);
                    let hi = init.get_f32("max").unwrap_or(1.0);
                    alpha = rng_exp_range(rng, lo, hi, exp).clamp(0.0, 1.0);
                }
                "colorrandom" => {
                    // WE defaults: `min = 0 0 0` (black), `max = 255 255 255` (white).
                    let c0 = init.get_color_rgb("min").unwrap_or([0.0; 3]);
                    let c1 = init.get_color_rgb("max").unwrap_or([1.0; 3]);
                    let k = rng.f01().powf(exp);
                    for i in 0..3 {
                        color[i] = c0[i] + (c1[i] - c0[i]) * k;
                    }
                }
                "hsvcolorrandom" => {
                    let h0 = init.get_f32("huemin").unwrap_or(0.0);
                    let h1 = init.get_f32("huemax").unwrap_or(1.0).max(h0);
                    let s0 = init.get_f32("saturationmin").unwrap_or(0.0);
                    let s1 = init.get_f32("saturationmax").unwrap_or(1.0).max(s0);
                    let v0 = init.get_f32("valuemin").unwrap_or(0.0);
                    let v1 = init.get_f32("valuemax").unwrap_or(1.0).max(v0);
                    let h = rng_exp_range(rng, h0, h1, exp).rem_euclid(1.0);
                    let s = rng_exp_range(rng, s0, s1, exp).clamp(0.0, 1.0);
                    let v = rng_exp_range(rng, v0, v1, exp).clamp(0.0, 1.0);
                    color = hsv_to_rgb(h, s, v);
                }
                "velocityrandom" => {
                    let v0 = init.get_vec3("min").unwrap_or([0.0; 3]);
                    let v1 = init.get_vec3("max").unwrap_or(v0);
                    for i in 0..3 {
                        vel[i] += rng_exp_range(rng, v0[i], v1[i], exp);
                    }
                }
                "turbulentvelocityrandom" => {
                    let smin = init.get_f32("speedmin").unwrap_or(20.0);
                    let smax = init.get_f32("speedmax").unwrap_or(smin);
                    let spd = rng_exp_range(rng, smin, smax, exp);
                    let fwd = init.get_vec3("forward").unwrap_or([0.0, 1.0, 0.0]);
                    let fwd_len = (fwd[0] * fwd[0] + fwd[1] * fwd[1]).sqrt();
                    let base_ang = if fwd_len > 1e-4 {
                        fwd[1].atan2(fwd[0])
                    } else {
                        std::f32::consts::FRAC_PI_2
                    };
                    let scale = init.get_f32("scale").unwrap_or(1.0);
                    let ang = if scale.abs() <= 1e-4 {
                        base_ang
                    } else {
                        let timescale = init.get_f32("timescale").unwrap_or(1.0);
                        let offset = init.get_f32("offset").unwrap_or(0.0);
                        let pmin = init.get_f32("phasemin").unwrap_or(0.0);
                        let pmax = init.get_f32("phasemax").unwrap_or(pmin);
                        let phase = if (pmax - pmin).abs() > 1e-5 {
                            rng.range(pmin, pmax)
                        } else {
                            pmin
                        };
                        let t = sim_time * timescale + offset + phase;
                        // Smooth time-coherent curl oscillation around `forward` so rope/vapor
                        // streams sway gently rather than scattering or kinking frantically.
                        let wave = (t * 0.35).sin() * 0.70 + (t * 0.65 + 1.3).sin() * 0.30;
                        base_ang + wave * scale * 0.90
                    };
                    vel[0] += ang.cos() * spd;
                    vel[1] += ang.sin() * spd;
                }
                "rotationrandom" => {
                    let lo = init.get_vec3("min").map_or(0.0, |v| v[2]);
                    let hi = init.get_vec3("max").map_or(TAU, |v| v[2]);
                    rot_z = rng_exp_range(rng, lo, hi, exp);
                }
                "angularvelocityrandom" => {
                    let v0 = init.get_vec3("min").map_or(0.0, |v| v[2]);
                    let v1 = init.get_vec3("max").map_or(v0, |v| v[2]);
                    ang_vel_z = rng_exp_range(rng, v0, v1, exp);
                }
                _ => {}
            }
        }

        if let Some(ov_c) = self.color_override {
            // Preserve the preset's relative brightness (e.g. dimmed `magic_charge_rays` at ~0.55)
            // while replacing the hue with `instanceoverride.colorn`.
            let base_peak = color[0].max(color[1]).max(color[2]).clamp(0.0, 1.0);
            color = [
                ov_c[0] * base_peak,
                ov_c[1] * base_peak,
                ov_c[2] * base_peak,
            ];
        }
        lifetime = (lifetime * self.lifetime_mult).max(0.05);
        size = (size * self.size_mult).max(1e-4);

        LiveParticle {
            pos,
            vel,
            rot_z,
            ang_vel_z,
            base_size: size,
            size,
            base_alpha: alpha,
            alpha,
            base_color: color,
            color,
            age: 0.0,
            lifetime,
            seed: rng.f01(),
            frame_seed: rng.next_u64() as usize,
        }
    }
}

#[inline]
pub(super) fn particle_max_substep(total_dt: f32) -> f32 {
    if total_dt > 10.0 {
        1.0 / 15.0
    } else {
        // 41.67 ms cap (24 Hz) gives 30 FPS frames (33.33 ms) >8 ms of wake jitter headroom
        // before splitting into 2x substeps while keeping physics deterministic and bounded.
        1.0 / 24.0
    }
}

#[inline]
pub(super) fn for_each_particle_substep(mut total_dt: f32, mut on_step: impl FnMut(f32)) {
    let max_step = particle_max_substep(total_dt);
    while total_dt > 1e-5 {
        let step = total_dt.min(max_step);
        total_dt -= step;
        on_step(step);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn particle_substeps_avoid_30fps_jitter_cliff() {
        for dt in [0.0334_f32, 0.034, 0.036, 0.038, 0.040, 0.041] {
            let mut steps = Vec::new();
            for_each_particle_substep(dt, |s| steps.push(s));
            assert_eq!(
                steps.len(),
                1,
                "dt={dt} should run 1 particle step instead of splitting at 30 FPS"
            );
            assert!((steps[0] - dt).abs() < 1e-6);
        }

        // Larger lag spikes still split into bounded deterministic substeps.
        let mut big_steps = Vec::new();
        for_each_particle_substep(0.060, |s| big_steps.push(s));
        assert_eq!(big_steps.len(), 2);
        let sum: f32 = big_steps.iter().sum();
        assert!((sum - 0.060).abs() < 1e-5);
        assert!(big_steps.iter().all(|&s| s <= 1.0 / 24.0 + 1e-6));
    }
}
