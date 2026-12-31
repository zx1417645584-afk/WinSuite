/// Instanced WGSL shader rendering rotated `sprite` billboards and velocity-stretched `spritetrail` quads.
pub(super) const PARTICLE_WGSL: &str = r#"
struct ParticleUniforms {
    model: mat4x4<f32>,
    vp: mat4x4<f32>,
    tint: vec4<f32>,   // rgb = layer color * brightness, a = layer alpha
    params: vec4<f32>, // x = channel_mode (0=RGBA, 1=R8 alpha, 2=RG88 luma+alpha), w = overbright
};

@group(0) @binding(0) var<uniform> u: ParticleUniforms;
@group(0) @binding(1) var p_tex: texture_2d<f32>;
@group(0) @binding(2) var p_smp: sampler;

struct InstIn {
    @location(0) pos_rot: vec4<f32>,      // xyz = local pos, w = unused/flags
    @location(1) axis_size: vec4<f32>,    // xy = unit up basis (sin, cos), z = width, w = height
    @location(2) color_rgba: vec4<f32>,   // rgba
    @location(3) uv_rect: vec4<f32>,      // u0, v0, u1, v1
};

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vid: u32, inst: InstIn) -> VsOut {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(-0.5,  0.5),
        vec2<f32>(-0.5, -0.5),
        vec2<f32>( 0.5, -0.5),
        vec2<f32>(-0.5,  0.5),
        vec2<f32>( 0.5, -0.5),
        vec2<f32>( 0.5,  0.5),
    );
    var uvs = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0),
        vec2<f32>(0.0, 1.0),
        vec2<f32>(1.0, 1.0),
        vec2<f32>(0.0, 0.0),
        vec2<f32>(1.0, 1.0),
        vec2<f32>(1.0, 0.0),
    );

    let c = corners[vid];
    // For sprite quads (`inst.pos_rot.w <= 0.5`), compute the rotated quad corners in emitter-local
    // space and transform by `u.model` so non-uniform object scale (e.g. `scale = [1.05, -0.08, 0.49]`
    // flattening fog into horizontal desert wind mist) matches Wallpaper Engine's `genericparticle.vert`.
    // For trail/rope quads (`inst.pos_rot.w > 0.5`), preserve screen-normal width and stretch length
    // along `u.model`'s transformed velocity/segment tangent.
    let is_trail = inst.pos_rot.w > 0.5;
    let is_rope = inst.pos_rot.w >= 1.5;
    var world_pos: vec3<f32>;
    if (!is_trail) {
        let local_up = inst.axis_size.xy;
        let local_right = vec2<f32>(local_up.y, -local_up.x);
        let local_offset = local_right * (c.x * inst.axis_size.z) + local_up * (c.y * inst.axis_size.w);
        let local_pos = vec3<f32>(
            inst.pos_rot.x + local_offset.x,
            inst.pos_rot.y + local_offset.y,
            inst.pos_rot.z,
        );
        world_pos = (u.model * vec4<f32>(local_pos, 1.0)).xyz;
    } else {
        let world_center = (u.model * vec4<f32>(inst.pos_rot.xyz, 1.0)).xyz;
        let m0 = u.model[0].xy;
        let m1 = u.model[1].xy;
        let raw_dir = m0 * inst.axis_size.x + m1 * inst.axis_size.y;
        let dir_len = length(raw_dir);
        let dir = select(inst.axis_size.xy, raw_dir / dir_len, dir_len > 1e-5);
        let z_len = length(u.model[2].xyz);
        let quad_scale = select(1.0, z_len, z_len > 1e-5);
        let len_scale = select(quad_scale, dir_len, dir_len > 1e-5);
        // For tapered `rope` segments (`pos_rot.w = 2.0 + w1 / w0`), interpolate width smoothly
        // from `w0` at the base (`c.y = -0.5`) to `w1` at the tip (`c.y = +0.5`) so consecutive
        // segments join seamlessly with zero staircase steps.
        let rope_taper = max(inst.pos_rot.w - 2.0, 0.0);
        let seg_width = select(
            inst.axis_size.z,
            inst.axis_size.z * mix(1.0, rope_taper, c.y + 0.5),
            is_rope,
        );
        let right = vec2<f32>(dir.y, -dir.x);
        let offset_2d = right * (c.x * seg_width * quad_scale) + dir * (c.y * inst.axis_size.w * len_scale);
        world_pos = vec3<f32>(
            world_center.x + offset_2d.x,
            world_center.y + offset_2d.y,
            world_center.z,
        );
    }

    var out: VsOut;
    out.pos = u.vp * vec4<f32>(world_pos, 1.0);
    let uv01 = uvs[vid];
    out.uv = vec2<f32>(
        mix(inst.uv_rect.x, inst.uv_rect.z, uv01.x),
        mix(inst.uv_rect.y, inst.uv_rect.w, uv01.y),
    );
    out.color = inst.color_rgba * u.tint;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let raw = textureSample(p_tex, p_smp, in.uv);
    var tex_c = raw;
    if (u.params.x > 1.5) {
        // RG88: luminance in R, alpha in G
        tex_c = vec4<f32>(raw.r, raw.r, raw.r, raw.g);
    } else if (u.params.x > 0.5) {
        // R8: white RGB with alpha in R
        tex_c = vec4<f32>(1.0, 1.0, 1.0, raw.r);
    }
    let c = tex_c * in.color;
    return vec4<f32>(c.rgb * u.params.w, c.a);
}
"#;

/// Instanced WGSL shader for `REFRACT=1` screen-space refractive particles (e.g. glass raindrops,
/// heat haze, water ripples), matching Wallpaper Engine's `genericparticle.frag` (`DecompressNormalWithMask`
/// + `ComputeScreenRefractionTangents` + `_rt_FullFrameBuffer` background sampling).
pub(super) const PARTICLE_REFRACT_WGSL: &str = r#"
struct ParticleUniforms {
    model: mat4x4<f32>,
    vp: mat4x4<f32>,
    tint: vec4<f32>,   // rgb = layer color * brightness, a = layer alpha
    params: vec4<f32>, // x = channel_mode, y = normal_mode (0=none, 1=RG88, 2=WX_swizzled), z = refract_amount, w = overbright
};

@group(0) @binding(0) var<uniform> u: ParticleUniforms;
@group(0) @binding(1) var p_tex: texture_2d<f32>;
@group(0) @binding(2) var p_smp: sampler;
@group(0) @binding(3) var n_tex: texture_2d<f32>;
@group(0) @binding(4) var n_smp: sampler;
@group(0) @binding(5) var bg_tex: texture_2d<f32>;
@group(0) @binding(6) var bg_smp: sampler;

struct InstIn {
    @location(0) pos_rot: vec4<f32>,
    @location(1) axis_size: vec4<f32>,
    @location(2) color_rgba: vec4<f32>,
    @location(3) uv_rect: vec4<f32>,
};

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) clip_pos: vec4<f32>,
    @location(3) tangents: vec4<f32>, // xy = right axis, zw = up axis
};

@vertex
fn vs_main(@builtin(vertex_index) vid: u32, inst: InstIn) -> VsOut {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(-0.5,  0.5),
        vec2<f32>(-0.5, -0.5),
        vec2<f32>( 0.5, -0.5),
        vec2<f32>(-0.5,  0.5),
        vec2<f32>( 0.5, -0.5),
        vec2<f32>( 0.5,  0.5),
    );
    var uvs = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0),
        vec2<f32>(0.0, 1.0),
        vec2<f32>(1.0, 1.0),
        vec2<f32>(0.0, 0.0),
        vec2<f32>(1.0, 1.0),
        vec2<f32>(1.0, 0.0),
    );

    let c = corners[vid];
    let world_center = (u.model * vec4<f32>(inst.pos_rot.xyz, 1.0)).xyz;
    let m0 = u.model[0].xy;
    let m1 = u.model[1].xy;
    let raw_dir = m0 * inst.axis_size.x + m1 * inst.axis_size.y;
    let dir_len = length(raw_dir);
    let dir = select(inst.axis_size.xy, raw_dir / dir_len, dir_len > 1e-5);
    let z_len = length(u.model[2].xyz);
    let quad_scale = select(1.0, z_len, z_len > 1e-5);
    let is_trail = inst.pos_rot.w > 0.5;
    let is_rope = inst.pos_rot.w >= 1.5;
    let len_scale = select(quad_scale, select(quad_scale, dir_len, dir_len > 1e-5), is_trail);
    // For tapered `rope` segments (`pos_rot.w = 2.0 + w1 / w0`), interpolate width smoothly
    // from `w0` at the base (`c.y = -0.5`) to `w1` at the tip (`c.y = +0.5`) so consecutive
    // segments join seamlessly with zero staircase steps.
    let rope_taper = max(inst.pos_rot.w - 2.0, 0.0);
    let seg_width = select(
        inst.axis_size.z,
        inst.axis_size.z * mix(1.0, rope_taper, c.y + 0.5),
        is_rope,
    );
    let right = vec2<f32>(dir.y, -dir.x);
    let offset_2d = right * (c.x * seg_width * quad_scale) + dir * (c.y * inst.axis_size.w * len_scale);
    let world_pos = vec3<f32>(
        world_center.x + offset_2d.x,
        world_center.y + offset_2d.y,
        world_center.z,
    );

    let clip = u.vp * vec4<f32>(world_pos, 1.0);
    var out: VsOut;
    out.pos = clip;
    out.clip_pos = clip;
    let uv01 = uvs[vid];
    out.uv = vec2<f32>(
        mix(inst.uv_rect.x, inst.uv_rect.z, uv01.x),
        mix(inst.uv_rect.y, inst.uv_rect.w, uv01.y),
    );
    out.color = inst.color_rgba * u.tint;
    out.tangents = vec4<f32>(right.x, right.y, dir.x, dir.y);
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let raw = textureSample(p_tex, p_smp, in.uv);
    var tex_c = raw;
    if (u.params.x > 1.5) {
        tex_c = vec4<f32>(raw.r, raw.r, raw.r, raw.g);
    } else if (u.params.x > 0.5) {
        tex_c = vec4<f32>(1.0, 1.0, 1.0, raw.r);
    }
    var color = tex_c * in.color;

    var offset = vec2<f32>(0.0, 0.0);
    if (u.params.y > 0.5) {
        let n_raw = textureSample(n_tex, n_smp, in.uv);
        var nxy: vec2<f32>;
        var mask: f32 = 1.0;
        if (u.params.y > 1.5) {
            // WE `DecompressNormalWithMask` for RGBA8/DXT5 normal maps: X in `.a`, Y in `.g`, mask in `.r`.
            nxy = vec2<f32>(n_raw.a, n_raw.g) * 2.0 - vec2<f32>(1.0, 1.0);
            mask = n_raw.r;
        } else {
            // RG88 normal map: XY in `.rg`.
            nxy = n_raw.rg * 2.0 - vec2<f32>(1.0, 1.0);
        }
        let off_dir = in.tangents.xy * nxy.x + in.tangents.zw * nxy.y;
        offset = vec2<f32>(off_dir.x, -off_dir.y) * (u.params.z * mask * color.a);
    }

    let inv_w = 1.0 / max(abs(in.clip_pos.w), 1e-4);
    let ndc = in.clip_pos.xy * inv_w;
    let screen_uv = clamp(
        vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5) + offset,
        vec2<f32>(0.001, 0.001),
        vec2<f32>(0.999, 0.999),
    );
    let bg = textureSample(bg_tex, bg_smp, screen_uv).rgb;
    return vec4<f32>(color.rgb * bg * u.params.w, color.a);
}
"#;
