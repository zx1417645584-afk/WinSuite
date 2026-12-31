//! Module 4 In-Window Monochrome Obsidian Overlay Modals:
//! 1. Native 4K 10-Slider Shader Tuner (pack-aware captions + live throttled apply + reset)
//! 2. Per-Wallpaper Effects Modal (`project.json` properties + SHA-256 sidecar atomic save)
//! 3. Global Engine Settings Modal (`Renderer\config.json` FPS/render scale/quality/audio)

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use crate::config_store::ConfigStore;
use crate::layout::{DEFAULT_WIN_H, DEFAULT_WIN_W, Rect};
use crate::renderer::{FontWeight, FramePainter, TextAlign, TextStyle, VerticalAlign};
use crate::shell::ShellCursor;
use crate::theme::{Color, ThemePalette};
use crate::wallpaper_store::{
    EngineSettings, WallpaperPropDef, WallpaperPropKind, save_engine_settings_atomic,
    save_wallpaper_profile_atomic,
};
use crate::widgets::{ButtonState, ButtonVariant, LumeButton, LumeSlider, LumeSwitch, ScrollView, ToastKind};

const MAX_CARD_W: f32 = 780.0;
const MAX_CARD_H: f32 = 620.0;
const CARD_RADIUS: f32 = 16.0;
const HEADER_H: f32 = 58.0;
const FOOTER_H: f32 = 62.0;
const NATIVE_APPLY_THROTTLE: Duration = Duration::from_millis(150);

/// Actions emitted by [`WallpaperModalHost`] for the parent view/shell to execute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModalAction {
    None,
    Close,
    ApplyNativeShader,
    SaveAndApplyEffects {
        project_json_path: PathBuf,
        profile_path: PathBuf,
    },
    SaveAndApplyEngine(EngineSettings),
    ShowToast(String, ToastKind),
}

/// Pack-specific Chinese captions for the 10 Native 4K OpenGL shader sliders.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NativeShaderCaptions {
    pub left_header: &'static str,
    pub right_header: &'static str,
    pub labels: [&'static str; 10],
}

/// Static key & numeric range metadata for each of the 10 `NativeWallpaper.*` sliders.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NativeShaderSpec {
    pub key: &'static str,
    pub min: f64,
    pub max: f64,
    pub step: f64,
    pub default_val: f64,
}

/// Exact 10 `NativeWallpaper` JSON keys and numeric ranges (all default `1.00×`).
pub const NATIVE_SHADER_SPECS: [NativeShaderSpec; 10] = [
    NativeShaderSpec {
        key: "ShipScale",
        min: 0.70,
        max: 1.35,
        step: 0.05,
        default_val: 1.00,
    },
    NativeShaderSpec {
        key: "WaveSpeed",
        min: 0.00,
        max: 2.50,
        step: 0.05,
        default_val: 1.00,
    },
    NativeShaderSpec {
        key: "WaveHeight",
        min: 0.20,
        max: 2.20,
        step: 0.05,
        default_val: 1.00,
    },
    NativeShaderSpec {
        key: "Turbulence",
        min: 0.00,
        max: 2.20,
        step: 0.05,
        default_val: 1.00,
    },
    NativeShaderSpec {
        key: "FoamStrength",
        min: 0.00,
        max: 2.00,
        step: 0.05,
        default_val: 1.00,
    },
    NativeShaderSpec {
        key: "CloudSpeed",
        min: 0.00,
        max: 2.50,
        step: 0.05,
        default_val: 1.00,
    },
    NativeShaderSpec {
        key: "SparkleStrength",
        min: 0.00,
        max: 2.50,
        step: 0.05,
        default_val: 1.00,
    },
    NativeShaderSpec {
        key: "RockStrength",
        min: 0.00,
        max: 2.50,
        step: 0.05,
        default_val: 1.00,
    },
    NativeShaderSpec {
        key: "BobStrength",
        min: 0.00,
        max: 2.50,
        step: 0.05,
        default_val: 1.00,
    },
    NativeShaderSpec {
        key: "SailWind",
        min: 0.00,
        max: 2.50,
        step: 0.05,
        default_val: 1.00,
    },
];

/// Returns exact pack-aware column headers and 10 slider labels for the given native pack ID.
pub fn captions_for_pack(pack_id: &str) -> NativeShaderCaptions {
    match pack_id.trim().to_ascii_lowercase().as_str() {
        "shinkai" => NativeShaderCaptions {
            left_header: "地球与构图参数",
            right_header: "星空与人物律动",
            labels: [
                "人物构图比例",
                "地球自转流速",
                "城市灯光亮度",
                "云层湍流浓度",
                "大气气辉与余晖",
                "天穹云雾飘移",
                "星空与流星闪耀",
                "人物微倾律动",
                "轻盈呼吸起伏",
                "微风发丝裙摆",
            ],
        },
        "gargantua" => NativeShaderCaptions {
            left_header: "黑洞与吸积盘参数",
            right_header: "宇宙背景与镜头",
            labels: [
                "黑洞视野缩放",
                "吸积盘旋转流速",
                "吸积盘亮度强度",
                "等离子湍流纹理",
                "光子环辉光",
                "星际尘埃流速",
                "深空星海闪烁",
                "镜头水平漂移",
                "镜头垂直漂移",
                "重力晕眩微风",
            ],
        },
        "aurora" => NativeShaderCaptions {
            left_header: "极光与冰湖参数",
            right_header: "星空与极光律动",
            labels: [
                "画面视野比例",
                "湖面波纹流速",
                "波纹倒影起伏",
                "极光帘幕湍流",
                "极光色彩辉光",
                "极光飘动速率",
                "星空与水面星辉",
                "镜头微倾幅值",
                "镜头呼吸幅度",
                "极光丝缕风速",
            ],
        },
        "cosmic" => NativeShaderCaptions {
            left_header: "星云与视差参数",
            right_header: "星空与色彩律动",
            labels: [
                "星域景深缩放",
                "星海漂移速度",
                "地平线流光强度",
                "星云域扭曲度",
                "金色星尘辉光",
                "星云流动速率",
                "双层星辰闪耀",
                "视差水平偏移",
                "视差垂直偏移",
                "星风扰动强度",
            ],
        },
        _ => NativeShaderCaptions {
            left_header: "构图与海浪流场参数",
            right_header: "星云闪烁与船身动效",
            labels: [
                "船体远近比例",
                "全海面浪纹流速",
                "海浪涌动起伏",
                "浪纹随机变化",
                "细腻浪纹与白沫",
                "夜空云层流速",
                "星空与倒影闪耀",
                "船身左右摇晃",
                "船身上下起伏",
                "海贼旗微风",
            ],
        },
    }
}

/// Active wallpaper overlay modal state.
#[derive(Debug, Clone)]
pub enum WallpaperModal {
    NativeShader {
        pack_id: String,
        pack_title: String,
        values: [f64; 10],
        last_apply_at: Option<Instant>,
    },
    Effects {
        title: String,
        project_json_path: PathBuf,
        props: Vec<WallpaperPropDef>,
        values: Map<String, Value>,
    },
    Engine {
        settings: EngineSettings,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FooterKind {
    Reset,
    ApplyEffects,
    ApplyEngine,
    Close,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HitTarget {
    CloseX,
    Footer(FooterKind),
    NativeSlider(usize),
    EffectBool(usize),
    EffectSlider(usize),
    EffectComboSeg(usize, usize),
    EffectComboCycle(usize, i32),
    EffectColorPreset(usize, usize),
    EngineFps(u32),
    EngineRenderScale,
    EngineResolution(usize),
    EngineBloom(usize),
    EngineShadows(usize),
    EngineToggle(usize),
    EngineGpu(usize),
    EnginePriority(usize),
    EngineVolume,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveDrag {
    NativeSlider(usize),
    EffectSlider(usize),
    EngineRenderScale,
    EngineVolume,
}

#[derive(Debug, Clone)]
struct ModalLayout {
    card: Rect,
    header: Rect,
    close_btn: Rect,
    body_vp: Rect,
    footer: Rect,
    content_height: f32,
    footer_btns: Vec<(FooterKind, &'static str, ButtonVariant, Rect)>,
    hits: Vec<(HitTarget, Rect)>,
}

const FPS_PRESETS: [u32; 3] = [30, 60, 120];
const RESOLUTION_OPTS: [(&str, &str); 3] = [
    ("full", "全分辨率"),
    ("half", "半分辨率"),
    ("quarter", "1/4 分辨率"),
];
const BLOOM_OPTS: [(&str, &str); 3] = [
    ("disabled", "关闭"),
    ("enabled", "开启"),
    ("ultra", "极致"),
];
const SHADOW_OPTS: [(&str, &str); 3] = [
    ("disabled", "关闭"),
    ("medium", "中等"),
    ("high", "高"),
];
const GPU_OPTS: [(&str, &str); 2] = [
    ("highperf", "高性能独显"),
    ("lowpower", "节能核显"),
];
const PRIORITY_OPTS: [(&str, &str); 2] = [
    ("normal", "标准"),
    ("below_normal", "低于标准"),
];

const COLOR_PRESETS: [(&str, Color); 8] = [
    ("雾白", Color::from_rgb(0xEF, 0xEF, 0xF2)),
    ("银灰", Color::from_rgb(0x9C, 0xA3, 0xAF)),
    ("炭黑", Color::from_rgb(0x1C, 0x1E, 0x24)),
    ("暖沙", Color::from_rgb(0xD6, 0xC2, 0xA3)),
    ("冰青", Color::from_rgb(0x7C, 0xB8, 0xC9)),
    ("苔绿", Color::from_rgb(0x6D, 0xA8, 0x87)),
    ("琥珀", Color::from_rgb(0xD4, 0xA0, 0x5B)),
    ("暮红", Color::from_rgb(0xC9, 0x7A, 0x7E)),
];

/// Stateful host managing the active in-window wallpaper modal, scroll physics, switch
/// transitions, slider drag capture, and Monochrome Obsidian painting.
#[derive(Debug, Clone)]
pub struct WallpaperModalHost {
    active: Option<WallpaperModal>,
    scroll: ScrollView,
    last_viewport: Rect,
    hovered: Option<HitTarget>,
    pressed: Option<HitTarget>,
    active_drag: Option<ActiveDrag>,
    effects_switches: HashMap<String, LumeSwitch>,
    engine_switches: [LumeSwitch; 5],
    #[cfg(test)]
    engine_config_override: Option<PathBuf>,
}

impl Default for WallpaperModalHost {
    fn default() -> Self {
        Self::new()
    }
}

impl WallpaperModalHost {
    pub fn new() -> Self {
        Self {
            active: None,
            scroll: ScrollView::new(),
            last_viewport: Rect::new(0.0, 0.0, DEFAULT_WIN_W, DEFAULT_WIN_H),
            hovered: None,
            pressed: None,
            active_drag: None,
            effects_switches: HashMap::new(),
            engine_switches: [LumeSwitch::new(false); 5],
            #[cfg(test)]
            engine_config_override: None,
        }
    }

    #[inline]
    pub fn is_open(&self) -> bool {
        self.active.is_some()
    }

    #[inline]
    pub fn active(&self) -> Option<&WallpaperModal> {
        self.active.as_ref()
    }

    pub fn open_native_shader(
        &mut self,
        pack_id: impl Into<String>,
        pack_title: impl Into<String>,
        store: &ConfigStore,
    ) {
        let mut values = [1.00_f64; 10];
        for (i, spec) in NATIVE_SHADER_SPECS.iter().enumerate() {
            let raw = store.get_f64(("NativeWallpaper", spec.key), spec.default_val);
            values[i] = snap_f64(raw, spec.min, spec.max, spec.step);
        }
        self.active = Some(WallpaperModal::NativeShader {
            pack_id: pack_id.into(),
            pack_title: pack_title.into(),
            values,
            last_apply_at: None,
        });
        self.reset_interaction_state();
    }

    pub fn open_effects(
        &mut self,
        title: impl Into<String>,
        project_json_path: PathBuf,
        props: Vec<WallpaperPropDef>,
        values: Map<String, Value>,
    ) {
        self.effects_switches.clear();
        for prop in &props {
            if matches!(prop.kind, WallpaperPropKind::Bool) && !prop.key.is_empty() {
                let checked = read_prop_bool(&values, prop);
                self.effects_switches
                    .insert(prop.key.clone(), LumeSwitch::new(checked));
            }
        }
        self.active = Some(WallpaperModal::Effects {
            title: title.into(),
            project_json_path,
            props,
            values,
        });
        self.reset_interaction_state();
    }

    pub fn open_engine(&mut self, settings: EngineSettings) {
        self.sync_engine_switches(&settings, true);
        self.active = Some(WallpaperModal::Engine { settings });
        self.reset_interaction_state();
    }

    pub fn close(&mut self) {
        self.active = None;
        self.reset_interaction_state();
    }

    #[inline]
    pub fn is_dragging(&self) -> bool {
        self.is_open() && (self.scroll.dragging_thumb || self.active_drag.is_some())
    }

    pub fn has_active_animations(&self) -> bool {
        let Some(modal) = self.active.as_ref() else {
            return false;
        };
        if (self.scroll.target_y - self.scroll.scroll_y).abs() >= ScrollView::STOP_EPSILON_PX {
            return true;
        }
        match modal {
            WallpaperModal::NativeShader { .. } => false,
            WallpaperModal::Effects { .. } => self.effects_switches.values().any(switch_animating),
            WallpaperModal::Engine { .. } => self.engine_switches.iter().any(switch_animating),
        }
    }

    pub fn step_animations(&mut self, dt_sec: f32) -> bool {
        let Some(modal) = self.active.as_ref() else {
            return false;
        };
        let mut animating = self.scroll.step_animation(dt_sec);
        match modal {
            WallpaperModal::NativeShader { .. } => {}
            WallpaperModal::Effects { .. } => {
                for sw in self.effects_switches.values_mut() {
                    if sw.step(dt_sec) {
                        animating = true;
                    }
                }
            }
            WallpaperModal::Engine { .. } => {
                for sw in &mut self.engine_switches {
                    if sw.step(dt_sec) {
                        animating = true;
                    }
                }
            }
        }
        animating
    }

    pub fn cursor_at(&self, px: f32, py: f32) -> ShellCursor {
        if !self.is_open() {
            return ShellCursor::Arrow;
        }
        if self.is_dragging() {
            return ShellCursor::Hand;
        }
        let Some(layout) = self.current_layout(self.last_viewport) else {
            return ShellCursor::Arrow;
        };
        if layout.close_btn.contains(px, py)
            || layout.footer_btns.iter().any(|(_, _, _, r)| r.contains(px, py))
            || self.scroll.thumb_rect(layout.body_vp).is_some_and(|r| r.contains(px, py))
        {
            return ShellCursor::Hand;
        }
        if layout.body_vp.contains(px, py)
            && layout.hits.iter().any(|(_, r)| r.contains(px, py))
        {
            return ShellCursor::Hand;
        }
        ShellCursor::Arrow
    }

    pub fn on_wheel(&mut self, viewport: Rect, delta_lines: f32, px: f32, py: f32) -> bool {
        if !self.is_open() {
            return false;
        }
        self.last_viewport = viewport;
        if let Some(layout) = self.current_layout(viewport) {
            self.scroll
                .set_bounds(layout.body_vp.h, layout.content_height);
            if layout.card.contains(px, py) {
                self.scroll.on_wheel(delta_lines);
            }
        }
        true
    }

    pub fn on_pointer_move(
        &mut self,
        px: f32,
        py: f32,
        store: &mut ConfigStore,
    ) -> (bool, Vec<ModalAction>) {
        if !self.is_open() {
            return (false, Vec::new());
        }
        let mut actions = Vec::new();
        let Some(layout) = self.current_layout(self.last_viewport) else {
            return (true, actions);
        };
        self.scroll
            .set_bounds(layout.body_vp.h, layout.content_height);

        if self.scroll.on_pointer_move(layout.body_vp, px, py) && self.scroll.dragging_thumb {
            return (true, actions);
        }

        if let Some(drag) = self.active_drag {
            self.apply_slider_drag(drag, &layout, px, store, &mut actions);
            return (true, actions);
        }

        self.hovered = hit_test(&layout, px, py);
        (true, actions)
    }

    pub fn on_pointer_down(
        &mut self,
        px: f32,
        py: f32,
        store: &mut ConfigStore,
    ) -> (bool, Vec<ModalAction>) {
        if !self.is_open() {
            return (false, Vec::new());
        }
        let mut actions = Vec::new();
        let Some(layout) = self.current_layout(self.last_viewport) else {
            return (true, actions);
        };
        self.scroll
            .set_bounds(layout.body_vp.h, layout.content_height);

        // Clicking dark scrim outside modal card closes the modal cleanly.
        if !layout.card.contains(px, py) {
            self.close();
            actions.push(ModalAction::Close);
            return (true, actions);
        }

        if self.scroll.on_pointer_down(layout.body_vp, px, py) {
            return (true, actions);
        }

        let target = hit_test(&layout, px, py);
        self.pressed = target;
        self.hovered = target;

        let Some(hit) = target else {
            return (true, actions);
        };

        match hit {
            HitTarget::CloseX | HitTarget::Footer(FooterKind::Close) => {
                self.close();
                actions.push(ModalAction::Close);
            }
            HitTarget::Footer(FooterKind::Reset) => {
                self.handle_reset(store, &mut actions);
            }
            HitTarget::Footer(FooterKind::ApplyEffects) => {
                self.handle_apply_effects(&mut actions);
            }
            HitTarget::Footer(FooterKind::ApplyEngine) => {
                self.handle_apply_engine(&mut actions);
            }
            HitTarget::NativeSlider(idx) => {
                self.active_drag = Some(ActiveDrag::NativeSlider(idx));
                self.apply_slider_drag(ActiveDrag::NativeSlider(idx), &layout, px, store, &mut actions);
            }
            HitTarget::EffectSlider(idx) => {
                self.active_drag = Some(ActiveDrag::EffectSlider(idx));
                self.apply_slider_drag(ActiveDrag::EffectSlider(idx), &layout, px, store, &mut actions);
            }
            HitTarget::EngineRenderScale => {
                self.active_drag = Some(ActiveDrag::EngineRenderScale);
                self.apply_slider_drag(ActiveDrag::EngineRenderScale, &layout, px, store, &mut actions);
            }
            HitTarget::EngineVolume => {
                self.active_drag = Some(ActiveDrag::EngineVolume);
                self.apply_slider_drag(ActiveDrag::EngineVolume, &layout, px, store, &mut actions);
            }
            HitTarget::EffectBool(idx) => {
                if let Some(WallpaperModal::Effects { props, values, .. }) = self.active.as_mut() {
                    if let Some(prop) = props.get(idx) {
                        let next = !read_prop_bool(values, prop);
                        values.insert(prop.key.clone(), Value::Bool(next));
                        self.effects_switches
                            .entry(prop.key.clone())
                            .or_insert_with(|| LumeSwitch::new(!next))
                            .set_checked(next);
                    }
                }
            }
            HitTarget::EffectComboSeg(prop_idx, opt_idx) => {
                if let Some(WallpaperModal::Effects { props, values, .. }) = self.active.as_mut() {
                    if let Some(prop) = props.get(prop_idx) {
                        if let WallpaperPropKind::Combo { options } = &prop.kind {
                            if let Some((val_str, _)) = options.get(opt_idx) {
                                values.insert(prop.key.clone(), Value::String(val_str.clone()));
                            }
                        }
                    }
                }
            }
            HitTarget::EffectComboCycle(prop_idx, delta) => {
                if let Some(WallpaperModal::Effects { props, values, .. }) = self.active.as_mut() {
                    if let Some(prop) = props.get(prop_idx) {
                        if let WallpaperPropKind::Combo { options } = &prop.kind {
                            if !options.is_empty() {
                                let cur = read_prop_str(values, prop);
                                let cur_idx = options
                                    .iter()
                                    .position(|(v, _)| v == &cur)
                                    .unwrap_or(0) as isize;
                                let len = options.len() as isize;
                                let next_idx = ((cur_idx + delta as isize).rem_euclid(len)) as usize;
                                values.insert(
                                    prop.key.clone(),
                                    Value::String(options[next_idx].0.clone()),
                                );
                            }
                        }
                    }
                }
            }
            HitTarget::EffectColorPreset(prop_idx, preset_idx) => {
                if let Some(WallpaperModal::Effects { props, values, .. }) = self.active.as_mut() {
                    if let (Some(prop), Some((_, col))) =
                        (props.get(prop_idx), COLOR_PRESETS.get(preset_idx))
                    {
                        values.insert(prop.key.clone(), Value::String(format_we_color(*col)));
                    }
                }
            }
            HitTarget::EngineFps(fps) => {
                if let Some(WallpaperModal::Engine { settings }) = self.active.as_mut() {
                    settings.fps = fps;
                }
            }
            HitTarget::EngineResolution(idx) => {
                if let (Some(WallpaperModal::Engine { settings }), Some((val, _))) =
                    (self.active.as_mut(), RESOLUTION_OPTS.get(idx))
                {
                    settings.resolution = (*val).to_string();
                }
            }
            HitTarget::EngineBloom(idx) => {
                if let (Some(WallpaperModal::Engine { settings }), Some((val, _))) =
                    (self.active.as_mut(), BLOOM_OPTS.get(idx))
                {
                    settings.post_processing = (*val).to_string();
                }
            }
            HitTarget::EngineShadows(idx) => {
                if let (Some(WallpaperModal::Engine { settings }), Some((val, _))) =
                    (self.active.as_mut(), SHADOW_OPTS.get(idx))
                {
                    settings.shadows = (*val).to_string();
                }
            }
            HitTarget::EngineGpu(idx) => {
                if let (Some(WallpaperModal::Engine { settings }), Some((val, _))) =
                    (self.active.as_mut(), GPU_OPTS.get(idx))
                {
                    settings.gpu_preference = (*val).to_string();
                }
            }
            HitTarget::EnginePriority(idx) => {
                if let (Some(WallpaperModal::Engine { settings }), Some((val, _))) =
                    (self.active.as_mut(), PRIORITY_OPTS.get(idx))
                {
                    settings.process_priority = (*val).to_string();
                }
            }
            HitTarget::EngineToggle(idx) => {
                if let Some(WallpaperModal::Engine { settings }) = self.active.as_mut() {
                    let next = match idx {
                        0 => {
                            settings.reflection = !settings.reflection;
                            settings.reflection
                        }
                        1 => {
                            settings.high_precision_timer = !settings.high_precision_timer;
                            settings.high_precision_timer
                        }
                        2 => {
                            settings.pause_on_occluded = !settings.pause_on_occluded;
                            settings.pause_on_occluded
                        }
                        3 => {
                            settings.pause_vram = !settings.pause_vram;
                            settings.pause_vram
                        }
                        4 => {
                            settings.video_audio_output = !settings.video_audio_output;
                            settings.video_audio_output
                        }
                        _ => false,
                    };
                    if let Some(sw) = self.engine_switches.get_mut(idx) {
                        sw.set_checked(next);
                    }
                }
            }
        }

        (true, actions)
    }

    pub fn on_pointer_up(&mut self, store: &mut ConfigStore) -> (bool, Vec<ModalAction>) {
        if !self.is_open() {
            return (false, Vec::new());
        }
        let mut actions = Vec::new();
        self.pressed = None;
        self.scroll.on_pointer_up();

        if let Some(drag) = self.active_drag.take() {
            if matches!(drag, ActiveDrag::NativeSlider(_)) {
                if let Some(WallpaperModal::NativeShader {
                    values,
                    last_apply_at,
                    ..
                }) = self.active.as_mut()
                {
                    for (i, spec) in NATIVE_SHADER_SPECS.iter().enumerate() {
                        store.set_f64(("NativeWallpaper", spec.key), round_2(values[i]));
                    }
                    *last_apply_at = Some(Instant::now());
                    match store.save_atomic() {
                        Ok(()) => actions.push(ModalAction::ApplyNativeShader),
                        Err(e) => actions.push(ModalAction::ShowToast(
                            format!("保存原生壁纸参数失败: {e}"),
                            ToastKind::Error,
                        )),
                    }
                }
            }
        }
        (true, actions)
    }

    pub fn paint(
        &mut self,
        painter: &mut FramePainter<'_>,
        viewport: Rect,
        palette: &ThemePalette,
    ) {
        if !self.is_open() || viewport.is_empty() {
            return;
        }
        self.last_viewport = viewport;

        let Some(mut layout) = self.current_layout(viewport) else {
            return;
        };
        self.scroll
            .set_bounds(layout.body_vp.h, layout.content_height);
        if let Some(recomputed) = self.current_layout(viewport) {
            layout = recomputed;
        }

        let is_light = palette.is_light();

        // 1. Dark translucent scrim (`rgba(0, 0, 0, 0.58)`).
        painter.fill_rect(viewport, Color::from_rgba(0, 0, 0, 148));

        // 2. Centered Obsidian rounded card + soft elevation shadow.
        painter.draw_soft_shadow(layout.card, CARD_RADIUS, palette.shadow_color, 22.0, 8.0);
        let card_bg = if is_light {
            palette.card_bg
        } else {
            Color::from_rgb(0x16, 0x18, 0x1D)
        };
        let card_border = if is_light {
            palette.card_rim
        } else {
            Color::from_rgba(255, 255, 255, 28)
        };
        painter.fill_rounded_rect(layout.card, CARD_RADIUS, card_bg);
        painter.stroke_rounded_rect(layout.card, CARD_RADIUS, card_border, 1.0);

        // 3. Header (Title, Subtitle, Close X)
        let (title, subtitle) = self.header_copy();
        let title_rect = Rect::new(
            layout.header.x + 22.0,
            layout.header.y + 10.0,
            (layout.header.w - 72.0).max(0.0),
            22.0,
        );
        let sub_rect = Rect::new(
            layout.header.x + 22.0,
            layout.header.y + 33.0,
            (layout.header.w - 72.0).max(0.0),
            16.0,
        );
        painter.draw_text(
            &title,
            title_rect,
            TextStyle::new(15.5)
                .with_weight(FontWeight::SemiBold)
                .with_align(TextAlign::Leading)
                .with_valign(VerticalAlign::Center),
            palette.fg_primary,
        );
        painter.draw_text(
            &subtitle,
            sub_rect,
            TextStyle::new(11.5)
                .with_weight(FontWeight::Regular)
                .with_align(TextAlign::Leading)
                .with_valign(VerticalAlign::Center),
            palette.fg_muted,
        );

        let close_hov = self.hovered == Some(HitTarget::CloseX);
        if close_hov {
            let bg = if is_light {
                Color::from_rgba(24, 25, 29, 18)
            } else {
                Color::from_rgba(255, 255, 255, 22)
            };
            painter.fill_rounded_rect(layout.close_btn, 8.0, bg);
        }
        let cx = layout.close_btn.center_x();
        let cy = layout.close_btn.center_y();
        let x_col = if close_hov {
            palette.fg_primary
        } else {
            palette.fg_secondary
        };
        painter.draw_line(cx - 4.5, cy - 4.5, cx + 4.5, cy + 4.5, x_col, 1.5);
        painter.draw_line(cx + 4.5, cy - 4.5, cx - 4.5, cy + 4.5, x_col, 1.5);

        painter.draw_line(
            layout.card.x + 1.0,
            layout.header.bottom(),
            layout.card.right() - 1.0,
            layout.header.bottom(),
            palette.divider,
            1.0,
        );

        // 4. Scrollable body clipped strictly to `body_vp`
        painter.push_clip(layout.body_vp);
        match self.active.as_ref() {
            Some(WallpaperModal::NativeShader {
                pack_id, values, ..
            }) => {
                self.paint_native_shader_body(painter, &layout, palette, pack_id, values);
            }
            Some(WallpaperModal::Effects { props, values, .. }) => {
                self.paint_effects_body(painter, &layout, palette, props, values);
            }
            Some(WallpaperModal::Engine { settings }) => {
                self.paint_engine_body(painter, &layout, palette, settings);
            }
            None => {}
        }
        painter.pop_clip();

        self.scroll.paint_scrollbar(painter, layout.body_vp, palette);

        // 5. Footer divider + buttons
        painter.draw_line(
            layout.card.x + 1.0,
            layout.footer.y,
            layout.card.right() - 1.0,
            layout.footer.y,
            palette.divider,
            1.0,
        );
        for &(kind, label, variant, rect) in &layout.footer_btns {
            let state = ButtonState {
                hovered: self.hovered == Some(HitTarget::Footer(kind)),
                pressed: self.pressed == Some(HitTarget::Footer(kind)),
                disabled: false,
            };
            LumeButton::paint(painter, rect, label, variant, false, state, palette);
        }
    }

    // -----------------------------------------------------------------------
    // Internal helpers
    // -----------------------------------------------------------------------

    fn reset_interaction_state(&mut self) {
        self.scroll.jump_to(0.0);
        self.scroll.on_pointer_up();
        self.hovered = None;
        self.pressed = None;
        self.active_drag = None;
    }

    fn sync_engine_switches(&mut self, s: &EngineSettings, immediate: bool) {
        let vals = [
            s.reflection,
            s.high_precision_timer,
            s.pause_on_occluded,
            s.pause_vram,
            s.video_audio_output,
        ];
        for (sw, v) in self.engine_switches.iter_mut().zip(vals) {
            if immediate {
                sw.set_checked_immediate(v);
            } else {
                sw.set_checked(v);
            }
        }
    }

    fn header_copy(&self) -> (String, String) {
        match self.active.as_ref() {
            Some(WallpaperModal::NativeShader {
                pack_title,
                pack_id,
                ..
            }) => (
                format!("原生 4K 渲染参数 · {pack_title}"),
                format!("实时调节 10 项着色器流场与动效参数（包 ID: {pack_id}）"),
            ),
            Some(WallpaperModal::Effects { title, props, .. }) => {
                let editable = props
                    .iter()
                    .filter(|p| !matches!(p.kind, WallpaperPropKind::Group))
                    .count();
                (
                    format!("壁纸动效参数 · {title}"),
                    format!("共 {editable} 项可调属性，保存后写入独立配置档案"),
                )
            }
            Some(WallpaperModal::Engine { .. }) => (
                "壁纸引擎全局设置".to_string(),
                "调整帧率、渲染缩放、光影特效、GPU 调度与音频输出".to_string(),
            ),
            None => (String::new(), String::new()),
        }
    }

    fn current_layout(&self, viewport: Rect) -> Option<ModalLayout> {
        let modal = self.active.as_ref()?;
        Some(compute_layout(modal, viewport, self.scroll.scroll_y))
    }

    fn apply_slider_drag(
        &mut self,
        drag: ActiveDrag,
        layout: &ModalLayout,
        px: f32,
        store: &mut ConfigStore,
        actions: &mut Vec<ModalAction>,
    ) {
        let target = match drag {
            ActiveDrag::NativeSlider(i) => HitTarget::NativeSlider(i),
            ActiveDrag::EffectSlider(i) => HitTarget::EffectSlider(i),
            ActiveDrag::EngineRenderScale => HitTarget::EngineRenderScale,
            ActiveDrag::EngineVolume => HitTarget::EngineVolume,
        };
        let Some((_, rect)) = layout.hits.iter().find(|(t, _)| *t == target) else {
            return;
        };
        let frac = slider_frac_at(*rect, px);

        match drag {
            ActiveDrag::NativeSlider(idx) => {
                if let Some(WallpaperModal::NativeShader {
                    values,
                    last_apply_at,
                    ..
                }) = self.active.as_mut()
                {
                    if let Some(spec) = NATIVE_SHADER_SPECS.get(idx) {
                        let next = snap_f64(
                            spec.min + (frac as f64) * (spec.max - spec.min),
                            spec.min,
                            spec.max,
                            spec.step,
                        );
                        let changed = (next - values[idx]).abs() > 1e-4;
                        values[idx] = next;
                        store.set_f64(("NativeWallpaper", spec.key), round_2(next));
                        if changed {
                            let due = last_apply_at
                                .map_or(true, |t| t.elapsed() >= NATIVE_APPLY_THROTTLE);
                            if due {
                                *last_apply_at = Some(Instant::now());
                                actions.push(ModalAction::ApplyNativeShader);
                            }
                        }
                    }
                }
            }
            ActiveDrag::EffectSlider(idx) => {
                if let Some(WallpaperModal::Effects { props, values, .. }) = self.active.as_mut() {
                    if let Some(prop) = props.get(idx) {
                        if let WallpaperPropKind::Slider { min, max, step } = prop.kind {
                            let next =
                                snap_f64(min + (frac as f64) * (max - min), min, max, step);
                            let clean = clean_slider_json(next, step);
                            values.insert(prop.key.clone(), clean);
                        }
                    }
                }
            }
            ActiveDrag::EngineRenderScale => {
                if let Some(WallpaperModal::Engine { settings }) = self.active.as_mut() {
                    let raw = 50.0 + (frac as f64) * 50.0;
                    let snapped = snap_f64(raw, 50.0, 100.0, 5.0).round() as u8;
                    settings.render_scale = snapped.clamp(50, 100);
                }
            }
            ActiveDrag::EngineVolume => {
                if let Some(WallpaperModal::Engine { settings }) = self.active.as_mut() {
                    let v = (frac * 100.0).round() as u32;
                    settings.wallpaper_volume = v.min(100);
                }
            }
        }
    }

    fn handle_reset(&mut self, store: &mut ConfigStore, actions: &mut Vec<ModalAction>) {
        match self.active.as_mut() {
            Some(WallpaperModal::NativeShader {
                values,
                last_apply_at,
                ..
            }) => {
                for (i, spec) in NATIVE_SHADER_SPECS.iter().enumerate() {
                    values[i] = spec.default_val;
                    store.set_f64(("NativeWallpaper", spec.key), spec.default_val);
                }
                *last_apply_at = Some(Instant::now());
                match store.save_atomic() {
                    Ok(()) => {
                        actions.push(ModalAction::ApplyNativeShader);
                        actions.push(ModalAction::ShowToast(
                            "已重置 10 项原生壁纸参数为 1.00×".to_string(),
                            ToastKind::Success,
                        ));
                    }
                    Err(e) => {
                        actions.push(ModalAction::ShowToast(
                            format!("重置参数写入失败: {e}"),
                            ToastKind::Error,
                        ));
                    }
                }
            }
            Some(WallpaperModal::Effects { props, values, .. }) => {
                values.clear();
                for prop in props.iter() {
                    if !prop.key.is_empty() && !matches!(prop.kind, WallpaperPropKind::Group) {
                        values.insert(prop.key.clone(), prop.default_value.clone());
                        if matches!(prop.kind, WallpaperPropKind::Bool) {
                            let def_b = json_as_bool(Some(&prop.default_value)).unwrap_or(false);
                            self.effects_switches
                                .entry(prop.key.clone())
                                .or_insert_with(|| LumeSwitch::new(def_b))
                                .set_checked(def_b);
                        }
                    }
                }
                actions.push(ModalAction::ShowToast(
                    "已恢复壁纸默认动效参数".to_string(),
                    ToastKind::Info,
                ));
            }
            Some(WallpaperModal::Engine { settings }) => {
                let defaults = EngineSettings::default();
                *settings = defaults.clone();
                self.sync_engine_switches(&defaults, false);
                actions.push(ModalAction::ShowToast(
                    "已恢复引擎默认设置（点击保存后生效）".to_string(),
                    ToastKind::Info,
                ));
            }
            None => {}
        }
    }

    fn handle_apply_effects(&mut self, actions: &mut Vec<ModalAction>) {
        let Some(WallpaperModal::Effects {
            project_json_path,
            values,
            ..
        }) = self.active.as_ref()
        else {
            return;
        };
        let proj = project_json_path.clone();
        match save_wallpaper_profile_atomic(&proj, values) {
            Ok(profile_path) => {
                actions.push(ModalAction::SaveAndApplyEffects {
                    project_json_path: proj,
                    profile_path,
                });
                actions.push(ModalAction::ShowToast(
                    "壁纸动效参数已保存并应用".to_string(),
                    ToastKind::Success,
                ));
                self.close();
            }
            Err(e) => {
                actions.push(ModalAction::ShowToast(e, ToastKind::Error));
            }
        }
    }

    fn handle_apply_engine(&mut self, actions: &mut Vec<ModalAction>) {
        let Some(WallpaperModal::Engine { settings }) = self.active.as_ref() else {
            return;
        };
        let snapshot = settings.clone();
        let save_res = self.save_engine_settings(&snapshot);
        match save_res {
            Ok(()) => {
                actions.push(ModalAction::SaveAndApplyEngine(snapshot));
                actions.push(ModalAction::ShowToast(
                    "壁纸引擎全局设置已保存并生效".to_string(),
                    ToastKind::Success,
                ));
                self.close();
            }
            Err(e) => {
                actions.push(ModalAction::ShowToast(
                    format!("保存引擎设置失败: {e}"),
                    ToastKind::Error,
                ));
            }
        }
    }

    fn save_engine_settings(&self, settings: &EngineSettings) -> Result<(), String> {
        #[cfg(test)]
        if let Some(ref path) = self.engine_config_override {
            return crate::wallpaper_store::save_engine_settings_atomic_to(path, settings);
        }
        save_engine_settings_atomic(settings)
    }

    // -----------------------------------------------------------------------
    // Body painters
    // -----------------------------------------------------------------------

    fn paint_native_shader_body(
        &self,
        painter: &mut FramePainter<'_>,
        layout: &ModalLayout,
        palette: &ThemePalette,
        pack_id: &str,
        values: &[f64; 10],
    ) {
        let captions = captions_for_pack(pack_id);
        let inner_x = layout.body_vp.x + 20.0;
        let inner_w = (layout.body_vp.w - 48.0).max(200.0);
        let col_gap = 16.0;
        let col_w = (inner_w - col_gap) * 0.5;
        let top_y = layout.body_vp.y + 16.0 - self.scroll.scroll_y;
        let col_h = 338.0;

        for col in 0..2 {
            let cx = inner_x + (col as f32) * (col_w + col_gap);
            let card = Rect::new(cx, top_y, col_w, col_h);
            paint_section_card(painter, card, palette);

            let hdr = if col == 0 {
                captions.left_header
            } else {
                captions.right_header
            };
            painter.draw_text(
                hdr,
                Rect::new(card.x + 14.0, card.y + 12.0, card.w - 28.0, 20.0),
                TextStyle::new(13.0)
                    .with_weight(FontWeight::SemiBold)
                    .with_align(TextAlign::Leading)
                    .with_valign(VerticalAlign::Center),
                palette.fg_primary,
            );
            painter.draw_line(
                card.x + 14.0,
                card.y + 38.0,
                card.right() - 14.0,
                card.y + 38.0,
                palette.divider,
                1.0,
            );

            for row in 0..5 {
                let idx = col * 5 + row;
                let spec = NATIVE_SHADER_SPECS[idx];
                let row_y = card.y + 48.0 + (row as f32) * 56.0;
                let val_str = format!("{:.2}×", values[idx]);
                paint_slider_row(
                    painter,
                    Rect::new(card.x + 14.0, row_y, card.w - 28.0, 50.0),
                    captions.labels[idx],
                    &val_str,
                    LumeSlider {
                        min: spec.min as f32,
                        max: spec.max as f32,
                        step: spec.step as f32,
                        value: values[idx] as f32,
                        dragging: self.active_drag == Some(ActiveDrag::NativeSlider(idx)),
                        hovered: self.hovered == Some(HitTarget::NativeSlider(idx)),
                    },
                    palette,
                );
            }
        }
    }

    fn paint_effects_body(
        &self,
        painter: &mut FramePainter<'_>,
        layout: &ModalLayout,
        palette: &ThemePalette,
        props: &[WallpaperPropDef],
        values: &Map<String, Value>,
    ) {
        let x = layout.body_vp.x + 20.0;
        let w = (layout.body_vp.w - 48.0).max(200.0);
        let mut y = layout.body_vp.y + 14.0 - self.scroll.scroll_y;

        if props.is_empty() {
            let empty_rect = Rect::new(x, y + 24.0, w, 96.0);
            paint_section_card(painter, empty_rect, palette);
            painter.draw_text(
                "该壁纸的 project.json 未定义可调节的动效属性",
                empty_rect,
                TextStyle::new(13.0)
                    .with_align(TextAlign::Center)
                    .with_valign(VerticalAlign::Center),
                palette.fg_muted,
            );
            return;
        }

        for (idx, prop) in props.iter().enumerate() {
            match &prop.kind {
                WallpaperPropKind::Group => {
                    let h = 32.0;
                    painter.draw_text(
                        &prop.label,
                        Rect::new(x + 2.0, y + 6.0, w - 4.0, 20.0),
                        TextStyle::new(12.5)
                            .with_weight(FontWeight::SemiBold)
                            .with_align(TextAlign::Leading)
                            .with_valign(VerticalAlign::Center),
                        palette.fg_secondary,
                    );
                    painter.draw_line(x, y + h - 2.0, x + w, y + h - 2.0, palette.divider, 1.0);
                    y += h + 6.0;
                }
                WallpaperPropKind::Bool => {
                    let h = 44.0;
                    let row = Rect::new(x, y, w, h);
                    paint_section_card(painter, row, palette);
                    painter.draw_text(
                        &prop.label,
                        Rect::new(row.x + 14.0, row.y, (row.w - 76.0).max(0.0), row.h),
                        TextStyle::new(13.0)
                            .with_weight(FontWeight::Medium)
                            .with_align(TextAlign::Leading)
                            .with_valign(VerticalAlign::Center),
                        palette.fg_primary,
                    );
                    let sw = self
                        .effects_switches
                        .get(&prop.key)
                        .copied()
                        .unwrap_or_else(|| LumeSwitch::new(read_prop_bool(values, prop)));
                    sw.paint(
                        painter,
                        row.right() - 14.0 - LumeSwitch::WIDTH,
                        row.center_y() - LumeSwitch::HEIGHT * 0.5,
                        palette,
                        self.hovered == Some(HitTarget::EffectBool(idx)),
                    );
                    y += h + 8.0;
                }
                WallpaperPropKind::Slider { min, max, step } => {
                    let h = 64.0;
                    let row = Rect::new(x, y, w, h);
                    paint_section_card(painter, row, palette);
                    let val = read_prop_f64(values, prop, *min).clamp(*min, *max);
                    let val_str = format_effect_number(val, *step);
                    paint_slider_row(
                        painter,
                        Rect::new(row.x + 14.0, row.y + 7.0, row.w - 28.0, 50.0),
                        &prop.label,
                        &val_str,
                        LumeSlider {
                            min: *min as f32,
                            max: *max as f32,
                            step: *step as f32,
                            value: val as f32,
                            dragging: self.active_drag == Some(ActiveDrag::EffectSlider(idx)),
                            hovered: self.hovered == Some(HitTarget::EffectSlider(idx)),
                        },
                        palette,
                    );
                    y += h + 8.0;
                }
                WallpaperPropKind::Combo { options } => {
                    let cur = read_prop_str(values, prop);
                    if options.len() <= 4 && !options.is_empty() {
                        let h = 68.0;
                        let row = Rect::new(x, y, w, h);
                        paint_section_card(painter, row, palette);
                        painter.draw_text(
                            &prop.label,
                            Rect::new(row.x + 14.0, row.y + 8.0, row.w - 28.0, 18.0),
                            TextStyle::new(12.5)
                                .with_weight(FontWeight::Medium)
                                .with_align(TextAlign::Leading)
                                .with_valign(VerticalAlign::Center),
                            palette.fg_primary,
                        );
                        let strip = Rect::new(row.x + 14.0, row.y + 32.0, row.w - 28.0, 28.0);
                        let active_i = options.iter().position(|(v, _)| v == &cur);
                        let labels: Vec<&str> = options.iter().map(|(_, l)| l.as_str()).collect();
                        paint_segmented_strip(
                            painter,
                            strip,
                            &labels,
                            active_i,
                            |opt_i| self.hovered == Some(HitTarget::EffectComboSeg(idx, opt_i)),
                            palette,
                        );
                        y += h + 8.0;
                    } else {
                        let h = 46.0;
                        let row = Rect::new(x, y, w, h);
                        paint_section_card(painter, row, palette);
                        painter.draw_text(
                            &prop.label,
                            Rect::new(row.x + 14.0, row.y, (row.w - 254.0).max(0.0), row.h),
                            TextStyle::new(13.0)
                                .with_weight(FontWeight::Medium)
                                .with_align(TextAlign::Leading)
                                .with_valign(VerticalAlign::Center),
                            palette.fg_primary,
                        );
                        let cur_lbl = options
                            .iter()
                            .find(|(v, _)| v == &cur)
                            .map(|(_, l)| l.as_str())
                            .unwrap_or(if cur.is_empty() { "默认" } else { &cur });
                        let ctrl = Rect::new(row.right() - 234.0, row.y + 9.0, 220.0, 28.0);
                        let prev_r = Rect::new(ctrl.x, ctrl.y, 28.0, ctrl.h);
                        let next_r = Rect::new(ctrl.right() - 28.0, ctrl.y, 28.0, ctrl.h);
                        let mid_r = Rect::new(ctrl.x + 30.0, ctrl.y, ctrl.w - 60.0, ctrl.h);
                        painter.fill_rounded_rect(ctrl, 8.0, seg_container_bg(palette));
                        painter.stroke_rounded_rect(ctrl, 8.0, palette.divider, 1.0);
                        paint_cycle_arrow(
                            painter,
                            prev_r,
                            "‹",
                            self.hovered == Some(HitTarget::EffectComboCycle(idx, -1)),
                            palette,
                        );
                        paint_cycle_arrow(
                            painter,
                            next_r,
                            "›",
                            self.hovered == Some(HitTarget::EffectComboCycle(idx, 1)),
                            palette,
                        );
                        painter.draw_text(
                            cur_lbl,
                            mid_r,
                            TextStyle::new(12.0)
                                .with_weight(FontWeight::Medium)
                                .with_align(TextAlign::Center)
                                .with_valign(VerticalAlign::Center),
                            palette.fg_primary,
                        );
                        y += h + 8.0;
                    }
                }
                WallpaperPropKind::Color => {
                    let h = 76.0;
                    let row = Rect::new(x, y, w, h);
                    paint_section_card(painter, row, palette);
                    let raw = read_prop_str(values, prop);
                    let col = parse_we_color(&raw);
                    let hex_str = color_to_hex(col);

                    painter.draw_text(
                        &prop.label,
                        Rect::new(row.x + 14.0, row.y + 10.0, (row.w - 140.0).max(0.0), 20.0),
                        TextStyle::new(13.0)
                            .with_weight(FontWeight::Medium)
                            .with_align(TextAlign::Leading)
                            .with_valign(VerticalAlign::Center),
                        palette.fg_primary,
                    );

                    let swatch = Rect::new(row.right() - 108.0, row.y + 11.0, 26.0, 18.0);
                    painter.fill_rounded_rect(swatch, 5.0, col);
                    painter.stroke_rounded_rect(swatch, 5.0, palette.card_rim, 1.0);
                    painter.draw_text(
                        &hex_str,
                        Rect::new(swatch.right() + 8.0, row.y + 10.0, 66.0, 20.0),
                        TextStyle::new(11.5)
                            .with_weight(FontWeight::Medium)
                            .with_align(TextAlign::Leading)
                            .with_valign(VerticalAlign::Center),
                        palette.fg_secondary,
                    );

                    let mut px = row.x + 14.0;
                    let py = row.y + 42.0;
                    for (pi, &(_, preset_col)) in COLOR_PRESETS.iter().enumerate() {
                        let pr = Rect::new(px, py, 26.0, 20.0);
                        let hov = self.hovered == Some(HitTarget::EffectColorPreset(idx, pi));
                        let selected = color_close(col, preset_col);
                        painter.fill_rounded_rect(pr, 5.0, preset_col);
                        let rim = if selected {
                            if palette.is_light() {
                                Color::from_rgb(0x18, 0x19, 0x1D)
                            } else {
                                Color::WHITE
                            }
                        } else if hov {
                            palette.fg_secondary
                        } else {
                            palette.divider
                        };
                        painter.stroke_rounded_rect(
                            pr,
                            5.0,
                            rim,
                            if selected { 1.8 } else { 1.0 },
                        );
                        px += 32.0;
                    }
                    y += h + 8.0;
                }
                WallpaperPropKind::TextInput | WallpaperPropKind::File => {
                    let h = 64.0;
                    let row = Rect::new(x, y, w, h);
                    paint_section_card(painter, row, palette);
                    let raw = read_prop_str(values, prop);
                    let kind_tag = if matches!(prop.kind, WallpaperPropKind::File) {
                        "文件路径"
                    } else {
                        "文本值"
                    };
                    painter.draw_text(
                        &prop.label,
                        Rect::new(row.x + 14.0, row.y + 8.0, (row.w - 90.0).max(0.0), 18.0),
                        TextStyle::new(12.5)
                            .with_weight(FontWeight::Medium)
                            .with_align(TextAlign::Leading)
                            .with_valign(VerticalAlign::Center),
                        palette.fg_primary,
                    );
                    painter.draw_text(
                        kind_tag,
                        Rect::new(row.right() - 78.0, row.y + 8.0, 64.0, 18.0),
                        TextStyle::new(11.0)
                            .with_align(TextAlign::Trailing)
                            .with_valign(VerticalAlign::Center),
                        palette.fg_muted,
                    );
                    let box_r = Rect::new(row.x + 14.0, row.y + 30.0, row.w - 28.0, 24.0);
                    painter.fill_rounded_rect(box_r, 6.0, seg_container_bg(palette));
                    painter.stroke_rounded_rect(box_r, 6.0, palette.divider, 1.0);
                    let disp = if raw.trim().is_empty() {
                        "（未设置）"
                    } else {
                        raw.as_str()
                    };
                    painter.draw_text(
                        disp,
                        box_r.inset(8.0, 0.0),
                        TextStyle::new(11.5)
                            .with_align(TextAlign::Leading)
                            .with_valign(VerticalAlign::Center),
                        if raw.trim().is_empty() {
                            palette.fg_muted
                        } else {
                            palette.fg_secondary
                        },
                    );
                    y += h + 8.0;
                }
            }
        }
    }

    fn paint_engine_body(
        &self,
        painter: &mut FramePainter<'_>,
        layout: &ModalLayout,
        palette: &ThemePalette,
        settings: &EngineSettings,
    ) {
        let x = layout.body_vp.x + 20.0;
        let w = (layout.body_vp.w - 48.0).max(200.0);
        let mut y = layout.body_vp.y + 14.0 - self.scroll.scroll_y;

        // Section 1: 渲染与帧率 (FPS, RenderScale, Resolution)
        let s1 = Rect::new(x, y, w, 196.0);
        paint_section_card(painter, s1, palette);
        paint_section_header(painter, s1, "渲染与帧率", palette);
        paint_labeled_segmented(
            painter,
            Rect::new(s1.x + 14.0, s1.y + 42.0, s1.w - 28.0, 34.0),
            "帧率上限 (FPS)",
            &["30 FPS", "60 FPS", "120 FPS"],
            FPS_PRESETS.iter().position(|&f| f == settings.fps),
            |i| self.hovered == Some(HitTarget::EngineFps(FPS_PRESETS[i])),
            palette,
        );
        paint_slider_row(
            painter,
            Rect::new(s1.x + 14.0, s1.y + 84.0, s1.w - 28.0, 50.0),
            "渲染缩放比例",
            &format!("{}%", settings.render_scale),
            LumeSlider {
                min: 50.0,
                max: 100.0,
                step: 5.0,
                value: settings.render_scale as f32,
                dragging: self.active_drag == Some(ActiveDrag::EngineRenderScale),
                hovered: self.hovered == Some(HitTarget::EngineRenderScale),
            },
            palette,
        );
        let res_labels: Vec<&str> = RESOLUTION_OPTS.iter().map(|(_, l)| *l).collect();
        let res_idx = RESOLUTION_OPTS
            .iter()
            .position(|(v, _)| v.eq_ignore_ascii_case(&settings.resolution));
        paint_labeled_segmented(
            painter,
            Rect::new(s1.x + 14.0, s1.y + 144.0, s1.w - 28.0, 34.0),
            "内部解析度",
            &res_labels,
            res_idx,
            |i| self.hovered == Some(HitTarget::EngineResolution(i)),
            palette,
        );
        y += s1.h + 12.0;

        // Section 2: 光影与特效 (Bloom, Shadows, Reflection)
        let s2 = Rect::new(x, y, w, 174.0);
        paint_section_card(painter, s2, palette);
        paint_section_header(painter, s2, "光影与特效", palette);
        let bloom_labels: Vec<&str> = BLOOM_OPTS.iter().map(|(_, l)| *l).collect();
        let bloom_idx = BLOOM_OPTS
            .iter()
            .position(|(v, _)| v.eq_ignore_ascii_case(&settings.post_processing));
        paint_labeled_segmented(
            painter,
            Rect::new(s2.x + 14.0, s2.y + 42.0, s2.w - 28.0, 34.0),
            "泛光与后处理",
            &bloom_labels,
            bloom_idx,
            |i| self.hovered == Some(HitTarget::EngineBloom(i)),
            palette,
        );
        let shadow_labels: Vec<&str> = SHADOW_OPTS.iter().map(|(_, l)| *l).collect();
        let shadow_idx = SHADOW_OPTS
            .iter()
            .position(|(v, _)| v.eq_ignore_ascii_case(&settings.shadows));
        paint_labeled_segmented(
            painter,
            Rect::new(s2.x + 14.0, s2.y + 84.0, s2.w - 28.0, 34.0),
            "阴影质量",
            &shadow_labels,
            shadow_idx,
            |i| self.hovered == Some(HitTarget::EngineShadows(i)),
            palette,
        );
        paint_toggle_row(
            painter,
            Rect::new(s2.x + 14.0, s2.y + 126.0, s2.w - 28.0, 36.0),
            "实时反射效果",
            &self.engine_switches[0],
            self.hovered == Some(HitTarget::EngineToggle(0)),
            palette,
        );
        y += s2.h + 12.0;

        // Section 3: 性能与调度 (GPU, Priority, HighPrecisionTimer, PauseOnOccluded, PauseVram)
        let s3 = Rect::new(x, y, w, 250.0);
        paint_section_card(painter, s3, palette);
        paint_section_header(painter, s3, "性能与调度", palette);
        let gpu_labels: Vec<&str> = GPU_OPTS.iter().map(|(_, l)| *l).collect();
        let gpu_idx = GPU_OPTS
            .iter()
            .position(|(v, _)| v.eq_ignore_ascii_case(&settings.gpu_preference));
        paint_labeled_segmented(
            painter,
            Rect::new(s3.x + 14.0, s3.y + 42.0, s3.w - 28.0, 34.0),
            "GPU 首选策略",
            &gpu_labels,
            gpu_idx,
            |i| self.hovered == Some(HitTarget::EngineGpu(i)),
            palette,
        );
        let pri_labels: Vec<&str> = PRIORITY_OPTS.iter().map(|(_, l)| *l).collect();
        let pri_idx = PRIORITY_OPTS
            .iter()
            .position(|(v, _)| v.eq_ignore_ascii_case(&settings.process_priority));
        paint_labeled_segmented(
            painter,
            Rect::new(s3.x + 14.0, s3.y + 84.0, s3.w - 28.0, 34.0),
            "进程优先级",
            &pri_labels,
            pri_idx,
            |i| self.hovered == Some(HitTarget::EnginePriority(i)),
            palette,
        );
        paint_toggle_row(
            painter,
            Rect::new(s3.x + 14.0, s3.y + 126.0, s3.w - 28.0, 36.0),
            "高精度定时器（更平稳帧间隔）",
            &self.engine_switches[1],
            self.hovered == Some(HitTarget::EngineToggle(1)),
            palette,
        );
        paint_toggle_row(
            painter,
            Rect::new(s3.x + 14.0, s3.y + 164.0, s3.w - 28.0, 36.0),
            "窗口遮挡或全屏应用时自动暂停",
            &self.engine_switches[2],
            self.hovered == Some(HitTarget::EngineToggle(2)),
            palette,
        );
        paint_toggle_row(
            painter,
            Rect::new(s3.x + 14.0, s3.y + 202.0, s3.w - 28.0, 36.0),
            "暂停时释放显存（Pause VRAM）",
            &self.engine_switches[3],
            self.hovered == Some(HitTarget::EngineToggle(3)),
            palette,
        );
        y += s3.h + 12.0;

        // Section 4: 音频与视频 (Volume, VideoAudioOutput)
        let s4 = Rect::new(x, y, w, 146.0);
        paint_section_card(painter, s4, palette);
        paint_section_header(painter, s4, "音频与视频", palette);
        paint_slider_row(
            painter,
            Rect::new(s4.x + 14.0, s4.y + 44.0, s4.w - 28.0, 50.0),
            "壁纸主音量",
            &format!("{}%", settings.wallpaper_volume),
            LumeSlider {
                min: 0.0,
                max: 100.0,
                step: 1.0,
                value: settings.wallpaper_volume as f32,
                dragging: self.active_drag == Some(ActiveDrag::EngineVolume),
                hovered: self.hovered == Some(HitTarget::EngineVolume),
            },
            palette,
        );
        paint_toggle_row(
            painter,
            Rect::new(s4.x + 14.0, s4.y + 98.0, s4.w - 28.0, 36.0),
            "启用视频壁纸音频输出",
            &self.engine_switches[4],
            self.hovered == Some(HitTarget::EngineToggle(4)),
            palette,
        );
    }
}

// ============================================================================
// Pure Geometry & Hit-Testing Engine
// ============================================================================

fn compute_layout(modal: &WallpaperModal, viewport: Rect, scroll_y: f32) -> ModalLayout {
    let cw = MAX_CARD_W.min((viewport.w - 48.0).max(320.0));
    let ch = MAX_CARD_H.min((viewport.h - 48.0).max(260.0));
    let card = Rect::new(
        viewport.center_x() - cw * 0.5,
        viewport.center_y() - ch * 0.5,
        cw,
        ch,
    );
    let header = Rect::new(card.x, card.y, card.w, HEADER_H);
    let close_btn = Rect::new(card.right() - 44.0, card.y + 15.0, 28.0, 28.0);
    let footer = Rect::new(card.x, card.bottom() - FOOTER_H, card.w, FOOTER_H);
    let body_vp = Rect::new(
        card.x,
        header.bottom(),
        card.w,
        (footer.y - header.bottom()).max(0.0),
    );

    let btn_y = footer.y + (FOOTER_H - 34.0) * 0.5;
    let footer_btns = match modal {
        WallpaperModal::NativeShader { .. } => vec![
            (
                FooterKind::Reset,
                "重置默认 (1.00×)",
                ButtonVariant::Secondary,
                Rect::new(footer.x + 20.0, btn_y, 138.0, 34.0),
            ),
            (
                FooterKind::Close,
                "关闭",
                ButtonVariant::Primary,
                Rect::new(footer.right() - 20.0 - 88.0, btn_y, 88.0, 34.0),
            ),
        ],
        WallpaperModal::Effects { .. } => vec![
            (
                FooterKind::Reset,
                "恢复默认",
                ButtonVariant::Secondary,
                Rect::new(footer.x + 20.0, btn_y, 102.0, 34.0),
            ),
            (
                FooterKind::Close,
                "关闭",
                ButtonVariant::Secondary,
                Rect::new(footer.right() - 20.0 - 116.0 - 10.0 - 84.0, btn_y, 84.0, 34.0),
            ),
            (
                FooterKind::ApplyEffects,
                "保存并应用",
                ButtonVariant::Primary,
                Rect::new(footer.right() - 20.0 - 116.0, btn_y, 116.0, 34.0),
            ),
        ],
        WallpaperModal::Engine { .. } => vec![
            (
                FooterKind::Reset,
                "恢复默认",
                ButtonVariant::Secondary,
                Rect::new(footer.x + 20.0, btn_y, 102.0, 34.0),
            ),
            (
                FooterKind::Close,
                "关闭",
                ButtonVariant::Secondary,
                Rect::new(footer.right() - 20.0 - 116.0 - 10.0 - 84.0, btn_y, 84.0, 34.0),
            ),
            (
                FooterKind::ApplyEngine,
                "保存并生效",
                ButtonVariant::Primary,
                Rect::new(footer.right() - 20.0 - 116.0, btn_y, 116.0, 34.0),
            ),
        ],
    };

    let mut hits = Vec::with_capacity(40);
    let inner_x = body_vp.x + 20.0;
    let inner_w = (body_vp.w - 48.0).max(200.0);

    let content_height = match modal {
        WallpaperModal::NativeShader { .. } => {
            let col_gap = 16.0;
            let col_w = (inner_w - col_gap) * 0.5;
            let top_y = body_vp.y + 16.0 - scroll_y;
            for col in 0..2 {
                let cx = inner_x + (col as f32) * (col_w + col_gap);
                for row in 0..5 {
                    let idx = col * 5 + row;
                    let row_y = top_y + 48.0 + (row as f32) * 56.0;
                    hits.push((
                        HitTarget::NativeSlider(idx),
                        Rect::new(cx + 14.0, row_y + 22.0, col_w - 28.0, 26.0),
                    ));
                }
            }
            16.0 + 338.0 + 18.0
        }
        WallpaperModal::Effects { props, .. } => {
            if props.is_empty() {
                148.0
            } else {
                let mut cur_h = 14.0_f32;
                for (idx, prop) in props.iter().enumerate() {
                    let y = body_vp.y + cur_h - scroll_y;
                    match &prop.kind {
                        WallpaperPropKind::Group => {
                            cur_h += 38.0;
                        }
                        WallpaperPropKind::Bool => {
                            let h = 44.0;
                            hits.push((
                                HitTarget::EffectBool(idx),
                                Rect::new(
                                    inner_x + inner_w - 14.0 - LumeSwitch::WIDTH - 4.0,
                                    y + (h - LumeSwitch::HEIGHT) * 0.5 - 4.0,
                                    LumeSwitch::WIDTH + 8.0,
                                    LumeSwitch::HEIGHT + 8.0,
                                ),
                            ));
                            cur_h += h + 8.0;
                        }
                        WallpaperPropKind::Slider { .. } => {
                            let h = 64.0;
                            hits.push((
                                HitTarget::EffectSlider(idx),
                                Rect::new(inner_x + 14.0, y + 29.0, inner_w - 28.0, 26.0),
                            ));
                            cur_h += h + 8.0;
                        }
                        WallpaperPropKind::Combo { options } => {
                            if options.len() <= 4 && !options.is_empty() {
                                let h = 68.0;
                                let strip = Rect::new(inner_x + 14.0, y + 32.0, inner_w - 28.0, 28.0);
                                let seg_w = strip.w / (options.len() as f32);
                                for oi in 0..options.len() {
                                    hits.push((
                                        HitTarget::EffectComboSeg(idx, oi),
                                        Rect::new(strip.x + (oi as f32) * seg_w, strip.y, seg_w, strip.h),
                                    ));
                                }
                                cur_h += h + 8.0;
                            } else {
                                let h = 46.0;
                                let ctrl_x = inner_x + inner_w - 234.0;
                                let ctrl_y = y + 9.0;
                                hits.push((
                                    HitTarget::EffectComboCycle(idx, -1),
                                    Rect::new(ctrl_x, ctrl_y, 28.0, 28.0),
                                ));
                                hits.push((
                                    HitTarget::EffectComboCycle(idx, 1),
                                    Rect::new(ctrl_x + 192.0, ctrl_y, 28.0, 28.0),
                                ));
                                cur_h += h + 8.0;
                            }
                        }
                        WallpaperPropKind::Color => {
                            let h = 76.0;
                            for pi in 0..COLOR_PRESETS.len() {
                                hits.push((
                                    HitTarget::EffectColorPreset(idx, pi),
                                    Rect::new(inner_x + 14.0 + (pi as f32) * 32.0, y + 42.0, 26.0, 20.0),
                                ));
                            }
                            cur_h += h + 8.0;
                        }
                        WallpaperPropKind::TextInput | WallpaperPropKind::File => {
                            cur_h += 72.0;
                        }
                    }
                }
                cur_h + 12.0
            }
        }
        WallpaperModal::Engine { .. } => {
            let mut cur_h = 14.0_f32;
            // Section 1: 196px
            let s1_y = body_vp.y + cur_h - scroll_y;
            push_segmented_hits(
                &mut hits,
                segmented_strip_rect(Rect::new(inner_x + 14.0, s1_y + 42.0, inner_w - 28.0, 34.0)),
                FPS_PRESETS.len(),
                |i| HitTarget::EngineFps(FPS_PRESETS[i]),
            );
            hits.push((
                HitTarget::EngineRenderScale,
                Rect::new(inner_x + 14.0, s1_y + 106.0, inner_w - 28.0, 26.0),
            ));
            push_segmented_hits(
                &mut hits,
                segmented_strip_rect(Rect::new(inner_x + 14.0, s1_y + 144.0, inner_w - 28.0, 34.0)),
                RESOLUTION_OPTS.len(),
                HitTarget::EngineResolution,
            );
            cur_h += 196.0 + 12.0;

            // Section 2: 174px
            let s2_y = body_vp.y + cur_h - scroll_y;
            push_segmented_hits(
                &mut hits,
                segmented_strip_rect(Rect::new(inner_x + 14.0, s2_y + 42.0, inner_w - 28.0, 34.0)),
                BLOOM_OPTS.len(),
                HitTarget::EngineBloom,
            );
            push_segmented_hits(
                &mut hits,
                segmented_strip_rect(Rect::new(inner_x + 14.0, s2_y + 84.0, inner_w - 28.0, 34.0)),
                SHADOW_OPTS.len(),
                HitTarget::EngineShadows,
            );
            hits.push((
                HitTarget::EngineToggle(0),
                switch_hit_rect(Rect::new(inner_x + 14.0, s2_y + 126.0, inner_w - 28.0, 36.0)),
            ));
            cur_h += 174.0 + 12.0;

            // Section 3: 250px
            let s3_y = body_vp.y + cur_h - scroll_y;
            push_segmented_hits(
                &mut hits,
                segmented_strip_rect(Rect::new(inner_x + 14.0, s3_y + 42.0, inner_w - 28.0, 34.0)),
                GPU_OPTS.len(),
                HitTarget::EngineGpu,
            );
            push_segmented_hits(
                &mut hits,
                segmented_strip_rect(Rect::new(inner_x + 14.0, s3_y + 84.0, inner_w - 28.0, 34.0)),
                PRIORITY_OPTS.len(),
                HitTarget::EnginePriority,
            );
            hits.push((
                HitTarget::EngineToggle(1),
                switch_hit_rect(Rect::new(inner_x + 14.0, s3_y + 126.0, inner_w - 28.0, 36.0)),
            ));
            hits.push((
                HitTarget::EngineToggle(2),
                switch_hit_rect(Rect::new(inner_x + 14.0, s3_y + 164.0, inner_w - 28.0, 36.0)),
            ));
            hits.push((
                HitTarget::EngineToggle(3),
                switch_hit_rect(Rect::new(inner_x + 14.0, s3_y + 202.0, inner_w - 28.0, 36.0)),
            ));
            cur_h += 250.0 + 12.0;

            // Section 4: 146px
            let s4_y = body_vp.y + cur_h - scroll_y;
            hits.push((
                HitTarget::EngineVolume,
                Rect::new(inner_x + 14.0, s4_y + 66.0, inner_w - 28.0, 26.0),
            ));
            hits.push((
                HitTarget::EngineToggle(4),
                switch_hit_rect(Rect::new(inner_x + 14.0, s4_y + 98.0, inner_w - 28.0, 36.0)),
            ));
            cur_h += 146.0 + 18.0;
            cur_h
        }
    };

    ModalLayout {
        card,
        header,
        close_btn,
        body_vp,
        footer,
        content_height,
        footer_btns,
        hits,
    }
}

fn hit_test(layout: &ModalLayout, px: f32, py: f32) -> Option<HitTarget> {
    if layout.close_btn.contains(px, py) {
        return Some(HitTarget::CloseX);
    }
    for &(kind, _, _, r) in &layout.footer_btns {
        if r.contains(px, py) {
            return Some(HitTarget::Footer(kind));
        }
    }
    if layout.body_vp.contains(px, py) {
        for &(target, r) in &layout.hits {
            if r.contains(px, py) {
                return Some(target);
            }
        }
    }
    None
}

fn segmented_strip_rect(row: Rect) -> Rect {
    let strip_w = (row.w * 0.56).clamp(180.0, 320.0).min(row.w);
    Rect::new(row.right() - strip_w, row.y + 3.0, strip_w, 28.0)
}

fn push_segmented_hits<F>(hits: &mut Vec<(HitTarget, Rect)>, strip: Rect, count: usize, f: F)
where
    F: Fn(usize) -> HitTarget,
{
    if count == 0 {
        return;
    }
    let seg_w = strip.w / (count as f32);
    for i in 0..count {
        hits.push((
            f(i),
            Rect::new(strip.x + (i as f32) * seg_w, strip.y, seg_w, strip.h),
        ));
    }
}

fn switch_hit_rect(row: Rect) -> Rect {
    Rect::new(
        row.right() - LumeSwitch::WIDTH - 4.0,
        row.center_y() - LumeSwitch::HEIGHT * 0.5 - 4.0,
        LumeSwitch::WIDTH + 8.0,
        LumeSwitch::HEIGHT + 8.0,
    )
}

fn slider_frac_at(rect: Rect, px: f32) -> f32 {
    let left = rect.x + LumeSlider::THUMB_RADIUS;
    let right = (rect.right() - LumeSlider::THUMB_RADIUS).max(left);
    let span = right - left;
    if span <= 1e-4 {
        0.0
    } else {
        ((px - left) / span).clamp(0.0, 1.0)
    }
}

// ============================================================================
// Monochrome Obsidian Drawing Primitives
// ============================================================================

fn paint_section_card(painter: &mut FramePainter<'_>, rect: Rect, palette: &ThemePalette) {
    let fill = if palette.is_light() {
        palette.inner_card_bg
    } else {
        Color::from_rgb(0x1D, 0x20, 0x26)
    };
    let rim = if palette.is_light() {
        palette.card_rim
    } else {
        Color::from_rgba(255, 255, 255, 18)
    };
    painter.fill_rounded_rect(rect, 12.0, fill);
    painter.stroke_rounded_rect(rect, 12.0, rim, 1.0);
}

fn paint_section_header(
    painter: &mut FramePainter<'_>,
    card: Rect,
    title: &str,
    palette: &ThemePalette,
) {
    painter.draw_text(
        title,
        Rect::new(card.x + 14.0, card.y + 10.0, card.w - 28.0, 20.0),
        TextStyle::new(13.0)
            .with_weight(FontWeight::SemiBold)
            .with_align(TextAlign::Leading)
            .with_valign(VerticalAlign::Center),
        palette.fg_primary,
    );
    painter.draw_line(
        card.x + 14.0,
        card.y + 34.0,
        card.right() - 14.0,
        card.y + 34.0,
        palette.divider,
        1.0,
    );
}

fn paint_slider_row(
    painter: &mut FramePainter<'_>,
    rect: Rect,
    label: &str,
    value_text: &str,
    slider: LumeSlider,
    palette: &ThemePalette,
) {
    painter.draw_text(
        label,
        Rect::new(rect.x, rect.y, (rect.w - 72.0).max(0.0), 18.0),
        TextStyle::new(12.5)
            .with_weight(FontWeight::Medium)
            .with_align(TextAlign::Leading)
            .with_valign(VerticalAlign::Center),
        palette.fg_primary,
    );
    painter.draw_text(
        value_text,
        Rect::new(rect.right() - 68.0, rect.y, 68.0, 18.0),
        TextStyle::new(12.0)
            .with_weight(FontWeight::SemiBold)
            .with_align(TextAlign::Trailing)
            .with_valign(VerticalAlign::Center),
        palette.fg_secondary,
    );
    let track_rect = Rect::new(rect.x, rect.y + 22.0, rect.w, 26.0);
    slider.paint(painter, track_rect, palette);
}

fn paint_toggle_row(
    painter: &mut FramePainter<'_>,
    rect: Rect,
    label: &str,
    sw: &LumeSwitch,
    hovered: bool,
    palette: &ThemePalette,
) {
    painter.draw_text(
        label,
        Rect::new(rect.x, rect.y, (rect.w - 56.0).max(0.0), rect.h),
        TextStyle::new(12.5)
            .with_weight(FontWeight::Medium)
            .with_align(TextAlign::Leading)
            .with_valign(VerticalAlign::Center),
        palette.fg_primary,
    );
    sw.paint(
        painter,
        rect.right() - LumeSwitch::WIDTH,
        rect.center_y() - LumeSwitch::HEIGHT * 0.5,
        palette,
        hovered,
    );
}

fn paint_labeled_segmented<F>(
    painter: &mut FramePainter<'_>,
    row: Rect,
    label: &str,
    options: &[&str],
    active: Option<usize>,
    is_hovered: F,
    palette: &ThemePalette,
) where
    F: Fn(usize) -> bool,
{
    let strip = segmented_strip_rect(row);
    painter.draw_text(
        label,
        Rect::new(row.x, row.y, (strip.x - row.x - 10.0).max(0.0), row.h),
        TextStyle::new(12.5)
            .with_weight(FontWeight::Medium)
            .with_align(TextAlign::Leading)
            .with_valign(VerticalAlign::Center),
        palette.fg_primary,
    );
    paint_segmented_strip(painter, strip, options, active, is_hovered, palette);
}

fn seg_container_bg(palette: &ThemePalette) -> Color {
    if palette.is_light() {
        Color::from_rgb(0xEC, 0xEE, 0xF3)
    } else {
        Color::from_rgb(0x13, 0x15, 0x1A)
    }
}

fn paint_segmented_strip<F>(
    painter: &mut FramePainter<'_>,
    strip: Rect,
    options: &[&str],
    active: Option<usize>,
    is_hovered: F,
    palette: &ThemePalette,
) where
    F: Fn(usize) -> bool,
{
    if options.is_empty() || strip.is_empty() {
        return;
    }
    let is_light = palette.is_light();
    painter.fill_rounded_rect(strip, 9.0, seg_container_bg(palette));
    painter.stroke_rounded_rect(strip, 9.0, palette.divider, 1.0);

    let pad = 2.0;
    let inner_w = (strip.w - pad * 2.0).max(0.0);
    let seg_w = inner_w / (options.len() as f32);
    for (i, &label) in options.iter().enumerate() {
        let r = Rect::new(
            strip.x + pad + (i as f32) * seg_w,
            strip.y + pad,
            seg_w,
            (strip.h - pad * 2.0).max(0.0),
        );
        let selected = active == Some(i);
        let hovered = is_hovered(i);
        let (bg, fg, weight) = if selected {
            if is_light {
                (Color::from_rgb(0x18, 0x19, 0x1D), Color::WHITE, FontWeight::SemiBold)
            } else {
                // Monochrome Obsidian active fog-white pill with dark charcoal ink
                (
                    Color::from_rgb(0xEF, 0xEF, 0xF2),
                    Color::from_rgb(0x12, 0x13, 0x16),
                    FontWeight::SemiBold,
                )
            }
        } else if hovered {
            let hbg = if is_light {
                Color::from_rgba(24, 25, 29, 14)
            } else {
                Color::from_rgba(255, 255, 255, 16)
            };
            (hbg, palette.fg_primary, FontWeight::Medium)
        } else {
            (Color::TRANSPARENT, palette.fg_secondary, FontWeight::Medium)
        };
        if bg.a > 0.0 {
            painter.fill_rounded_rect(r, 7.0, bg);
        }
        painter.draw_text(
            label,
            r.inset(4.0, 0.0),
            TextStyle::new(11.5)
                .with_weight(weight)
                .with_align(TextAlign::Center)
                .with_valign(VerticalAlign::Center),
            fg,
        );
    }
}

fn paint_cycle_arrow(
    painter: &mut FramePainter<'_>,
    rect: Rect,
    glyph: &str,
    hovered: bool,
    palette: &ThemePalette,
) {
    if hovered {
        let bg = if palette.is_light() {
            Color::from_rgba(24, 25, 29, 16)
        } else {
            Color::from_rgba(255, 255, 255, 20)
        };
        painter.fill_rounded_rect(rect.inset(2.0, 2.0), 6.0, bg);
    }
    painter.draw_text(
        glyph,
        rect,
        TextStyle::new(14.0)
            .with_weight(FontWeight::SemiBold)
            .with_align(TextAlign::Center)
            .with_valign(VerticalAlign::Center),
        if hovered {
            palette.fg_primary
        } else {
            palette.fg_secondary
        },
    );
}

// ============================================================================
// Value / Math / Color Helpers
// ============================================================================

#[inline]
fn switch_animating(sw: &LumeSwitch) -> bool {
    let target = if sw.checked { 1.0 } else { 0.0 };
    (target - sw.anim_t).abs() >= 0.004
}

fn snap_f64(val: f64, min: f64, max: f64, step: f64) -> f64 {
    let hi = max.max(min);
    let clamped = val.clamp(min, hi);
    if step > 0.0 && (hi - min) > 0.0 {
        let steps = ((clamped - min) / step).round();
        (min + steps * step).clamp(min, hi)
    } else {
        clamped
    }
}

#[inline]
fn round_2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn clean_slider_json(val: f64, step: f64) -> Value {
    if step >= 1.0 && (val - val.round()).abs() < 1e-4 {
        json!(val.round() as i64)
    } else {
        let rounded = (val * 1000.0).round() / 1000.0;
        json!(rounded)
    }
}

fn format_effect_number(val: f64, step: f64) -> String {
    if step >= 1.0 && (val - val.round()).abs() < 1e-4 {
        format!("{:.0}", val)
    } else if step >= 0.1 {
        format!("{:.1}", val)
    } else {
        format!("{:.2}", val)
    }
}

fn json_as_bool(v: Option<&Value>) -> Option<bool> {
    match v? {
        Value::Bool(b) => Some(*b),
        Value::Number(n) => n.as_i64().map(|i| i != 0),
        Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" => Some(true),
            "false" | "0" | "no" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

fn json_as_f64(v: Option<&Value>) -> Option<f64> {
    match v? {
        Value::Number(n) => n.as_f64().filter(|x| x.is_finite()),
        Value::String(s) => s.trim().parse::<f64>().ok().filter(|x| x.is_finite()),
        _ => None,
    }
}

fn json_as_scalar_string(v: Option<&Value>) -> Option<String> {
    match v? {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn read_prop_bool(values: &Map<String, Value>, prop: &WallpaperPropDef) -> bool {
    json_as_bool(values.get(&prop.key))
        .or_else(|| json_as_bool(Some(&prop.default_value)))
        .unwrap_or(false)
}

fn read_prop_f64(values: &Map<String, Value>, prop: &WallpaperPropDef, fallback: f64) -> f64 {
    json_as_f64(values.get(&prop.key))
        .or_else(|| json_as_f64(Some(&prop.default_value)))
        .unwrap_or(fallback)
}

fn read_prop_str(values: &Map<String, Value>, prop: &WallpaperPropDef) -> String {
    json_as_scalar_string(values.get(&prop.key))
        .or_else(|| json_as_scalar_string(Some(&prop.default_value)))
        .unwrap_or_default()
}

fn parse_we_color(raw: &str) -> Color {
    let trimmed = raw.trim();
    if let Some(hex) = trimmed.strip_prefix('#') {
        if hex.len() == 6 {
            if let (Ok(r), Ok(g), Ok(b)) = (
                u8::from_str_radix(&hex[0..2], 16),
                u8::from_str_radix(&hex[2..4], 16),
                u8::from_str_radix(&hex[4..6], 16),
            ) {
                return Color::from_rgb(r, g, b);
            }
        }
    }
    let nums: Vec<f32> = trimmed
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse::<f32>().ok())
        .collect();
    if nums.len() >= 3 {
        let scale = if nums[0] > 1.0 || nums[1] > 1.0 || nums[2] > 1.0 {
            1.0 / 255.0
        } else {
            1.0
        };
        return Color {
            r: (nums[0] * scale).clamp(0.0, 1.0),
            g: (nums[1] * scale).clamp(0.0, 1.0),
            b: (nums[2] * scale).clamp(0.0, 1.0),
            a: 1.0,
        };
    }
    Color::from_rgb(0xEF, 0xEF, 0xF2)
}

fn format_we_color(c: Color) -> String {
    format!("{:.3} {:.3} {:.3}", c.r, c.g, c.b)
}

fn color_to_hex(c: Color) -> String {
    let r = (c.r.clamp(0.0, 1.0) * 255.0).round() as u8;
    let g = (c.g.clamp(0.0, 1.0) * 255.0).round() as u8;
    let b = (c.b.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{r:02X}{g:02X}{b:02X}")
}

fn color_close(a: Color, b: Color) -> bool {
    (a.r - b.r).abs() < 0.03 && (a.g - b.g).abs() < 0.03 && (a.b - b.b).abs() < 0.03
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    use crate::wallpaper_store::{load_engine_settings_from, load_wallpaper_profile};

    fn unique_temp_dir(tag: &str) -> PathBuf {
        static SEQ: AtomicU64 = AtomicU64::new(1);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "deskpilot_modals_{tag}_{}_{id}",
            std::process::id()
        ));
        let _ = fs::create_dir_all(&dir);
        dir
    }

    #[test]
    fn captions_for_pack_all_five_presets() {
        let shinkai = captions_for_pack("shinkai");
        assert_eq!(shinkai.left_header, "地球与构图参数");
        assert_eq!(shinkai.right_header, "星空与人物律动");
        assert_eq!(shinkai.labels[0], "人物构图比例");
        assert_eq!(shinkai.labels[9], "微风发丝裙摆");
        assert_eq!(captions_for_pack("  SHINKAI "), shinkai);

        let garg = captions_for_pack("gargantua");
        assert_eq!(garg.left_header, "黑洞与吸积盘参数");
        assert_eq!(garg.right_header, "宇宙背景与镜头");
        assert_eq!(garg.labels[0], "黑洞视野缩放");
        assert_eq!(garg.labels[4], "光子环辉光");
        assert_eq!(garg.labels[9], "重力晕眩微风");

        let aurora = captions_for_pack("aurora");
        assert_eq!(aurora.left_header, "极光与冰湖参数");
        assert_eq!(aurora.right_header, "星空与极光律动");
        assert_eq!(aurora.labels[0], "画面视野比例");
        assert_eq!(aurora.labels[9], "极光丝缕风速");

        let cosmic = captions_for_pack("cosmic");
        assert_eq!(cosmic.left_header, "星云与视差参数");
        assert_eq!(cosmic.right_header, "星空与色彩律动");
        assert_eq!(cosmic.labels[0], "星域景深缩放");
        assert_eq!(cosmic.labels[9], "星风扰动强度");

        let sunny = captions_for_pack("thousand_sunny");
        assert_eq!(sunny.left_header, "构图与海浪流场参数");
        assert_eq!(sunny.right_header, "星云闪烁与船身动效");
        assert_eq!(sunny.labels[0], "船体远近比例");
        assert_eq!(sunny.labels[9], "海贼旗微风");
        assert_eq!(captions_for_pack("custom_unknown"), sunny);
    }

    #[test]
    fn native_shader_reset_persists_defaults() {
        let dir = unique_temp_dir("native_reset");
        let cfg_path = dir.join("config.json");
        let mut store = ConfigStore::load_from(cfg_path.clone());
        store.set_f64(("NativeWallpaper", "ShipScale"), 1.25);
        store.set_f64(("NativeWallpaper", "WaveSpeed"), 2.10);
        store.set_f64(("NativeWallpaper", "SailWind"), 0.35);
        store.save_atomic().expect("save initial config");

        let mut host = WallpaperModalHost::new();
        host.open_native_shader("shinkai", "你的名字", &store);
        assert!(host.is_open());

        if let Some(WallpaperModal::NativeShader { values, .. }) = host.active() {
            assert!((values[0] - 1.25).abs() < 1e-6);
            assert!((values[1] - 2.10).abs() < 1e-6);
            assert!((values[9] - 0.35).abs() < 1e-6);
        } else {
            panic!("expected NativeShader modal");
        }

        // Click the "重置默认 (1.00×)" button via real pointer hit-testing.
        let layout = host.current_layout(host.last_viewport).expect("layout");
        let reset_rect = layout
            .footer_btns
            .iter()
            .find(|(k, _, _, _)| *k == FooterKind::Reset)
            .map(|(_, _, _, r)| *r)
            .expect("reset button");

        let (consumed, actions) =
            host.on_pointer_down(reset_rect.center_x(), reset_rect.center_y(), &mut store);
        assert!(consumed);
        assert!(actions.contains(&ModalAction::ApplyNativeShader));

        if let Some(WallpaperModal::NativeShader { values, .. }) = host.active() {
            for &v in values {
                assert!((v - 1.00).abs() < 1e-6);
            }
        }

        // Reload from disk to confirm atomic persistence of all 10 keys.
        let reloaded = ConfigStore::load_from(cfg_path);
        for spec in NATIVE_SHADER_SPECS {
            let v = reloaded.get_f64(("NativeWallpaper", spec.key), -1.0);
            assert!((v - 1.00).abs() < 1e-6, "key {} expected 1.00, got {v}", spec.key);
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn engine_modal_presets_and_effects_profile_save() {
        let dir = unique_temp_dir("engine_effects");
        let mut store = ConfigStore::load_from(dir.join("config.json"));
        let engine_cfg = dir.join("renderer_config.json");

        // Part 1: Engine modal presets + atomic save to temp config.
        let mut host = WallpaperModalHost::new();
        host.engine_config_override = Some(engine_cfg.clone());
        host.open_engine(EngineSettings::default());

        let layout = host.current_layout(host.last_viewport).expect("engine layout");
        let fps120 = layout
            .hits
            .iter()
            .find(|(t, _)| *t == HitTarget::EngineFps(120))
            .map(|(_, r)| *r)
            .expect("120 FPS hit");
        let bloom_ultra = layout
            .hits
            .iter()
            .find(|(t, _)| *t == HitTarget::EngineBloom(2))
            .map(|(_, r)| *r)
            .expect("ultra bloom hit");
        let apply_engine = layout
            .footer_btns
            .iter()
            .find(|(k, _, _, _)| *k == FooterKind::ApplyEngine)
            .map(|(_, _, _, r)| *r)
            .expect("apply engine btn");

        let (c1, _) = host.on_pointer_down(fps120.center_x(), fps120.center_y(), &mut store);
        assert!(c1);
        let (c2, _) =
            host.on_pointer_down(bloom_ultra.center_x(), bloom_ultra.center_y(), &mut store);
        assert!(c2);
        let (c3, actions) =
            host.on_pointer_down(apply_engine.center_x(), apply_engine.center_y(), &mut store);
        assert!(c3);
        assert!(!host.is_open());

        let saved_settings = actions
            .iter()
            .find_map(|a| match a {
                ModalAction::SaveAndApplyEngine(s) => Some(s.clone()),
                _ => None,
            })
            .expect("SaveAndApplyEngine action");
        assert_eq!(saved_settings.fps, 120);
        assert_eq!(saved_settings.post_processing, "ultra");
        let disk_engine = load_engine_settings_from(&engine_cfg);
        assert_eq!(disk_engine.fps, 120);
        assert_eq!(disk_engine.post_processing, "ultra");

        // Part 2: Effects modal bool toggle + combo selection + sidecar atomic save.
        let project_json = dir.join("sample_wp").join("project.json");
        let props = vec![
            WallpaperPropDef {
                key: "enable_glow".to_string(),
                label: "启用辉光".to_string(),
                kind: WallpaperPropKind::Bool,
                default_value: Value::Bool(false),
                order: 1,
            },
            WallpaperPropDef {
                key: "quality".to_string(),
                label: "特效档位".to_string(),
                kind: WallpaperPropKind::Combo {
                    options: vec![
                        ("low".to_string(), "低".to_string()),
                        ("high".to_string(), "高".to_string()),
                    ],
                },
                default_value: Value::String("low".to_string()),
                order: 2,
            },
        ];
        host.open_effects("测试壁纸", project_json.clone(), props, Map::new());
        let elayout = host.current_layout(host.last_viewport).expect("effects layout");

        let bool_r = elayout
            .hits
            .iter()
            .find(|(t, _)| *t == HitTarget::EffectBool(0))
            .map(|(_, r)| *r)
            .expect("bool hit");
        let combo_high = elayout
            .hits
            .iter()
            .find(|(t, _)| *t == HitTarget::EffectComboSeg(1, 1))
            .map(|(_, r)| *r)
            .expect("combo high hit");
        let apply_fx = elayout
            .footer_btns
            .iter()
            .find(|(k, _, _, _)| *k == FooterKind::ApplyEffects)
            .map(|(_, _, _, r)| *r)
            .expect("apply effects btn");

        host.on_pointer_down(bool_r.center_x(), bool_r.center_y(), &mut store);
        host.on_pointer_down(combo_high.center_x(), combo_high.center_y(), &mut store);
        let (_, fx_actions) =
            host.on_pointer_down(apply_fx.center_x(), apply_fx.center_y(), &mut store);
        assert!(!host.is_open());

        let profile_path = fx_actions
            .iter()
            .find_map(|a| match a {
                ModalAction::SaveAndApplyEffects {
                    project_json_path,
                    profile_path,
                } => {
                    assert_eq!(project_json_path, &project_json);
                    Some(profile_path.clone())
                }
                _ => None,
            })
            .expect("SaveAndApplyEffects action");

        let loaded_profile = load_wallpaper_profile(&project_json);
        assert_eq!(loaded_profile.get("enable_glow"), Some(&Value::Bool(true)));
        assert_eq!(
            loaded_profile.get("quality"),
            Some(&Value::String("high".to_string()))
        );

        let _ = fs::remove_file(&profile_path);
        let _ = fs::remove_file(profile_path.with_extension("json.bak"));
        let _ = fs::remove_dir_all(&dir);
    }
}
