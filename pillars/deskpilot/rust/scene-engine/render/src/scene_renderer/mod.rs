//! Stage S2 + S3 layered Wallpaper Engine scene renderer backed by `wgpu` and
//! `we_shader` (clean-room WE shader -> GLSL 450 -> `naga` -> WGSL translation).
//!
//! Supports:
//! - Multi-layer orthographic compositing with transforms, parent chains, parallax, and blending.
//! - Multi-pass `effects[]` shader graphs (`effects/shine`, `effects/foliagesway`,
//!   `effects/waterwaves`, `effects/blur`, Workshop effects, etc.) with pre-allocated ping-pong
//!   and scaled FBO render targets (`_rt_HalfCompoBuffer*`, `previous`, `_rt_FullFrameBuffer`).
//! - Fullscreen composition/post-processing layers with scene framebuffer capture.
//! - Deterministic off-screen PNG export (`render_to_png`) and live multi-monitor
//!   DX12 DirectComposition swapchains (`SceneMonitorSurface`).

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::mem::size_of;
use std::path::Path;
use std::sync::Arc;

use frame_audio::{
    AudioSpectrumSnapshot, MediaMetadataSnapshot, SoundLayerSpec, SoundPlaybackMode,
};
use frame_pkg::{MdlFile, TexFile};
use frame_scene::{
    CameraPathsFile, DynamicValue, EffectDefinition, MaterialDefinition, MaterialPass,
    ModelDefinition, SceneDocument, SceneObject, SceneObjectKind, parse_vec2_str, parse_vec3_str,
};
use frame_script::{
    SceneScriptEngine, ScriptAnimOp, ScriptEffectOp, ScriptHandle, ScriptLayerInfo, ScriptLayerOp,
    ScriptSoundOp, ScriptValue,
};
use serde_json::Value;

use crate::assets::SceneAssetSource;
use crate::context::GpuContext;
use crate::error::{RenderError, Result, SurfaceAcquireFailure};
use crate::particles::{ParticleFrameContext, ParticleLayer};
use crate::puppet::PuppetRig;
use crate::text::TextQuadRenderer;
use crate::texture::GpuTexture;
use crate::timeline::{TimelineMode, TimelineTrack};
use crate::video_tex::VideoTexturePlayer;
use crate::we_shader::{
    ReflectedUniform, TranslatedShader, extract_sampler_annotations, translate_we_shader_pair,
};


mod loader;
mod pass_builders;
mod pipeline;
mod render_pass;
mod runtime;
mod shaders_math;
#[cfg(test)]
mod tests;

pub use render_pass::SceneMonitorSurface;
pub(crate) use pipeline::{
    BindGroupLayoutKey, DepthStencilKey, PipelineCachePool, PipelineLayoutKey,
    RenderPipelineKey, ShaderKey,
};
use loader::*;
use pass_builders::*;
use pipeline::*;
use runtime::*;
use shaders_math::*;

/// Internal off-screen render target format for ping-pong and FBO passes.
const OFFSCREEN_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
/// Maximum offscreen render target dimension (supports native 1440p / ultrawide / 4K sharpness
/// at 100% render scale while still bounding extreme oversized layers).
const MAX_RT_DIM: u32 = 4096;

/// Depth buffer format allocated on-demand ONLY for scenes with 3D `.mdl` meshes.
const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

/// Aspect-ratio framing mode for projecting a scene onto the display viewport.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SceneAlignment {
    /// Fill the entire monitor while preserving aspect ratio (crops overflow, WE default).
    #[default]
    Cover,
    /// Fit the entire scene inside the monitor without cropping (letterbox/pillarbox).
    Contain,
    /// Stretch the scene to exact monitor dimensions (ignores aspect ratio).
    Stretch,
    /// Render at native 1:1 orthographic units centered on the monitor.
    Center,
}

impl SceneAlignment {
    /// Parses a persisted or CLI alignment string (`cover|fill`, `contain|fit`, `stretch`, `center`).
    #[must_use]
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "contain" | "fit" => Self::Contain,
            "stretch" => Self::Stretch,
            "center" | "unscaled" => Self::Center,
            _ => Self::Cover,
        }
    }
}

/// Per-wallpaper GPU color & tone adjustments applied in the final scene composite pass (#11).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ColorAdjustments {
    /// Saturation multiplier (`0.0..=2.0`, default `1.0`; `0.0` = grayscale).
    pub saturation: f32,
    /// Hue rotation in degrees (`-180.0..=180.0`, default `0.0`).
    pub hue_deg: f32,
    /// Brightness multiplier (`0.0..=2.0`, default `1.0`).
    pub brightness: f32,
    /// Contrast multiplier (`0.0..=2.0`, default `1.0`).
    pub contrast: f32,
    /// Gamma exponent (`0.25..=2.5`, default `1.0`).
    pub gamma: f32,
}

impl Default for ColorAdjustments {
    fn default() -> Self {
        Self {
            saturation: 1.0,
            hue_deg: 0.0,
            brightness: 1.0,
            contrast: 1.0,
            gamma: 1.0,
        }
    }
}

impl ColorAdjustments {
    /// Constructs color adjustments from a persistent [`frame_scene::WallpaperDisplayOverride`].
    #[must_use]
    pub fn from_display_override(d: &frame_scene::WallpaperDisplayOverride) -> Self {
        Self {
            saturation: d.saturation.clamp(0.0, 2.0),
            hue_deg: d.hue.clamp(-180.0, 180.0),
            brightness: d.brightness.clamp(0.0, 2.0),
            contrast: d.contrast.clamp(0.0, 2.0),
            gamma: d.gamma.clamp(0.25, 2.5),
        }
    }

    /// Returns `true` when all parameters are neutral (zero-cost bypass).
    #[must_use]
    pub fn is_identity(&self) -> bool {
        (self.saturation - 1.0).abs() <= 1e-3
            && self.hue_deg.abs() <= 0.1
            && (self.brightness - 1.0).abs() <= 1e-3
            && (self.contrast - 1.0).abs() <= 1e-3
            && (self.gamma - 1.0).abs() <= 1e-3
    }

    fn to_uniform_f32s(self) -> [f32; 8] {
        [
            self.brightness.clamp(0.0, 2.0),
            self.contrast.clamp(0.0, 2.0),
            self.saturation.clamp(0.0, 2.0),
            self.hue_deg.clamp(-180.0, 180.0).to_radians(),
            self.gamma.clamp(0.25, 2.5),
            if self.is_identity() { 0.0 } else { 1.0 },
            0.0,
            0.0,
        ]
    }
}

/// User-configurable graphics quality knobs applied when loading a [`SceneRenderer`].
#[derive(Debug, Clone, PartialEq)]
pub struct SceneQualityConfig {
    /// Off-screen render target & uncompressed texture resolution scale percentage (`50..=100`).
    pub render_scale_percent: u8,
    /// Particle maximum count & emission rate percentage (`25..=100`).
    pub particle_density_percent: u8,
    /// Enable scene-wide post-processing bloom (`general.bloom`).
    pub bloom_enabled: bool,
    /// Per-light 3D shadow map tile resolution (`0` = disabled, `512` = medium, `1024` = high).
    pub shadow_tile_dim: u32,
    /// Enable planar 3D floor reflections (`_rt_Reflection`).
    pub reflections_enabled: bool,
    /// Enable on-demand half-resolution screen-space ambient occlusion (`SCENESSAO`).
    pub ssao_enabled: bool,
    /// Aspect-ratio alignment mode (`Cover`, `Contain`, `Stretch`, `Center`).
    pub alignment: SceneAlignment,
    /// Omit `SceneNode::Text` layers during rendering (used for static desktop/lock-screen stills
    /// so clocks, dates, and live readouts do not freeze at capture time).
    pub skip_text: bool,
    /// Optional per-wallpaper GPU color & tone adjustments (`Default` = zero-cost identity).
    pub color: ColorAdjustments,
    /// Optional user property overrides loaded from DeskPilot `--props <profile.json>`.
    pub user_prop_overrides: BTreeMap<String, Value>,
}

impl Default for SceneQualityConfig {
    fn default() -> Self {
        Self {
            render_scale_percent: 100,
            particle_density_percent: 100,
            bloom_enabled: true,
            shadow_tile_dim: SHADOW_TILE_DIM,
            reflections_enabled: true,
            ssao_enabled: true,
            alignment: SceneAlignment::Cover,
            skip_text: false,
            color: ColorAdjustments::default(),
            user_prop_overrides: BTreeMap::new(),
        }
    }
}

impl SceneQualityConfig {
    /// Derives scene rendering quality knobs from persistent [`frame_scene::AppSettings`].
    #[must_use]
    pub fn from_settings(s: &frame_scene::AppSettings) -> Self {
        let shadow_tile_dim = match s.shadow_quality.to_ascii_lowercase().as_str() {
            "off" => 0,
            "medium" => 512,
            _ => SHADOW_TILE_DIM,
        };
        Self {
            render_scale_percent: s.render_scale_percent.clamp(50, 100),
            particle_density_percent: s.particle_density_percent.clamp(25, 100),
            bloom_enabled: s.bloom_enabled,
            shadow_tile_dim,
            reflections_enabled: s.reflections_enabled,
            ssao_enabled: s.ssao_enabled,
            alignment: SceneAlignment::Cover,
            skip_text: false,
            color: ColorAdjustments::default(),
            user_prop_overrides: BTreeMap::new(),
        }
    }
}


/// Summary produced when loading a scene into [`SceneRenderer`].
#[derive(Debug, Clone)]
pub struct SceneLoadReport {
    /// Logical scene canvas dimensions `(width, height)`.
    pub ortho_size: (u32, u32),
    /// Number of visible drawable layers prepared for rendering.
    pub rendered_layers: usize,
    /// Number of layers skipped (with reasons: invisible, text, particles, sound, light, etc.).
    pub skipped_layers: Vec<String>,
    /// Number of unique textures uploaded directly as hardware BC1/BC2/BC3 blocks.
    pub bc_textures: usize,
    /// Number of unique textures uploaded as uncompressed RGBA8/RG8/R8.
    pub uncompressed_textures: usize,
    /// Number of shaders compiled from real WE shader sources vs fallback sprite shader.
    pub we_shaders_compiled: usize,
    /// Number of passes that fell back to the built-in sprite shader.
    pub fallback_shaders_used: usize,
    /// Number of layer/composition effects loaded and compiled into multi-pass pipelines.
    pub effects_loaded: usize,
    /// Total compiled effect shader passes across all layers.
    pub effect_passes_compiled: usize,
    /// Number of active particle emitter layers loaded.
    pub particles_loaded: usize,
    /// Number of `.mdl` puppet mesh layers loaded (Stage S5).
    pub puppets_loaded: usize,
    /// Number of 3D `.mdl` mesh objects (`objects[].model`) loaded with depth testing.
    pub models_3d_loaded: usize,
    /// Number of `Text` layers loaded and rasterized via `fontdue`.
    pub texts_loaded: usize,
    /// Number of SceneScript property scripts compiled and active.
    pub scripts_loaded: usize,
    /// Number of ambient `kind=Sound` audio layers extracted from the scene.
    pub sounds_loaded: usize,
    /// Number of dynamic `kind=Light` objects loaded for lighting uniforms.
    pub lights_loaded: usize,
    /// Any effects that could not be loaded/compiled (reported explicitly, never silent).
    pub effects_skipped: Vec<String>,
}

/// Lazy reference to an effect ping-pong RT so `ping_a`/`ping_b` are only allocated from
/// `RenderTargetPool` when an effect pass actually reads or writes them.
#[derive(Clone)]
enum LazyRtRef {
    Concrete(Arc<GpuTexture>),
    PoolSlot(usize),
}

impl LazyRtRef {
    fn resolve(
        &self,
        gpu: &GpuContext,
        rt_pool: &mut RenderTargetPool,
        rt_size: (u32, u32),
    ) -> Arc<GpuTexture> {
        match self {
            Self::Concrete(tex) => Arc::clone(tex),
            Self::PoolSlot(slot) => rt_pool.get_or_alloc(gpu, rt_size.0, rt_size.1, *slot),
        }
    }
}

struct SpriteSheetAnim {
    frames: Vec<frame_pkg::TexSpriteFrame>,
    total_duration: f32,
    page_sizes: Vec<(u32, u32)>,
    /// Optional explicit frame index set by SceneScript `getTextureAnimation().setFrame(idx)`.
    frame_override: Cell<Option<usize>>,
    /// Keep all atlas page GPU textures alive for per-page bind groups.
    _page_textures: Vec<Arc<GpuTexture>>,
}

impl SpriteSheetAnim {
    fn evaluate(&self, time_sec: f32) -> ([f32; 2], [f32; 4], usize) {
        if self.frames.is_empty() {
            return ([0.0, 0.0], [1.0, 0.0, 0.0, 1.0], 0);
        }
        let chosen = if let Some(forced) = self.frame_override.get() {
            &self.frames[forced.min(self.frames.len() - 1)]
        } else {
            let t = if self.total_duration > 1e-5 {
                time_sec.rem_euclid(self.total_duration)
            } else {
                0.0
            };
            let mut acc = 0.0f32;
            let mut picked = &self.frames[0];
            for f in &self.frames {
                let dt = if f.frame_time > 1e-4 {
                    f.frame_time
                } else {
                    1.0 / 30.0
                };
                acc += dt;
                if t < acc {
                    picked = f;
                    break;
                }
            }
            picked
        };
        let page_idx = (chosen.image_id as usize).min(self.page_sizes.len().saturating_sub(1));
        let (pw, ph) = self.page_sizes.get(page_idx).copied().unwrap_or((1, 1));
        let tw = pw.max(1) as f32;
        let th = ph.max(1) as f32;
        let trans = [chosen.x / tw, chosen.y / th];
        let rot = [
            chosen.width / tw,
            chosen.width_y / th,
            chosen.height_x / tw,
            chosen.height / th,
        ];
        (trans, rot, page_idx)
    }
}

struct AnimatedConstant {
    key: String,
    track: TimelineTrack,
    base: [f32; 4],
}

struct CompiledPass {
    pipeline: Arc<wgpu::RenderPipeline>,
    vs_uniforms: CompactStageUniforms,
    fs_uniforms: CompactStageUniforms,
    vs_ubo: Option<wgpu::Buffer>,
    fs_ubo: Option<wgpu::Buffer>,
    /// Last uploaded VS UBO bytes so static passes skip redundant per-frame `queue.write_buffer`.
    last_vs_ubo: RefCell<Vec<u8>>,
    /// Last uploaded FS UBO bytes so static passes skip redundant per-frame `queue.write_buffer`.
    last_fs_ubo: RefCell<Vec<u8>>,
    vs_layout: Arc<wgpu::BindGroupLayout>,
    vs_has_samplers: bool,
    vs_bind_group: wgpu::BindGroup,
    fs_bind_group: wgpu::BindGroup,
    /// Optional per-page fragment bind groups for multi-page `TEXS` spritesheets (`image_id > 0`).
    page_fs_bind_groups: Vec<wgpu::BindGroup>,
    textures: Vec<Arc<GpuTexture>>,
    constants: BTreeMap<String, Value>,
    /// Optional SceneScript-driven scalar `constantshadervalues` overrides evaluated per frame.
    scripted_constants: Vec<(String, ScriptHandle, Cell<f32>)>,
    /// Optional SceneScript-driven runtime effect uniform overrides (`effect.setMaterialProperty`).
    runtime_constants: RefCell<BTreeMap<String, f32>>,
    /// Optional owning effect name/file tag for `layer.getEffect(name)`.
    effect_name: Option<String>,
    /// Runtime effect visibility toggle controlled via `layer.getEffect(name).visible`.
    effect_visible: Cell<bool>,
    /// Optional timeline-keyframe animated `constantshadervalues` overrides evaluated per frame.
    animated_constants: Vec<AnimatedConstant>,
    geometry: PassGeometry,
    target: PassTarget,
    /// Optional GPU texture copies executed immediately before this pass (for explicit
    /// `command: "copy"` steps and read-write hazard snapshots such as `_rt_FullFrameBuffer`).
    pre_copies: Vec<(Arc<GpuTexture>, Arc<GpuTexture>)>,
}

struct ScriptedF32 {
    handle: ScriptHandle,
    current: Cell<f32>,
}

struct ScriptedBool {
    handle: ScriptHandle,
    current: Cell<bool>,
}

struct ScriptedVec3 {
    handle: ScriptHandle,
    current: Cell<[f32; 3]>,
}

struct ScriptedString {
    handle: ScriptHandle,
    current: RefCell<String>,
}

#[derive(Default)]
struct LayerScripts {
    visible: Option<ScriptedBool>,
    alpha: Option<ScriptedF32>,
    color: Option<ScriptedVec3>,
    origin: Option<ScriptedVec3>,
    scale: Option<ScriptedVec3>,
    angles: Option<ScriptedVec3>,
    text: Option<ScriptedString>,
    /// `(rig_layer_index, scripted_blend)` overrides for puppet `animationlayers[].blend`.
    puppet_blends: Vec<(usize, ScriptedF32)>,
}

#[derive(Default)]
struct LayerTimelines {
    visible: Option<(TimelineTrack, bool)>,
    alpha: Option<(TimelineTrack, f32)>,
    color: Option<(TimelineTrack, [f32; 3])>,
    origin: Option<(TimelineTrack, [f32; 3])>,
    scale: Option<(TimelineTrack, [f32; 3])>,
    angles: Option<(TimelineTrack, [f32; 3])>,
}

impl LayerTimelines {
    fn from_object(
        obj: &SceneObject,
        initial_visible: bool,
        origin: [f32; 3],
        scale: [f32; 3],
        angles: [f32; 3],
        color: [f32; 3],
        alpha: f32,
    ) -> Self {
        let parse = |dv: Option<&DynamicValue>| -> Option<TimelineTrack> {
            let dv = dv?;
            let anim = dv.animation_json()?;
            let track = TimelineTrack::from_animation_json(anim)?;
            // One-shot animations paired with a script referencing `getAnimation` are explicitly
            // triggered by script events (e.g. `mediaPropertiesChanged`) rather than auto-played.
            if track.mode() == TimelineMode::Single
                && dv
                    .script_binding()
                    .is_some_and(|(src, _)| src.contains("getAnimation"))
            {
                return None;
            }
            Some(track)
        };
        Self {
            visible: parse(obj.visible.as_ref()).map(|t| (t, initial_visible)),
            alpha: parse(obj.alpha.as_ref()).map(|t| (t, alpha)),
            color: parse(obj.color.as_ref()).map(|t| (t, color)),
            origin: parse(obj.origin.as_ref()).map(|t| (t, origin)),
            scale: parse(obj.scale.as_ref()).map(|t| (t, scale)),
            angles: parse(obj.angles.as_ref()).map(|t| (t, angles)),
        }
    }

    fn set_animation_frame(&self, anim_name: &str, frame: f32) {
        if let Some((t, _)) = &self.visible && t.name() == Some(anim_name) {
            t.set_frame_override(Some(frame));
        }
        if let Some((t, _)) = &self.alpha && t.name() == Some(anim_name) {
            t.set_frame_override(Some(frame));
        }
        if let Some((t, _)) = &self.color && t.name() == Some(anim_name) {
            t.set_frame_override(Some(frame));
        }
        if let Some((t, _)) = &self.origin && t.name() == Some(anim_name) {
            t.set_frame_override(Some(frame));
        }
        if let Some((t, _)) = &self.scale && t.name() == Some(anim_name) {
            t.set_frame_override(Some(frame));
        }
        if let Some((t, _)) = &self.angles && t.name() == Some(anim_name) {
            t.set_frame_override(Some(frame));
        }
    }

    const fn has_any(&self) -> bool {
        self.visible.is_some()
            || self.alpha.is_some()
            || self.color.is_some()
            || self.origin.is_some()
            || self.scale.is_some()
            || self.angles.is_some()
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_to(
        &self,
        time_sec: f32,
        visible: &Cell<bool>,
        alpha: &Cell<f32>,
        color: &Cell<[f32; 3]>,
        origin: &Cell<[f32; 3]>,
        scale: &Cell<[f32; 3]>,
        angles: &Cell<[f32; 3]>,
    ) {
        if let Some((t, base)) = &self.visible {
            let v = t.eval_f32(time_sec, if *base { 1.0 } else { 0.0 });
            visible.set(v >= 0.5);
        }
        if let Some((t, base)) = &self.alpha {
            alpha.set(t.eval_f32(time_sec, *base).clamp(0.0, 1.0));
        }
        if let Some((t, base)) = &self.color {
            color.set(t.eval_vec3(time_sec, *base));
        }
        if let Some((t, base)) = &self.origin {
            origin.set(t.eval_vec3(time_sec, *base));
        }
        if let Some((t, base)) = &self.scale {
            scale.set(t.eval_vec3(time_sec, *base));
        }
        if let Some((t, base)) = &self.angles {
            angles.set(t.eval_vec3(time_sec, *base));
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_overridden_to(
        &self,
        time_sec: f32,
        visible: &Cell<bool>,
        alpha: &Cell<f32>,
        color: &Cell<[f32; 3]>,
        origin: &Cell<[f32; 3]>,
        scale: &Cell<[f32; 3]>,
        angles: &Cell<[f32; 3]>,
    ) {
        if let Some((t, base)) = &self.visible
            && t.has_frame_override()
        {
            let v = t.eval_f32(time_sec, if *base { 1.0 } else { 0.0 });
            visible.set(v >= 0.5);
        }
        if let Some((t, base)) = &self.alpha
            && t.has_frame_override()
        {
            alpha.set(t.eval_f32(time_sec, *base).clamp(0.0, 1.0));
        }
        if let Some((t, base)) = &self.color
            && t.has_frame_override()
        {
            color.set(t.eval_vec3(time_sec, *base));
        }
        if let Some((t, base)) = &self.origin
            && t.has_frame_override()
        {
            origin.set(t.eval_vec3(time_sec, *base));
        }
        if let Some((t, base)) = &self.scale
            && t.has_frame_override()
        {
            scale.set(t.eval_vec3(time_sec, *base));
        }
        if let Some((t, base)) = &self.angles
            && t.has_frame_override()
        {
            angles.set(t.eval_vec3(time_sec, *base));
        }
    }
}

struct PreparedParticleNode {
    name: String,
    visible: Cell<bool>,
    origin: Cell<[f32; 3]>,
    scale: Cell<[f32; 3]>,
    angles: Cell<[f32; 3]>,
    parent_transform: Cell<Mat4>,
    color: Cell<[f32; 3]>,
    alpha: Cell<f32>,
    timelines: LayerTimelines,
    scripts: LayerScripts,
    layer: Box<ParticleLayer>,
}

/// Zero-GPU-allocation controller node for hidden (`visible: false`) scene objects that execute
/// SceneScripts or timeline animations driving `shared.*` state or timers.
struct PreparedScriptController {
    name: String,
    visible: Cell<bool>,
    origin: Cell<[f32; 3]>,
    scale: Cell<[f32; 3]>,
    angles: Cell<[f32; 3]>,
    color: Cell<[f32; 3]>,
    alpha: Cell<f32>,
    timelines: LayerTimelines,
    scripts: LayerScripts,
}

struct PreparedTextLayer {
    name: String,
    visible: Cell<bool>,
    origin: Cell<[f32; 3]>,
    scale: Cell<[f32; 3]>,
    angles: Cell<[f32; 3]>,
    parent_transform: Cell<Mat4>,
    parallax_depth: [f32; 2],
    color: Cell<[f32; 3]>,
    brightness: f32,
    alpha: Cell<f32>,
    runtime_text: RefCell<Option<String>>,
    renderer: TextQuadRenderer,
    timelines: LayerTimelines,
    scripts: LayerScripts,
}

struct PreparedPuppetChannelmap {
    submesh: PreparedModelSubmesh,
    target_rt: Arc<GpuTexture>,
    ortho: Mat4,
}

struct PreparedLayer {
    name: String,
    visible: Cell<bool>,
    origin: Cell<[f32; 3]>,
    scale: Cell<[f32; 3]>,
    angles: Cell<[f32; 3]>,
    parent_transform: Cell<Mat4>,
    local_ortho: Mat4,
    parallax_depth: [f32; 2],
    color: Cell<[f32; 3]>,
    brightness: f32,
    alpha: Cell<f32>,
    fullscreen: bool,
    /// True for `"sprite"` billboard objects (camera-facing world quad, e.g. `billboard4` sun flare).
    is_billboard_sprite: bool,
    /// True when `"camerarelative": true` offsets this layer's world origin by `eye_position`.
    camera_relative: bool,
    /// True for non-fullscreen audio visualizer compose layers (e.g. `Simple_Audio_Bars`) that can
    /// be skipped cleanly when audio is silent.
    skip_when_silent: bool,
    /// If `Some(rt)`, copy the current `scene_rt` into `rt` before executing this layer's passes.
    capture_scene_into: Option<Arc<GpuTexture>>,
    /// If `Some((rt, color))`, clear `rt` to `color` before executing this non-fullscreen compose layer's passes.
    clear_rt_before_passes: Option<(Arc<GpuTexture>, wgpu::Color)>,
    /// If `Some((rt, shared))`, this layer is never drawn: copy its finished image from the pooled
    /// `rt` into `shared`, which other layers sample as `_rt_imageLayerComposite_<id>`.
    composite_into: Option<(Arc<GpuTexture>, Arc<GpuTexture>)>,
    vertex_buffer: wgpu::Buffer,
    /// Optional unpadded `[0..1]` UV quad matching `vertex_buffer`'s pixel bounds (allocated only
    /// when `primary_tex.uv_scale != [1.0, 1.0]` so downstream effect passes never re-apply padding).
    unpadded_vertex_buffer: Option<wgpu::Buffer>,
    /// Full un-downscaled layer RT resolution `[rt_w, rt_h]` for `g_TexelSize` on downscaled FBO passes.
    rt_size: [f32; 2],
    /// Optional `.mdl` puppet mesh vertex/index buffers and skeletal rig evaluator (Stage S5).
    puppet_vb: Option<wgpu::Buffer>,
    puppet_ib: Option<wgpu::Buffer>,
    puppet_index_count: u32,
    puppet_rig: Option<PuppetRig>,
    /// Optional secondary `.mdl` puppet channelmap overlays (`puppettexturechannels`)
    /// rendered in texture space onto `ping_a` right after the base atlas pass.
    secondary_puppets: Vec<PreparedPuppetChannelmap>,
    /// Optional `TEXS` animated spritesheet frames & multi-page atlas metadata.
    spritesheet: Option<SpriteSheetAnim>,
    /// Optional live `Text` rasterizer backing an effect-bearing `Text` layer (`obj.effects` non-empty).
    text_source: Option<(TextQuadRenderer, RefCell<Option<String>>)>,
    timelines: LayerTimelines,
    scripts: LayerScripts,
    passes: Vec<CompiledPass>,
}

struct SceneBlitPass {
    pipeline: wgpu::RenderPipeline,
    bind_group: wgpu::BindGroup,
    _color_buffer: wgpu::Buffer,
}

struct PendingGlassReadback {
    width: u32,
    height: u32,
    padded_bpr: u32,
    rx: std::sync::mpsc::Receiver<std::result::Result<(), wgpu::BufferAsyncError>>,
}

struct DirectCaptureIntermediate {
    width: u32,
    height: u32,
    rt: GpuTexture,
    blit: SceneBlitPass,
}

struct GlassShmReadbackCache {
    width: u32,
    height: u32,
    padded_bpr: u32,
    target: wgpu::Texture,
    view: wgpu::TextureView,
    readback: wgpu::Buffer,
    direct_capture: Option<DirectCaptureIntermediate>,
    scratch_bgra: Vec<u8>,
    pending: Option<PendingGlassReadback>,
}

struct SceneBloomPass {
    bloom_rt: Arc<GpuTexture>,
    extract_h_pipeline: wgpu::RenderPipeline,
    extract_h_bg: wgpu::BindGroup,
    blur_v_add_pipeline: wgpu::RenderPipeline,
    blur_v_add_bg: wgpu::BindGroup,
}

struct PreparedModelSubmesh {
    vertex_buffer: wgpu::Buffer,
    index_buffer: wgpu::Buffer,
    index_count: u32,
    pass: CompiledPass,
}

struct PreparedModel3D {
    name: String,
    visible: Cell<bool>,
    origin: Cell<[f32; 3]>,
    scale: Cell<[f32; 3]>,
    angles: Cell<[f32; 3]>,
    parent_transform: Cell<Mat4>,
    parallax_depth: [f32; 2],
    color: Cell<[f32; 3]>,
    brightness: f32,
    alpha: Cell<f32>,
    reflected: bool,
    cast_shadow: bool,
    puppet_rig: Option<PuppetRig>,
    timelines: LayerTimelines,
    scripts: LayerScripts,
    submeshes: Vec<PreparedModelSubmesh>,
}

struct DepthTarget {
    size: (u32, u32),
    _texture: wgpu::Texture,
    view: wgpu::TextureView,
}

struct ShadowMapPass {
    atlas_dim: u32,
    tile_dim: u32,
    depth_tex: Arc<GpuTexture>,
    depth_attach: DepthTarget,
    pipeline: wgpu::RenderPipeline,
    ubo: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
}

/// On-demand half-resolution screen-space ambient occlusion pass (`SCENESSAO`).
struct SsaoPass {
    size: (u32, u32),
    depth_tex: Arc<GpuTexture>,
    depth_attach: DepthTarget,
    depth_pipeline: wgpu::RenderPipeline,
    depth_ubo: wgpu::Buffer,
    depth_bg: wgpu::BindGroup,
    ao_tex: Arc<GpuTexture>,
    ao_pipeline: wgpu::RenderPipeline,
    ao_bg: wgpu::BindGroup,
}

struct DynamicImageTemplate {
    vertex_buffer: wgpu::Buffer,
    spritesheet: Option<SpriteSheetAnim>,
    pass: CompiledPass,
}

enum DynamicAssetTemplate {
    Image(Box<DynamicImageTemplate>),
    Particle(Box<ParticleLayer>),
}

struct DynamicImageInstance {
    name: String,
    template_key: String,
    sort_index: Option<usize>,
    visible: bool,
    origin: [f32; 3],
    scale: [f32; 3],
    angles: [f32; 3],
    color: [f32; 3],
    alpha: f32,
    vs_ubo: Option<wgpu::Buffer>,
    vs_bind_group: Option<wgpu::BindGroup>,
}

struct DynamicParticleInstance {
    name: String,
    sort_index: Option<usize>,
    visible: bool,
    layer: Box<ParticleLayer>,
}

enum DynamicSceneNode {
    Image(DynamicImageInstance),
    Particle(DynamicParticleInstance),
}

impl DynamicSceneNode {
    fn name(&self) -> &str {
        match self {
            Self::Image(i) => &i.name,
            Self::Particle(p) => &p.name,
        }
    }

    fn sort_index(&self) -> Option<usize> {
        match self {
            Self::Image(i) => i.sort_index,
            Self::Particle(p) => p.sort_index,
        }
    }

    fn set_sort_index(&mut self, idx: usize) {
        match self {
            Self::Image(i) => i.sort_index = Some(idx),
            Self::Particle(p) => p.sort_index = Some(idx),
        }
    }
}

enum SceneNode {
    Image(Box<PreparedLayer>),
    Model3D(Box<PreparedModel3D>),
    Particle(Box<PreparedParticleNode>),
    Text(Box<PreparedTextLayer>),
    ScriptController(Box<PreparedScriptController>),
}

/// Transform hierarchy entry for a scene object with an `id`, enabling live per-frame
/// parent-child and `.mdl` `MDAT` puppet-attachment transform resolution.
struct SceneTransformEntry {
    parent_id: Option<u64>,
    attachment: Option<String>,
    node_index: Option<usize>,
    static_local: Cell<Mat4>,
}

struct TransformEvalScratch {
    world_mats: Vec<Mat4>,
    visit_state: Vec<u8>,
    blend_overrides: Vec<Option<f32>>,
}

/// Multi-layer, multi-pass, 3D mesh, particle, puppet, text, light, sound, and SceneScript Wallpaper Engine scene renderer.
pub struct SceneRenderer {
    ortho_width: f32,
    ortho_height: f32,
    alignment: SceneAlignment,
    skip_text: bool,
    camera_mode: SceneCameraMode,
    camera_path: Option<CompiledCameraPath>,
    zoom: f32,
    clear_color: wgpu::Color,
    clear_enabled: bool,
    ambient_color: [f32; 3],
    skylight_color: [f32; 3],
    fog_distance_color: [f32; 3],
    fog_distance_params: [f32; 4],
    lights: Vec<SceneLight>,
    parallax_enabled: bool,
    parallax_amount: f32,
    parallax_delay: f32,
    parallax_mouse_influence: f32,
    parallax_cursor: Cell<[f32; 2]>,
    target_format: wgpu::TextureFormat,
    has_depth: bool,
    depth_target: RefCell<Option<DepthTarget>>,
    reflection_target: Option<(Arc<GpuTexture>, DepthTarget)>,
    shadow_map: Option<ShadowMapPass>,
    ssao_pass: Option<SsaoPass>,
    video_textures: Vec<(Arc<GpuTexture>, VideoTexturePlayer)>,
    ndc_quad_vb: wgpu::Buffer,
    scene_rt: Option<Arc<GpuTexture>>,
    refract_bg_rt: Option<Arc<GpuTexture>>,
    scene_blit: Option<SceneBlitPass>,
    scene_bloom: Option<SceneBloomPass>,
    bloom_rt_populated: Cell<bool>,
    nodes: Vec<SceneNode>,
    node_doc_indices: Vec<usize>,
    transform_entries: Vec<SceneTransformEntry>,
    transform_by_id: HashMap<u64, usize>,
    node_parents: Vec<Option<(u64, Option<String>)>>,
    has_parented_nodes: bool,
    transform_scratch: RefCell<TransformEvalScratch>,
    dynamic_templates: HashMap<String, DynamicAssetTemplate>,
    dynamic_nodes: RefCell<Vec<DynamicSceneNode>>,
    pending_layer_ops: RefCell<Vec<ScriptLayerOp>>,
    pending_sound_triggers: RefCell<Vec<String>>,
    pending_sound_ops: RefCell<Vec<ScriptSoundOp>>,
    dyn_seed_counter: Cell<u64>,
    sound_specs: Vec<SoundLayerSpec>,
    uses_audio: bool,
    uses_media: bool,
    uses_pointer_buttons: bool,
    uses_pointer_position: bool,
    audio_spectrum: RefCell<AudioSpectrumSnapshot>,
    script_engine: Option<RefCell<SceneScriptEngine>>,
    last_time_sec: Cell<Option<f32>>,
    last_pointer: Cell<Option<[f32; 2]>>,
    pointer_state: Cell<[f32; 4]>,
    ubo_scratch: RefCell<Vec<u8>>,
    glass_shm_cache: RefCell<Option<GlassShmReadbackCache>>,
    report: SceneLoadReport,
}
