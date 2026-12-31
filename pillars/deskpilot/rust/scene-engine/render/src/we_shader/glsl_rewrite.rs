use std::collections::{BTreeMap, HashMap, HashSet};

use super::hlsl_wgsl_patch::{
    has_bare_array_identifier, inject_scalar_array_unpack_in_main, rewrite_hlsl_compat,
};
use super::{ReflectedSampler, ReflectedUniform, WeShaderStage};

const WE_GLSL_450_PRELUDE: &str = r#"#version 450

#define GLSL 1
#define HLSL 0
#define HIGHPRECISION 1
#define CAST2(x) vec2(x)
#define CAST3(x) vec3(x)
#define CAST4(x) vec4(x)
#define CAST3X3(x) mat3(x)
#define CASTF(x) float(x)
#define CASTI(x) int(x)
#define CASTU(x) uint(x)
#define float2 vec2
#define float3 vec3
#define float4 vec4
#define half2 vec2
#define half3 vec3
#define half4 vec4
#define int2 ivec2
#define int3 ivec3
#define int4 ivec4
#define uint2 uvec2
#define uint3 uvec3
#define uint4 uvec4
#define bool2 bvec2
#define bool3 bvec3
#define bool4 bvec4
#define float2x2 mat2
#define float3x3 mat3
#define float4x4 mat4
#define frac fract
#define lerp mix
#define saturate(x) clamp((x), 0.0, 1.0)
#define atan2 atan
#define ddx dFdx
#define ddy dFdy
#define fmod mod
#define rsqrt inversesqrt
#define gl_VertexID gl_VertexIndex
#define gl_InstanceID gl_InstanceIndex

vec4 mul(vec4 v, mat4 m) { return m * v; }
vec4 mul(mat4 m, vec4 v) { return m * v; }
vec3 mul(vec3 v, mat3 m) { return m * v; }
vec3 mul(mat3 m, vec3 v) { return v * m; }
vec2 mul(vec2 v, mat2 m) { return m * v; }
vec2 mul(mat2 m, vec2 v) { return v * m; }
vec3 mul(vec4 v, mat4x3 m) { return m * v; }
vec4 mul(vec3 v, mat3x4 m) { return m * v; }
mat4 mul(mat4 a, mat4 b) { return b * a; }
mat3 mul(mat3 a, mat3 b) { return b * a; }
mat2 mul(mat2 a, mat2 b) { return b * a; }
float _we_pow(float a, float b) {
    float aa = abs(a);
    return (aa <= 0.0) ? ((b > 0.0) ? 0.0 : 1.0) : pow(aa, b);
}
vec2 _we_pow(vec2 a, vec2 b) { return vec2(_we_pow(a.x, b.x), _we_pow(a.y, b.y)); }
vec2 _we_pow(vec2 a, float b) { return _we_pow(a, vec2(b)); }
vec3 _we_pow(vec3 a, vec3 b) { return vec3(_we_pow(a.x, b.x), _we_pow(a.y, b.y), _we_pow(a.z, b.z)); }
vec3 _we_pow(vec3 a, float b) { return _we_pow(a, vec3(b)); }
vec4 _we_pow(vec4 a, vec4 b) { return vec4(_we_pow(a.x, b.x), _we_pow(a.y, b.y), _we_pow(a.z, b.z), _we_pow(a.w, b.w)); }
vec4 _we_pow(vec4 a, float b) { return _we_pow(a, vec4(b)); }
#define pow _we_pow
float max(float a, int b) { return max(a, float(b)); }
float max(int a, float b) { return max(float(a), b); }
vec3 max(int a, vec3 b) { return max(vec3(float(a)), b); }
vec3 max(vec3 a, int b) { return max(a, vec3(float(b))); }
float min(float a, int b) { return min(a, float(b)); }
float min(int a, float b) { return min(float(a), b); }
vec3 min(int a, vec3 b) { return min(vec3(float(a)), b); }
vec3 min(vec3 a, int b) { return min(a, vec3(float(b))); }
vec2 mix(float a, vec2 b, float t) { return mix(vec2(a), b, t); }
vec2 mix(vec2 a, float b, float t) { return mix(a, vec2(b), t); }
vec3 mix(float a, vec3 b, float t) { return mix(vec3(a), b, t); }
vec3 mix(vec3 a, float b, float t) { return mix(a, vec3(b), t); }
vec3 mix(float a, vec3 b, vec3 t) { return mix(vec3(a), b, t); }
vec3 mix(vec3 a, float b, vec3 t) { return mix(a, vec3(b), t); }
vec4 mix(float a, vec4 b, float t) { return mix(vec4(a), b, t); }
vec4 mix(vec4 a, float b, float t) { return mix(a, vec4(b), t); }

float _we_smoothstep(float e0, float e1, float x) {
    float d = e1 - e0;
    if (abs(d) < 1e-6) {
        return (e0 <= e1) ? step(e0, x) : (1.0 - step(e1, x));
    }
    float t = clamp((x - e0) / d, 0.0, 1.0);
    return t * t * (3.0 - 2.0 * t);
}
vec2 _we_smoothstep(vec2 e0, vec2 e1, vec2 x) {
    return vec2(_we_smoothstep(e0.x, e1.x, x.x), _we_smoothstep(e0.y, e1.y, x.y));
}
vec2 _we_smoothstep(float e0, float e1, vec2 x) {
    return vec2(_we_smoothstep(e0, e1, x.x), _we_smoothstep(e0, e1, x.y));
}
vec3 _we_smoothstep(vec3 e0, vec3 e1, vec3 x) {
    return vec3(_we_smoothstep(e0.x, e1.x, x.x), _we_smoothstep(e0.y, e1.y, x.y), _we_smoothstep(e0.z, e1.z, x.z));
}
vec3 _we_smoothstep(float e0, float e1, vec3 x) {
    return vec3(_we_smoothstep(e0, e1, x.x), _we_smoothstep(e0, e1, x.y), _we_smoothstep(e0, e1, x.z));
}
vec4 _we_smoothstep(vec4 e0, vec4 e1, vec4 x) {
    return vec4(_we_smoothstep(e0.x, e1.x, x.x), _we_smoothstep(e0.y, e1.y, x.y), _we_smoothstep(e0.z, e1.z, x.z), _we_smoothstep(e0.w, e1.w, x.w));
}
vec4 _we_smoothstep(float e0, float e1, vec4 x) {
    return vec4(_we_smoothstep(e0, e1, x.x), _we_smoothstep(e0, e1, x.y), _we_smoothstep(e0, e1, x.z), _we_smoothstep(e0, e1, x.w));
}
#define smoothstep _we_smoothstep
"#;

pub(super) struct RewrittenGlsl {
    pub(super) glsl: String,
    pub(super) uniforms: Vec<ReflectedUniform>,
    pub(super) samplers: Vec<ReflectedSampler>,
    pub(super) varying_locations: BTreeMap<String, u32>,
    pub(super) varying_types: BTreeMap<String, String>,
    pub(super) attribute_locations: BTreeMap<String, u32>,
}

/// Locations at or above this value are slots shared by packed varyings.
const PACKED_VARYING_BASE: u32 = 1 << 16;
/// Varying slots every desktop adapter accepts without packing.
const MAX_UNPACKED_VARYING_SLOTS: u32 = 28;

/// One `varying` declaration that may be packed into shared `vec4` slots.
struct VaryingDecl {
    line: usize,
    name: String,
    ty: String,
    suffix: String,
    count: u32,
}

fn float_width(ty: &str) -> Option<u32> {
    match ty {
        "float" => Some(1),
        "vec2" => Some(2),
        "vec3" => Some(3),
        "vec4" => Some(4),
        _ => None,
    }
}

impl VaryingDecl {
    /// Components each array element occupies so that none straddles two slots.
    fn stride(&self) -> Option<u32> {
        float_width(&self.ty).map(|w| if w == 3 { 4 } else { w })
    }

    fn packed_slots(&self) -> u32 {
        (self.count * self.stride().unwrap_or(4)).div_ceil(4)
    }

    /// Returns the slot + global declarations and the statements copying between them.
    /// `local_ty` is the type this stage declares, which may differ from the vertex output type.
    fn packed(&self, slot: u32, stage: WeShaderStage, local_ty: &str) -> (String, String) {
        let stride = self.stride().unwrap_or(4);
        let width = float_width(&self.ty).unwrap_or(4);
        let local = float_width(local_ty).unwrap_or(width);
        let dir = match stage {
            WeShaderStage::Vertex => "out",
            WeShaderStage::Fragment => "in",
        };
        let mut decls = String::new();
        let mut copies = String::new();
        for s in slot..slot + self.packed_slots() {
            decls.push_str(&format!("layout(location = {s}) {dir} vec4 _we_pack{s};\n"));
            if stage == WeShaderStage::Vertex {
                copies.push_str(&format!("    _we_pack{s} = vec4(0.0);\n"));
            }
        }
        decls.push_str(&format!("{local_ty} {}{};", self.name, self.suffix));
        for i in 0..self.count {
            let first = (i * stride % 4) as usize;
            let shared = width.min(local) as usize;
            let part = format!(
                "_we_pack{}.{}",
                slot + i * stride / 4,
                &"xyzw"[first..first + shared]
            );
            let element = if self.suffix.is_empty() {
                self.name.clone()
            } else {
                format!("{}[{i}]", self.name)
            };
            copies.push_str(&match stage {
                WeShaderStage::Vertex => format!("    {part} = {element};\n"),
                WeShaderStage::Fragment if local > width => {
                    let zeros = ", 0.0".repeat((local - width) as usize);
                    format!("    {element} = {local_ty}({part}{zeros});\n")
                }
                WeShaderStage::Fragment => format!("    {element} = {part};\n"),
            });
        }
        (decls, copies)
    }
}

pub(super) fn rewrite_to_glsl_450(
    src: &str,
    stage: WeShaderStage,
    bind_group: u32,
    varying_locations: Option<&BTreeMap<String, u32>>,
    vs_varying_types: Option<&BTreeMap<String, String>>,
    discovered_combos: &BTreeMap<String, i64>,
    override_combos: &BTreeMap<String, i64>,
) -> RewrittenGlsl {
    let mut uniforms = Vec::new();
    let mut samplers = Vec::new();
    let mut next_binding: u32 = 1;
    let mut next_attr_loc: u32 = 10;
    let mut next_varying_loc: u32 = 0;
    let mut local_varying_map: BTreeMap<String, u32> =
        varying_locations.cloned().unwrap_or_default();
    if let Some(&max_loc) = local_varying_map.values().max() {
        next_varying_loc = max_loc + 1;
    }
    let mut local_varying_types: BTreeMap<String, String> = BTreeMap::new();
    let mut attribute_locations: BTreeMap<String, u32> = BTreeMap::new();

    let mut sampler_decls = String::new();
    let mut body_lines = Vec::new();
    let mut inside_block_depth: i32 = 0;
    // Vertex outputs in declaration order, plus copies between packed slots and their globals.
    let mut vs_varyings: Vec<VaryingDecl> = Vec::new();
    let mut varying_copies = String::new();
    let array_len = |suffix: &str| -> Option<u32> {
        let len = suffix.trim_matches(|c| c == '[' || c == ']').trim();
        len.parse().ok().or_else(|| {
            let combo = override_combos
                .get(len)
                .or_else(|| discovered_combos.get(len));
            combo.and_then(|v| u32::try_from(*v).ok())
        })
    };

    for raw_line in src.lines() {
        let code_only = strip_line_comment(raw_line).trim();
        let top_level = inside_block_depth == 0;

        if top_level && let Some(rest) = code_only.strip_prefix("uniform ") {
            if let Some((ty, name, arr)) = parse_simple_decl(rest) {
                let inline_meta = parse_inline_json_comment(raw_line);
                if matches!(
                    ty.as_str(),
                    "sampler2D" | "samplerCube" | "sampler2DBackBuffer" | "sampler2DComparison"
                ) {
                    let is_cube = ty == "samplerCube";
                    let tex_ty = if is_cube { "textureCube" } else { "texture2D" };
                    let tb = next_binding;
                    let sb = next_binding + 1;
                    next_binding += 2;
                    sampler_decls.push_str(&format!(
                        "layout(set = {bind_group}, binding = {tb}) uniform {tex_ty} {name};\n\
                         layout(set = {bind_group}, binding = {sb}) uniform sampler {name}_sampler;\n"
                    ));
                    let default_texture = inline_meta
                        .as_ref()
                        .and_then(|v| v.get("default"))
                        .and_then(|v| v.as_str())
                        .map(ToString::to_string);
                    let combo_name = inline_meta
                        .as_ref()
                        .and_then(|v| v.get("combo"))
                        .and_then(|v| v.as_str())
                        .map(ToString::to_string);
                    samplers.push(ReflectedSampler {
                        name,
                        group: bind_group,
                        texture_binding: tb,
                        sampler_binding: sb,
                        is_cube,
                        default_texture,
                        combo_name,
                    });
                    continue;
                }
                let material_key = inline_meta
                    .as_ref()
                    .and_then(|v| v.get("material"))
                    .and_then(|v| v.as_str())
                    .map(ToString::to_string);
                let default_value = inline_meta.as_ref().and_then(|v| v.get("default")).cloned();
                uniforms.push(ReflectedUniform {
                    name,
                    glsl_type: ty,
                    array_suffix: arr,
                    offset: 0,
                    size: 0,
                    material_key,
                    default_value,
                });
                continue;
            }
        } else if top_level
            && stage == WeShaderStage::Vertex
            && let Some(rest) = code_only.strip_prefix("attribute ")
            && let Some((ty, name, arr)) = parse_simple_decl(rest)
        {
            let loc = match name.as_str() {
                "a_Position" => 0,
                "a_TexCoord" => 1,
                "a_Normal" => 2,
                "a_BlendIndices" => 3,
                "a_BlendWeights" => 4,
                "a_TexCoordVec4" => 5,
                "a_Tangent4" => 6,
                "a_Color" => 7,
                "a_TexCoordC2" => 8,
                "a_TexCoordVec4C1" => 9,
                _ => {
                    let l = next_attr_loc;
                    next_attr_loc += 1;
                    l
                }
            };
            attribute_locations.insert(name.clone(), loc);
            let suffix = arr.unwrap_or_default();
            body_lines.push(format!("layout(location = {loc}) in {ty} {name}{suffix};"));
            continue;
        } else if top_level
            && let Some(rest) = code_only.strip_prefix("varying ")
            && let Some((ty, mut name, arr)) = parse_simple_decl(rest)
        {
            // WE tolerates a stray swizzle in the declaration (`varying vec4 v_Size.xy;`).
            if let Some(dot) = name.find('.') {
                name.truncate(dot);
            }
            // If this is a fragment shader linked against a vertex shader, and the FS declares
            // an unused/unmatched `varying` that the VS did not output (e.g. `v_Scroll` in
            // stock `waterripple.frag`), emit a zero-initialized global instead of an unmatched
            // stage input so `wgpu` pipeline linking never fails.
            if stage == WeShaderStage::Fragment
                && let Some(vs_map) = varying_locations
                && !vs_map.contains_key(&name)
            {
                let suffix = arr.unwrap_or_default();
                body_lines.push(format!("{ty} {name}{suffix};"));
                continue;
            }
            let slots = arr.as_deref().and_then(array_len).unwrap_or(1).max(1);
            let loc = *local_varying_map.entry(name.clone()).or_insert_with(|| {
                let l = next_varying_loc;
                next_varying_loc += slots;
                l
            });
            let dir = match stage {
                WeShaderStage::Vertex => "out",
                WeShaderStage::Fragment => "in",
            };
            let suffix = arr.unwrap_or_default();
            local_varying_types.insert(name.clone(), ty.clone());
            if loc >= PACKED_VARYING_BASE {
                let vs_ty = vs_varying_types.and_then(|m| m.get(&name)).unwrap_or(&ty);
                let decl = VaryingDecl {
                    line: 0,
                    name,
                    ty: vs_ty.clone(),
                    suffix,
                    count: slots,
                };
                let (text, copies) = decl.packed(loc - PACKED_VARYING_BASE, stage, &ty);
                body_lines.push(text);
                varying_copies.push_str(&copies);
                continue;
            }
            if stage == WeShaderStage::Vertex {
                vs_varyings.push(VaryingDecl {
                    line: body_lines.len(),
                    name: name.clone(),
                    ty: ty.clone(),
                    suffix: suffix.clone(),
                    count: slots,
                });
            }
            // Adapt VS->FS vector-width mismatches (e.g. VS `varying vec4 v_TexCoord` with
            // FS `varying vec2 v_TexCoord` in community Workshop shaders like `color_grading`).
            if stage == WeShaderStage::Fragment
                && suffix.is_empty()
                && let Some(vs_ty) = vs_varying_types.and_then(|m| m.get(&name))
                && vs_ty != &ty
                && let Some((open, close)) = match (vs_ty.as_str(), ty.as_str()) {
                    ("vec4", "vec2") | ("vec3", "vec2") => Some(("(", ".xy)")),
                    ("vec4", "vec3") => Some(("(", ".xyz)")),
                    ("vec4", "float") | ("vec3", "float") | ("vec2", "float") => Some(("(", ".x)")),
                    // D3D leaves components the VS never wrote undefined; read them as zero.
                    ("vec2", "vec4") => Some(("vec4(", ", 0.0, 0.0)")),
                    ("vec3", "vec4") => Some(("vec4(", ", 0.0)")),
                    ("vec2", "vec3") => Some(("vec3(", ", 0.0)")),
                    _ => None,
                }
            {
                let backing = format!("_we_var_{name}");
                body_lines.push(format!(
                    "layout(location = {loc}) {dir} {vs_ty} {backing};\n#define {name} {open}{backing}{close}"
                ));
                continue;
            }
            body_lines.push(format!(
                "layout(location = {loc}) {dir} {ty} {name}{suffix};"
            ));
            continue;
        }

        for ch in code_only.chars() {
            if ch == '{' {
                inside_block_depth += 1;
            } else if ch == '}' {
                inside_block_depth = (inside_block_depth - 1).max(0);
            }
        }
        body_lines.push(raw_line.to_string());
    }

    // D3D exposes 32 vertex output registers. Effects sampling a large neighbourhood (a 7x7
    // outline kernel is 49 UVs) only fit once small varyings share `vec4` slots.
    if stage == WeShaderStage::Vertex
        && next_varying_loc > MAX_UNPACKED_VARYING_SLOTS
        && vs_varyings.iter().all(|v| v.stride().is_some())
    {
        let mut slot = 0;
        for v in &vs_varyings {
            let (text, copies) = v.packed(slot, stage, &v.ty);
            body_lines[v.line] = text;
            varying_copies.push_str(&copies);
            local_varying_map.insert(v.name.clone(), PACKED_VARYING_BASE + slot);
            slot += v.packed_slots();
        }
    }

    let mut glsl = String::with_capacity(src.len() + 1024);
    glsl.push_str(WE_GLSL_450_PRELUDE);
    let mut final_combos = discovered_combos.clone();
    for (k, v) in override_combos {
        final_combos.insert(k.clone(), *v);
    }
    for (k, v) in &final_combos {
        glsl.push_str(&format!("#define {k} {v}\n"));
    }
    // Emit safe WE engine-injected defaults when standalone shaders reference engine-provided
    // macros (`TEX<N>FORMAT`, `INSTANCECOUNT`, `BLENDROWCOUNT`) without declaring them locally.
    for slot in 0..=15u8 {
        let key = format!("TEX{slot}FORMAT");
        if !final_combos.contains_key(&key)
            && src.contains(&key)
            && !src.contains(&format!("#define {key}"))
        {
            glsl.push_str(&format!("#define {key} 0\n"));
        }
    }
    for (key, default_val) in [("INSTANCECOUNT", 13i64), ("BLENDROWCOUNT", 1i64)] {
        if !final_combos.contains_key(key)
            && src.contains(key)
            && !src.contains(&format!("#define {key}"))
        {
            glsl.push_str(&format!("#define {key} {default_val}\n"));
        }
    }
    // Provide WE's `rotateVec2(vec2, float)` helper when a shader calls it without `#include "common.h"`.
    if src.contains("rotateVec2(") && !src.contains("vec2 rotateVec2(") {
        glsl.push_str(
            "vec2 rotateVec2(vec2 v, float r) { float s = sin(r); float c = cos(r); return vec2(v.x * c - v.y * s, v.x * s + v.y * c); }\n",
        );
    }
    if stage == WeShaderStage::Fragment {
        glsl.push_str(
            "layout(location = 0) out vec4 _we_FragColor;\n\
             #define gl_FragColor _we_FragColor\n\
             void clip(float x) { if (x < 0.0) discard; }\n\
             void clip(vec2 x) { if (any(lessThan(x, vec2(0.0)))) discard; }\n\
             void clip(vec3 x) { if (any(lessThan(x, vec3(0.0)))) discard; }\n\
             void clip(vec4 x) { if (any(lessThan(x, vec4(0.0)))) discard; }\n",
        );
    }
    let mut body = String::with_capacity(src.len());
    for line in body_lines {
        body.push_str(&line);
        body.push('\n');
    }

    // Detect scalar uniform arrays (e.g. `uniform float g_AudioSpectrum16Left[16]`) passed by value
    // as bare arguments to helper functions (e.g. WE's official `CreateAudioResponse(g_AudioSpectrum16Left, ...)`).
    // In GLSL 450 std140 UBOs, arrays have stride 16 whereas function parameters `float a[16]` have
    // stride 4, causing `naga`'s GLSL frontend to reject the call. Unpack those arrays into a
    // private global array at the top of `main()` while keeping the UBO layout untouched.
    let mut unpacked_scalar_arrays: Vec<(String, String, usize)> = Vec::new();
    for u in &uniforms {
        if matches!(u.glsl_type.as_str(), "float" | "int" | "uint")
            && let Some(arr) = u.array_suffix.as_deref()
            && let Ok(len) = arr
                .trim_matches(|c| c == '[' || c == ']')
                .trim()
                .parse::<usize>()
            && len > 0
            && has_bare_array_identifier(&body, &u.name)
        {
            unpacked_scalar_arrays.push((u.name.clone(), u.glsl_type.clone(), len));
        }
    }
    let unpacked_set: HashSet<&str> = unpacked_scalar_arrays
        .iter()
        .map(|(n, _, _)| n.as_str())
        .collect();

    if !uniforms.is_empty() {
        glsl.push_str(&format!(
            "layout(std140, set = {bind_group}, binding = 0) uniform _WeUniforms {{\n"
        ));
        for u in &uniforms {
            let suffix = u.array_suffix.as_deref().unwrap_or("");
            if unpacked_set.contains(u.name.as_str()) {
                glsl.push_str(&format!(
                    "    {} _we_ubo_{}{};\n",
                    u.glsl_type, u.name, suffix
                ));
            } else {
                glsl.push_str(&format!("    {} {}{};\n", u.glsl_type, u.name, suffix));
            }
        }
        glsl.push_str("};\n");
        for (name, ty, len) in &unpacked_scalar_arrays {
            glsl.push_str(&format!("{ty} {name}[{len}];\n"));
        }
    }
    glsl.push_str(&sampler_decls);

    // Collect `#define <alias> <sampler>` macros (e.g. `#define g_NormalMapSampler g_Texture1`
    // in WE's stock `generic.frag`) so `texSample2D(g_NormalMapSampler, ...)` expands cleanly to
    // `texture(sampler2D(g_Texture1, g_Texture1_sampler), ...)`.
    let mut sampler_kinds: HashMap<String, (String, bool)> = samplers
        .iter()
        .map(|s| (s.name.clone(), (s.name.clone(), s.is_cube)))
        .collect();
    for line in body.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("#define ") {
            let mut parts = rest.split_whitespace();
            if let (Some(alias), Some(target)) = (parts.next(), parts.next())
                && parts.next().is_none()
                && !alias.contains('(')
                && let Some((canon, is_cube)) = sampler_kinds.get(target).cloned()
            {
                sampler_kinds.insert(alias.to_string(), (canon, is_cube));
            }
        }
    }

    let mut known_vec4_types = local_varying_types.clone();
    for u in &uniforms {
        known_vec4_types
            .entry(u.name.clone())
            .or_insert_with(|| u.glsl_type.clone());
    }
    let mut rewritten_body = rewrite_hlsl_compat(
        &rewrite_reserved_identifiers(&rewrite_tex_sample_calls(
            &body,
            &sampler_kinds,
            &local_varying_types,
        )),
        &final_combos,
    );
    let uniform_names: HashSet<&str> = uniforms.iter().map(|u| u.name.as_str()).collect();
    rewritten_body = rewrite_runtime_global_consts(&rewritten_body, &uniform_names);
    rewritten_body = rewrite_narrowing_varying_assignments(&rewritten_body, &known_vec4_types);
    rewritten_body = rewrite_scalar_ternary_conditions(&rewritten_body);
    rewritten_body = rewrite_float_array_subscripts(&rewritten_body);
    if stage == WeShaderStage::Fragment {
        rewritten_body = rewrite_mutated_frag_varyings(&rewritten_body, &local_varying_types);
    }
    if !unpacked_scalar_arrays.is_empty() {
        rewritten_body =
            inject_scalar_array_unpack_in_main(&rewritten_body, &unpacked_scalar_arrays);
    }
    if stage == WeShaderStage::Fragment {
        let alpha_out_mode = final_combos
            .get("FRAME_ALPHA_OUTPUT_MODE")
            .copied()
            .unwrap_or(0);
        if alpha_out_mode == 1 || alpha_out_mode == 2 {
            rewritten_body = wrap_frag_main_alpha_output(&rewritten_body, alpha_out_mode);
        }
    }
    if !varying_copies.is_empty() {
        // Wrapping `main` keeps the copies correct even when the shader returns early.
        rewritten_body = rewritten_body.replacen("void main", "void _we_unpacked_main", 1);
        rewritten_body.push_str(&match stage {
            WeShaderStage::Vertex => {
                format!("\nvoid main() {{\n    _we_unpacked_main();\n{varying_copies}}}\n")
            }
            WeShaderStage::Fragment => {
                format!("\nvoid main() {{\n{varying_copies}    _we_unpacked_main();\n}}\n")
            }
        });
    }
    glsl.push_str(&rewritten_body);

    RewrittenGlsl {
        glsl,
        uniforms,
        samplers,
        varying_locations: local_varying_map,
        varying_types: local_varying_types,
        attribute_locations,
    }
}

/// Wraps a fragment shader's `void main()` so hardware blend modes that do not natively
/// weight `src.rgb` by `src.a` (`screen`, `multiply`, `lighten`, `darken`) match Wallpaper
/// Engine's `mix(dst, BlendFn(dst, src), src.a)` semantics without transparent bounding-box
/// artifacts (even when `main()` contains early `return;` statements).
fn wrap_frag_main_alpha_output(body: &str, mode: i64) -> String {
    let bytes = body.as_bytes();
    let mut main_pos = None;
    let mut i = 0usize;
    while i + 4 <= bytes.len() {
        if &bytes[i..i + 4] == b"void"
            && (i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_'))
        {
            let mut j = i + 4;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j + 4 <= bytes.len() && &bytes[j..j + 4] == b"main" {
                let mut k = j + 4;
                while k < bytes.len() && bytes[k].is_ascii_whitespace() {
                    k += 1;
                }
                if k < bytes.len() && bytes[k] == b'(' {
                    main_pos = Some((j, j + 4));
                    break;
                }
            }
        }
        i += 1;
    }
    let Some((m_start, m_end)) = main_pos else {
        return body.to_string();
    };
    let mut out = String::with_capacity(body.len() + 140);
    out.push_str(&body[..m_start]);
    out.push_str("_we_orig_main");
    out.push_str(&body[m_end..]);
    match mode {
        1 => out.push_str(
            "\nvoid main() {\n    _we_orig_main();\n    _we_FragColor.rgb *= _we_FragColor.a;\n}\n",
        ),
        2 => out.push_str(
            "\nvoid main() {\n    _we_orig_main();\n    _we_FragColor.rgb = mix(vec3(1.0), _we_FragColor.rgb, _we_FragColor.a);\n}\n",
        ),
        _ => {}
    }
    out
}

/// Rewrites HLSL float array subscripts (e.g. `float i = floor(...); left[i]`) into integer
/// subscripts (`left[int(i)]`) required by Vulkan GLSL 450 and `naga`.
fn rewrite_float_array_subscripts(src: &str) -> String {
    let mut float_vars: HashSet<String> = HashSet::new();
    for line in src.lines() {
        let t = line.trim();
        let rest = t
            .strip_prefix("float ")
            .or_else(|| t.strip_prefix("const float "));
        if let Some(rest) = rest {
            let var: String = rest
                .trim_start()
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            let after = rest
                .trim_start()
                .strip_prefix(&var)
                .unwrap_or("")
                .trim_start();
            if !var.is_empty() && (after.starts_with('=') || after.starts_with(';')) {
                float_vars.insert(var);
            }
        }
    }
    if float_vars.is_empty() {
        return src.to_string();
    }

    let bytes = src.as_bytes();
    let n = bytes.len();
    let mut out = String::with_capacity(n + 32);
    let mut i = 0;
    while i < n {
        if bytes[i] == b'[' {
            // Check that the character before `[` is an identifier/closing paren (not a declaration
            // or start of line) and extract the simple identifier inside `[ ... ]`.
            let prev_is_expr = i > 0
                && (bytes[i - 1].is_ascii_alphanumeric()
                    || bytes[i - 1] == b'_'
                    || bytes[i - 1] == b')');
            if prev_is_expr && let Some(close_rel) = src[i + 1..].find(']') {
                let inner = src[i + 1..i + 1 + close_rel].trim();
                if float_vars.contains(inner) {
                    out.push_str("[int(");
                    out.push_str(inner);
                    out.push_str(")]");
                    i += close_rel + 2;
                    continue;
                }
            }
        }
        let ch = src[i..].chars().next().unwrap_or('\0');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Rewrites HLSL implicit narrowing assignments & vector scalar splats:
/// - `v_NoiseCoord = v_TexCoord;` (`vec2` = `vec4` varying) -> `v_NoiseCoord = v_TexCoord.xy;`
/// - `vec2 coords = v_TexCoord;` (`vec2` init from `vec4` varying/uniform) -> `vec2 coords = v_TexCoord.xy;`
/// - `albedo.rgb = g_BrushColor;` (`.rgb`/`.xyz` = `vec4` uniform/varying) -> `albedo.rgb = g_BrushColor.rgb;`
/// - `vec2 texelSize = 1;` (`vecN` init from bare numeric literal) -> `vec2 texelSize = vec2(1);`
fn rewrite_narrowing_varying_assignments(
    src: &str,
    known_types: &BTreeMap<String, String>,
) -> String {
    let mut tracked_types = known_types.clone();
    let mut out = String::with_capacity(src.len() + 64);
    for line in src.lines() {
        let trimmed = line.trim();
        let mut replaced = false;
        if let Some(stmt) = trimmed.strip_suffix(';')
            && let Some((lhs_raw, rhs_raw)) = stmt.split_once('=')
            && !rhs_raw.starts_with('=')
            && !lhs_raw.ends_with(['!', '<', '>', '+', '-', '*', '/'])
        {
            let lhs = lhs_raw.trim();
            let rhs = rhs_raw.trim();
            let indent = &line[..line.len() - line.trim_start().len()];

            // 1. Typed declaration: `vec2 x = <vec4_ident>;`, `vec2 x = <vec4_var> * <vec2_var>;`, or `vec2 x = 1;`
            let mut decl_parts = lhs.split_whitespace();
            if let (Some(decl_ty), Some(decl_name), None) =
                (decl_parts.next(), decl_parts.next(), decl_parts.next())
                && matches!(decl_ty, "vec2" | "vec3" | "vec4" | "float")
                && decl_name.bytes().all(is_ident_byte)
            {
                tracked_types.insert(decl_name.to_string(), decl_ty.to_string());
                if let Some(rhs_ty) = tracked_types.get(rhs)
                    && let Some(swizzle) = match (decl_ty, rhs_ty.as_str()) {
                        ("vec2", "vec4" | "vec3") => Some(".xy"),
                        ("vec3", "vec4") => Some(".xyz"),
                        ("float", "vec4" | "vec3" | "vec2") => Some(".x"),
                        _ => None,
                    }
                {
                    out.push_str(&format!(
                        "{indent}{decl_ty} {decl_name} = {rhs}{swizzle};\n"
                    ));
                    replaced = true;
                } else if matches!(decl_ty, "vec2" | "vec3")
                    && let Some(narrowed_rhs) =
                        narrow_wider_vars_in_vec_expr(rhs, decl_ty, &tracked_types)
                {
                    out.push_str(&format!(
                        "{indent}{decl_ty} {decl_name} = {narrowed_rhs};\n"
                    ));
                    replaced = true;
                } else if matches!(decl_ty, "vec2" | "vec3" | "vec4")
                    && !rhs.is_empty()
                    && rhs
                        .trim_start_matches(['+', '-'])
                        .trim_end_matches(['f', 'F'])
                        .parse::<f64>()
                        .is_ok()
                {
                    out.push_str(&format!(
                        "{indent}{decl_ty} {decl_name} = {decl_ty}({rhs});\n"
                    ));
                    replaced = true;
                }
            }

            // 2. Swizzled assignment from wider known symbol: `albedo.rgb = g_BrushColor;`
            if !replaced && let Some(rhs_ty) = tracked_types.get(rhs) {
                let lhs_swizzle_ty = if lhs.ends_with(".rgb") || lhs.ends_with(".xyz") {
                    Some("vec3")
                } else if lhs.ends_with(".rg") || lhs.ends_with(".xy") || lhs.ends_with(".zw") {
                    Some("vec2")
                } else {
                    tracked_types.get(lhs).map(String::as_str)
                };
                if let Some(lhs_ty) = lhs_swizzle_ty
                    && let Some(swizzle) = match (lhs_ty, rhs_ty.as_str()) {
                        ("vec2", "vec4" | "vec3") => Some(".xy"),
                        ("vec3", "vec4") => Some(".xyz"),
                        ("float", "vec4" | "vec3" | "vec2") => Some(".x"),
                        _ => None,
                    }
                {
                    out.push_str(&format!("{indent}{lhs} = {rhs}{swizzle};\n"));
                    replaced = true;
                }
            }
        }
        if !replaced {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// Narrows bare `vec4` (or `vec3`) identifiers inside a `vec2`/`vec3` arithmetic expression
/// (e.g. HLSL `vec2 da = transformedCursorPosition * g_CursorScale * 0.001;` where
/// `transformedCursorPosition` is `vec4` and `g_CursorScale` is `vec2`).
fn narrow_wider_vars_in_vec_expr(
    rhs: &str,
    target_ty: &str,
    tracked_types: &BTreeMap<String, String>,
) -> Option<String> {
    let swizzle = match target_ty {
        "vec2" => ".xy",
        "vec3" => ".xyz",
        _ => return None,
    };
    // Only apply to flat arithmetic expressions (avoid altering function arguments like `dot(v4, ...)`).
    if rhs.contains('(') || rhs.contains(')') {
        return None;
    }
    let bytes = rhs.as_bytes();
    let mut out = String::with_capacity(rhs.len() + 16);
    let mut i = 0usize;
    let mut changed = false;
    while i < bytes.len() {
        if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
            let start = i;
            i += 1;
            while i < bytes.len() && is_ident_byte(bytes[i]) {
                i += 1;
            }
            let ident = &rhs[start..i];
            let prev_is_dot = start > 0 && bytes[start - 1] == b'.';
            let next_is_dot_or_index = i < bytes.len() && matches!(bytes[i], b'.' | b'[');
            out.push_str(ident);
            if !prev_is_dot
                && !next_is_dot_or_index
                && let Some(ty) = tracked_types.get(ident)
                && matches!(
                    (target_ty, ty.as_str()),
                    ("vec2", "vec4" | "vec3") | ("vec3", "vec4")
                )
            {
                out.push_str(swizzle);
                changed = true;
            }
        } else {
            out.push(bytes[i] as char);
            i += 1;
        }
    }
    changed.then_some(out)
}

/// Rewrites global-scope `const <type> NAME = <expr>;` whose initializer references a uniform
/// (legal in HLSL, rejected as `Unexpected runtime-expression` by GLSL 450 / `naga`) into a
/// `#define NAME (<expr>)` macro so helper functions and `main()` evaluate it cleanly.
fn rewrite_runtime_global_consts(src: &str, uniform_names: &HashSet<&str>) -> String {
    if uniform_names.is_empty() {
        return src.to_string();
    }
    let mut out = String::with_capacity(src.len() + 32);
    let mut depth = 0i32;
    for line in src.lines() {
        let code = strip_line_comment(line);
        let trimmed = code.trim();
        let mut rewritten = false;
        if depth == 0
            && let Some(rest) = trimmed.strip_prefix("const ")
            && let Some(stmt) = rest.strip_suffix(';')
            && let Some((lhs_raw, rhs_raw)) = stmt.split_once('=')
        {
            let mut parts = lhs_raw.split_whitespace();
            if let (Some(_ty), Some(name), None) = (parts.next(), parts.next(), parts.next())
                && name.bytes().all(is_ident_byte)
                && !name.contains('[')
            {
                let rhs = rhs_raw.trim();
                let refs_uniform = rhs
                    .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                    .any(|tok| !tok.is_empty() && uniform_names.contains(tok));
                if refs_uniform {
                    out.push_str(&format!("#define {name} ({rhs})\n"));
                    rewritten = true;
                }
            }
        }
        if !rewritten {
            out.push_str(line);
            out.push('\n');
        }
        for ch in code.chars() {
            if ch == '{' {
                depth += 1;
            } else if ch == '}' {
                depth = (depth - 1).max(0);
            }
        }
    }
    out
}

/// Rewrites HLSL scalar ternary conditions (`float outside = ...; vec4 x = outside ? a : b;`)
/// into GLSL 450 strict boolean conditions (`(outside != 0.0) ? a : b;`).
fn rewrite_scalar_ternary_conditions(src: &str) -> String {
    let mut scalar_types: HashMap<String, &'static str> = HashMap::new();
    let mut out = String::with_capacity(src.len() + 32);
    for line in src.lines() {
        let code = strip_line_comment(line);
        let trimmed = code.trim();
        // Record simple scalar declarations, including multi-declarations like `float a = 1.0, b = 0.0;`.
        let decl_kind = trimmed
            .strip_prefix("float ")
            .map(|rest| ("float", rest))
            .or_else(|| trimmed.strip_prefix("int ").map(|rest| ("int", rest)))
            .or_else(|| trimmed.strip_prefix("uint ").map(|rest| ("uint", rest)));
        if let Some((ty, rest)) = decl_kind
            && rest.ends_with(';')
        {
            let stmt = rest.trim_end_matches(';');
            let mut paren_depth = 0i32;
            let mut part_start = 0usize;
            for (idx, ch) in stmt.char_indices() {
                match ch {
                    '(' => paren_depth += 1,
                    ')' => paren_depth = (paren_depth - 1).max(0),
                    ',' if paren_depth == 0 => {
                        let lhs = stmt[part_start..idx].split('=').next().unwrap_or("").trim();
                        if !lhs.is_empty() && lhs.bytes().all(is_ident_byte) {
                            scalar_types.insert(lhs.to_string(), ty);
                        }
                        part_start = idx + 1;
                    }
                    _ => {}
                }
            }
            let lhs = stmt[part_start..].split('=').next().unwrap_or("").trim();
            if !lhs.is_empty() && lhs.bytes().all(is_ident_byte) {
                scalar_types.insert(lhs.to_string(), ty);
            }
        }

        if code.contains('?') && !scalar_types.is_empty() {
            let mut rebuilt = String::with_capacity(line.len() + 16);
            let bytes = line.as_bytes();
            let mut i = 0usize;
            while i < bytes.len() {
                if bytes[i] == b'?' {
                    // Look backward past whitespace for a bare scalar identifier.
                    let mut j = rebuilt.len();
                    while j > 0 && rebuilt.as_bytes()[j - 1].is_ascii_whitespace() {
                        j -= 1;
                    }
                    let ident_end = j;
                    while j > 0 && is_ident_byte(rebuilt.as_bytes()[j - 1]) {
                        j -= 1;
                    }
                    let ident_start = j;
                    let ident = &rebuilt[ident_start..ident_end];
                    // Ensure the identifier is standalone (preceded by `=`, `(`, `,`, `!`, or start/whitespace after `=`).
                    let mut k = ident_start;
                    while k > 0 && rebuilt.as_bytes()[k - 1].is_ascii_whitespace() {
                        k -= 1;
                    }
                    let prev_ok = k == 0
                        || matches!(
                            rebuilt.as_bytes()[k - 1],
                            b'=' | b'(' | b',' | b':' | b'?' | b'&' | b'|'
                        );
                    let prev_not_dot =
                        ident_start == 0 || rebuilt.as_bytes()[ident_start - 1] != b'.';
                    if prev_ok
                        && prev_not_dot
                        && let Some(&ty) = scalar_types.get(ident)
                    {
                        let cmp = if ty == "float" { "!= 0.0" } else { "!= 0" };
                        let ws_tail = rebuilt[ident_end..].to_string();
                        let ident_owned = ident.to_string();
                        rebuilt.truncate(ident_start);
                        rebuilt.push_str(&format!("({ident_owned} {cmp}){ws_tail}?"));
                        i += 1;
                        continue;
                    }
                }
                rebuilt.push(bytes[i] as char);
                i += 1;
            }
            out.push_str(&rebuilt);
            out.push('\n');
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// In HLSL / WE fragment shaders, authors sometimes mutate `varying` inputs in place
/// (e.g. `v_TexCoord.y += offset;`). GLSL 450 forbids assigning to `in` variables (`Variable cannot
/// be used in LHS position`). For any mutated fragment `in` varying, shadow it with a writable
/// private global initialized from `_we_in_<name>` at the start of `main()`.
fn rewrite_mutated_frag_varyings(src: &str, varying_types: &BTreeMap<String, String>) -> String {
    if varying_types.is_empty() {
        return src.to_string();
    }
    let mut mutated: Vec<String> = Vec::new();
    for line in src.lines() {
        let code = strip_line_comment(line).trim();
        if code.starts_with("layout(") || code.starts_with('#') {
            continue;
        }
        // Check each statement, including ones sharing a line with a block's braces.
        for stmt in code.split([';', '{', '}']) {
            let s = stmt.trim();
            let Some(eq_idx) = s.find('=') else {
                continue;
            };
            let after_eq = s.as_bytes().get(eq_idx + 1).copied();
            if after_eq == Some(b'=') {
                continue;
            }
            let before_eq = if eq_idx > 0 {
                s.as_bytes()[eq_idx - 1]
            } else {
                0
            };
            if matches!(before_eq, b'!' | b'<' | b'>') {
                continue;
            }
            let lhs = s[..eq_idx].trim_end_matches(['+', '-', '*', '/']).trim();
            let root = lhs.split(['.', '[']).next().unwrap_or("").trim();
            if varying_types.contains_key(root) && !mutated.iter().any(|m| m == root) {
                mutated.push(root.to_string());
            }
        }
    }
    if mutated.is_empty() {
        return src.to_string();
    }

    let mut init_stmts: Vec<String> = Vec::new();
    let mut out = String::with_capacity(src.len() + mutated.len() * 64);
    let mut skip_next_define: Option<String> = None;
    for line in src.lines() {
        let trimmed = line.trim();
        if let Some(ref target_name) = skip_next_define
            && trimmed.starts_with(&format!("#define {target_name} "))
        {
            skip_next_define = None;
            continue;
        }
        skip_next_define = None;

        let mut handled = false;
        if trimmed.starts_with("layout(") && trimmed.contains(" in ") && trimmed.ends_with(';') {
            for name in &mutated {
                let exact_tail = format!(" {name};");
                let adapted_tail = format!(" _we_var_{name};");
                if let Some(prefix) = trimmed.strip_suffix(&exact_tail) {
                    let ty = varying_types.get(name).map_or("vec4", String::as_str);
                    out.push_str(&format!("{prefix} _we_in_{name};\n{ty} {name};\n"));
                    init_stmts.push(format!("    {name} = _we_in_{name};\n"));
                    handled = true;
                    break;
                } else if trimmed.ends_with(&adapted_tail) {
                    let ty = varying_types.get(name).map_or("vec2", String::as_str);
                    // `#define NAME <adapted expression>` follows the adapted declaration.
                    let define = format!("#define {name} ");
                    let adapted = src
                        .lines()
                        .find_map(|l| l.trim().strip_prefix(&define))
                        .map_or_else(|| format!("_we_var_{name}"), ToString::to_string);
                    out.push_str(line);
                    out.push('\n');
                    out.push_str(&format!("{ty} {name};\n"));
                    init_stmts.push(format!("    {name} = {adapted};\n"));
                    skip_next_define = Some(name.clone());
                    handled = true;
                    break;
                }
            }
        }
        if !handled {
            out.push_str(line);
            out.push('\n');
        }
    }

    if init_stmts.is_empty() {
        return out;
    }

    // Inject initialization at the top of `void main()`.
    let Some(main_pos) = out.find("void main") else {
        return out;
    };
    let Some(rel_brace) = out[main_pos..].find('{') else {
        return out;
    };
    let insert_at = main_pos + rel_brace + 1;
    let mut final_out = String::with_capacity(out.len() + init_stmts.len() * 32);
    final_out.push_str(&out[..insert_at]);
    final_out.push('\n');
    for stmt in &init_stmts {
        final_out.push_str(stmt);
    }
    final_out.push_str(&out[insert_at..]);
    final_out
}

/// Renames identifiers that are legal in GLSL 120 / HLSL but reserved keywords in GLSL 450
/// (e.g., `sample` is a Vulkan/GLSL 450 interpolation qualifier).
fn rewrite_reserved_identifiers(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    for line in src.lines() {
        let (code, comment) = match line.find("//") {
            Some(idx) => (&line[..idx], &line[idx..]),
            None => (line, ""),
        };
        let bytes = code.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
                let start = i;
                while i < bytes.len() && is_ident_byte(bytes[i]) {
                    i += 1;
                }
                let ident = &code[start..i];
                let prev_is_dot = start > 0 && bytes[start - 1] == b'.';
                if !prev_is_dot && ident == "sample" {
                    out.push_str("_we_sample");
                } else {
                    out.push_str(ident);
                }
            } else {
                let Some(ch) = code[i..].chars().next() else { break; };
                out.push(ch);
                i += ch.len_utf8();
            }
        }
        out.push_str(comment);
        out.push('\n');
    }
    out
}

/// Rewrites `texSample2D*` / `texSample2DCube` calls without C `##` token pasting,
/// which `naga`'s GLSL preprocessor (`pp-rs`) does not support.
fn rewrite_tex_sample_calls(
    src: &str,
    sampler_kinds: &HashMap<String, (String, bool)>,
    varying_types: &BTreeMap<String, String>,
) -> String {
    const CALLS: &[(&str, &str, bool)] = &[
        ("texSample2DBackBuffer", "texture", true),
        ("texLoad2D", "texture", true),
        ("texSample2DGrad", "textureGrad", false),
        ("texSample2DLod", "textureLod", false),
        ("texSample2DBias", "texture", false),
        ("texSample2DCompare", "texture", false),
        ("texSample2D", "texture", false),
        ("texSampleCube", "texture", false),
        ("texture2D", "texture", false),
        ("texture", "texture", false),
    ];
    let vec4_varyings: HashSet<&str> = varying_types
        .iter()
        .filter_map(|(k, v)| (v == "vec4").then_some(k.as_str()))
        .collect();
    let bytes = src.as_bytes();
    let mut out = String::with_capacity(src.len() + 256);
    let mut i = 0;

    while i < bytes.len() {
        let mut matched = None;
        // Ensure we are on an identifier boundary.
        let prev_is_ident = i > 0 && is_ident_byte(bytes[i - 1]);
        if !prev_is_ident {
            for &(we_name, glsl_fn, drop_third_arg) in CALLS {
                if src[i..].starts_with(we_name) {
                    let after = i + we_name.len();
                    let next_is_ident = after < bytes.len() && is_ident_byte(bytes[after]);
                    if !next_is_ident {
                        // Look ahead past whitespace for `(`.
                        let mut k = after;
                        while k < bytes.len() && bytes[k].is_ascii_whitespace() {
                            k += 1;
                        }
                        if k < bytes.len() && bytes[k] == b'(' {
                            matched = Some((glsl_fn, k, drop_third_arg));
                            break;
                        }
                    }
                }
            }
        }

        if let Some((glsl_fn, lparen, drop_third_arg)) = matched {
            // Find the first comma at parenthesis depth 0 inside `(...)`.
            let arg_start = lparen + 1;
            let mut k = arg_start;
            let mut depth = 0usize;
            let mut first_comma = None;
            while k < bytes.len() {
                match bytes[k] {
                    b'(' => depth += 1,
                    b')' => {
                        if depth == 0 {
                            break;
                        }
                        depth -= 1;
                    }
                    b',' if depth == 0 => {
                        first_comma = Some(k);
                        break;
                    }
                    _ => {}
                }
                k += 1;
            }
            if let Some(comma) = first_comma {
                let first_arg = src[arg_start..comma].trim();
                let sampler_hit = sampler_kinds.get(first_arg);
                // Only rewrite raw `texture(...)` when arg0 is a known bare sampler identifier;
                // leave already-combined `texture(sampler2D(...), ...)` calls untouched.
                if sampler_hit.is_some() || !src[i..lparen].trim().eq("texture") {
                    out.push_str(glsl_fn);
                    out.push('(');
                    let is_2d_sampler = if let Some((canon, is_cube)) = sampler_hit {
                        let ctor = if *is_cube { "samplerCube" } else { "sampler2D" };
                        out.push_str(ctor);
                        out.push('(');
                        out.push_str(canon);
                        out.push_str(", ");
                        out.push_str(canon);
                        out.push_str("_sampler)");
                        !*is_cube
                    } else {
                        out.push_str(first_arg);
                        false
                    };
                    if drop_third_arg || (is_2d_sampler && !vec4_varyings.is_empty()) {
                        // Find end of the 2nd (UV) argument so bare `vec4` varyings narrow cleanly
                        // and 3-arg `texSample2DBackBuffer(s, uv, res)` / `texLoad2D(s, uv, res)`
                        // drop the trailing resolution parameter for GLSL 450 `texture()`.
                        let mut end_k = comma + 1;
                        let mut d = 0usize;
                        while end_k < bytes.len() {
                            match bytes[end_k] {
                                b'(' => d += 1,
                                b')' => {
                                    if d == 0 {
                                        break;
                                    }
                                    d -= 1;
                                }
                                b',' if d == 0 => break,
                                _ => {}
                            }
                            end_k += 1;
                        }
                        let uv_arg = &src[comma + 1..end_k];
                        let fixed_uv = if is_2d_sampler && !vec4_varyings.is_empty() {
                            narrow_bare_vec4_idents_to_xy(uv_arg, &vec4_varyings)
                        } else {
                            uv_arg.to_string()
                        };
                        out.push(',');
                        out.push_str(&fixed_uv);
                        if drop_third_arg && end_k < bytes.len() && bytes[end_k] == b',' {
                            // Skip everything up to the closing `)` of this call.
                            let mut close_k = end_k + 1;
                            let mut cd = 0usize;
                            while close_k < bytes.len() {
                                match bytes[close_k] {
                                    b'(' => cd += 1,
                                    b')' => {
                                        if cd == 0 {
                                            break;
                                        }
                                        cd -= 1;
                                    }
                                    _ => {}
                                }
                                close_k += 1;
                            }
                            i = close_k;
                            continue;
                        }
                        i = end_k;
                        continue;
                    }
                    // Resume right at `,` so nested calls in remaining arguments are also rewritten.
                    i = comma;
                    continue;
                }
            }
        }

        let Some(ch) = src[i..].chars().next() else { break; };
        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

/// Replaces bare `vec4` varying identifiers (not followed by `.`) inside a 2D UV expression
/// with `<ident>.xy` so HLSL calls like `texSample2D(g_Texture0, v_TexCoord - vec2(0, v_TexCoord.w))`
/// compile cleanly in Vulkan GLSL 450 (`naga`).
fn narrow_bare_vec4_idents_to_xy(expr: &str, vec4_idents: &HashSet<&str>) -> String {
    let bytes = expr.as_bytes();
    let n = bytes.len();
    let mut out = String::with_capacity(n + 16);
    let mut i = 0;
    while i < n {
        if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
            let start = i;
            while i < n && is_ident_byte(bytes[i]) {
                i += 1;
            }
            let ident = &expr[start..i];
            let prev_is_dot = start > 0 && bytes[start - 1] == b'.';
            let mut next_non_ws = i;
            while next_non_ws < n && bytes[next_non_ws].is_ascii_whitespace() {
                next_non_ws += 1;
            }
            let next_is_dot = next_non_ws < n && bytes[next_non_ws] == b'.';
            out.push_str(ident);
            if !prev_is_dot && !next_is_dot && vec4_idents.contains(ident) {
                out.push_str(".xy");
            }
        } else {
            let ch = expr[i..].chars().next().unwrap_or('\0');
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

pub(super) fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

pub(super) fn strip_line_comment(line: &str) -> &str {
    line.split("//").next().unwrap_or(line)
}

/// Parses a trailing WE JSON metadata comment on a uniform line, e.g.:
/// `uniform float g_Speed; // {"material":"speed","default":5,"range":[0.01,20]}`
pub(super) fn parse_inline_json_comment(line: &str) -> Option<serde_json::Value> {
    let idx = line.find("//")?;
    let comment = line[idx + 2..].trim();
    let brace = comment.find('{')?;
    serde_json::from_str(&comment[brace..]).ok()
}

/// Parses `<type> <name>[optional_array] [= default];` from a declaration body.
pub(super) fn parse_simple_decl(rest: &str) -> Option<(String, String, Option<String>)> {
    let before_semi = rest.split(';').next()?.trim();
    let before_eq = before_semi.split('=').next()?.trim();
    let mut parts = before_eq.split_whitespace();
    let mut first = parts.next()?;
    // Skip optional precision / interpolation qualifiers (`highp`, `mediump`, `lowp`, `flat`, `centroid`).
    while matches!(
        first,
        "highp" | "mediump" | "lowp" | "flat" | "centroid" | "noperspective"
    ) {
        first = parts.next()?;
    }
    let glsl_type = first.to_string();
    let name_and_arr = parts.next()?;
    if let Some(bracket) = name_and_arr.find('[') {
        let name = name_and_arr[..bracket].to_string();
        let arr = name_and_arr[bracket..].to_string();
        Some((glsl_type, name, Some(arr)))
    } else {
        Some((glsl_type, name_and_arr.to_string(), None))
    }
}

