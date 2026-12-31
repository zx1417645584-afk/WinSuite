//! Clean-room Wallpaper Engine shader dialect -> GLSL 450 -> `naga` IR -> WGSL translator.
//!
//! Translates WE's GLSL/HLSL hybrid (`#include`, `// [COMBO]`, `CAST2/3/4`, `mul()`,
//! `texSample2D`, `attribute`, `varying`, `gl_FragColor`, standalone `uniform`s)
//! into strict Vulkan GLSL 450 and validates + emits WGSL via `naga`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::path::PathBuf;
use std::sync::OnceLock;

use naga::back::wgsl;
use naga::front::glsl::{self, Frontend};
use naga::valid::{Capabilities, ValidationFlags, Validator};
use serde::{Deserialize, Serialize};

mod glsl_rewrite;
mod hlsl_wgsl_patch;
mod preprocess;

#[cfg(test)]
mod tests;

use self::glsl_rewrite::{
    parse_inline_json_comment, parse_simple_decl, rewrite_to_glsl_450, strip_line_comment,
};
use self::hlsl_wgsl_patch::patch_wgsl_uniform_scalar_arrays;
use self::preprocess::{expand_includes, extract_combo_defaults, preprocess_conditionals};

/// Bump whenever `we_shader.rs` translation/reflection semantics change so stale disk entries invalidate.
const SHADER_CACHE_VERSION: &str = "v4";

/// Shader pipeline stage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WeShaderStage {
    /// Vertex shader (`.vert`).
    Vertex,
    /// Fragment shader (`.frag`).
    Fragment,
}

/// Extracted metadata for a non-sampler uniform hoisted into `layout(std140, binding = 0)`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReflectedUniform {
    /// Uniform identifier (e.g. `g_ModelViewProjectionMatrix`, `g_Time`, `g_Brightness`).
    pub name: String,
    /// GLSL type string (e.g. `mat4`, `vec4`, `float`).
    pub glsl_type: String,
    /// Optional array suffix (e.g. `[4]`).
    pub array_suffix: Option<String>,
    /// Exact byte offset inside the `std140` uniform buffer (reflected from `naga` IR).
    pub offset: u32,
    /// Exact byte size of this member (reflected from `naga` IR).
    pub size: u32,
    /// Optional `"material"` key from trailing WE JSON comment (`// {"material":"raylength",...}`).
    pub material_key: Option<String>,
    /// Optional `"default"` value from trailing WE JSON comment (`// {"default":0.4}`).
    pub default_value: Option<serde_json::Value>,
}

/// Extracted metadata for a `sampler2D`/`samplerCube` split into `(texture, sampler)` bindings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReflectedSampler {
    /// Sampler identifier (e.g. `g_Texture0`).
    pub name: String,
    /// Bind group (`set`) index (`0` for vertex, `1` for fragment).
    pub group: u32,
    /// Binding index for `texture2D`/`textureCube`.
    pub texture_binding: u32,
    /// Binding index for `sampler`.
    pub sampler_binding: u32,
    /// Whether this binding is a cubemap (`samplerCube`).
    pub is_cube: bool,
    /// Optional `"default"` texture path from trailing WE JSON comment (e.g. `"util/noise"`).
    pub default_texture: Option<String>,
    /// Optional `"combo"` macro activated when this texture slot is bound (e.g. `"MASK"`).
    pub combo_name: Option<String>,
}

/// Lightweight sampler annotation discovered before full preprocessing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SamplerAnnotation {
    /// Sampler slot index (`0` for `g_Texture0`, `1` for `g_Texture1`, ...).
    pub slot: usize,
    /// Optional `"combo"` macro name (e.g. `"MASK"`).
    pub combo_name: Option<String>,
    /// Optional `"default"` texture path (e.g. `"util/noise"`, `"util/clouds_256"`).
    pub default_texture: Option<String>,
}

/// Scans vertex + fragment WE shader sources for `uniform sampler2D g_TextureN; // { ... }`
/// annotations so callers can resolve default textures and texture-driven combo toggles
/// (such as `MASK=1` when slot 1 is bound) before translation.
#[must_use]
pub fn extract_sampler_annotations(vert_source: &str, frag_source: &str) -> Vec<SamplerAnnotation> {
    let mut by_slot: BTreeMap<usize, SamplerAnnotation> = BTreeMap::new();
    for src in [vert_source, frag_source] {
        for raw_line in src.lines() {
            let code_only = strip_line_comment(raw_line).trim();
            if let Some(rest) = code_only.strip_prefix("uniform ")
                && let Some((ty, name, _)) = parse_simple_decl(rest)
                && matches!(
                    ty.as_str(),
                    "sampler2D" | "samplerCube" | "sampler2DBackBuffer" | "sampler2DComparison"
                )
                && let Some(slot) = name
                    .strip_prefix("g_Texture")
                    .and_then(|s| s.parse::<usize>().ok())
            {
                let meta = parse_inline_json_comment(raw_line);
                let combo_name = meta
                    .as_ref()
                    .and_then(|v| v.get("combo"))
                    .and_then(|v| v.as_str())
                    .map(ToString::to_string);
                let default_texture = meta
                    .as_ref()
                    .and_then(|v| v.get("default"))
                    .and_then(|v| v.as_str())
                    .map(ToString::to_string);
                let entry = by_slot.entry(slot).or_insert_with(|| SamplerAnnotation {
                    slot,
                    combo_name: None,
                    default_texture: None,
                });
                if entry.combo_name.is_none() {
                    entry.combo_name = combo_name;
                }
                if entry.default_texture.is_none() {
                    entry.default_texture = default_texture;
                }
            }
        }
    }
    by_slot.into_values().collect()
}

/// Successfully translated and `naga`-validated shader output.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranslatedShader {
    /// Generated GLSL 450 source fed into `naga` (omitted from disk cache for compactness).
    #[serde(default, skip_serializing)]
    pub glsl_450: String,
    /// Validated WGSL output ready for `wgpu::ShaderSource::Wgsl`.
    pub wgsl: String,
    /// Bind group index (`0` for vertex, `1` for fragment).
    pub bind_group: u32,
    /// Non-sampler uniforms packed in binding 0 (`_WeUniforms`).
    pub uniforms: Vec<ReflectedUniform>,
    /// Total byte span of the `std140` uniform buffer (`0` if `uniforms` is empty).
    pub uniform_buffer_size: u32,
    /// Split `texture2D`/`sampler` bindings.
    pub samplers: Vec<ReflectedSampler>,
    /// Extracted `// [COMBO]` defaults.
    pub discovered_combos: BTreeMap<String, i64>,
    /// Assigned inter-stage `@location(N)` map for `varying`s (pass VS map into FS).
    pub varying_locations: BTreeMap<String, u32>,
    /// Declared GLSL type for each `varying` (used to adapt VS `vec4` -> FS `vec2`/`vec3` mismatches).
    pub varying_types: BTreeMap<String, String>,
    /// Assigned vertex input `@location(N)` map for `attribute`s (vertex stage only).
    pub attribute_locations: BTreeMap<String, u32>,
}

/// Error returned during WE shader translation or `naga` validation.
#[derive(Debug)]
pub enum ShaderTranslateError {
    /// Failed to resolve an `#include` file.
    MissingInclude(String),
    /// `naga` GLSL 450 parser error.
    GlslParse {
        /// Human-readable error message.
        message: String,
        /// Generated GLSL 450 (for diagnostics).
        glsl_450: String,
    },
    /// `naga` IR validation error.
    NagaValidate {
        /// Validation error string.
        message: String,
        /// Generated GLSL 450.
        glsl_450: String,
    },
    /// `naga` WGSL codegen error.
    WgslEmit(String),
}

impl fmt::Display for ShaderTranslateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingInclude(inc) => write!(f, "Missing shader #include `{inc}`"),
            Self::GlslParse { message, .. } => write!(f, "GLSL parse error: {message}"),
            Self::NagaValidate { message, .. } => write!(f, "naga validation error: {message}"),
            Self::WgslEmit(msg) => write!(f, "WGSL emit error: {msg}"),
        }
    }
}

impl std::error::Error for ShaderTranslateError {}

/// Translates a Wallpaper Engine shader source string into validated WGSL via `naga`.
///
/// `include_resolver` resolves `#include "foo.h"` paths against scene `.pkg` + local WE `assets/shaders/`.
pub fn translate_we_shader<F>(
    source: &str,
    stage: WeShaderStage,
    combos: &BTreeMap<String, i64>,
    varying_locations: Option<&BTreeMap<String, u32>>,
    include_resolver: F,
) -> Result<TranslatedShader, ShaderTranslateError>
where
    F: Fn(&str) -> Option<String>,
{
    translate_we_shader_with_vs_types(
        source,
        stage,
        combos,
        varying_locations,
        None,
        include_resolver,
    )
}

fn translate_we_shader_with_vs_types<F>(
    source: &str,
    stage: WeShaderStage,
    combos: &BTreeMap<String, i64>,
    varying_locations: Option<&BTreeMap<String, u32>>,
    vs_varying_types: Option<&BTreeMap<String, String>>,
    include_resolver: F,
) -> Result<TranslatedShader, ShaderTranslateError>
where
    F: Fn(&str) -> Option<String>,
{
    // 1. Expand `#include` directives recursively & collect `// [COMBO]` default macros.
    let mut visited = HashSet::new();
    let expanded = expand_includes(source, &include_resolver, &mut visited, 0)?;

    // Fast path: check disk-backed translated WGSL + reflection cache (bypassed in unit tests
    // and when `FRAME_DISABLE_SHADER_CACHE=1` is set).
    let cache_path = shader_cache_file_path(
        stage,
        &expanded,
        combos,
        varying_locations,
        vs_varying_types,
    );
    if let Some(ref path) = cache_path
        && let Ok(bytes) = std::fs::read(path)
        && let Ok(cached) = serde_json::from_slice::<TranslatedShader>(&bytes)
    {
        return Ok(cached);
    }

    let discovered_combos = extract_combo_defaults(&expanded);
    let mut defines: HashMap<String, i64> = HashMap::new();
    defines.insert("GLSL".to_string(), 1);
    defines.insert("HLSL".to_string(), 0);
    defines.insert("HIGHPRECISION".to_string(), 1);
    for (k, v) in &discovered_combos {
        defines.insert(k.clone(), *v);
    }
    for (k, v) in combos {
        defines.insert(k.clone(), *v);
    }

    // 2. Evaluate `#if` / `#ifdef` / `#ifndef` / `#elif` / `#else` / `#endif` conditionals
    //    so only active declarations get rewritten into UBOs / inputs / outputs.
    let active_src = preprocess_conditionals(&expanded, &mut defines);

    // 3. Rewrite legacy WE declarations (`uniform`, `attribute`, `varying`, `gl_FragColor`)
    //    into Vulkan GLSL 450 layout qualifiers.
    let bind_group = match stage {
        WeShaderStage::Vertex => 0,
        WeShaderStage::Fragment => 1,
    };
    let rewritten = rewrite_to_glsl_450(
        &active_src,
        stage,
        bind_group,
        varying_locations,
        vs_varying_types,
        &discovered_combos,
        combos,
    );
    let glsl_450 = rewritten.glsl;
    let mut uniforms = rewritten.uniforms;
    let samplers = rewritten.samplers;
    let final_varyings = rewritten.varying_locations;
    let final_varying_types = rewritten.varying_types;
    let attribute_locations = rewritten.attribute_locations;

    // 4. Parse GLSL 450 -> naga IR -> validate -> emit WGSL.
    let naga_stage = match stage {
        WeShaderStage::Vertex => naga::ShaderStage::Vertex,
        WeShaderStage::Fragment => naga::ShaderStage::Fragment,
    };
    let (glsl_450, module, info) = match parse_and_validate(naga_stage, &glsl_450) {
        Ok((module, info)) => (glsl_450, module, info),
        // Workshop effects lean on HLSL implicit conversions that GLSL rejects: spell them out
        // and retry, keeping the original diagnostics if that does not help either.
        Err(err) => {
            let retry = crate::hlsl_implicit::legalize(&glsl_450).and_then(|fixed| {
                parse_and_validate(naga_stage, &fixed)
                    .map(|(module, info)| (fixed, module, info))
                    .map_err(|e| e.to_string())
            });
            match retry {
                Ok(fixed) => fixed,
                Err(why) => {
                    tracing::debug!("HLSL implicit-conversion retry failed: {why}");
                    return Err(err);
                }
            }
        }
    };

    // Extract exact std140 offsets and total uniform buffer span directly from naga IR.
    let uniform_buffer_size = reflect_ubo_layout(&module, &mut uniforms);

    let raw_wgsl = wgsl::write_string(&module, &info, wgsl::WriterFlags::empty())
        .map_err(|e| ShaderTranslateError::WgslEmit(e.to_string()))?;
    let wgsl = patch_wgsl_uniform_scalar_arrays(&raw_wgsl, &uniforms);

    let translated = TranslatedShader {
        glsl_450,
        wgsl,
        bind_group,
        uniforms,
        uniform_buffer_size,
        samplers,
        discovered_combos,
        varying_locations: final_varyings,
        varying_types: final_varying_types,
        attribute_locations,
    };
    if let Some(ref path) = cache_path
        && let Some(parent) = path.parent()
        && std::fs::create_dir_all(parent).is_ok()
        && let Ok(json) = serde_json::to_vec(&translated)
    {
        let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
        if std::fs::write(&tmp, &json).is_ok() {
            let _ = std::fs::rename(&tmp, path);
        }
    }
    Ok(translated)
}

fn parse_and_validate(
    stage: naga::ShaderStage,
    glsl_450: &str,
) -> Result<(naga::Module, naga::valid::ModuleInfo), ShaderTranslateError> {
    let module = Frontend::default()
        .parse(&glsl::Options::from(stage), glsl_450)
        .map_err(|errs| ShaderTranslateError::GlslParse {
            message: errs
                .errors
                .iter()
                .take(3)
                .map(|e| format!("{:?}: {}", e.meta, e.kind))
                .collect::<Vec<_>>()
                .join("; "),
            glsl_450: glsl_450.to_string(),
        })?;
    let info = Validator::new(ValidationFlags::all(), Capabilities::all())
        .validate(&module)
        .map_err(|err| ShaderTranslateError::NagaValidate {
            message: err.emit_to_string(glsl_450),
            glsl_450: glsl_450.to_string(),
        })?;
    Ok((module, info))
}

fn shader_cache_dir() -> Option<&'static PathBuf> {
    static DIR: OnceLock<Option<PathBuf>> = OnceLock::new();
    DIR.get_or_init(|| {
        if cfg!(test) || std::env::var_os("FRAME_DISABLE_SHADER_CACHE").is_some() {
            return None;
        }
        #[cfg(not(target_os = "linux"))]
        let base = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        #[cfg(target_os = "linux")]
        let base = frame_scene::linux_paths::cache_home()?;
        Some(base.join("DeskPilot").join("scene-shader-cache"))
    })
    .as_ref()
}

fn shader_cache_file_path(
    stage: WeShaderStage,
    expanded: &str,
    combos: &BTreeMap<String, i64>,
    varying_locations: Option<&BTreeMap<String, u32>>,
    vs_varying_types: Option<&BTreeMap<String, String>>,
) -> Option<PathBuf> {
    let dir = shader_cache_dir()?;
    let (h1, h2) =
        compute_shader_cache_hash(stage, expanded, combos, varying_locations, vs_varying_types);
    let prefix = match stage {
        WeShaderStage::Vertex => "vs",
        WeShaderStage::Fragment => "fs",
    };
    Some(dir.join(format!(
        "{SHADER_CACHE_VERSION}_{prefix}_{h1:016x}{h2:016x}.json"
    )))
}

fn compute_shader_cache_hash(
    stage: WeShaderStage,
    expanded: &str,
    combos: &BTreeMap<String, i64>,
    varying_locations: Option<&BTreeMap<String, u32>>,
    vs_varying_types: Option<&BTreeMap<String, String>>,
) -> (u64, u64) {
    let mut h1: u64 = 0xcbf2_9ce4_8422_2325;
    let mut h2: u64 = 0x8422_2325_cbf2_9ce4;
    let mut feed = |bytes: &[u8]| {
        for &b in bytes {
            h1 ^= u64::from(b);
            h1 = h1.wrapping_mul(0x0100_0000_01b3);
            h2 = h2.wrapping_mul(0x0000_0100_0000_01b3) ^ u64::from(b).wrapping_add(0x9e37);
        }
        h1 ^= 0xff;
        h2 ^= 0x55;
    };
    feed(SHADER_CACHE_VERSION.as_bytes());
    feed(&[match stage {
        WeShaderStage::Vertex => 1,
        WeShaderStage::Fragment => 2,
    }]);
    feed(&(expanded.len() as u64).to_le_bytes());
    feed(expanded.as_bytes());
    for (k, v) in combos {
        feed(k.as_bytes());
        feed(&v.to_le_bytes());
    }
    if let Some(vlocs) = varying_locations {
        for (k, v) in vlocs {
            feed(k.as_bytes());
            feed(&v.to_le_bytes());
        }
    }
    if let Some(vtypes) = vs_varying_types {
        for (k, v) in vtypes {
            feed(k.as_bytes());
            feed(v.as_bytes());
        }
    }
    (h1, h2)
}

/// Convenience helper that translates a vertex + fragment shader pair while aligning
/// discovered `// [COMBO]` defaults and inter-stage `varying` `@location` indices between them.
pub fn translate_we_shader_pair<F>(
    vert_source: &str,
    frag_source: &str,
    combos: &BTreeMap<String, i64>,
    include_resolver: F,
) -> Result<(TranslatedShader, TranslatedShader), ShaderTranslateError>
where
    F: Fn(&str) -> Option<String>,
{
    // Merge `// [COMBO]` defaults across both stages so VS and FS never diverge on conditional varyings.
    let mut shared_combos = extract_combo_defaults(vert_source);
    for (k, v) in extract_combo_defaults(frag_source) {
        shared_combos.entry(k).or_insert(v);
    }
    for (k, v) in combos {
        shared_combos.insert(k.clone(), *v);
    }

    let vs = translate_we_shader(
        vert_source,
        WeShaderStage::Vertex,
        &shared_combos,
        None,
        &include_resolver,
    )?;
    let fs = translate_we_shader_with_vs_types(
        frag_source,
        WeShaderStage::Fragment,
        &shared_combos,
        Some(&vs.varying_locations),
        Some(&vs.varying_types),
        &include_resolver,
    )?;
    Ok((vs, fs))
}

fn reflect_ubo_layout(module: &naga::Module, uniforms: &mut [ReflectedUniform]) -> u32 {
    if uniforms.is_empty() {
        return 0;
    }
    for (_, ty) in module.types.iter() {
        if ty.name.as_deref() == Some("_WeUniforms")
            && let naga::TypeInner::Struct { members, span } = &ty.inner
        {
            for member in members {
                if let Some(m_name) = member.name.as_deref()
                    && let Some(u) = uniforms.iter_mut().find(|u| {
                        u.name == m_name || m_name.strip_prefix("_we_ubo_") == Some(u.name.as_str())
                    })
                {
                    u.offset = member.offset;
                    u.size = module.types[member.ty].inner.size(module.to_ctx());
                }
            }
            return *span;
        }
    }
    0
}

