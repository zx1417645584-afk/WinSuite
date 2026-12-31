use super::*;

/// Built-in clean-room 3D lit fallback WE shader used when a 3D `.mdl` material's shader
/// is unavailable on disk (e.g. synthetic unit tests without a Steam WE installation).
pub(super) const FALLBACK_MODEL3D_VERT_WE: &str = r#"
uniform mat4 g_ModelViewProjectionMatrix;
uniform mat4 g_ModelMatrix;
uniform mat3 g_NormalModelMatrix;
#if SKINNING
uniform mat4x3 g_Bones[BONECOUNT];
#endif
attribute vec3 a_Position;
attribute vec3 a_Normal;
attribute vec2 a_TexCoord;
#if SKINNING
attribute uvec4 a_BlendIndices;
attribute vec4 a_BlendWeights;
#endif
varying vec2 v_TexCoord;
varying vec3 v_WorldNormal;
varying vec3 v_WorldPos;

void main() {
    vec3 localPos = a_Position;
#if SKINNING
    localPos = mul(vec4(localPos, 1.0),
        g_Bones[a_BlendIndices.x] * a_BlendWeights.x +
        g_Bones[a_BlendIndices.y] * a_BlendWeights.y +
        g_Bones[a_BlendIndices.z] * a_BlendWeights.z +
        g_Bones[a_BlendIndices.w] * a_BlendWeights.w);
#endif
    vec4 wp = mul(vec4(localPos, 1.0), g_ModelMatrix);
    v_WorldPos = wp.xyz;
    v_WorldNormal = normalize(mul(a_Normal, g_NormalModelMatrix));
    gl_Position = mul(vec4(localPos, 1.0), g_ModelViewProjectionMatrix);
    v_TexCoord = a_TexCoord;
}
"#;

pub(super) const FALLBACK_MODEL3D_FRAG_WE: &str = r#"
uniform sampler2D g_Texture0;
uniform vec4 g_Color4;
uniform vec3 g_LightAmbientColor;
varying vec2 v_TexCoord;
varying vec3 v_WorldNormal;
varying vec3 v_WorldPos;

void main() {
    vec4 tex = texSample2D(g_Texture0, v_TexCoord) * g_Color4;
    vec3 n = normalize(v_WorldNormal);
    float ndl = max(dot(n, normalize(vec3(0.4, 0.8, 0.5))), 0.0);
    vec3 lit = tex.rgb * (max(g_LightAmbientColor, vec3(0.35)) + vec3(0.65) * ndl);
    gl_FragColor = vec4(lit, tex.a);
}
"#;

/// Clean-room shader that captures the underlying `scene_rt` sub-rectangle directly behind
/// a local `config.passthrough == true` composition layer (`models/util/composelayer.json`).
pub(super) const LOCAL_COMPOSE_CAPTURE_VERT_WE: &str = r#"
uniform mat4 g_ModelViewProjectionMatrix;
attribute vec3 a_Position;
attribute vec2 a_TexCoord;
varying vec3 v_ScreenCoord;

void main() {
    v_ScreenCoord = mul(vec4(a_Position, 1.0), g_ModelViewProjectionMatrix).xyw;
    vec2 ndc = vec2(a_TexCoord.x * 2.0 - 1.0, (1.0 - a_TexCoord.y) * 2.0 - 1.0);
    gl_Position = vec4(ndc, 0.0, 1.0);
}
"#;

pub(super) const LOCAL_COMPOSE_CAPTURE_FRAG_WE: &str = r#"
uniform sampler2D g_Texture0;
varying vec3 v_ScreenCoord;

void main() {
    vec2 ndc = v_ScreenCoord.xy / v_ScreenCoord.z;
    vec2 uv = vec2(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
    gl_FragColor = vec4(texSample2D(g_Texture0, uv).rgb, 1.0);
}
"#;

/// Built-in fallback clean-room WE sprite shader used when a scene references a shader
/// unavailable on disk (e.g., synthetic tests without a local Steam WE installation).
pub(super) const FALLBACK_SPRITE_VERT_WE: &str = r#"
uniform mat4 g_ModelViewProjectionMatrix;
#if SKINNING
uniform mat4x3 g_Bones[BONECOUNT];
#endif
attribute vec3 a_Position;
attribute vec2 a_TexCoord;
#if SKINNING
attribute uvec4 a_BlendIndices;
attribute vec4 a_BlendWeights;
#endif
varying vec2 v_TexCoord;

void main() {
    vec3 localPos = a_Position;
#if SKINNING
    localPos = mul(vec4(localPos, 1.0),
        g_Bones[a_BlendIndices.x] * a_BlendWeights.x +
        g_Bones[a_BlendIndices.y] * a_BlendWeights.y +
        g_Bones[a_BlendIndices.z] * a_BlendWeights.z +
        g_Bones[a_BlendIndices.w] * a_BlendWeights.w);
#endif
    gl_Position = mul(vec4(localPos, 1.0), g_ModelViewProjectionMatrix);
    v_TexCoord = a_TexCoord;
}
"#;

pub(super) const FALLBACK_SPRITE_FRAG_WE: &str = r#"
uniform sampler2D g_Texture0;
uniform vec4 g_Color4;
varying vec2 v_TexCoord;

void main() {
    gl_FragColor = texSample2D(g_Texture0, v_TexCoord) * g_Color4;
}
"#;

/// Lightweight quarter-res separable bloom shader used only when `scene.json` `general.bloom == true`.
pub(super) const SCENE_BLOOM_WGSL: &str = r#"
struct BloomParams {
    dir_step: vec2<f32>,
    threshold: f32,
    strength: f32,
    tint: vec4<f32>,
};

@group(0) @binding(0) var src_tex: texture_2d<f32>;
@group(0) @binding(1) var src_smp: sampler;
@group(0) @binding(2) var<uniform> params: BloomParams;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) idx: u32) -> VsOut {
    var positions = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -3.0),
        vec2<f32>(-1.0,  1.0),
        vec2<f32>( 3.0,  1.0),
    );
    let p = positions[idx];
    var out: VsOut;
    out.pos = vec4<f32>(p, 0.0, 1.0);
    out.uv = vec2<f32>(p.x * 0.5 + 0.5, 0.5 - p.y * 0.5);
    return out;
}

fn bright_sample(uv: vec2<f32>, thresh: f32) -> vec3<f32> {
    let c = textureSample(src_tex, src_smp, uv).rgb;
    let lum = dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
    let knee = 0.25;
    let soft = clamp((lum - thresh + knee) / (2.0 * knee), 0.0, 1.0);
    let contrib = max(lum - thresh, soft * soft * knee) / max(lum, 1e-4);
    return c * contrib;
}

@fragment
fn fs_extract_h(in: VsOut) -> @location(0) vec4<f32> {
    let step = params.dir_step;
    let th = params.threshold;
    var acc = bright_sample(in.uv, th) * 0.227027;
    acc += (bright_sample(in.uv + step * 1.384615, th) + bright_sample(in.uv - step * 1.384615, th)) * 0.316216;
    acc += (bright_sample(in.uv + step * 3.230769, th) + bright_sample(in.uv - step * 3.230769, th)) * 0.070270;
    return vec4<f32>(acc, 1.0);
}

@fragment
fn fs_blur_v_add(in: VsOut) -> @location(0) vec4<f32> {
    let step = params.dir_step;
    var acc = textureSample(src_tex, src_smp, in.uv).rgb * 0.227027;
    acc += (textureSample(src_tex, src_smp, in.uv + step * 1.384615).rgb
          + textureSample(src_tex, src_smp, in.uv - step * 1.384615).rgb) * 0.316216;
    acc += (textureSample(src_tex, src_smp, in.uv + step * 3.230769).rgb
          + textureSample(src_tex, src_smp, in.uv - step * 3.230769).rgb) * 0.070270;
    return vec4<f32>(acc * params.tint.rgb * params.strength, 0.0);
}
"#;

/// Minimal depth-recording shader for on-demand 3D shadow maps (`1024×1024` `Rgba16Float`).
pub(super) const SHADOW_DEPTH_WGSL: &str = r#"
struct ShadowUniforms {
    mvp: mat4x4<f32>,
};

@group(0) @binding(0) var<uniform> u_shadow: ShadowUniforms;

struct VsIn {
    @location(0) pos: vec3<f32>,
};

struct VsOut {
    @builtin(position) clip_pos: vec4<f32>,
};

@vertex
fn vs_main(in: VsIn) -> VsOut {
    var out: VsOut;
    out.clip_pos = u_shadow.mvp * vec4<f32>(in.pos, 1.0);
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    return vec4<f32>(in.clip_pos.z, 0.0, 0.0, 1.0);
}
"#;

pub(super) const SHADOW_TILE_DIM: u32 = 1024;
pub(super) const SHADOW_MAX_DRAWS: usize = 256;
pub(super) const SHADOW_UBO_STRIDE: u64 = 256;

/// Depth-only clip-space `w` pre-pass used exclusively when `SCENESSAO` is active on a 3D scene.
pub(super) const SSAO_DEPTH_WGSL: &str = r#"
struct SsaoDepthUniforms {
    mvp: mat4x4<f32>,
};

@group(0) @binding(0) var<uniform> u_sd: SsaoDepthUniforms;

struct VsIn {
    @location(0) pos: vec3<f32>,
};

struct VsOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) clip_w: f32,
};

@vertex
fn vs_main(in: VsIn) -> VsOut {
    let cp = u_sd.mvp * vec4<f32>(in.pos, 1.0);
    var out: VsOut;
    out.clip_pos = cp;
    out.clip_w = max(cp.w, 0.0001);
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    return vec4<f32>(in.clip_w, 0.0, 0.0, 1.0);
}
"#;

/// Clean-room half-resolution 8-tap spiral SSAO shader emitting `(visibility, sqrt(clip_w))`
/// in `.rg` to match Wallpaper Engine's `common_scene_ssao.h` bilateral upsample contract.
pub(super) const SSAO_COMPUTE_WGSL: &str = r#"
struct SsaoParams {
    texel_size: vec2<f32>,
    strength: f32,
    radius_px: f32,
    bias: f32,
    _pad0: f32,
    _pad1: f32,
    _pad2: f32,
};

@group(0) @binding(0) var depth_tex: texture_2d<f32>;
@group(0) @binding(1) var depth_smp: sampler;
@group(0) @binding(2) var<uniform> params: SsaoParams;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) idx: u32) -> VsOut {
    var positions = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -3.0),
        vec2<f32>(-1.0,  1.0),
        vec2<f32>( 3.0,  1.0),
    );
    let p = positions[idx];
    var out: VsOut;
    out.pos = vec4<f32>(p, 0.0, 1.0);
    out.uv = vec2<f32>(p.x * 0.5 + 0.5, 0.5 - p.y * 0.5);
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let center_w = textureSampleLevel(depth_tex, depth_smp, in.uv, 0.0).r;
    if (center_w <= 0.0001 || center_w >= 99990.0) {
        return vec4<f32>(1.0, 0.0, 0.0, 1.0);
    }
    let dirs = array<vec2<f32>, 8>(
        vec2<f32>( 1.0,  0.0),
        vec2<f32>(-1.0,  0.0),
        vec2<f32>( 0.0,  1.0),
        vec2<f32>( 0.0, -1.0),
        vec2<f32>( 0.7071,  0.7071),
        vec2<f32>(-0.7071,  0.7071),
        vec2<f32>( 0.7071, -0.7071),
        vec2<f32>(-0.7071, -0.7071),
    );
    let range = max(center_w * 0.12, 0.5);
    var occ: f32 = 0.0;
    for (var i: u32 = 0u; i < 8u; i = i + 1u) {
        let scale = select(1.0, 0.5, (i & 1u) == 1u);
        let suv = clamp(in.uv + dirs[i] * params.texel_size * params.radius_px * scale, vec2<f32>(0.0), vec2<f32>(1.0));
        let sw = textureSampleLevel(depth_tex, depth_smp, suv, 0.0).r;
        if (sw > 0.0001 && sw < 99990.0) {
            let delta = center_w - sw;
            if (delta > params.bias) {
                let falloff = clamp(1.0 - (delta / range), 0.0, 1.0);
                occ = occ + falloff;
            }
        }
    }
    let visibility = clamp(1.0 - (occ / 8.0) * params.strength, 0.0, 1.0);
    return vec4<f32>(visibility, sqrt(center_w), 0.0, 1.0);
}
"#;

/// Fullscreen blit shader used when composition layers or color adjustments require a
/// `scene_rt` -> `target_view` pass.
pub(super) const SCENE_BLIT_WGSL: &str = r#"
struct BlitColorUniform {
    // x = brightness, y = contrast, z = saturation, w = hue_rad
    bcsh: vec4<f32>,
    // x = gamma, y = enabled (> 0.5), z/w = padding
    gp: vec4<f32>,
};

@group(0) @binding(0) var src_tex: texture_2d<f32>;
@group(0) @binding(1) var src_smp: sampler;
@group(0) @binding(2) var<uniform> u_color: BlitColorUniform;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) idx: u32) -> VsOut {
    var positions = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -3.0),
        vec2<f32>(-1.0,  1.0),
        vec2<f32>( 3.0,  1.0),
    );
    let p = positions[idx];
    var out: VsOut;
    out.pos = vec4<f32>(p, 0.0, 1.0);
    out.uv = vec2<f32>(p.x * 0.5 + 0.5, 0.5 - p.y * 0.5);
    return out;
}

fn apply_color_grade(rgb_in: vec3<f32>) -> vec3<f32> {
    if (u_color.gp.y < 0.5) {
        return rgb_in;
    }
    var rgb = max(rgb_in, vec3<f32>(0.0));
    let inv_gamma = 1.0 / max(u_color.gp.x, 0.05);
    rgb = pow(rgb, vec3<f32>(inv_gamma));
    rgb = rgb * u_color.bcsh.x;
    rgb = (rgb - vec3<f32>(0.5)) * u_color.bcsh.y + vec3<f32>(0.5);
    let luma = dot(rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
    rgb = mix(vec3<f32>(luma), rgb, u_color.bcsh.z);
    let angle = u_color.bcsh.w;
    if (abs(angle) > 1e-4) {
        let k = vec3<f32>(0.57735027);
        let c = cos(angle);
        let s = sin(angle);
        rgb = rgb * c + cross(k, rgb) * s + k * dot(k, rgb) * (1.0 - c);
    }
    return clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0));
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let c = textureSample(src_tex, src_smp, in.uv);
    return vec4<f32>(apply_color_grade(c.rgb), 1.0);
}
"#;

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub(super) struct SceneVertex {
    pub(super) pos: [f32; 3],
    pub(super) uv: [f32; 2],
    pub(super) normal: [f32; 3],
    pub(super) color: [f32; 4],
    pub(super) blend_indices: [u32; 4],
    pub(super) blend_weights: [f32; 4],
    pub(super) tangent: [f32; 4],
    pub(super) uv4: [f32; 4],
}

impl SceneVertex {
    pub(super) fn build_attributes(attr_locations: &BTreeMap<String, u32>) -> Vec<wgpu::VertexAttribute> {
        let mut attrs = Vec::with_capacity(attr_locations.len().max(2));
        for (name, &loc) in attr_locations {
            let (format, offset) = match name.as_str() {
                "a_Position" => (wgpu::VertexFormat::Float32x3, 0),
                "a_TexCoord" => (wgpu::VertexFormat::Float32x2, 12),
                "a_Normal" => (wgpu::VertexFormat::Float32x3, 20),
                "a_BlendIndices" => (wgpu::VertexFormat::Uint32x4, 48),
                "a_BlendWeights" => (wgpu::VertexFormat::Float32x4, 64),
                "a_Tangent4" => (wgpu::VertexFormat::Float32x4, 80),
                "a_TexCoordVec4" => (wgpu::VertexFormat::Float32x4, 96),
                _ => (wgpu::VertexFormat::Float32x4, 32),
            };
            attrs.push(wgpu::VertexAttribute {
                format,
                offset,
                shader_location: loc,
            });
        }
        if attrs.is_empty() {
            attrs.push(wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32x3,
                offset: 0,
                shader_location: 0,
            });
            attrs.push(wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32x2,
                offset: 12,
                shader_location: 1,
            });
        }
        attrs
    }

    pub(super) fn slice_as_bytes(verts: &[Self]) -> &[u8] {
        // SAFETY: `SceneVertex` is `#[repr(C)]` containing strictly `[f32; N]` fields
        // with no padding bytes or uninitialized memory.
        unsafe {
            std::slice::from_raw_parts(verts.as_ptr().cast::<u8>(), std::mem::size_of_val(verts))
        }
    }
}

/// Minimal column-major 4×4 matrix matching GLSL `mat4` (`std140`) layout.
#[derive(Debug, Clone, Copy)]
pub(super) struct Mat4(pub(super) [f32; 16]);

impl Mat4 {
    pub(super) const fn identity() -> Self {
        Self([
            1.0, 0.0, 0.0, 0.0, // col 0
            0.0, 1.0, 0.0, 0.0, // col 1
            0.0, 0.0, 1.0, 0.0, // col 2
            0.0, 0.0, 0.0, 1.0, // col 3
        ])
    }

    pub(super) fn mul(a: Self, b: Self) -> Self {
        let mut out = [0.0f32; 16];
        for col in 0..4 {
            for row in 0..4 {
                let mut sum = 0.0f32;
                for k in 0..4 {
                    sum += a.0[k * 4 + row] * b.0[col * 4 + k];
                }
                out[col * 4 + row] = sum;
            }
        }
        Self(out)
    }

    pub(super) fn translate(x: f32, y: f32, z: f32) -> Self {
        Self([
            1.0, 0.0, 0.0, 0.0, //
            0.0, 1.0, 0.0, 0.0, //
            0.0, 0.0, 1.0, 0.0, //
            x, y, z, 1.0, //
        ])
    }

    pub(super) fn scale(x: f32, y: f32, z: f32) -> Self {
        Self([
            x, 0.0, 0.0, 0.0, //
            0.0, y, 0.0, 0.0, //
            0.0, 0.0, z, 0.0, //
            0.0, 0.0, 0.0, 1.0, //
        ])
    }

    /// Builds an XYZ Euler rotation matrix (radians).
    pub(super) fn rotate_euler_xyz(rx: f32, ry: f32, rz: f32) -> Self {
        let (sx, cx) = rx.sin_cos();
        let (sy, cy) = ry.sin_cos();
        let (sz, cz) = rz.sin_cos();

        let rot_x = Self([
            1.0, 0.0, 0.0, 0.0, //
            0.0, cx, sx, 0.0, //
            0.0, -sx, cx, 0.0, //
            0.0, 0.0, 0.0, 1.0, //
        ]);
        let rot_y = Self([
            cy, 0.0, -sy, 0.0, //
            0.0, 1.0, 0.0, 0.0, //
            sy, 0.0, cy, 0.0, //
            0.0, 0.0, 0.0, 1.0, //
        ]);
        let rot_z = Self([
            cz, sz, 0.0, 0.0, //
            -sz, cz, 0.0, 0.0, //
            0.0, 0.0, 1.0, 0.0, //
            0.0, 0.0, 0.0, 1.0, //
        ]);
        Self::mul(Self::mul(rot_z, rot_y), rot_x)
    }

    /// Computes the general 4×4 matrix inverse (returning `None` for singular matrices).
    pub(super) fn invert(&self) -> Option<Self> {
        let m = &self.0;
        let mut inv = [0.0f32; 16];

        inv[0] = m[5] * m[10] * m[15] - m[5] * m[11] * m[14] - m[9] * m[6] * m[15]
            + m[9] * m[7] * m[14]
            + m[13] * m[6] * m[11]
            - m[13] * m[7] * m[10];
        inv[4] = -m[4] * m[10] * m[15] + m[4] * m[11] * m[14] + m[8] * m[6] * m[15]
            - m[8] * m[7] * m[14]
            - m[12] * m[6] * m[11]
            + m[12] * m[7] * m[10];
        inv[8] = m[4] * m[9] * m[15] - m[4] * m[11] * m[13] - m[8] * m[5] * m[15]
            + m[8] * m[7] * m[13]
            + m[12] * m[5] * m[11]
            - m[12] * m[7] * m[9];
        inv[12] = -m[4] * m[9] * m[14] + m[4] * m[10] * m[13] + m[8] * m[5] * m[14]
            - m[8] * m[6] * m[13]
            - m[12] * m[5] * m[10]
            + m[12] * m[6] * m[9];

        inv[1] = -m[1] * m[10] * m[15] + m[1] * m[11] * m[14] + m[9] * m[2] * m[15]
            - m[9] * m[3] * m[14]
            - m[13] * m[2] * m[11]
            + m[13] * m[3] * m[10];
        inv[5] = m[0] * m[10] * m[15] - m[0] * m[11] * m[14] - m[8] * m[2] * m[15]
            + m[8] * m[3] * m[14]
            + m[12] * m[2] * m[11]
            - m[12] * m[3] * m[10];
        inv[9] = -m[0] * m[9] * m[15] + m[0] * m[11] * m[13] + m[8] * m[1] * m[15]
            - m[8] * m[3] * m[13]
            - m[12] * m[1] * m[11]
            + m[12] * m[3] * m[9];
        inv[13] = m[0] * m[9] * m[14] - m[0] * m[10] * m[13] - m[8] * m[1] * m[14]
            + m[8] * m[2] * m[13]
            + m[12] * m[1] * m[10]
            - m[12] * m[2] * m[9];

        inv[2] = m[1] * m[6] * m[15] - m[1] * m[7] * m[14] - m[5] * m[2] * m[15]
            + m[5] * m[3] * m[14]
            + m[13] * m[2] * m[7]
            - m[13] * m[3] * m[6];
        inv[6] = -m[0] * m[6] * m[15] + m[0] * m[7] * m[14] + m[4] * m[2] * m[15]
            - m[4] * m[3] * m[14]
            - m[12] * m[2] * m[7]
            + m[12] * m[3] * m[6];
        inv[10] = m[0] * m[5] * m[15] - m[0] * m[7] * m[13] - m[4] * m[1] * m[15]
            + m[4] * m[3] * m[13]
            + m[12] * m[1] * m[7]
            - m[12] * m[3] * m[5];
        inv[14] = -m[0] * m[5] * m[14] + m[0] * m[6] * m[13] + m[4] * m[1] * m[14]
            - m[4] * m[2] * m[13]
            - m[12] * m[1] * m[6]
            + m[12] * m[2] * m[5];

        inv[3] = -m[1] * m[6] * m[11] + m[1] * m[7] * m[10] + m[5] * m[2] * m[11]
            - m[5] * m[3] * m[10]
            - m[9] * m[2] * m[7]
            + m[9] * m[3] * m[6];
        inv[7] = m[0] * m[6] * m[11] - m[0] * m[7] * m[10] - m[4] * m[2] * m[11]
            + m[4] * m[3] * m[10]
            + m[8] * m[2] * m[7]
            - m[8] * m[3] * m[6];
        inv[11] = -m[0] * m[5] * m[11] + m[0] * m[7] * m[9] + m[4] * m[1] * m[11]
            - m[4] * m[3] * m[9]
            - m[8] * m[1] * m[7]
            + m[8] * m[3] * m[5];
        inv[15] = m[0] * m[5] * m[10] - m[0] * m[6] * m[9] - m[4] * m[1] * m[10]
            + m[4] * m[2] * m[9]
            + m[8] * m[1] * m[6]
            - m[8] * m[2] * m[5];

        let det = m[0] * inv[0] + m[1] * inv[4] + m[2] * inv[8] + m[3] * inv[12];
        if det.abs() <= 1e-12 || !det.is_finite() {
            return None;
        }
        let inv_det = 1.0 / det;
        for v in &mut inv {
            *v *= inv_det;
        }
        Some(Self(inv))
    }

    /// Orthographic projection mapping `[left, right] × [bottom, top] × [near, far]`
    /// into `wgpu` clip space `[-1, 1] × [-1, 1] × [0, 1]`.
    pub(super) fn ortho_wgpu(left: f32, right: f32, bottom: f32, top: f32, near: f32, far: f32) -> Self {
        let rl = (right - left).max(1e-5);
        let tb = (top - bottom).max(1e-5);
        let fn_d = (far - near).max(1e-5);
        Self([
            2.0 / rl,
            0.0,
            0.0,
            0.0,
            0.0,
            2.0 / tb,
            0.0,
            0.0,
            0.0,
            0.0,
            -1.0 / fn_d,
            0.0,
            -(right + left) / rl,
            -(top + bottom) / tb,
            -near / fn_d,
            1.0,
        ])
    }

    /// Right-handed look-at view matrix mapping world coordinates into camera space.
    pub(super) fn look_at_rh(eye: [f32; 3], center: [f32; 3], up: [f32; 3]) -> Self {
        let f_raw = [center[0] - eye[0], center[1] - eye[1], center[2] - eye[2]];
        let f_len = (f_raw[0] * f_raw[0] + f_raw[1] * f_raw[1] + f_raw[2] * f_raw[2]).sqrt();
        let f = if f_len > 1e-6 {
            [f_raw[0] / f_len, f_raw[1] / f_len, f_raw[2] / f_len]
        } else {
            [0.0, 0.0, -1.0]
        };
        let s_raw = [
            f[1] * up[2] - f[2] * up[1],
            f[2] * up[0] - f[0] * up[2],
            f[0] * up[1] - f[1] * up[0],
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
        let tx = -(s[0] * eye[0] + s[1] * eye[1] + s[2] * eye[2]);
        let ty = -(u[0] * eye[0] + u[1] * eye[1] + u[2] * eye[2]);
        let tz = f[0] * eye[0] + f[1] * eye[1] + f[2] * eye[2];
        Self([
            s[0], u[0], -f[0], 0.0, // col 0
            s[1], u[1], -f[1], 0.0, // col 1
            s[2], u[2], -f[2], 0.0, // col 2
            tx, ty, tz, 1.0, // col 3
        ])
    }

    /// Right-handed perspective projection mapping `z in [-near, -far]` into `wgpu` NDC `[0, 1]`.
    pub(super) fn perspective_wgpu_rh(fov_y_rad: f32, aspect: f32, near: f32, far: f32) -> Self {
        let half_fov = (fov_y_rad * 0.5).clamp(0.02, std::f32::consts::FRAC_PI_2 - 0.02);
        let f = 1.0 / half_fov.tan();
        let asp = aspect.max(1e-4);
        let n = near.max(1e-4);
        let fa = far.max(n + 1.0);
        let nf = 1.0 / (n - fa);
        Self([
            f / asp,
            0.0,
            0.0,
            0.0, // col 0
            0.0,
            f,
            0.0,
            0.0, // col 1
            0.0,
            0.0,
            fa * nf,
            -1.0, // col 2
            0.0,
            0.0,
            (n * fa) * nf,
            0.0, // col 3
        ])
    }

    /// Computes the upper-left 3×3 inverse-transpose normal matrix packed as `std140` `mat3`
    /// (three `vec4` columns = 12 floats). Falls back to upper-left 3×3 if singular.
    pub(super) fn normal_mat3_std140(&self) -> [f32; 12] {
        let m00 = self.0[0];
        let m10 = self.0[1];
        let m20 = self.0[2];
        let m01 = self.0[4];
        let m11 = self.0[5];
        let m21 = self.0[6];
        let m02 = self.0[8];
        let m12 = self.0[9];
        let m22 = self.0[10];

        let c00 = m11 * m22 - m12 * m21;
        let c10 = -(m01 * m22 - m02 * m21);
        let c20 = m01 * m12 - m02 * m11;
        let det = m00 * c00 + m10 * c10 + m20 * c20;
        if det.abs() < 1e-8 {
            return [
                m00, m10, m20, 0.0, // col 0
                m01, m11, m21, 0.0, // col 1
                m02, m12, m22, 0.0, // col 2
            ];
        }
        let inv_det = 1.0 / det;
        let c01 = -(m10 * m22 - m12 * m20);
        let c11 = m00 * m22 - m02 * m20;
        let c21 = -(m00 * m12 - m02 * m10);
        let c02 = m10 * m21 - m11 * m20;
        let c12 = -(m00 * m21 - m01 * m20);
        let c22 = m00 * m11 - m01 * m10;
        [
            c00 * inv_det,
            c10 * inv_det,
            c20 * inv_det,
            0.0, // col 0
            c01 * inv_det,
            c11 * inv_det,
            c21 * inv_det,
            0.0, // col 1
            c02 * inv_det,
            c12 * inv_det,
            c22 * inv_det,
            0.0, // col 2
        ]
    }

    pub(super) fn as_bytes(&self) -> &[u8] {
        // SAFETY: `Mat4` wraps `[f32; 16]` with no padding bytes.
        unsafe { std::slice::from_raw_parts(self.0.as_ptr().cast::<u8>(), size_of::<Self>()) }
    }
}



#[derive(Clone)]
pub(super) enum PassTarget {
    /// Draw into a named or ping-pong off-screen render target (clears to transparent first).
    Offscreen(Arc<GpuTexture>),
    /// Draw into the active scene framebuffer (`scene_rt` or direct swapchain view).
    SceneOutput,
    /// Draw directly into the final presentation `target_view` (eliminates `scene_blit`).
    FinalSwapchain,
}

#[derive(Debug, Clone, Copy)]
pub(super) enum SceneCameraMode {
    Ortho,
    Perspective {
        eye: [f32; 3],
        center: [f32; 3],
        up: [f32; 3],
        fov_deg: f32,
        near_z: f32,
        far_z: f32,
    },
}

#[derive(Debug, Clone, Copy)]
pub(super) struct SceneLight {
    pub(super) position: [f32; 3],
    pub(super) angles: [f32; 3],
    pub(super) color: [f32; 3],
    pub(super) intensity: f32,
    pub(super) radius: f32,
    pub(super) cast_shadow: bool,
}

#[derive(Debug, Clone)]
pub(super) struct CompiledCameraKeyframe {
    pub(super) timestamp: f32,
    pub(super) eye: [f32; 3],
    pub(super) center: [f32; 3],
    pub(super) up: [f32; 3],
}

#[derive(Debug, Clone)]
pub(super) struct CompiledCameraTrack {
    pub(super) duration: f32,
    pub(super) keyframes: Vec<CompiledCameraKeyframe>,
}

#[derive(Debug, Clone)]
pub(super) struct CompiledCameraPath {
    pub(super) tracks: Vec<CompiledCameraTrack>,
    pub(super) total_duration: f32,
}

impl CompiledCameraPath {
    pub(super) fn load(assets: &SceneAssetSource, path_files: &[String]) -> Option<Self> {
        let mut tracks = Vec::new();
        for rel in path_files {
            let Some(txt) = assets.read_text(rel) else {
                continue;
            };
            let Ok(parsed) = serde_json::from_str::<CameraPathsFile>(&txt) else {
                continue;
            };
            for tr in parsed.paths {
                let mut keyframes: Vec<CompiledCameraKeyframe> = tr
                    .transforms
                    .iter()
                    .filter_map(|kf| {
                        Some(CompiledCameraKeyframe {
                            timestamp: kf.timestamp,
                            eye: parse_vec3_str(&kf.eye)?,
                            center: parse_vec3_str(&kf.center)?,
                            up: parse_vec3_str(&kf.up).unwrap_or([0.0, 1.0, 0.0]),
                        })
                    })
                    .collect();
                if keyframes.is_empty() {
                    continue;
                }
                keyframes.sort_by(|a, b| a.timestamp.total_cmp(&b.timestamp));
                let last_ts = keyframes.last().map_or(0.0, |k| k.timestamp);
                let dur = if tr.duration > 1e-3 {
                    tr.duration
                } else {
                    last_ts.max(1.0)
                };
                tracks.push(CompiledCameraTrack {
                    duration: dur,
                    keyframes,
                });
            }
        }
        if tracks.is_empty() {
            return None;
        }
        let total_duration: f32 = tracks.iter().map(|t| t.duration).sum();
        Some(Self {
            tracks,
            total_duration: total_duration.max(1.0),
        })
    }

    pub(super) fn evaluate(&self, time_sec: f32) -> ([f32; 3], [f32; 3], [f32; 3]) {
        let mut t = time_sec.rem_euclid(self.total_duration);
        let mut chosen = &self.tracks[0];
        for tr in &self.tracks {
            if t <= tr.duration {
                chosen = tr;
                break;
            }
            t -= tr.duration;
        }
        let kfs = &chosen.keyframes;
        if kfs.len() == 1 || t <= kfs[0].timestamp {
            return (kfs[0].eye, kfs[0].center, normalize_vec3(kfs[0].up));
        }
        let last = &kfs[kfs.len() - 1];
        if t >= last.timestamp {
            return (last.eye, last.center, normalize_vec3(last.up));
        }
        for pair in kfs.windows(2) {
            let (a, b) = (&pair[0], &pair[1]);
            if t >= a.timestamp && t <= b.timestamp {
                let span = (b.timestamp - a.timestamp).max(1e-5);
                let raw_u = ((t - a.timestamp) / span).clamp(0.0, 1.0);
                // Smooth ease-in-out between track keyframes for fluid camera motion.
                let u = raw_u * raw_u * (3.0 - 2.0 * raw_u);
                let lerp3 = |p: [f32; 3], q: [f32; 3]| -> [f32; 3] {
                    [
                        p[0] + (q[0] - p[0]) * u,
                        p[1] + (q[1] - p[1]) * u,
                        p[2] + (q[2] - p[2]) * u,
                    ]
                };
                return (
                    lerp3(a.eye, b.eye),
                    lerp3(a.center, b.center),
                    normalize_vec3(lerp3(a.up, b.up)),
                );
            }
        }
        (last.eye, last.center, normalize_vec3(last.up))
    }
}

pub(super) fn normalize_vec3(v: [f32; 3]) -> [f32; 3] {
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if len > 1e-6 {
        [v[0] / len, v[1] / len, v[2] / len]
    } else {
        [0.0, 1.0, 0.0]
    }
}

/// Converts a Wallpaper Engine 3D camera object's `origin` + Euler `angles` (`[pitch, yaw, roll]`
/// in radians) into `(eye, center, up)` for `Mat4::look_at_rh` using the exact same right-handed
/// `Mat4::rotate_euler_xyz` rotation matrix used for all 3D scene objects.
pub(super) fn camera_object_look_at(origin: [f32; 3], angles: [f32; 3]) -> ([f32; 3], [f32; 3], [f32; 3]) {
    let rot = Mat4::rotate_euler_xyz(angles[0], angles[1], angles[2]);
    // Local camera forward = (0, 0, -1) -> -column 2 of `rot`.
    let forward = normalize_vec3([-rot.0[8], -rot.0[9], -rot.0[10]]);
    // Local camera up = (0, 1, 0) -> column 1 of `rot`.
    let up = normalize_vec3([rot.0[4], rot.0[5], rot.0[6]]);
    let center = [
        origin[0] + forward[0],
        origin[1] + forward[1],
        origin[2] + forward[2],
    ];
    (origin, center, up)
}


pub(super) fn resolve_layer_size(
    obj: &SceneObject,
    model: Option<&ModelDefinition>,
    primary_tex: &GpuTexture,
    ortho_w: u32,
    ortho_h: u32,
) -> [f32; 2] {
    if obj.fullscreen == Some(true) {
        return [ortho_w as f32, ortho_h as f32];
    }
    if let Some(sz) = obj.size.as_deref().and_then(parse_vec2_str)
        && sz[0] > 0.0
        && sz[1] > 0.0
    {
        return sz;
    }
    if obj.sprite.is_some() {
        return [1.0, 1.0];
    }
    if obj
        .shape
        .as_deref()
        .is_some_and(|s| s.eq_ignore_ascii_case("quad"))
        && obj.image.is_none()
    {
        // Shapes carry no size: the stock 256px light shaft presets and Workshop scenes line up when
        // an unscaled quad is as tall as the scene.
        return [ortho_h as f32, ortho_h as f32];
    }
    if let Some(m) = model
        && let (Some(w), Some(h)) = (m.width, m.height)
        && w > 0.0
        && h > 0.0
    {
        return [w as f32, h as f32];
    }
    [
        primary_tex.natural_size.0 as f32,
        primary_tex.natural_size.1 as f32,
    ]
}

pub(super) fn aligned_bounds(w: f32, h: f32, alignment: Option<&str>) -> (f32, f32, f32, f32) {
    let align = alignment.unwrap_or("center").to_ascii_lowercase();
    let (x0, x1) = if align.contains("left") {
        (0.0, w)
    } else if align.contains("right") {
        (-w, 0.0)
    } else {
        (-w * 0.5, w * 0.5)
    };
    let (y0, y1) = if align.contains("bottom") {
        (0.0, h)
    } else if align.contains("top") {
        (-h, 0.0)
    } else {
        (-h * 0.5, h * 0.5)
    };
    (x0, x1, y0, y1)
}

pub(super) fn build_quad_from_bounds(
    x0: f32,
    x1: f32,
    y0: f32,
    y1: f32,
    uv_scale: [f32; 2],
) -> [SceneVertex; 6] {
    let u1 = uv_scale[0];
    let v1 = uv_scale[1];
    let normal = [0.0, 0.0, 1.0];
    let color = [1.0, 1.0, 1.0, 1.0];
    let blend_indices = [0u32; 4];
    let blend_weights = [1.0, 0.0, 0.0, 0.0];
    let tangent = [1.0, 0.0, 0.0, 1.0];
    let tl = SceneVertex {
        pos: [x0, y1, 0.0],
        uv: [0.0, 0.0],
        normal,
        color,
        blend_indices,
        blend_weights,
        tangent,
        uv4: [0.0, 0.0, 0.0, 0.0],
    };
    let tr = SceneVertex {
        pos: [x1, y1, 0.0],
        uv: [u1, 0.0],
        normal,
        color,
        blend_indices,
        blend_weights,
        tangent,
        uv4: [u1, 0.0, u1, 0.0],
    };
    let br = SceneVertex {
        pos: [x1, y0, 0.0],
        uv: [u1, v1],
        normal,
        color,
        blend_indices,
        blend_weights,
        tangent,
        uv4: [u1, v1, u1, v1],
    };
    let bl = SceneVertex {
        pos: [x0, y0, 0.0],
        uv: [0.0, v1],
        normal,
        color,
        blend_indices,
        blend_weights,
        tangent,
        uv4: [0.0, v1, 0.0, v1],
    };
    [tl, bl, br, tl, br, tr]
}

pub(super) fn build_ndc_quad() -> [SceneVertex; 6] {
    build_quad_from_bounds(-1.0, 1.0, -1.0, 1.0, [1.0, 1.0])
}

/// Maps Wallpaper Engine's scene object `colorBlendMode` integer (matching `common_blending.h`)
/// to a hardware blend mode override when non-Normal.
pub(super) fn effective_we_blending(
    color_blend_mode: Option<i32>,
    mat_blending: Option<&str>,
) -> Option<&str> {
    match color_blend_mode {
        Some(1 | 5) => Some("darken"),
        Some(2) => Some("multiply"),
        Some(6 | 10) => Some("lighten"),
        Some(7) => Some("screen"),
        Some(8 | 9 | 31) => Some("additive"),
        _ => mat_blending,
    }
}

/// Returns the fragment shader alpha-weighting mode needed so hardware blending matches
/// Wallpaper Engine's `mix(dst, BlendFn(dst, src), src.a)` semantics on straight-alpha shaders:
/// - `1` (`rgb *= a`) for `screen`, `multiply`, and `lighten`
/// - `2` (`rgb = mix(1, rgb, a)`) for `darken`
/// - `0` (unchanged) for `translucent`, `additive`, and `normal`
pub(super) fn alpha_output_mode_for_blending(blending: Option<&str>) -> i64 {
    match blending
        .unwrap_or("translucent")
        .to_ascii_lowercase()
        .as_str()
    {
        "screen" | "multiply" | "lighten" => 1,
        "darken" => 2,
        _ => 0,
    }
}

pub(super) fn blend_state_from_we(blending: Option<&str>) -> wgpu::BlendState {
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
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
        },
        "multiply" => wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::Dst,
                dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: wgpu::BlendComponent::OVER,
        },
        "screen" => wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::OneMinusSrc,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: wgpu::BlendComponent::OVER,
        },
        "lighten" => wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Max,
            },
            alpha: wgpu::BlendComponent::OVER,
        },
        "darken" => wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Min,
            },
            alpha: wgpu::BlendComponent::OVER,
        },
        _ => wgpu::BlendState::ALPHA_BLENDING,
    }
}

pub(super) fn is_ancestor_visible(
    mut parent_id: Option<u64>,
    obj_by_id: &HashMap<u64, &SceneObject>,
    user_props: &BTreeMap<String, Value>,
) -> bool {
    let mut depth = 0usize;
    while let Some(pid) = parent_id {
        if depth >= 16 {
            break;
        }
        let Some(&p) = obj_by_id.get(&pid) else {
            break;
        };
        let vis = p
            .visible
            .as_ref()
            .and_then(|d| dynamic_to_bool(d, user_props))
            .unwrap_or(true);
        if !vis {
            return false;
        }
        parent_id = p.parent;
        depth += 1;
    }
    true
}

/// Returns `true` when any ancestor in the parent chain is hidden by static/user-property
/// configuration and carries no visibility script/timeline of its own (e.g. inactive language
/// branches in multi-language Workshop wallpapers). Descendants of such branches can never
/// become visible and must not be kept as active drawables or script targets.
pub(super) fn is_ancestor_statically_hidden(
    mut parent_id: Option<u64>,
    obj_by_id: &HashMap<u64, &SceneObject>,
    user_props: &BTreeMap<String, Value>,
) -> bool {
    let mut depth = 0usize;
    while let Some(pid) = parent_id {
        if depth >= 16 {
            break;
        }
        let Some(&p) = obj_by_id.get(&pid) else {
            break;
        };
        let vis = p
            .visible
            .as_ref()
            .and_then(|d| dynamic_to_bool(d, user_props))
            .unwrap_or(true);
        if !vis && !obj_can_become_visible(p) {
            return true;
        }
        parent_id = p.parent;
        depth += 1;
    }
    false
}

/// Default `origin` when `"origin"` is omitted in `scene.json`.
///
/// Unparented layers default to the orthographic canvas center, whereas child layers
/// with a `parent` (and optional puppet `attachment`) default to local `[0, 0, 0]`.
pub(super) fn default_object_origin(obj: &SceneObject, ortho_w: f32, ortho_h: f32) -> [f32; 3] {
    if obj.parent.is_some() {
        [0.0, 0.0, 0.0]
    } else {
        [ortho_w * 0.5, ortho_h * 0.5, 0.0]
    }
}

pub(super) fn compute_parent_transform(
    mut parent_id: Option<u64>,
    obj_by_id: &HashMap<u64, &SceneObject>,
    user_props: &BTreeMap<String, Value>,
) -> Mat4 {
    let mut chain = Vec::new();
    let mut depth = 0usize;
    while let Some(pid) = parent_id {
        if depth >= 16 {
            break;
        }
        let Some(&p) = obj_by_id.get(&pid) else {
            break;
        };
        let o = p
            .origin
            .as_ref()
            .and_then(|d| dynamic_to_vec3(d, user_props))
            .unwrap_or([0.0; 3]);
        let s = p
            .scale
            .as_ref()
            .and_then(|d| dynamic_to_vec3(d, user_props))
            .unwrap_or([1.0; 3]);
        let a = p
            .angles
            .as_ref()
            .and_then(|d| dynamic_to_vec3(d, user_props))
            .unwrap_or([0.0; 3]);
        let m = Mat4::mul(
            Mat4::translate(o[0], o[1], o[2]),
            Mat4::mul(
                Mat4::rotate_euler_xyz(a[0], a[1], a[2]),
                Mat4::scale(s[0], s[1], s[2]),
            ),
        );
        chain.push(m);
        parent_id = p.parent;
        depth += 1;
    }
    let mut acc = Mat4::identity();
    for m in chain.into_iter().rev() {
        acc = Mat4::mul(acc, m);
    }
    acc
}

pub(super) fn resolve_maybe_dynamic(val: &Value, user_props: &BTreeMap<String, Value>) -> Value {
    if val.is_object()
        && let Ok(dv) = serde_json::from_value::<DynamicValue>(val.clone())
        && let Some(resolved) = dv.resolve_value(user_props)
    {
        return resolved;
    }
    val.clone()
}

pub(super) fn json_to_combo_i64(val: &Value, user_props: &BTreeMap<String, Value>) -> i64 {
    let resolved = resolve_maybe_dynamic(val, user_props);
    match resolved {
        Value::Number(n) => n.as_i64().unwrap_or(0),
        Value::Bool(b) => i64::from(b),
        Value::String(s) => s.trim().parse::<i64>().unwrap_or(0),
        _ => 0,
    }
}

pub(super) fn dynamic_to_bool(dv: &DynamicValue, user_props: &BTreeMap<String, Value>) -> Option<bool> {
    match dv.resolve_value(user_props)? {
        Value::Bool(b) => Some(b),
        Value::Number(n) => Some(n.as_f64().unwrap_or(0.0) != 0.0),
        Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
            "true" | "1" => Some(true),
            "false" | "0" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

pub(super) fn dynamic_to_f32(dv: &DynamicValue, user_props: &BTreeMap<String, Value>) -> Option<f32> {
    match dv.resolve_value(user_props)? {
        Value::Number(n) => n.as_f64().map(|f| f as f32),
        Value::String(s) => s.trim().parse::<f32>().ok(),
        Value::Bool(b) => Some(if b { 1.0 } else { 0.0 }),
        _ => None,
    }
}

pub(super) fn dynamic_to_vec3(dv: &DynamicValue, user_props: &BTreeMap<String, Value>) -> Option<[f32; 3]> {
    match dv.resolve_value(user_props)? {
        Value::String(s) => parse_vec3_str(&s),
        _ => None,
    }
}

