use super::*;
use crate::compare::compare_rgba_images;
use crate::context::GpuContextConfig;
use frame_pkg::{PkgArchive, build_synthetic_pkg, build_synthetic_tex_v3};

#[test]
fn headless_scene_renderer_composites_layered_pkg_scene_accurately() {
    let cfg = GpuContextConfig::default();
    let instance = GpuContext::create_instance(cfg);
    let gpu = GpuContext::new(instance, None, cfg).expect("headless GPU context");

    // Solid green 4x4 RGBA8 background texture + solid red 4x4 texture with alpha=0.5 overlay.
    let green_tex =
        build_synthetic_tex_v3(0, 0, 4, 4, 4, 4, -1, false, &[0, 200, 0, 255].repeat(16));
    let red_tex =
        build_synthetic_tex_v3(0, 0, 4, 4, 4, 4, -1, false, &[200, 0, 0, 255].repeat(16));

    let scene_json = br#"{
        "general": {
            "orthogonalprojection": { "width": 64, "height": 64 },
            "clearcolor": "0 0 0"
        },
        "objects": [
            {
                "id": 1,
                "name": "BG",
                "image": "models/bg.json",
                "origin": "32 32 0",
                "size": "64 64",
                "scale": "1 1 1",
                "alpha": 1.0
            },
            {
                "id": 2,
                "name": "FG",
                "image": "models/fg.json",
                "origin": "32 32 0",
                "size": "32 32",
                "scale": "1 1 1",
                "alpha": 0.5
            }
        ]
    }"#;
    let bg_model = br#"{"material":"materials/bg.json"}"#;
    let fg_model = br#"{"material":"materials/fg.json"}"#;
    let bg_mat = br#"{"passes":[{"shader":"fallback_test","textures":["bg"]}]}"#;
    let fg_mat =
        br#"{"passes":[{"shader":"fallback_test","blending":"translucent","textures":["fg"]}]}"#;

    let pkg_bytes = build_synthetic_pkg(
        "PKGV0002",
        &[
            ("scene.json", scene_json),
            ("models/bg.json", bg_model),
            ("models/fg.json", fg_model),
            ("materials/bg.json", bg_mat),
            ("materials/fg.json", fg_mat),
            ("materials/bg.tex", &green_tex),
            ("materials/fg.tex", &red_tex),
        ],
    );
    let pkg = PkgArchive::from_bytes(pkg_bytes).unwrap();
    let assets = SceneAssetSource::from_parts(Some(pkg), None, None);

    let renderer = SceneRenderer::load(&gpu, &assets, wgpu::TextureFormat::Rgba8Unorm)
        .expect("load synthetic scene");
    assert_eq!(renderer.report().rendered_layers, 2);

    let rgba = renderer
        .render_to_rgba(&gpu, 64, 64, 0.0, None)
        .expect("render offscreen RGBA");
    assert_eq!(rgba.len(), 64 * 64 * 4);

    let corner_idx = (2 * 64 + 2) * 4;
    assert!(rgba[corner_idx] < 5);
    assert!((rgba[corner_idx + 1] as i32 - 200).abs() <= 2);
    assert!(rgba[corner_idx + 2] < 5);

    let center_idx = (32 * 64 + 32) * 4;
    assert!((rgba[center_idx] as i32 - 100).abs() <= 3);
    assert!((rgba[center_idx + 1] as i32 - 100).abs() <= 3);
    assert!(rgba[center_idx + 2] < 5);
}

#[test]
fn multi_pass_effect_graph_animates_over_time_with_fbo_ping_pong() {
    let cfg = GpuContextConfig::default();
    let instance = GpuContext::create_instance(cfg);
    let gpu = GpuContext::new(instance, None, cfg).expect("headless GPU context");

    let gray_tex = build_synthetic_tex_v3(
        0,
        0,
        4,
        4,
        4,
        4,
        -1,
        false,
        &[100, 100, 100, 255].repeat(16),
    );

    let scene_json = br#"{
        "general": {
            "orthogonalprojection": { "width": 64, "height": 64 },
            "clearcolor": "0 0 0"
        },
        "objects": [{
            "id": 1,
            "name": "AnimatedLayer",
            "image": "models/bg.json",
            "origin": "32 32 0",
            "size": "64 64",
            "effects": [{
                "file": "effects/pulse_test/effect.json",
                "visible": true,
                "passes": [{ "constantshadervalues": { "boost": 0.5 } }, {}]
            }]
        }]
    }"#;
    let effect_json = br#"{
        "passes": [
            {
                "material": "materials/effects/p0.json",
                "target": "_rt_Half",
                "bind": [{ "name": "previous", "index": 0 }]
            },
            {
                "material": "materials/effects/p1.json",
                "bind": [
                    { "name": "_rt_Half", "index": 0 },
                    { "name": "previous", "index": 1 }
                ]
            }
        ],
        "fbos": [{ "name": "_rt_Half", "scale": 2 }]
    }"#;
    let p0_mat = br#"{"passes":[{"shader":"effects/p0"}]}"#;
    let p1_mat = br#"{"passes":[{"shader":"effects/p1"}]}"#;
    let p0_vert = br#"
attribute vec3 a_Position;
attribute vec2 a_TexCoord;
varying vec2 v_TexCoord;
void main() {
gl_Position = vec4(a_Position, 1.0);
v_TexCoord = a_TexCoord;
}
"#;
    let p0_frag = br#"
uniform sampler2D g_Texture0;
uniform float g_Time;
uniform float g_Boost; // {"material":"boost","default":0.2}
varying vec2 v_TexCoord;
void main() {
vec4 c = texSample2D(g_Texture0, v_TexCoord);
c.r = saturate(c.r + g_Boost * abs(sin(g_Time)));
gl_FragColor = c;
}
"#;
    let p1_vert = br#"
uniform mat4 g_ModelViewProjectionMatrix;
attribute vec3 a_Position;
attribute vec2 a_TexCoord;
varying vec2 v_TexCoord;
void main() {
gl_Position = mul(vec4(a_Position, 1.0), g_ModelViewProjectionMatrix);
v_TexCoord = a_TexCoord;
}
"#;
    let p1_frag = br#"
uniform sampler2D g_Texture0;
uniform sampler2D g_Texture1;
varying vec2 v_TexCoord;
void main() {
vec4 fx = texSample2D(g_Texture0, v_TexCoord);
vec4 orig = texSample2D(g_Texture1, v_TexCoord);
gl_FragColor = mix(orig, fx, 1.0);
}
"#;

    let pkg_bytes = build_synthetic_pkg(
        "PKGV0002",
        &[
            ("scene.json", scene_json),
            ("models/bg.json", br#"{"material":"materials/bg.json"}"#),
            (
                "materials/bg.json",
                br#"{"passes":[{"shader":"fallback_test","textures":["bg"]}]}"#,
            ),
            ("materials/bg.tex", &gray_tex),
            ("effects/pulse_test/effect.json", effect_json),
            ("materials/effects/p0.json", p0_mat),
            ("materials/effects/p1.json", p1_mat),
            ("shaders/effects/p0.vert", p0_vert),
            ("shaders/effects/p0.frag", p0_frag),
            ("shaders/effects/p1.vert", p1_vert),
            ("shaders/effects/p1.frag", p1_frag),
        ],
    );
    let pkg = PkgArchive::from_bytes(pkg_bytes).unwrap();
    let assets = SceneAssetSource::from_parts(Some(pkg), None, None);

    let renderer = SceneRenderer::load_offscreen(&gpu, &assets).expect("load animated scene");
    assert_eq!(renderer.report().effects_loaded, 1);
    assert_eq!(renderer.report().effect_passes_compiled, 2);

    let frame_t0 = renderer.render_to_rgba(&gpu, 64, 64, 0.0, None).unwrap();
    let frame_t1 = renderer
        .render_to_rgba(&gpu, 64, 64, std::f32::consts::FRAC_PI_2, None)
        .unwrap();

    // At t=0: sin(0)=0 -> red ~100. At t=pi/2: sin(pi/2)=1 -> red ~100 + 127 = ~227!
    let center = (32 * 64 + 32) * 4;
    assert!((frame_t0[center] as i32 - 100).abs() <= 3);
    assert!(frame_t1[center] > 215);

    let diff = compare_rgba_images(64, 64, &frame_t0, &frame_t1, None).unwrap();
    assert!(diff.mae > 30.0);
}

#[test]
fn particle_system_emits_and_moves_over_time_with_r8_swizzle() {
    let cfg = GpuContextConfig::default();
    let instance = GpuContext::create_instance(cfg);
    let gpu = GpuContext::new(instance, None, cfg).expect("headless GPU context");

    // R8 single-channel solid white alpha mask (format_id = 9).
    let r8_tex = build_synthetic_tex_v3(9, 0, 4, 4, 4, 4, -1, false, &[255u8; 16]);

    let scene_json = br#"{
        "general": {
            "orthogonalprojection": { "width": 64, "height": 64 },
            "clearcolor": "0 0 0"
        },
        "objects": [{
            "id": 10,
            "name": "SnowTest",
            "particle": "particles/snow.json",
            "origin": "32 32 0",
            "scale": "1 1 1",
            "visible": true
        }]
    }"#;
    let particle_json = br#"{
        "material": "materials/particle/snow.json",
        "maxcount": 32,
        "starttime": 0,
        "emitter": [{
            "name": "boxrandom",
            "origin": "0 0 0",
            "distancemin": "0 0 0",
            "distancemax": "12 12 0",
            "rate": 0,
            "instantaneous": 16
        }],
        "initializer": [
            { "name": "lifetimerandom", "min": 5.0, "max": 6.0 },
            { "name": "sizerandom", "min": 8.0, "max": 8.0 },
            { "name": "velocityrandom", "min": "12 -10 0", "max": "16 -12 0" }
        ],
        "operator": [
            { "name": "movement", "drag": 0.0, "gravity": "0 0 0" }
        ],
        "renderer": [{ "name": "sprite" }]
    }"#;
    let particle_mat = br#"{
        "passes": [{
            "blending": "additive",
            "textures": ["particle/snow"]
        }]
    }"#;

    let pkg_bytes = build_synthetic_pkg(
        "PKGV0002",
        &[
            ("scene.json", scene_json),
            ("particles/snow.json", particle_json),
            ("materials/particle/snow.json", particle_mat),
            ("materials/particle/snow.tex", &r8_tex),
        ],
    );
    let pkg = PkgArchive::from_bytes(pkg_bytes).unwrap();
    let assets = SceneAssetSource::from_parts(Some(pkg), None, None);

    let renderer = SceneRenderer::load_offscreen(&gpu, &assets).expect("load particle scene");
    assert_eq!(renderer.report().particles_loaded, 1);

    let frame_t0 = renderer.render_to_rgba(&gpu, 64, 64, 0.0, None).unwrap();
    let frame_t1 = renderer.render_to_rgba(&gpu, 64, 64, 1.0, None).unwrap();

    // Confirm R8 swizzle rendered neutral white particles (R == G == B > 100), never solid red!
    let mut bright_white_pixels = 0usize;
    for px in frame_t0.as_chunks::<4>().0 {
        if px[0] > 100 {
            assert!(
                (px[0] as i32 - px[1] as i32).abs() <= 2
                    && (px[0] as i32 - px[2] as i32).abs() <= 2,
                "expected neutral white from R8 particle swizzle, got RGBA={px:?}"
            );
            bright_white_pixels += 1;
        }
    }
    assert!(
        bright_white_pixels >= 16,
        "expected visible emitted particles at t=0, got {bright_white_pixels} lit pixels"
    );

    // Confirm particles moved across the frame between t=0.0 and t=1.0.
    let diff = compare_rgba_images(64, 64, &frame_t0, &frame_t1, None).unwrap();
    assert!(
        diff.mae > 1.0,
        "expected particle motion between t=0 and t=1, got mae={}",
        diff.mae
    );
}

#[test]
fn puppet_mesh_assembles_atlas_and_animates_via_gpu_skinning() {
    use frame_pkg::{
        MdlBoneKeyframe, MdlVertex, SyntheticMdlAnimation, build_synthetic_puppet_mdl,
    };

    let cfg = GpuContextConfig::default();
    let instance = GpuContext::create_instance(cfg);
    let gpu = GpuContext::new(instance, None, cfg).expect("headless GPU context");

    let red_tex =
        build_synthetic_tex_v3(0, 0, 4, 4, 4, 4, -1, false, &[220, 40, 40, 255].repeat(16));

    // Quad sits in bind-pose at x in [-28, -12], y in [-8, 8] (left side of atlas),
    // controlled 100% by bone 0 (`bind_pos = (-20, 0)`).
    // `default_local_poses` moves bone 0 to `(+12, 0)` (right of center), and animation 77
    // slides bone 0 across from `(+12, 0)` to `(-12, 0)` over 1 second (30 frames @ 30 fps).
    let mk_v = |x: f32, y: f32, u: f32, v: f32| MdlVertex {
        position: [x, y, 0.0],
        normal: [0.0, 0.0, 1.0],
        tangent: [1.0, 0.0, 0.0, 1.0],
        tex_coord: [u, v],
        tex_coord_extra: [0.0, 0.0],
        blend_indices: [0, 0, 0, 0],
        blend_weights: [1.0, 0.0, 0.0, 0.0],
    };
    let verts = vec![
        mk_v(-28.0, 8.0, 0.0, 0.0),
        mk_v(-28.0, -8.0, 0.0, 1.0),
        mk_v(-12.0, -8.0, 1.0, 1.0),
        mk_v(-12.0, 8.0, 1.0, 0.0),
    ];
    let indices = vec![0u16, 1, 2, 0, 2, 3];
    let bind_m = Mat4::translate(-20.0, 0.0, 0.0).0;
    let default_m = Mat4::translate(12.0, 0.0, 0.0).0;
    let kf_start = MdlBoneKeyframe {
        position: [12.0, 0.0, 0.0],
        rotation: [0.0; 3],
        scale: [1.0; 3],
    };
    let kf_end = MdlBoneKeyframe {
        position: [-12.0, 0.0, 0.0],
        rotation: [0.0; 3],
        scale: [1.0; 3],
    };
    let mdl_bytes = build_synthetic_puppet_mdl(
        "materials/cat.json",
        &verts,
        &indices,
        &[(-1, bind_m, default_m)],
        &[SyntheticMdlAnimation {
            id: 77,
            name: "Slide",
            mode: "single",
            fps: 1.0,
            frame_count: 1,
            bone_tracks: vec![vec![kf_start, kf_end]],
        }],
    );

    let scene_json = br#"{
        "general": {
            "orthogonalprojection": { "width": 64, "height": 64 },
            "clearcolor": "0 0 0"
        },
        "objects": [{
            "id": 1,
            "name": "PuppetCat",
            "image": "models/cat.json",
            "origin": "32 32 0",
            "size": "64 64",
            "animationlayers": [{
                "animation": 77,
                "additive": true,
                "blend": 1.0,
                "rate": 1.0,
                "visible": true
            }]
        }]
    }"#;
    let model_json = br#"{"material":"materials/cat.json","puppet":"models/cat_puppet.mdl"}"#;
    let mat_json = br#"{"passes":[{"shader":"fallback_test","textures":["cat"]}]}"#;

    let pkg_bytes = build_synthetic_pkg(
        "PKGV0002",
        &[
            ("scene.json", scene_json),
            ("models/cat.json", model_json),
            ("models/cat_puppet.mdl", &mdl_bytes),
            ("materials/cat.json", mat_json),
            ("materials/cat.tex", &red_tex),
        ],
    );
    let pkg = PkgArchive::from_bytes(pkg_bytes).unwrap();
    let assets = SceneAssetSource::from_parts(Some(pkg), None, None);

    let renderer = SceneRenderer::load_offscreen(&gpu, &assets).expect("load puppet scene");
    assert_eq!(renderer.report().puppets_loaded, 1);

    // At t=0.0: assembled default pose centers quad at (32 + 12, 32) = (44, 32) -> right side is red!
    let frame_t0 = renderer.render_to_rgba(&gpu, 64, 64, 0.0, None).unwrap();
    let px_right_t0 = (32 * 64 + 44) * 4;
    let px_left_t0 = (32 * 64 + 20) * 4;
    assert!(
        frame_t0[px_right_t0] > 200,
        "expected puppet assembled on right at t=0, got R={}",
        frame_t0[px_right_t0]
    );
    assert!(
        frame_t0[px_left_t0] < 10,
        "expected left side empty at t=0, got R={}",
        frame_t0[px_left_t0]
    );

    // At t=1.0: animation moves bone 0 to (-12, 0) -> world (20, 32) -> left side is red!
    let frame_t1 = renderer.render_to_rgba(&gpu, 64, 64, 1.0, None).unwrap();
    assert!(
        frame_t1[px_left_t0] > 200,
        "expected puppet animated to left at t=1, got R={}",
        frame_t1[px_left_t0]
    );
    assert!(
        frame_t1[px_right_t0] < 10,
        "expected right side empty at t=1, got R={}",
        frame_t1[px_right_t0]
    );
}

#[test]
fn scripted_text_layer_renders_and_updates_when_script_changes() {
    let cfg = GpuContextConfig::default();
    let instance = GpuContext::create_instance(cfg);
    let gpu = GpuContext::new(instance, None, cfg).expect("headless gpu");
    let scene_json = br#"{
        "general": {
            "clearcolor": "0 0 0",
            "orthogonalprojection": { "width": 256, "height": 128 }
        },
        "objects": [{
            "id": 1,
            "name": "LiveClock",
            "origin": "128 64 0",
            "size": "240 100",
            "pointsize": 36.0,
            "horizontalalign": "center",
            "verticalalign": "center",
            "color": "1 1 1",
            "alpha": 1.0,
            "text": {
                "value": "00:00",
                "script": "export function update(v) { return engine.runtime < 0.5 ? '11:11' : '88:88'; }"
            }
        }]
    }"#;
    let pkg_bytes = build_synthetic_pkg("PKGV0002", &[("scene.json", scene_json)]);
    let pkg = PkgArchive::from_bytes(pkg_bytes).unwrap();
    let assets = SceneAssetSource::from_parts(Some(pkg), None, None);

    let renderer = SceneRenderer::load_offscreen(&gpu, &assets).expect("load text scene");
    assert_eq!(renderer.report().texts_loaded, 1);
    assert_eq!(renderer.report().scripts_loaded, 1);

    let f0 = renderer.render_to_rgba(&gpu, 256, 128, 0.1, None).unwrap();
    let f1 = renderer.render_to_rgba(&gpu, 256, 128, 1.0, None).unwrap();

    let lit_f0 = f0
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|px| px[0] > 128)
        .count();
    let lit_f1 = f1
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|px| px[0] > 128)
        .count();
    assert!(
        lit_f0 > 50,
        "expected visible glyphs at t=0.1, lit={lit_f0}"
    );
    assert!(
        lit_f1 > 50,
        "expected visible glyphs at t=1.0, lit={lit_f1}"
    );
    assert_ne!(
        f0, f1,
        "expected rendered text pixels to change between '11:11' and '88:88'"
    );
}

#[test]
fn phase4f_effect_uniform_script_and_get_layer_drive_shader_output() {
    let cfg = GpuContextConfig::default();
    let instance = GpuContext::create_instance(cfg);
    let gpu = GpuContext::new(instance, None, cfg).expect("headless gpu");

    let dark_tex =
        build_synthetic_tex_v3(0, 0, 4, 4, 4, 4, -1, false, &[40, 40, 40, 255].repeat(16));
    let scene_json = br#"{
        "general": {
            "orthogonalprojection": { "width": 64, "height": 64 },
            "clearcolor": "0 0 0"
        },
        "objects": [
            {
                "id": 1,
                "name": "Marker",
                "image": "models/bg.json",
                "origin": "32 32 0",
                "size": "64 64",
                "alpha": 0.8
            },
            {
                "id": 2,
                "name": "ScriptedLayer",
                "image": "models/bg.json",
                "origin": "32 32 0",
                "size": "64 64",
                "effects": [{
                    "file": "effects/script_u/effect.json",
                    "visible": true,
                    "passes": [{
                        "constantshadervalues": {
                            "boost": {
                                "value": 0.0,
                                "script": "export function update(v) { const m = thisScene.getLayer('Marker'); return engine.runtime < 0.5 ? 0.0 : (m ? m.alpha : 0.0); }"
                            }
                        }
                    }]
                }]
            }
        ]
    }"#;
    let effect_json = br#"{ "passes": [{ "material": "materials/eff.json" }] }"#;
    let eff_mat = br#"{ "passes": [{ "shader": "effects/su" }] }"#;
    let su_vert = br#"
uniform mat4 g_ModelViewProjectionMatrix;
attribute vec3 a_Position;
attribute vec2 a_TexCoord;
varying vec2 v_TexCoord;
void main() {
gl_Position = mul(vec4(a_Position, 1.0), g_ModelViewProjectionMatrix);
v_TexCoord = a_TexCoord;
}
"#;
    let su_frag = br#"
uniform sampler2D g_Texture0;
uniform float g_Boost; // {"material":"boost","default":0.0}
varying vec2 v_TexCoord;
void main() {
vec4 c = texSample2D(g_Texture0, v_TexCoord);
c.r = saturate(c.r + g_Boost);
gl_FragColor = c;
}
"#;

    let pkg_bytes = build_synthetic_pkg(
        "PKGV0002",
        &[
            ("scene.json", scene_json),
            ("models/bg.json", br#"{"material":"materials/bg.json"}"#),
            (
                "materials/bg.json",
                br#"{"passes":[{"shader":"fallback_test","textures":["bg"]}]}"#,
            ),
            ("materials/bg.tex", &dark_tex),
            ("effects/script_u/effect.json", effect_json),
            ("materials/eff.json", eff_mat),
            ("shaders/effects/su.vert", su_vert),
            ("shaders/effects/su.frag", su_frag),
        ],
    );
    let pkg = PkgArchive::from_bytes(pkg_bytes).unwrap();
    let assets = SceneAssetSource::from_parts(Some(pkg), None, None);
    let renderer = SceneRenderer::load_offscreen(&gpu, &assets).expect("load scripted fx");
    assert_eq!(renderer.report().scripts_loaded, 1);

    let f0 = renderer.render_to_rgba(&gpu, 64, 64, 0.1, None).unwrap();
    let f1 = renderer.render_to_rgba(&gpu, 64, 64, 1.0, None).unwrap();
    let center = (32 * 64 + 32) * 4;
    assert!(
        f0[center] < 55,
        "expected low red at t=0.1, got {}",
        f0[center]
    );
    assert!(
        f1[center] > 230,
        "expected boosted red from thisScene.getLayer('Marker').alpha at t=1.0, got {}",
        f1[center]
    );
}

#[test]
fn phase4f_sound_light_and_perspective_camera_scene_loads_and_renders() {
    let cfg = GpuContextConfig::default();
    let instance = GpuContext::create_instance(cfg);
    let gpu = GpuContext::new(instance, None, cfg).expect("headless gpu");

    let white_tex = build_synthetic_tex_v3(
        0,
        0,
        4,
        4,
        4,
        4,
        -1,
        false,
        &[255, 255, 255, 255].repeat(16),
    );
    let scene_json = br#"{
        "camera": {
            "eye": "0 0 100",
            "center": "0 0 0",
            "up": "0 1 0"
        },
        "general": {
            "orthogonalprojection": null,
            "fov": 60.0,
            "nearz": 0.1,
            "farz": 1000.0,
            "clearcolor": "0 0 0",
            "ambientcolor": "0.1 0.1 0.1"
        },
        "objects": [
            {
                "id": 1,
                "name": "AmbientMusic",
                "sound": ["sounds/bgm.wav"],
                "volume": 0.65,
                "playbackmode": "loop"
            },
            {
                "id": 2,
                "name": "WarmKeyLight",
                "light": "point",
                "origin": "0 0 50",
                "color": "0.9 0.3 0.1",
                "intensity": 1.0,
                "radius": 50.0
            },
            {
                "id": 3,
                "name": "LitPlane",
                "image": "models/plane.json",
                "origin": "0 0 0",
                "size": "80 80",
                "scale": "1 1 1"
            }
        ]
    }"#;
    let lit_vert = br#"
uniform mat4 g_ModelViewProjectionMatrix;
uniform vec3 g_LightsPosition[4];
attribute vec3 a_Position;
attribute vec2 a_TexCoord;
varying vec2 v_TexCoord;
varying vec3 v_LightPos;
void main() {
gl_Position = mul(vec4(a_Position, 1.0), g_ModelViewProjectionMatrix);
v_TexCoord = a_TexCoord;
v_LightPos = g_LightsPosition[0];
}
"#;
    let lit_frag = br#"
uniform sampler2D g_Texture0;
uniform vec4 g_LightsColorPremultiplied[3];
uniform vec3 g_LightAmbientColor;
varying vec2 v_TexCoord;
varying vec3 v_LightPos;
void main() {
vec4 base = texSample2D(g_Texture0, v_TexCoord);
float d2 = max(dot(v_LightPos, v_LightPos), 1.0);
vec3 lit = g_LightAmbientColor + g_LightsColorPremultiplied[0].rgb / d2;
gl_FragColor = vec4(saturate(base.rgb * lit), 1.0);
}
"#;

    let pkg_bytes = build_synthetic_pkg(
        "PKGV0002",
        &[
            ("scene.json", scene_json),
            ("sounds/bgm.wav", b"RIFFfakewavpayload"),
            (
                "models/plane.json",
                br#"{"material":"materials/plane.json"}"#,
            ),
            (
                "materials/plane.json",
                br#"{"passes":[{"shader":"lit_test","textures":["white"]}]}"#,
            ),
            ("materials/white.tex", &white_tex),
            ("shaders/lit_test.vert", lit_vert),
            ("shaders/lit_test.frag", lit_frag),
        ],
    );
    let pkg = PkgArchive::from_bytes(pkg_bytes).unwrap();
    let assets = SceneAssetSource::from_parts(Some(pkg), None, None);
    let mut renderer =
        SceneRenderer::load(&gpu, &assets, wgpu::TextureFormat::Rgba8Unorm).expect("load 3D");
    assert_eq!(renderer.report().sounds_loaded, 1);
    assert_eq!(renderer.report().lights_loaded, 1);
    assert!(renderer.report().skipped_layers.is_empty());

    let specs = renderer.take_sound_specs();
    assert_eq!(specs.len(), 1);
    assert_eq!(specs[0].name, "AmbientMusic");
    assert!((specs[0].volume - 0.65).abs() < 1e-4);
    assert_eq!(specs[0].mode, SoundPlaybackMode::Loop);
    assert_eq!(
        specs[0].tracks[0].as_in_memory_bytes(),
        Some(b"RIFFfakewavpayload".as_slice())
    );

    let rgba = renderer.render_to_rgba(&gpu, 64, 64, 0.0, None).unwrap();
    let center = (32 * 64 + 32) * 4;
    // Center of perspective plane receives ambient (0.1) + warm key light (0.9, 0.3, 0.1)
    // at distance 50 with radius 50 => (1.0, 0.4, 0.2)!
    assert!(
        rgba[center] > 235,
        "expected warm R~255, got {}",
        rgba[center]
    );
    assert!(
        rgba[center + 1] > 80 && rgba[center + 1] < 130,
        "expected warm G~102, got {}",
        rgba[center + 1]
    );
    assert!(
        rgba[center + 2] > 30 && rgba[center + 2] < 75,
        "expected warm B~51, got {}",
        rgba[center + 2]
    );
}

#[test]
fn phase4f_trailing_fullscreen_compose_eliminates_scene_blit() {
    let cfg = GpuContextConfig::default();
    let instance = GpuContext::create_instance(cfg);
    let gpu = GpuContext::new(instance, None, cfg).expect("headless gpu");

    let blue_tex =
        build_synthetic_tex_v3(0, 0, 4, 4, 4, 4, -1, false, &[20, 40, 200, 255].repeat(16));
    let scene_json = br#"{
        "general": {
            "orthogonalprojection": { "width": 64, "height": 64 },
            "clearcolor": "0 0 0"
        },
        "objects": [
            {
                "id": 1,
                "name": "BG",
                "image": "models/bg.json",
                "origin": "32 32 0",
                "size": "64 64"
            },
            {
                "id": 2,
                "name": "FinalPost",
                "image": "models/util/fullscreenlayer.json",
                "fullscreen": true,
                "effects": [{
                    "file": "effects/invert/effect.json",
                    "visible": true
                }]
            }
        ]
    }"#;
    let invert_vert = br#"
attribute vec3 a_Position;
attribute vec2 a_TexCoord;
varying vec2 v_TexCoord;
void main() {
gl_Position = vec4(a_Position, 1.0);
v_TexCoord = a_TexCoord;
}
"#;
    let invert_frag = br#"
uniform sampler2D g_Texture0;
varying vec2 v_TexCoord;
void main() {
vec4 c = texSample2D(g_Texture0, v_TexCoord);
gl_FragColor = vec4(1.0 - c.rgb, 1.0);
}
"#;
    let pkg_bytes = build_synthetic_pkg(
        "PKGV0002",
        &[
            ("scene.json", scene_json),
            ("models/bg.json", br#"{"material":"materials/bg.json"}"#),
            (
                "materials/bg.json",
                br#"{"passes":[{"shader":"fallback_test","textures":["bg"]}]}"#,
            ),
            ("materials/bg.tex", &blue_tex),
            (
                "effects/invert/effect.json",
                br#"{"passes":[{"material":"materials/inv.json"}]}"#,
            ),
            (
                "materials/inv.json",
                br#"{"passes":[{"shader":"effects/inv"}]}"#,
            ),
            ("shaders/effects/inv.vert", invert_vert),
            ("shaders/effects/inv.frag", invert_frag),
        ],
    );
    let pkg = PkgArchive::from_bytes(pkg_bytes).unwrap();
    let assets = SceneAssetSource::from_parts(Some(pkg), None, None);
    let renderer = SceneRenderer::load_offscreen(&gpu, &assets).expect("load compose scene");
    assert!(
        renderer.scene_rt.is_some(),
        "expected scene_rt allocated for fullscreen compose"
    );
    assert!(
        renderer.scene_blit.is_none(),
        "expected trailing fullscreen compose pass to target FinalSwapchain directly and eliminate scene_blit"
    );

    let rgba = renderer.render_to_rgba(&gpu, 64, 64, 0.0, None).unwrap();
    let center = (32 * 64 + 32) * 4;
    // Inverted [20, 40, 200] => [235, 215, 55]
    assert!((rgba[center] as i32 - 235).abs() <= 3);
    assert!((rgba[center + 1] as i32 - 215).abs() <= 3);
    assert!((rgba[center + 2] as i32 - 55).abs() <= 3);
}

#[test]
fn renders_3d_mdl_meshes_with_depth32float_occlusion() {
    let cfg = GpuContextConfig::default();
    let instance = GpuContext::create_instance(cfg);
    let gpu = GpuContext::new(instance, None, cfg).expect("headless gpu");

    let build_quad_mdl = |mat_path: &str| -> Vec<u8> {
        let mut b = Vec::new();
        let flags: u32 = 0x0F; // pos + normal + tangent + uv
        b.extend_from_slice(b"MDLV0023\0");
        b.extend_from_slice(&flags.to_le_bytes());
        b.extend_from_slice(&1u32.to_le_bytes());
        b.extend_from_slice(&1u32.to_le_bytes());
        b.extend_from_slice(mat_path.as_bytes());
        b.push(0);
        b.extend_from_slice(&0u32.to_le_bytes());
        for f in [-5.0f32, -5.0, 0.0, 5.0, 5.0, 0.0] {
            b.extend_from_slice(&f.to_le_bytes());
        }
        b.extend_from_slice(&flags.to_le_bytes());
        b.extend_from_slice(&(4u32 * 48).to_le_bytes());
        // CCW front-facing quad facing +Z toward the camera
        let corners = [
            (-5.0f32, -5.0f32, 0.0f32, 0.0f32, 1.0f32),
            (5.0, -5.0, 0.0, 1.0, 1.0),
            (5.0, 5.0, 0.0, 1.0, 0.0),
            (-5.0, 5.0, 0.0, 0.0, 0.0),
        ];
        for (x, y, z, u, v) in corners {
            for f in [x, y, z, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0, u, v] {
                b.extend_from_slice(&f.to_le_bytes());
            }
        }
        b.extend_from_slice(&12u32.to_le_bytes());
        for idx in [0u16, 1, 2, 0, 2, 3] {
            b.extend_from_slice(&idx.to_le_bytes());
        }
        b.extend_from_slice(&[0u8; 6]);
        b.push(0);
        b
    };

    let red_tex =
        build_synthetic_tex_v3(0, 0, 4, 4, 4, 4, -1, false, &[240, 20, 20, 255].repeat(16));
    let blue_tex =
        build_synthetic_tex_v3(0, 0, 4, 4, 4, 4, -1, false, &[20, 40, 240, 255].repeat(16));
    let near_mdl = build_quad_mdl("materials/near.json");
    let far_mdl = build_quad_mdl("materials/far.json");

    // Deliberately list the NEAR red mesh BEFORE the FAR blue mesh:
    // without Depth32Float depth testing, the later blue mesh would overwrite red!
    let scene_json = br#"{
        "camera": { "eye": "0 0 10", "center": "0 0 0", "up": "0 1 0" },
        "general": {
            "orthogonalprojection": null,
            "fov": 60.0,
            "nearz": 0.1,
            "farz": 200.0,
            "clearcolor": "0 0 0",
            "ambientcolor": "0.8 0.8 0.8"
        },
        "objects": [
            {
                "id": 1,
                "name": "NearRed",
                "model": "models/near.mdl",
                "origin": "0 0 0",
                "scale": "0.5 0.5 1"
            },
            {
                "id": 2,
                "name": "FarBlue",
                "model": "models/far.mdl",
                "origin": "0 0 -5",
                "scale": "3 3 3"
            }
        ]
    }"#;
    let near_mat = br#"{"passes":[{"shader":"fallback_3d","textures":["near"]}]}"#;
    let far_mat = br#"{"passes":[{"shader":"fallback_3d","textures":["far"]}]}"#;

    let pkg_bytes = build_synthetic_pkg(
        "PKGV0002",
        &[
            ("scene.json", scene_json),
            ("models/near.mdl", &near_mdl),
            ("models/far.mdl", &far_mdl),
            ("materials/near.json", near_mat),
            ("materials/far.json", far_mat),
            ("materials/near.tex", &red_tex),
            ("materials/far.tex", &blue_tex),
        ],
    );
    let pkg = PkgArchive::from_bytes(pkg_bytes).unwrap();
    let assets = SceneAssetSource::from_parts(Some(pkg), None, None);
    let renderer = SceneRenderer::load_offscreen(&gpu, &assets).expect("load 3d scene");
    assert!(renderer.has_depth, "3D scene must enable Depth32Float");
    assert_eq!(renderer.report().models_3d_loaded, 2);

    let rgba = renderer.render_to_rgba(&gpu, 64, 64, 0.0, None).unwrap();
    let center = (32 * 64 + 32) * 4;
    assert!(
        rgba[center] > 150 && rgba[center + 2] < 60,
        "expected nearer red 3D mesh to occlude later-drawn farther blue mesh, got rgba={:?}",
        &rgba[center..center + 4]
    );
    // Outer corner sees only the larger farther blue mesh
    let corner = (4 * 64 + 4) * 4;
    assert!(
        rgba[corner + 2] > 150 && rgba[corner] < 60,
        "expected farther blue 3D mesh visible around edges, got rgba={:?}",
        &rgba[corner..corner + 4]
    );
}

#[test]
fn user_shader_values_maps_prop_key_to_material_key() {
    let mut usv = BTreeMap::new();
    usv.insert("schemecolor".to_string(), "tint".to_string());
    usv.insert("bgcolor".to_string(), "tint2".to_string());
    let mut user_props = BTreeMap::new();
    user_props.insert("schemecolor".to_string(), Value::from("1 0.2 0.05"));
    user_props.insert("bgcolor".to_string(), Value::from("0.1 0.05 0.0"));
    let mut constants = BTreeMap::new();

    apply_user_shader_values(&usv, &user_props, &mut constants);
    assert_eq!(
        constants.get("tint").and_then(Value::as_str),
        Some("1 0.2 0.05")
    );
    assert_eq!(
        constants.get("tint2").and_then(Value::as_str),
        Some("0.1 0.05 0.0")
    );
}

#[test]
fn spritesheet_anim_evaluates_multipage_uv_rects() {
    let anim = SpriteSheetAnim {
        frames: vec![
            frame_pkg::TexSpriteFrame {
                image_id: 0,
                frame_time: 0.5,
                x: 0.0,
                y: 0.0,
                width: 512.0,
                width_y: 0.0,
                height_x: 0.0,
                height: 256.0,
            },
            frame_pkg::TexSpriteFrame {
                image_id: 1,
                frame_time: 0.5,
                x: 512.0,
                y: 256.0,
                width: 512.0,
                width_y: 0.0,
                height_x: 0.0,
                height: 256.0,
            },
        ],
        total_duration: 1.0,
        page_sizes: vec![(1024, 512), (1024, 512)],
        frame_override: Cell::new(None),
        _page_textures: Vec::new(),
    };

    let (t0, r0, p0) = anim.evaluate(0.1);
    assert_eq!(p0, 0);
    assert!((t0[0] - 0.0).abs() < 1e-5 && (t0[1] - 0.0).abs() < 1e-5);
    assert!((r0[0] - 0.5).abs() < 1e-5 && (r0[3] - 0.5).abs() < 1e-5);

    let (t1, r1, p1) = anim.evaluate(0.6);
    assert_eq!(p1, 1);
    assert!((t1[0] - 0.5).abs() < 1e-5 && (t1[1] - 0.5).abs() < 1e-5);
    assert!((r1[0] - 0.5).abs() < 1e-5 && (r1[3] - 0.5).abs() < 1e-5);
}

#[test]
fn shadow_map_pass_and_lighting_v1_shadow_shader_compile_cleanly() {
    let cfg = GpuContextConfig::default();
    let instance = GpuContext::create_instance(cfg);
    let gpu = GpuContext::new(instance, None, cfg).expect("headless gpu");
    let sm1 = create_shadow_map_pass(&gpu, 1, SHADOW_TILE_DIM);
    assert_eq!(
        sm1.depth_tex.texture_size,
        (SHADOW_TILE_DIM, SHADOW_TILE_DIM)
    );
    let sm4 = create_shadow_map_pass(&gpu, 3, SHADOW_TILE_DIM);
    assert_eq!(
        sm4.depth_tex.texture_size,
        (SHADOW_TILE_DIM * 2, SHADOW_TILE_DIM * 2)
    );
    let ssao = create_ssao_pass(&gpu, (320, 180), 1.0, 12.0, 0.02);
    assert_eq!(ssao.ao_tex.texture_size, (320, 180));

    let vert = r#"
uniform mat4 g_ModelMatrix;
uniform mat4 g_ViewProjectionMatrix;
attribute vec3 a_Position;
attribute vec3 a_Normal;
varying vec3 v_WorldPos;
varying vec3 v_Normal;
void main() {
vec4 wp = mul(vec4(a_Position, 1.0), g_ModelMatrix);
v_WorldPos = wp.xyz;
v_Normal = a_Normal;
gl_Position = mul(wp, g_ViewProjectionMatrix);
}
"#;
    let frag = r#"
#require LightingV1
uniform vec3 g_EyePosition;
varying vec3 v_WorldPos;
varying vec3 v_Normal;
void main() {
vec3 lit = PerformLighting_V1(v_WorldPos, vec3(1.0), v_Normal, g_EyePosition - v_WorldPos, vec3(1.0), vec3(0.04), 0.5, 0.0);
gl_FragColor = vec4(lit, 1.0);
}
"#;
    let mut combos = BTreeMap::new();
    combos.insert("LIGHTING".to_string(), 1);
    combos.insert("FRAME_SHADOW_MAP".to_string(), 1);
    let (_vs, fs) = translate_we_shader_pair(vert, frag, &combos, |_| None)
        .expect("shadow shader compiles");
    assert!(
        fs.uniforms.iter().any(|u| u.name == "g_ShadowMatrices"),
        "g_ShadowMatrices uniform should be reflected"
    );
    assert!(
        fs.uniforms.iter().any(|u| u.name == "g_ShadowAtlasInfo"),
        "g_ShadowAtlasInfo uniform should be reflected"
    );
    assert!(
        fs.samplers.iter().any(|s| s.name == "g_Texture7"),
        "g_Texture7 shadow atlas sampler should be reflected"
    );
}

#[test]
fn puppet_channelmap_shader_and_blend_weights_pack_cleanly() {
    let vert = r#"
// [COMBO] {"combo":"BLENDROWCOUNT","default":1}
uniform mat4 g_ModelViewProjectionMatrix;
uniform vec4 g_BlendMap[BLENDROWCOUNT];
attribute vec3 a_Position;
attribute vec4 a_TexCoordVec4;
attribute uint4 a_BlendIndices;
varying vec3 v_TexCoordBlend;
void main() {
gl_Position = mul(vec4(a_Position, 1.0), g_ModelViewProjectionMatrix);
v_TexCoordBlend = vec3(a_TexCoordVec4.xy, g_BlendMap[0].x);
}
"#;
    let frag = r#"
uniform sampler2D g_Texture0;
uniform vec4 g_Color4;
varying vec3 v_TexCoordBlend;
void main() {
vec4 albedo = texSample2D(g_Texture0, v_TexCoordBlend.xy);
albedo.rgb *= g_Color4 * max(1.0, v_TexCoordBlend.z);
gl_FragColor = albedo;
}
"#;
    let mut combos = BTreeMap::new();
    combos.insert("BLENDROWCOUNT".to_string(), 1);
    let (vs, fs) = translate_we_shader_pair(vert, frag, &combos, |_| None)
        .expect("puppettexturechannels-like shader compiles");
    assert!(
        vs.uniforms.iter().any(|u| u.name == "g_BlendMap"),
        "g_BlendMap uniform should be reflected"
    );
    assert!(
        fs.samplers.iter().any(|s| s.name == "g_Texture0"),
        "g_Texture0 sampler should be reflected"
    );
}

#[test]
fn scaled_down_composelayer_is_not_treated_as_fullscreen() {
    // Reproduces Workshop 3848788178 (Issue #4): a 1920x1080 composelayer scaled down
    // to an audio bar must not be classified as a fullscreen compose layer.
    let scaled: SceneObject = serde_json::from_str(
        r#"{
            "image": "models/util/composelayer.json",
            "name": "Green",
            "size": "1920 1080",
            "scale": "0.10610 0.72040 0.62471"
        }"#,
    )
    .expect("scaled composelayer parses");
    assert!(
        !is_fullscreen_compose_object(&scaled, 1672, 941),
        "scaled-down composelayer must not be treated as fullscreen"
    );

    let unscaled_passthrough: SceneObject = serde_json::from_str(
        r#"{
            "image": "models/util/composelayer.json",
            "name": "FullScreenFx",
            "size": "1920 1080",
            "scale": "1.0 1.0 1.0",
            "config": { "passthrough": true }
        }"#,
    )
    .expect("unscaled passthrough composelayer parses");
    assert!(
        is_fullscreen_compose_object(&unscaled_passthrough, 1920, 1080),
        "full-size passthrough composelayer should be treated as fullscreen"
    );

    let overlay_no_passthrough: SceneObject = serde_json::from_str(
        r#"{
            "image": "models/util/composelayer.json",
            "name": "AudioBarOverlay",
            "size": "1920 1080",
            "scale": "1.0 1.0 1.0"
        }"#,
    )
    .expect("non-passthrough composelayer parses");
    assert!(
        !is_fullscreen_compose_object(&overlay_no_passthrough, 1920, 1080),
        "non-passthrough composelayer overlay must not be treated as fullscreen"
    );

    assert_eq!(alpha_output_mode_for_blending(Some("screen")), 1);
    assert_eq!(alpha_output_mode_for_blending(Some("multiply")), 1);
    assert_eq!(alpha_output_mode_for_blending(Some("lighten")), 1);
    assert_eq!(alpha_output_mode_for_blending(Some("darken")), 2);
    assert_eq!(alpha_output_mode_for_blending(Some("translucent")), 0);
    assert_eq!(alpha_output_mode_for_blending(Some("additive")), 0);
    assert_eq!(alpha_output_mode_for_blending(None), 0);

    // Issue #7: WE `common_blending.h` BLENDMODE 31 is `A + B * opacity` (additive).
    assert_eq!(
        effective_we_blending(Some(31), Some("translucent")),
        Some("additive")
    );
    assert_eq!(effective_we_blending(Some(8), None), Some("additive"));
    assert_eq!(
        effective_we_blending(Some(0), Some("translucent")),
        Some("translucent")
    );
}

#[test]
fn parented_object_defaults_omitted_origin_to_zero() {
    let root: SceneObject = serde_json::from_str(r#"{"id": 1, "name": "root"}"#).unwrap();
    let child: SceneObject = serde_json::from_str(
        r#"{"id": 2, "parent": 1, "attachment": "Attachment", "name": "child"}"#,
    )
    .unwrap();
    assert_eq!(
        default_object_origin(&root, 3840.0, 2160.0),
        [1920.0, 1080.0, 0.0]
    );
    assert_eq!(
        default_object_origin(&child, 3840.0, 2160.0),
        [0.0, 0.0, 0.0]
    );
}

#[test]
fn composite_sources_are_inserted_before_their_first_user() {
    let scene = r#"{"objects":[
        {"id":1,"name":"body","image":"a.json","effects":[
            {"file":"effects/blend/effect.json","visible":{"user":"v2","value":false},
             "passes":[{"textures":[null,"_rt_imageLayerComposite_2_a","_rt_imageLayerComposite_1_a"]}]}]},
        {"id":2,"name":"outfit","image":"b.json","visible":false,"effects":[
            {"file":"effects/blend/effect.json","passes":[{"textures":[null,"_rt_imageLayerComposite_3_a"]}]}]},
        {"id":3,"name":"extra","image":"c.json","visible":false}]}"#;
    let load = |v2: bool| {
        let mut doc = SceneDocument::parse_str(scene).expect("scene");
        let props = BTreeMap::from([("v2".to_string(), Value::from(v2))]);
        let sources = insert_composite_sources(&mut doc, &props);
        (doc.objects, sources)
    };

    let (objects, sources) = load(true);
    let names: Vec<&str> = objects.iter().map(|o| o.name.as_str()).collect();
    assert_eq!(
        names,
        ["", "", "body", "outfit", "extra"],
        "scripts must not see the copies"
    );
    assert_eq!(sources.len(), 2);
    assert_eq!(sources[&0].key, "_rt_we_composite_3");
    assert_eq!(sources[&1].key, "_rt_we_composite_2");
    assert_eq!(sources[&1].layer_name, "outfit");
    let slots = &objects[2].effects[0].passes[0].textures;
    assert_eq!(slots[1].as_deref(), Some("_rt_we_composite_2"));
    // A layer sampling itself keeps reading its own previous pass.
    assert_eq!(slots[2].as_deref(), Some("_rt_imageLayerComposite_1_a"));
    assert!(objects[0].visible.is_none() && objects[3].visible.is_some());
    let ids: std::collections::HashSet<_> = objects.iter().map(|o| o.id).collect();
    assert_eq!(ids.len(), objects.len());

    // Nothing is prepared while the switch is off.
    let (objects, sources) = load(false);
    assert_eq!((objects.len(), sources.len()), (3, 0));
}

#[test]
fn composite_reference_cycles_terminate() {
    let scene = r#"{"objects":[
        {"id":1,"name":"a","image":"a.json","effects":[{"file":"e","passes":[{"textures":["_rt_imageLayerComposite_2_a"]}]}]},
        {"id":2,"name":"b","image":"b.json","effects":[{"file":"e","passes":[{"textures":["_rt_imageLayerComposite_1_a"]}]}]}]}"#;
    let mut doc = SceneDocument::parse_str(scene).expect("scene");
    let sources = insert_composite_sources(&mut doc, &BTreeMap::new());
    assert_eq!(doc.objects.len(), 2 + sources.len());
    assert!(sources.len() <= 2);
}

#[test]
fn color_adjustments_apply_grayscale_and_brightness_in_gpu_blit() {
    let cfg = GpuContextConfig::default();
    let instance = GpuContext::create_instance(cfg);
    let gpu = GpuContext::new(instance, None, cfg).expect("headless gpu");

    let red_tex =
        build_synthetic_tex_v3(0, 0, 4, 4, 4, 4, -1, false, &[220, 40, 20, 255].repeat(16));
    let scene_json = br#"{
        "general": {
            "orthogonalprojection": { "width": 64, "height": 64 },
            "clearcolor": "0 0 0"
        },
        "objects": [{
            "id": 1,
            "name": "BG",
            "image": "models/bg.json",
            "origin": "32 32 0",
            "size": "64 64"
        }]
    }"#;
    let pkg_bytes = build_synthetic_pkg(
        "PKGV0002",
        &[
            ("scene.json", scene_json),
            ("models/bg.json", br#"{"material":"materials/bg.json"}"#),
            (
                "materials/bg.json",
                br#"{"passes":[{"shader":"genericimage2","textures":["bg"]}]}"#,
            ),
            ("materials/bg.tex", &red_tex),
        ],
    );
    let pkg = PkgArchive::from_bytes(pkg_bytes).unwrap();
    let assets = SceneAssetSource::from_parts(Some(pkg), None, None);

    // Grayscale (saturation = 0.0) should produce R == G == B near Rec.709 luma (~77).
    let gray_quality = SceneQualityConfig {
        color: ColorAdjustments {
            saturation: 0.0,
            ..ColorAdjustments::default()
        },
        ..SceneQualityConfig::default()
    };
    let renderer = SceneRenderer::load_offscreen_for_viewport_with_quality(
        &gpu,
        &assets,
        Some((64, 64)),
        gray_quality,
    )
    .expect("load grayscale");
    assert!(renderer.scene_blit.is_some());
    let rgba = renderer.render_to_rgba(&gpu, 64, 64, 0.0, None).unwrap();
    let c = (32 * 64 + 32) * 4;
    assert!(
        (rgba[c] as i16 - rgba[c + 1] as i16).abs() <= 2
            && (rgba[c + 1] as i16 - rgba[c + 2] as i16).abs() <= 2,
        "expected grayscale R≈G≈B, got {:?}",
        &rgba[c..c + 3]
    );
    assert!(
        rgba[c] > 60 && rgba[c] < 95,
        "expected Rec.709 luma ~77, got {}",
        rgba[c]
    );
    // Fast-path glass SHM capture reuses `scene_rt` via `scene_blit` + cached readback buffer.
    let bgra1 = renderer.capture_glass_shm_bgra(&gpu, 32, 32, 0.0).unwrap();
    let bgra2 = renderer.capture_glass_shm_bgra(&gpu, 32, 32, 0.0).unwrap();
    assert_eq!(bgra1.len(), 32 * 32 * 4);
    assert_eq!(bgra1, bgra2);
    let gc = (16 * 32 + 16) * 4;
    assert!(
        bgra1[gc] > 60 && bgra1[gc] < 95,
        "expected glass SHM fast-path luma ~77, got {}",
        bgra1[gc]
    );
}

#[test]
fn glass_shm_async_capture_roundtrip_matches_sync() {
    let cfg = GpuContextConfig::default();
    let instance = GpuContext::create_instance(cfg);
    let gpu = GpuContext::new(instance, None, cfg).expect("headless gpu");

    let red_tex =
        build_synthetic_tex_v3(0, 0, 4, 4, 4, 4, -1, false, &[220, 40, 20, 255].repeat(16));
    let scene_json = br#"{
        "general": {
            "orthogonalprojection": { "width": 64, "height": 64 },
            "clearcolor": "0 0 0"
        },
        "objects": [{
            "id": 1,
            "name": "BG",
            "image": "models/bg.json",
            "origin": "32 32 0",
            "size": "64 64"
        }]
    }"#;
    let pkg_bytes = build_synthetic_pkg(
        "PKGV0002",
        &[
            ("scene.json", scene_json),
            ("models/bg.json", br#"{"material":"materials/bg.json"}"#),
            (
                "materials/bg.json",
                br#"{"passes":[{"shader":"genericimage2","textures":["bg"]}]}"#,
            ),
            ("materials/bg.tex", &red_tex),
        ],
    );
    let pkg = PkgArchive::from_bytes(pkg_bytes).unwrap();
    let assets = SceneAssetSource::from_parts(Some(pkg), None, None);
    let gray_quality = SceneQualityConfig {
        color: ColorAdjustments {
            saturation: 0.0,
            ..ColorAdjustments::default()
        },
        ..SceneQualityConfig::default()
    };
    let renderer = SceneRenderer::load_offscreen_for_viewport_with_quality(
        &gpu,
        &assets,
        Some((64, 64)),
        gray_quality,
    )
    .expect("load grayscale");

    // Populate `scene_rt` first, matching the live render loop.
    let _ = renderer.render_to_rgba(&gpu, 64, 64, 0.0, None).unwrap();
    assert!(renderer.poll_glass_shm_capture(&gpu).is_none());

    let sync_bgra = renderer.capture_glass_shm_bgra(&gpu, 32, 32, 0.0).unwrap();

    assert!(renderer.begin_glass_shm_capture(&gpu, 32, 32, 0.0).unwrap());
    // A second begin while in-flight must return Ok(false) immediately without blocking.
    assert!(!renderer.begin_glass_shm_capture(&gpu, 32, 32, 0.0).unwrap());

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let mut polled = None;
    while std::time::Instant::now() < deadline {
        if let Some(res) = renderer.poll_glass_shm_capture(&gpu) {
            polled = Some(res);
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let (async_bgra, w, h) = polled.expect("async glass SHM readback should complete");
    assert_eq!((w, h), (32, 32));
    assert_eq!(async_bgra, sync_bgra);
    assert!(renderer.poll_glass_shm_capture(&gpu).is_none());

    // Starting another async capture and then calling sync capture must drain/unmap cleanly.
    assert!(renderer.begin_glass_shm_capture(&gpu, 32, 32, 0.0).unwrap());
    let sync_after = renderer.capture_glass_shm_bgra(&gpu, 32, 32, 0.0).unwrap();
    assert_eq!(sync_after, sync_bgra);
}

#[test]
fn glass_shm_capture_without_scene_blit_single_render_and_reuses_scratch() {
    let cfg = GpuContextConfig::default();
    let instance = GpuContext::create_instance(cfg);
    let gpu = GpuContext::new(instance, None, cfg).expect("headless gpu");

    let red_tex =
        build_synthetic_tex_v3(0, 0, 4, 4, 4, 4, -1, false, &[220, 40, 20, 255].repeat(16));
    let scene_json = br#"{
        "general": {
            "orthogonalprojection": { "width": 64, "height": 64 },
            "clearcolor": "0 0 0",
            "cameraparallax": true,
            "cameraparallaxamount": 0.5,
            "cameraparallaxdelay": 0.5,
            "cameraparallaxmouseinfluence": 1.0
        },
        "objects": [{
            "id": 1,
            "name": "BG",
            "image": "models/bg.json",
            "origin": "32 32 0",
            "size": "64 64"
        }]
    }"#;
    let pkg_bytes = build_synthetic_pkg(
        "PKGV0002",
        &[
            ("scene.json", scene_json),
            ("models/bg.json", br#"{"material":"materials/bg.json"}"#),
            (
                "materials/bg.json",
                br#"{"passes":[{"shader":"genericimage2","textures":["bg"]}]}"#,
            ),
            ("materials/bg.tex", &red_tex),
        ],
    );
    let pkg = PkgArchive::from_bytes(pkg_bytes).unwrap();
    let assets = SceneAssetSource::from_parts(Some(pkg), None, None);
    let renderer = SceneRenderer::load_offscreen_for_viewport_with_quality(
        &gpu,
        &assets,
        Some((64, 64)),
        SceneQualityConfig::default(),
    )
    .expect("load direct-to-swapchain scene");

    assert!(
        renderer.scene_rt.is_none() && renderer.scene_blit.is_none(),
        "expected direct-to-swapchain scene without scene_rt / scene_blit"
    );

    let main_rt = gpu.device().create_texture(&wgpu::TextureDescriptor {
        label: Some("test-main-target"),
        size: wgpu::Extent3d {
            width: 64,
            height: 64,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let main_view = main_rt.create_view(&wgpu::TextureViewDescriptor::default());

    // Capture #1: piggybacks onto the single main render pass without double-rendering.
    let started1 = renderer
        .render_to_view_with_glass_capture(
            &gpu,
            &main_view,
            64,
            64,
            1.5,
            Some((1.0, 0.5)),
            Some((32, 32)),
        )
        .unwrap();
    assert!(started1);
    assert!(renderer.has_pending_glass_shm_capture());
    assert_eq!(renderer.last_time_sec.get(), Some(1.5));
    assert_eq!(renderer.last_pointer.get(), Some([1.0, 0.5]));
    let expected_parallax_x = 0.5 + 0.5 * (1.0 - (-(1.0_f32 / 60.0) / 0.5).exp());
    assert!(
        (renderer.parallax_cursor.get()[0] - expected_parallax_x).abs() < 1e-4,
        "expected single-pass parallax step ~{expected_parallax_x}, got {}",
        renderer.parallax_cursor.get()[0]
    );

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let mut ptr1: usize = 0;
    let mut px1 = [0u8; 4];
    while std::time::Instant::now() < deadline {
        if renderer.poll_glass_shm_capture_with(&gpu, |bgra, w, h| {
            assert_eq!((w, h), (32, 32));
            assert_eq!(bgra.len(), 32 * 32 * 4);
            ptr1 = bgra.as_ptr() as usize;
            let c = (16 * 32 + 16) * 4;
            px1.copy_from_slice(&bgra[c..c + 4]);
        }) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert_ne!(ptr1, 0, "capture #1 should complete");
    // RGBA [220, 40, 20, 255] -> BGRA [20, 40, 220, 255]
    assert!(
        (px1[0] as i16 - 20).abs() <= 3
            && (px1[1] as i16 - 40).abs() <= 3
            && (px1[2] as i16 - 220).abs() <= 3
            && px1[3] == 255,
        "unexpected BGRA center pixel: {px1:?}"
    );
    assert!(!renderer.has_pending_glass_shm_capture());

    // Capture #2: must reuse the exact same scratch_bgra heap allocation (no realloc/VirtualFree).
    let started2 = renderer
        .render_to_view_with_glass_capture(
            &gpu,
            &main_view,
            64,
            64,
            1.5 + 1.0 / 30.0,
            Some((1.0, 0.5)),
            Some((32, 32)),
        )
        .unwrap();
    assert!(started2);
    let deadline2 = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let mut ptr2: usize = 0;
    while std::time::Instant::now() < deadline2 {
        if renderer.poll_glass_shm_capture_with(&gpu, |bgra, w, h| {
            assert_eq!((w, h), (32, 32));
            ptr2 = bgra.as_ptr() as usize;
        }) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert_eq!(
        ptr1, ptr2,
        "expected GlassShmReadbackCache::scratch_bgra buffer to be reused without reallocation"
    );
}

#[test]
#[ignore]
fn real_3798688689_switch_button_and_title_double_click_verify() {
    let scene_dir = std::path::Path::new(
        r"I:\Users\Administrator\AppData\Roaming\DeskPilot\WorkshopDownloads\3798688689",
    );
    let we_assets = std::path::Path::new(
        r"C:\Users\Administrator\AppData\Local\DeskPilot\DeskPilotRuntime\Renderer\assets",
    );
    if !scene_dir.is_dir() || !we_assets.is_dir() {
        println!("SKIP: local wallpaper or assets not present");
        return;
    }
    let gpu_cfg = crate::GpuContextConfig {
        backend: crate::GraphicsBackendPreference::Dx12,
        power_profile: crate::GpuPowerProfile::HighPerformance,
        ..crate::GpuContextConfig::default()
    };
    let instance = GpuContext::create_instance(gpu_cfg);
    let gpu = GpuContext::new(instance, None, gpu_cfg).expect("gpu");
    let assets = SceneAssetSource::open(scene_dir, Some(we_assets)).expect("open scene");
    let renderer = SceneRenderer::load_offscreen_for_viewport(&gpu, &assets, Some((640, 360)))
        .expect("load 3798688689");
    println!(
        "Loaded: layers={}, scripts={}, needs_ptr_btns={}, has_cursor_scripts={}",
        renderer.report().rendered_layers,
        renderer.report().scripts_loaded,
        renderer.needs_pointer_buttons(),
        renderer.has_cursor_scripts(),
    );
    // Step past t=5.0s first so one-shot paper timelines would already be expired without script frame_override.
    let _ = renderer.render_to_rgba(&gpu, 320, 180, 5.0, None).unwrap();
    let before = renderer.render_to_rgba(&gpu, 320, 180, 5.1, None).unwrap();

    // Click bottom-left switch button: world (91.6, 92.5) -> norm (0.0358, 0.9358)
    renderer.dispatch_cursor_down(0.0358, 0.9358);
    renderer.dispatch_cursor_up(0.0358, 0.9358);

    // Advance simulation across full 2.2s transition and capture the envelope wipe (~t+0.85s and ~t+0.95s)
    let mut t = 5.15f32;
    let mut wipe = Vec::new();
    for step in 0..26 {
        let f = renderer.render_to_rgba(&gpu, 320, 180, t, None).unwrap();
        if step == 8 {
            wipe = f;
        }
        t += 0.1;
    }
    let after = renderer.render_to_rgba(&gpu, 320, 180, t, None).unwrap();
    let diff_pct = |a: &[u8], b: &[u8]| -> (f64, f64) {
        let mut sum: u64 = 0;
        let mut changed: u64 = 0;
        for (pa, pb) in a.chunks_exact(4).zip(b.chunks_exact(4)) {
            let d = (pa[0] as i32 - pb[0] as i32).abs()
                + (pa[1] as i32 - pb[1] as i32).abs()
                + (pa[2] as i32 - pb[2] as i32).abs();
            sum += d as u64;
            if d > 30 {
                changed += 1;
            }
        }
        let total = (320 * 180) as f64;
        (sum as f64 / (total * 3.0), changed as f64 * 100.0 / total)
    };
    let (wipe_vs_before_diff, wipe_vs_before_pct) = diff_pct(&before, &wipe);
    let (wipe_vs_after_diff, wipe_vs_after_pct) = diff_pct(&after, &wipe);
    let (mean_diff, pct_changed) = diff_pct(&before, &after);
    println!(
        "WIPE-TRANSITION vs BEFORE: diff={wipe_vs_before_diff:.2} ({wipe_vs_before_pct:.1}%), vs AFTER: diff={wipe_vs_after_diff:.2} ({wipe_vs_after_pct:.1}%)"
    );
    println!(
        "AFTER CLICK SWITCH: mean_channel_diff={mean_diff:.2}, changed_pixels={pct_changed:.1}%"
    );

    // Also test double-clicking title at world (1280, 1185) -> norm (0.5, 1 - 1185/1440 = 0.177)
    let _ = renderer.take_sound_ops();
    renderer.dispatch_cursor_down(0.5, 0.177);
    renderer.dispatch_cursor_up(0.5, 0.177);
    renderer.dispatch_cursor_down(0.5, 0.177);
    renderer.dispatch_cursor_up(0.5, 0.177);
    let sound_ops = renderer.take_sound_ops();
    println!("AFTER TITLE DOUBLE-CLICK: sound_ops={sound_ops:?}");

    assert!(
        wipe_vs_before_pct > 25.0 && wipe_vs_after_pct > 25.0,
        "Flying envelope transition wipe MUST visibly sweep across screen! vs_before={wipe_vs_before_pct:.1}%, vs_after={wipe_vs_after_pct:.1}%"
    );
    assert!(
        pct_changed > 20.0,
        "Clicking switch button MUST visibly switch kv2 -> kv1! Only {pct_changed:.1}% pixels changed!"
    );
    assert!(
        !sound_ops.is_empty(),
        "Double-clicking title MUST emit sound switch ops!"
    );
}

#[test]
fn pipeline_cache_pool_keys_and_gpu_handle_deduplication() {
    let bgl_a = BindGroupLayoutKey {
        ubo_visibility: Some(wgpu::ShaderStages::VERTEX),
        sampler_visibility: wgpu::ShaderStages::VERTEX,
        samplers: vec![],
    };
    let bgl_b = BindGroupLayoutKey {
        ubo_visibility: Some(wgpu::ShaderStages::FRAGMENT),
        sampler_visibility: wgpu::ShaderStages::FRAGMENT,
        samplers: vec![(1, 2, false)],
    };
    let bgl_cube = BindGroupLayoutKey {
        ubo_visibility: Some(wgpu::ShaderStages::FRAGMENT),
        sampler_visibility: wgpu::ShaderStages::FRAGMENT,
        samplers: vec![(1, 2, true)],
    };
    assert_ne!(bgl_a, bgl_b);
    assert_ne!(bgl_b, bgl_cube);

    let wgsl = r#"
@vertex fn vs_main(@location(0) pos: vec2<f32>) -> @builtin(position) vec4<f32> {
return vec4<f32>(pos, 0.0, 1.0);
}
@fragment fn fs_main() -> @location(0) vec4<f32> {
return vec4<f32>(1.0, 1.0, 1.0, 1.0);
}
"#;
    let wgsl_alt = r#"
@vertex fn vs_main(@location(0) pos: vec2<f32>) -> @builtin(position) vec4<f32> {
return vec4<f32>(pos, 0.0, 1.0);
}
@fragment fn fs_main() -> @location(0) vec4<f32> {
return vec4<f32>(0.5, 0.5, 0.5, 1.0);
}
"#;
    let sk1 = ShaderKey::new(wgsl);
    let sk1_dup = ShaderKey::new(wgsl);
    let sk2 = ShaderKey::new(wgsl_alt);
    assert_eq!(sk1, sk1_dup);
    assert_ne!(sk1, sk2);

    let pl_empty = PipelineLayoutKey {
        layouts: vec![BindGroupLayoutKey {
            ubo_visibility: None,
            sampler_visibility: wgpu::ShaderStages::VERTEX,
            samplers: vec![],
        }],
    };
    let rp_base = RenderPipelineKey {
        vs_shader: sk1.clone(),
        fs_shader: sk1.clone(),
        vs_entry: "vs_main",
        fs_entry: "fs_main",
        vertex_stride: 8,
        vertex_step_mode: wgpu::VertexStepMode::Vertex,
        vertex_attrs: vec![(wgpu::VertexFormat::Float32x2, 0, 0)],
        layout_key: pl_empty.clone(),
        target_format: wgpu::TextureFormat::Rgba8Unorm,
        blend: Some(wgpu::BlendState::ALPHA_BLENDING),
        write_mask: wgpu::ColorWrites::ALL,
        cull_mode: None,
        front_face: wgpu::FrontFace::Ccw,
        depth_stencil: None,
    };
    let mut rp_diff_blend = rp_base.clone();
    rp_diff_blend.blend = Some(wgpu::BlendState::REPLACE);
    assert_ne!(rp_base, rp_diff_blend);

    let mut rp_diff_shader = rp_base.clone();
    rp_diff_shader.fs_shader = sk2.clone();
    assert_ne!(rp_base, rp_diff_shader);

    let mut rp_diff_depth = rp_base.clone();
    rp_diff_depth.depth_stencil = make_depth_stencil(true, false, wgpu::CompareFunction::LessEqual)
        .as_ref()
        .map(DepthStencilKey::from_state);
    assert_ne!(rp_base, rp_diff_depth);

    // Verify real GPU handle deduplication (`Arc::ptr_eq`) for identical vs distinct keys.
    let cfg = GpuContextConfig::default();
    let instance = GpuContext::create_instance(cfg);
    let gpu = GpuContext::new(instance, None, cfg).expect("headless GPU context");
    let mut pool = PipelineCachePool::default();

    let h_bgl1 = pool.get_or_create_bind_group_layout(gpu.device(), &bgl_b, "bgl-1");
    let h_bgl2 = pool.get_or_create_bind_group_layout(gpu.device(), &bgl_b, "bgl-2");
    let h_bgl3 = pool.get_or_create_bind_group_layout(gpu.device(), &bgl_cube, "bgl-cube");
    assert!(Arc::ptr_eq(&h_bgl1, &h_bgl2));
    assert!(!Arc::ptr_eq(&h_bgl1, &h_bgl3));

    let h_rp1 = pool.get_or_create_render_pipeline(gpu.device(), rp_base.clone(), "rp-1", None);
    let h_rp2 = pool.get_or_create_render_pipeline(gpu.device(), rp_base.clone(), "rp-2", None);
    let h_rp3 = pool.get_or_create_render_pipeline(gpu.device(), rp_diff_blend, "rp-3", None);
    assert!(Arc::ptr_eq(&h_rp1, &h_rp2));
    assert!(!Arc::ptr_eq(&h_rp1, &h_rp3));
}
