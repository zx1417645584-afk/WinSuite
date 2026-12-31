//! Native Rust Wallpaper Engine Scene renderer host for `deskpilot-wallpaper`.
//!
//! Powered by `frame-pkg` / `frame-scene` / `frame-render` / `frame-script` / `frame-audio` /
//! `frame-desktop-host` (vendored from `frame-rust v2.5.0`, `MIT OR Apache-2.0`), with DeskPilot
//! stability and VRAM hardening:
//! - Dynamic `PKGV0001..PKGV9999` parsing (supports `PKGV0024` / `PKGV0025`).
//! - Pure-Rust `naga` GLSL->WGSL pipeline with disk caching under `%LOCALAPPDATA%\DeskPilot\scene-shader-cache`
//!   (zero external `dxc.exe` subprocesses or DLL dependencies).
//! - Direct BC1/BC2/BC3 VRAM uploads, `LowPower` iGPU-first adapter selection, and D3D11->D3D12
//!   zero-copy embedded video textures.
//! - True 0-VRAM fullscreen/occluded pause mode (unloads entire GPU bundle after continuous pause,
//!   rebuilds from disk WGSL cache on resume).
//! - Bounded `DeviceLost` / Explorer-restart self-healing + `--parent-pid` / `--stop-event` clean exit.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use frame_audio::{SceneSoundPlayer, SmtcMediaMonitor, WasapiLoopbackCapture};
use serde_json::Value;
use frame_desktop_host::{
    DesktopHostConfig, MonitorWindowHandle, enable_per_monitor_dpi_awareness,
    lower_process_priority_below_normal, poll_left_mouse_button, signal_named_event,
    trim_process_working_set,
};
use frame_pkg::PkgArchive;
use frame_render::{
    Dx12PresentationMode, GpuContext, GpuContextConfig, GpuPowerProfile,
    SceneAssetSource, SceneMonitorSurface, SceneQualityConfig, SceneRenderer, ScriptSoundOp,
};

use crate::host_common::{
    HighPrecisionTimerGuard, HighResWaitTimer, LiveWallpaperShmPublisher, ThreadedDesktopHost,
    WatchdogHandles, all_monitors_paused, build_gpu_and_surfaces, build_offscreen_gpu,
    make_gpu_config, make_pause_policy, query_current_process_memory_mb, resolve_graphics_backend,
    should_unload_vram_now, sync_monitor_surfaces,
};

const MAX_CONSECUTIVE_RECOVERY_FAILURES: u32 = 3;

#[derive(Debug, Clone)]
pub struct SceneRunConfig {
    pub scene_path: PathBuf,
    pub assets_dir: Option<PathBuf>,
    pub props_path: Option<PathBuf>,
    pub render_out: Option<PathBuf>,
    pub check_only: bool,
    pub render_size: (u32, u32),
    pub render_time_sec: f32,
    pub target_fps: u32,
    pub max_seconds: Option<u64>,
    pub parent_pid: u32,
    pub stop_event: Option<String>,
    pub ready_event: Option<String>,
    pub pause_occluded: bool,
    pub free_vram_on_pause: bool,
    pub free_vram_delay_sec: u64,
    pub high_perf_gpu: bool,
    pub low_priority: bool,
    pub high_precision_timer: bool,
    pub render_scale_percent: u8,
    pub bloom_enabled: bool,
    pub shadow_tile_dim: u32,
    pub reflections_enabled: bool,
    pub ssao_enabled: bool,
    pub mute: bool,
    pub volume_pct: u32,
    pub synthetic_host: bool,
    pub span_all_monitors: bool,
    pub target_monitor: Option<String>,
    pub backend: Option<String>,
    pub presentation: Option<String>,
    pub glass_max_w: u32,
    pub glass_max_h: u32,
}

impl Default for SceneRunConfig {
    fn default() -> Self {
        Self {
            scene_path: PathBuf::new(),
            assets_dir: None,
            props_path: None,
            render_out: None,
            check_only: false,
            render_size: (1920, 1080),
            render_time_sec: 1.0,
            target_fps: 60,
            max_seconds: None,
            parent_pid: 0,
            stop_event: None,
            ready_event: None,
            pause_occluded: true,
            free_vram_on_pause: false,
            free_vram_delay_sec: 5,
            high_perf_gpu: true,
            low_priority: false,
            high_precision_timer: true,
            render_scale_percent: 100,
            bloom_enabled: true,
            shadow_tile_dim: 1024,
            reflections_enabled: true,
            ssao_enabled: true,
            mute: false,
            volume_pct: 100,
            synthetic_host: false,
            span_all_monitors: false,
            target_monitor: None,
            backend: None,
            presentation: None,
            glass_max_w: crate::host_common::LIVE_WP_SHM_DEFAULT_MAX_W,
            glass_max_h: crate::host_common::LIVE_WP_SHM_DEFAULT_MAX_H,
        }
    }
}

/// Checks whether `dir` looks like a valid Wallpaper Engine stock `assets/` tree.
pub fn is_valid_we_assets_dir(dir: &Path) -> bool {
    dir.is_dir() && dir.join("shaders").is_dir() && dir.join("materials").is_dir()
}

/// Resolves the Wallpaper Engine stock `assets/` directory in DeskPilot priority order:
/// 1. Explicit `--assets` / `--we-assets` CLI flag
/// 2. `DESKPILOT_WE_ASSETS` environment variable
/// 3. DeskPilot managed / workspace asset folders (relative to executable & CWD)
/// 4. Fallback to `frame-scene`'s Steam installation auto-detector
pub fn resolve_deskpilot_we_assets(explicit: Option<&Path>) -> Option<PathBuf> {
    if let Some(p) = explicit {
        if is_valid_we_assets_dir(p) {
            return Some(p.to_path_buf());
        }
        let nested = p.join("assets");
        if is_valid_we_assets_dir(&nested) {
            return Some(nested);
        }
    }

    if let Some(env_val) = std::env::var_os("DESKPILOT_WE_ASSETS") {
        let p = PathBuf::from(env_val);
        if is_valid_we_assets_dir(&p) {
            return Some(p);
        }
        let nested = p.join("assets");
        if is_valid_we_assets_dir(&nested) {
            return Some(nested);
        }
    }

    let mut roots: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            roots.push(exe_dir.to_path_buf());
            if let Some(p1) = exe_dir.parent() {
                roots.push(p1.to_path_buf());
                if let Some(p2) = p1.parent() {
                    roots.push(p2.to_path_buf());
                    if let Some(p3) = p2.parent() {
                        roots.push(p3.to_path_buf());
                    }
                }
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        roots.push(cwd);
    }

    let rel_candidates = [
        "scene-assets",
        "assets",
        r"DeskPilotRuntime\Renderer\assets",
        r"新建文件夹\资源包",
    ];
    for root in &roots {
        for rel in rel_candidates {
            let cand = root.join(rel);
            if is_valid_we_assets_dir(&cand) {
                return Some(cand);
            }
        }
    }

    frame_scene::resolve_we_assets_dir(None)
}

pub fn parse_size_arg(s: &str) -> Option<(u32, u32)> {
    let (w, h) = s.split_once('x').or_else(|| s.split_once('X'))?;
    let w = w.trim().parse::<u32>().ok()?;
    let h = h.trim().parse::<u32>().ok()?;
    if w >= 64 && h >= 64 && w <= 7680 && h <= 4320 {
        Some((w, h))
    } else {
        None
    }
}

/// Fast headless `.pkg` / `scene.json` validation probe (no GPU needed).
pub fn check_scene(cfg: &SceneRunConfig) -> Result<(), String> {
    let resolved_assets = resolve_deskpilot_we_assets(cfg.assets_dir.as_deref());
    let src = SceneAssetSource::open(&cfg.scene_path, resolved_assets.as_deref())
        .map_err(|e| e.to_string())?;

    let mut pkg_info = String::from("loose-directory");
    if cfg.scene_path.is_file()
        && cfg
            .scene_path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("pkg"))
    {
        let pkg = PkgArchive::open(&cfg.scene_path).map_err(|e| e.to_string())?;
        pkg_info = format!(
            "PKGV{:04} ({} entries)",
            pkg.version().0,
            pkg.entries().len()
        );
    } else if cfg.scene_path.is_dir() {
        let default_pkg = cfg.scene_path.join("scene.pkg");
        if default_pkg.is_file() {
            let pkg = PkgArchive::open(&default_pkg).map_err(|e| e.to_string())?;
            pkg_info = format!(
                "PKGV{:04} ({} entries)",
                pkg.version().0,
                pkg.entries().len()
            );
        }
    }

    let scene_json = src
        .read_scene_json()
        .ok_or_else(|| format!("scene.json not found in {}", cfg.scene_path.display()))?;
    let parsed = frame_scene::SceneDocument::parse_str(&scene_json).map_err(|e| e.to_string())?;

    println!("=== DeskPilot Scene Check OK ===");
    println!("Scene     : {}", cfg.scene_path.display());
    println!("Container : {pkg_info}");
    println!("Objects   : {}", parsed.objects.len());
    println!(
        "WE Assets : {}",
        resolved_assets
            .as_deref()
            .map_or_else(|| "(not found)".to_string(), |p| p.display().to_string())
    );
    Ok(())
}

fn load_scene_props_overrides(props_path: Option<&Path>) -> BTreeMap<String, Value> {
    let Some(p) = props_path else {
        return BTreeMap::new();
    };
    if !p.is_file() {
        return BTreeMap::new();
    }
    let Ok(raw) = std::fs::read_to_string(p) else {
        return BTreeMap::new();
    };
    let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(&raw) else {
        return BTreeMap::new();
    };
    obj.into_iter().collect()
}

/// Deterministic headless offscreen PNG render + real memory/timing telemetry.
pub fn render_scene_offscreen(cfg: &SceneRunConfig, out_path: &Path) -> Result<(), String> {
    let backend = resolve_graphics_backend(cfg.backend.as_deref())?;
    let gpu_cfg = GpuContextConfig {
        backend,
        dx12_presentation: Dx12PresentationMode::DirectCompositionVisual,
        power_profile: if cfg.high_perf_gpu {
            GpuPowerProfile::HighPerformance
        } else {
            GpuPowerProfile::LowPower
        },
        allow_software_fallback: true,
    };

    let t_total = Instant::now();
    let gpu = build_offscreen_gpu(gpu_cfg)?;
    if gpu.summary().device_type == frame_render::wgpu::DeviceType::Cpu {
        crate::log_worker_event(
            "WARN",
            "gpu-warp",
            &format!(
                "scene offscreen using software rasterizer (WARP): {} ({:?})",
                gpu.summary().name,
                gpu.summary().backend
            ),
        );
    }

    let resolved_assets = resolve_deskpilot_we_assets(cfg.assets_dir.as_deref());
    let assets = SceneAssetSource::open(&cfg.scene_path, resolved_assets.as_deref())
        .map_err(|e| e.to_string())?;

    let (w, h) = cfg.render_size;
    let t_load = Instant::now();
    let quality = build_scene_quality(cfg);
    let renderer = SceneRenderer::load_offscreen_for_viewport_with_quality(
        &gpu,
        &assets,
        Some((w, h)),
        quality,
    )
    .map_err(|e| e.to_string())?;
    let load_ms = t_load.elapsed().as_secs_f64() * 1000.0;

    if let Some(parent) = out_path.parent() {
        if !parent.as_os_str().is_empty() {
            let _ = std::fs::create_dir_all(parent);
        }
    }

    let t_render = Instant::now();
    renderer
        .render_to_png(&gpu, w, h, cfg.render_time_sec, None, out_path)
        .map_err(|e| e.to_string())?;
    let render_ms = t_render.elapsed().as_secs_f64() * 1000.0;
    let total_ms = t_total.elapsed().as_secs_f64() * 1000.0;

    let mem = query_current_process_memory_mb();
    let r = renderer.report();
    println!("=== DeskPilot Scene Render Complete ===");
    println!("Scene      : {}", cfg.scene_path.display());
    println!(
        "WE Assets  : {}",
        assets
            .we_assets_dir()
            .map_or_else(|| "(none)".to_string(), |p| p.display().to_string())
    );
    println!(
        "GPU        : {} ({:?}, BC={})",
        gpu.summary().name,
        gpu.summary().backend,
        gpu.supports_bc_compression()
    );
    println!("Output     : {} ({w}x{h})", out_path.display());
    println!("Ortho      : {}x{}", r.ortho_size.0, r.ortho_size.1);
    println!(
        "Layers     : rendered={}, skipped={}",
        r.rendered_layers,
        r.skipped_layers.len()
    );
    println!(
        "Textures   : bc_direct={}, uncompressed={}",
        r.bc_textures, r.uncompressed_textures
    );
    println!(
        "Shaders    : we_translated={}, fallback={}",
        r.we_shaders_compiled, r.fallback_shaders_used
    );
    println!(
        "Effects    : loaded={}, passes={}, skipped={}",
        r.effects_loaded,
        r.effect_passes_compiled,
        r.effects_skipped.len()
    );
    println!(
        "DynAssets  : particles={}, puppets={}, models3d={}, texts={}, scripts={}, sounds={}, lights={}",
        r.particles_loaded,
        r.puppets_loaded,
        r.models_3d_loaded,
        r.texts_loaded,
        r.scripts_loaded,
        r.sounds_loaded,
        r.lights_loaded
    );
    println!(
        "Timing     : load={load_ms:.1} ms, render={render_ms:.1} ms, total={total_ms:.1} ms"
    );
    println!(
        "Memory     : working_set={:.1} MB, private={:.1} MB",
        mem.working_set_mb, mem.private_mb
    );
    Ok(())
}

fn apply_scene_sound_ops(renderer: &SceneRenderer, sound_player: &mut Option<SceneSoundPlayer>) {
    let ops = renderer.take_sound_ops();
    let Some(sp) = sound_player.as_mut() else {
        return;
    };
    for op in ops {
        match op {
            ScriptSoundOp::Play(name) => sp.trigger_layer(&name),
            ScriptSoundOp::Stop(name) => sp.stop_layer(&name),
            ScriptSoundOp::Pause(name) => sp.pause_layer(&name),
        }
    }
}

fn build_scene_quality(cfg: &SceneRunConfig) -> SceneQualityConfig {
    SceneQualityConfig {
        render_scale_percent: cfg.render_scale_percent.clamp(50, 100),
        bloom_enabled: cfg.bloom_enabled,
        shadow_tile_dim: cfg.shadow_tile_dim,
        reflections_enabled: cfg.reflections_enabled,
        ssao_enabled: cfg.ssao_enabled,
        user_prop_overrides: load_scene_props_overrides(cfg.props_path.as_deref()),
        ..SceneQualityConfig::default()
    }
}

struct LiveSceneBundle {
    surfaces: HashMap<String, SceneMonitorSurface>,
    renderer: SceneRenderer,
    gpu: GpuContext,
}

impl LiveSceneBundle {
    fn build(
        windows: &[MonitorWindowHandle],
        gpu_cfg: GpuContextConfig,
        scene_path: &Path,
        we_assets: Option<&Path>,
        quality: SceneQualityConfig,
    ) -> Result<Self, String> {
        let (gpu, surfaces, target_format, max_w, max_h) = build_gpu_and_surfaces(windows, gpu_cfg)?;
        if gpu.summary().device_type == frame_render::wgpu::DeviceType::Cpu {
            crate::log_worker_event(
                "WARN",
                "gpu-warp",
                &format!(
                    "scene live using software rasterizer (WARP): {} ({:?})",
                    gpu.summary().name,
                    gpu.summary().backend
                ),
            );
        }
        let assets = SceneAssetSource::open(scene_path, we_assets).map_err(|e| e.to_string())?;
        let renderer = SceneRenderer::load_for_viewport_with_quality(
            &gpu,
            &assets,
            target_format,
            Some((max_w, max_h)),
            quality,
        )
        .map_err(|e| e.to_string())?;
        drop(assets);
        renderer.run_script_gc();
        trim_process_working_set();

        Ok(Self {
            surfaces,
            renderer,
            gpu,
        })
    }

    fn sync_with_windows(&mut self, windows: &[MonitorWindowHandle]) -> Result<(), String> {
        sync_monitor_surfaces(&self.gpu, &mut self.surfaces, windows)
    }
}

/// Runs a Wallpaper Engine scene live beneath Windows 10 / 11 24H2 desktop icons.
pub fn run_scene_live(cfg: &SceneRunConfig) -> Result<(), String> {
    let watchdog = WatchdogHandles::open(
        cfg.parent_pid,
        cfg.stop_event.as_deref(),
        cfg.max_seconds,
    );
    if watchdog.should_stop() {
        return Ok(());
    }
    let _dpi = enable_per_monitor_dpi_awareness();
    let _timer_guard = cfg.high_precision_timer.then(HighPrecisionTimerGuard::acquire);
    let resolved_assets = resolve_deskpilot_we_assets(cfg.assets_dir.as_deref());
    let (gpu_cfg, composition_hint) = make_gpu_config(
        cfg.backend.as_deref(),
        cfg.presentation.as_deref(),
        cfg.high_perf_gpu,
    )?;
    let pause_policy = make_pause_policy(cfg.pause_occluded, cfg.synthetic_host);

    let mut ready_event = cfg.ready_event.clone();
    let host_cfg = DesktopHostConfig {
        composition_hint,
        pause_policy,
        enable_raw_mouse_input: false,
        synthetic_host: cfg.synthetic_host,
        target_monitor: cfg.target_monitor.clone(),
        start_hidden: ready_event.is_some(),
        span_all_monitors: cfg.span_all_monitors,
    };

    // Dedicated Win32 message-pump thread owns all HWNDs so GPU load/rebuild NEVER blocks explorer.exe!
    let host = ThreadedDesktopHost::spawn(host_cfg)?;
    let mut snap = host.snapshot();
    let mut last_generation = snap.generation;

    let t_load = Instant::now();
    let mut bundle = LiveSceneBundle::build(
        &snap.windows,
        gpu_cfg,
        &cfg.scene_path,
        resolved_assets.as_deref(),
        build_scene_quality(cfg),
    )?;
    let cold_load_ms = t_load.elapsed().as_secs_f64() * 1000.0;

    if watchdog.should_stop() || host.is_quit_requested() {
        return Ok(());
    }

    let audio_capture = bundle
        .renderer
        .uses_audio()
        .then(WasapiLoopbackCapture::start);
    let smtc_monitor = bundle.renderer.uses_media().then(SmtcMediaMonitor::start);
    let mut media_rev = 0u64;

    let master_vol = (cfg.volume_pct.min(100) as f32 / 100.0).clamp(0.0, 1.0);
    let sound_specs = bundle.renderer.take_sound_specs();
    let spawn_sound = !cfg.synthetic_host && !sound_specs.is_empty() && !cfg.mute && cfg.volume_pct > 0;
    let mut sound_player =
        spawn_sound.then(|| SceneSoundPlayer::start(sound_specs, master_vol, false));
    apply_scene_sound_ops(&bundle.renderer, &mut sound_player);

    if !cfg.synthetic_host && bundle.renderer.needs_pointer_buttons() {
        host.enable_raw_mouse_input_now();
    }
    let _ = poll_left_mouse_button();
    let _ = host.take_raw_left_button_events();

    let mut bundle_opt = Some(bundle);
    let fps = cfg.target_fps.clamp(1, 240);
    let frame_interval = Duration::from_secs_f64(1.0 / fps as f64);

    let (mut last_pause_generation, mut pause_states) = host.cached_pause_states();
    let mut paused_since: Option<Instant> = None;
    let mut was_all_paused = false;
    let mut static_frame_painted = false;
    let mut priority_lowered = false;
    let mut windows_revealed = ready_event.is_none();
    let mut next_frame = Instant::now();
    let mut sim_time_sec = 0.0f32;
    let mut last_sim_tick: Option<Instant> = None;
    let mut prev_lbutton_down = false;
    let mut prev_cursor_xy: Option<(i32, i32)> = None;
    let mut rendered_frames = 0u64;
    let mut recovery_failures = 0u32;
    let mut glass_shm = (!cfg.synthetic_host)
        .then(|| {
            LiveWallpaperShmPublisher::create_with_max_dims(
                Duration::from_millis(3000),
                cfg.glass_max_w,
                cfg.glass_max_h,
            )
        })
        .flatten();
    let mut pending_glass_meta: Option<(i32, i32, i32, i32)> = None;
    let high_res_timer = HighResWaitTimer::create();

    'run_loop: loop {
        if watchdog.should_stop() || host.is_quit_requested() {
            break 'run_loop;
        }

        loop {
            if watchdog.should_stop() || host.is_quit_requested() {
                break 'run_loop;
            }

            let now = Instant::now();
            snap = host.snapshot();
            if snap.generation != last_generation {
                last_generation = snap.generation;
                if let Some(ref mut b) = bundle_opt {
                    if b.sync_with_windows(&snap.windows).is_err() {
                        bundle_opt = None;
                        pending_glass_meta = None;
                    }
                }
                static_frame_painted = false;
            }

            if let Some(updated_pause) =
                host.poll_pause_states_if_changed(&mut last_pause_generation)
            {
                pause_states = updated_pause;
            }

            if bundle_opt.as_ref().is_some_and(|b| b.gpu.is_device_lost()) {
                bundle_opt = None;
                pending_glass_meta = None;
                match LiveSceneBundle::build(
                    &snap.windows,
                    gpu_cfg,
                    &cfg.scene_path,
                    resolved_assets.as_deref(),
                    build_scene_quality(cfg),
                ) {
                    Ok(mut rebuilt) => {
                        let _ = rebuilt.renderer.take_sound_specs();
                        bundle_opt = Some(rebuilt);
                        pending_glass_meta = None;
                        recovery_failures = 0;
                        static_frame_painted = false;
                    }
                    Err(err) => {
                        recovery_failures += 1;
                        if recovery_failures >= MAX_CONSECUTIVE_RECOVERY_FAILURES {
                            drop(bundle_opt);
                            drop(host);
                            return Err(format!(
                                "GPU recovery failed {recovery_failures} times: {err}"
                            ));
                        }
                        host.wait_for_wake_since(
                            Duration::from_millis(500),
                            last_pause_generation,
                            last_generation,
                        );
                        continue;
                    }
                }
            }

            if all_monitors_paused(&pause_states) {
                let since = *paused_since.get_or_insert(now);
                if !windows_revealed {
                    if let Some(ref b) = bundle_opt {
                        for win in &snap.windows {
                            if let Some(surf) = b.surfaces.get(&win.monitor().device_name) {
                                let _ = surf.render_scene_frame(&b.gpu, &b.renderer, 0.0, None);
                            }
                        }
                    }
                    host.reveal_windows();
                    windows_revealed = true;
                }
                if let Some(ev_name) = ready_event.take() {
                    signal_named_event(&ev_name);
                }
                if !priority_lowered {
                    priority_lowered = true;
                    if cfg.low_priority {
                        lower_process_priority_below_normal();
                    }
                }
                if !was_all_paused {
                    was_all_paused = true;
                    if let Some(ref audio) = audio_capture {
                        audio.set_paused(true);
                    }
                    if let Some(ref mut b) = bundle_opt {
                        b.gpu.wait_idle();
                        b.renderer.release_glass_shm_cache();
                        pending_glass_meta = None;
                        b.renderer.run_script_gc();
                    }
                    trim_process_working_set();
                }
                if bundle_opt.is_some()
                    && should_unload_vram_now(
                        cfg.free_vram_on_pause,
                        &pause_states,
                        since.elapsed(),
                        cfg.free_vram_delay_sec,
                    )
                {
                    bundle_opt = None;
                    pending_glass_meta = None;
                    static_frame_painted = false;
                    trim_process_working_set();
                }
                if let Some(ref mut sp) = sound_player {
                    sp.set_paused(true);
                }
                last_sim_tick = None;
                // Wakes in <1ms on foreground/minimize/Win+D WinEvent instead of waiting 400-500ms!
                host.wait_for_wake_since(
                    Duration::from_millis(400),
                    last_pause_generation,
                    last_generation,
                );
                next_frame = Instant::now();
                continue;
            }

            if was_all_paused {
                was_all_paused = false;
                paused_since = None;
                static_frame_painted = false;
                if bundle_opt.is_none() {
                    match LiveSceneBundle::build(
                        &snap.windows,
                        gpu_cfg,
                        &cfg.scene_path,
                        resolved_assets.as_deref(),
                        build_scene_quality(cfg),
                    ) {
                        Ok(mut rebuilt) => {
                            let _ = rebuilt.renderer.take_sound_specs();
                            bundle_opt = Some(rebuilt);
                            pending_glass_meta = None;
                            media_rev = 0;
                            recovery_failures = 0;
                        }
                        Err(err) => {
                            recovery_failures += 1;
                            if recovery_failures >= MAX_CONSECUTIVE_RECOVERY_FAILURES {
                                drop(bundle_opt);
                                drop(host);
                                return Err(format!(
                                    "scene resume rebuild failed {recovery_failures} times: {err}"
                                ));
                            }
                            was_all_paused = true;
                            host.wait_for_wake_since(
                                Duration::from_millis(300),
                                last_pause_generation,
                                last_generation,
                            );
                            continue;
                        }
                    }
                }
                if let Some(ref audio) = audio_capture {
                    audio.set_paused(false);
                }
                if let Some(ref mut sp) = sound_player {
                    sp.set_paused(false);
                }
            }

            if static_frame_painted
                && bundle_opt
                    .as_ref()
                    .is_some_and(|b| b.renderer.is_strictly_static())
            {
                if let Some(ref mut sp) = sound_player {
                    sp.tick();
                }
                last_sim_tick = None;
                host.wait_for_wake_since(
                    Duration::from_millis(400),
                    last_pause_generation,
                    last_generation,
                );
                next_frame = Instant::now();
                continue;
            }

            if now >= next_frame {
                break;
            }
            let remaining = next_frame - now;
            let (spin_margin, sleep_headroom) = if high_res_timer
                .as_ref()
                .is_some_and(HighResWaitTimer::is_high_resolution)
            {
                (Duration::from_micros(400), Duration::from_micros(300))
            } else {
                (Duration::from_micros(1200), Duration::from_micros(800))
            };
            if remaining > spin_margin {
                let sleep_dur = (remaining - sleep_headroom).min(Duration::from_millis(200));
                if !host.has_pending_wake_since(last_pause_generation, last_generation) {
                    if let Some(ref timer) = high_res_timer {
                        timer.wait_for(sleep_dur, Some(&watchdog), host.wake_event_handle());
                    } else {
                        host.wait_for_wake_since(
                            sleep_dur,
                            last_pause_generation,
                            last_generation,
                        );
                    }
                }
            } else {
                while Instant::now() < next_frame {
                    if watchdog.should_stop()
                        || host.is_quit_requested()
                        || host.has_pending_wake_since(last_pause_generation, last_generation)
                    {
                        break;
                    }
                    std::hint::spin_loop();
                }
            }
        }

        let Some(bundle) = bundle_opt.as_mut() else {
            continue;
        };
        if let Some(ref mut sp) = sound_player {
            sp.tick();
        }

        let now = Instant::now();
        next_frame = advance_next_frame_deadline(next_frame, now, frame_interval);
        if let Some(prev) = last_sim_tick {
            let dt = now.duration_since(prev).as_secs_f32().clamp(0.0, 0.25);
            sim_time_sec += dt;
        }
        last_sim_tick = Some(now);

        if let Some(ref audio) = audio_capture {
            bundle.renderer.set_audio_spectrum(audio.snapshot());
        }
        if let Some(ref smtc) = smtc_monitor
            && let Some(snap_m) = smtc.snapshot_if_changed(&mut media_rev)
        {
            bundle.renderer.dispatch_media(&snap_m);
        }

        let cursor = if bundle.renderer.needs_cursor_tracking() {
            host.sample_cursor_now(&snap)
        } else {
            None
        };
        if bundle.renderer.needs_pointer_buttons() {
            let (raw_downs, raw_ups) = host.take_raw_left_button_events();
            let (lbutton_down, lbutton_pressed) = poll_left_mouse_button();
            if let Some(ref c) = cursor
                && c.over_desktop
            {
                let triggered_down = raw_downs > 0
                    || (lbutton_down && !prev_lbutton_down)
                    || (!prev_lbutton_down && lbutton_pressed);
                let triggered_up = raw_ups > 0 || (!lbutton_down && prev_lbutton_down);
                bundle
                    .renderer
                    .set_pointer_buttons(lbutton_down, triggered_down);
                if triggered_down {
                    bundle
                        .renderer
                        .dispatch_cursor_down(c.normalized_xy.0, c.normalized_xy.1);
                }
                if prev_cursor_xy != Some(c.local_px) {
                    bundle
                        .renderer
                        .dispatch_cursor_move(c.normalized_xy.0, c.normalized_xy.1);
                    prev_cursor_xy = Some(c.local_px);
                }
                if triggered_up {
                    bundle
                        .renderer
                        .dispatch_cursor_up(c.normalized_xy.0, c.normalized_xy.1);
                }
                prev_lbutton_down = lbutton_down;
            } else {
                bundle.renderer.set_pointer_buttons(false, false);
                if !lbutton_down {
                    prev_lbutton_down = false;
                }
            }
        } else if let Some(ref c) = cursor
            && c.over_desktop
            && prev_cursor_xy != Some(c.local_px)
        {
            bundle
                .renderer
                .dispatch_cursor_move(c.normalized_xy.0, c.normalized_xy.1);
            prev_cursor_xy = Some(c.local_px);
        }
        apply_scene_sound_ops(&bundle.renderer, &mut sound_player);

        let mut any_rendered = false;
        let mut all_rendered = !snap.windows.is_empty();
        for (idx, win) in snap.windows.iter().enumerate() {
            let dev = &win.monitor().device_name;
            if pause_states.get(dev).is_some_and(|r| r.is_paused()) {
                all_rendered = false;
                continue;
            }
            let cursor_xy = cursor.as_ref().and_then(|c| {
                if c.monitor_device == *dev {
                    Some(c.normalized_xy)
                } else {
                    None
                }
            });
            if let Some(surf) = bundle.surfaces.get(dev) {
                // Non-blocking Liquid Glass SHM pipeline on the primary monitor (`idx == 0`):
                // 1) Poll any completed in-flight async GPU readback directly into SHM (zero
                //    3.68 MiB heap allocation, single memcpy).
                // 2) Otherwise, when SHM publish is due, piggyback the 1280x720 downsample +
                //    readback copy onto this exact frame's single render pass & `queue.submit()`.
                let mut glass_request: Option<(u32, u32)> = None;
                let mut glass_meta_for_frame: Option<(i32, i32, i32, i32)> = None;
                if idx == 0 {
                    let b = win.monitor().bounds;
                    let mon_w = b.width().max(1);
                    let mon_h = b.height().max(1);
                    let published = bundle.renderer.poll_glass_shm_capture_mapped(
                        &bundle.gpu,
                        |mapped, sw, sh, padded_bpr, is_rgba| {
                            let (origin_x, origin_y, cov_w, cov_h) = pending_glass_meta
                                .take()
                                .unwrap_or((b.left, b.top, mon_w as i32, mon_h as i32));
                            if let Some(ref mut shm) = glass_shm {
                                shm.publish_mapped_pixels(
                                    mapped, sw, sh, padded_bpr, is_rgba, origin_x, origin_y, cov_w,
                                    cov_h,
                                );
                            }
                        },
                    );
                    if !published && !bundle.renderer.has_pending_glass_shm_capture() {
                        pending_glass_meta = None;
                        if let Some(ref shm) = glass_shm
                            && shm.is_due()
                        {
                            glass_request = Some(shm.target_dims_for(mon_w, mon_h));
                            glass_meta_for_frame =
                                Some((b.left, b.top, mon_w as i32, mon_h as i32));
                        }
                    }
                }
                match surf.render_scene_frame_with_glass_capture(
                    &bundle.gpu,
                    &bundle.renderer,
                    sim_time_sec,
                    cursor_xy,
                    glass_request,
                ) {
                    Ok(capture_started) => {
                        any_rendered = true;
                        recovery_failures = 0;
                        if idx == 0 && glass_request.is_some() {
                            if capture_started {
                                pending_glass_meta = glass_meta_for_frame;
                            }
                            if let Some(ref mut shm) = glass_shm {
                                shm.defer_next();
                            }
                        }
                    }
                    Err(frame_render::RenderError::SurfaceAcquire(_)) => {
                        all_rendered = false;
                        let w = win.monitor().bounds.width().max(1);
                        let h = win.monitor().bounds.height().max(1);
                        if let Some(ms) = bundle.surfaces.get_mut(dev) {
                            ms.resize(&bundle.gpu, w, h);
                        }
                    }
                    Err(_) => {
                        all_rendered = false;
                    }
                }
            } else {
                all_rendered = false;
            }
        }

        apply_scene_sound_ops(&bundle.renderer, &mut sound_player);
        if any_rendered {
            rendered_frames += 1;
            if all_rendered && bundle.renderer.is_strictly_static() {
                static_frame_painted = true;
                bundle.gpu.wait_idle();
                let _ = bundle.renderer.poll_glass_shm_capture_mapped(
                    &bundle.gpu,
                    |mapped, sw, sh, padded_bpr, is_rgba| {
                        if let Some(ref mut shm) = glass_shm
                            && let Some((origin_x, origin_y, cov_w, cov_h)) =
                                pending_glass_meta.take()
                        {
                            shm.publish_mapped_pixels(
                                mapped, sw, sh, padded_bpr, is_rgba, origin_x, origin_y, cov_w,
                                cov_h,
                            );
                        }
                    },
                );
            }
            if !windows_revealed {
                host.reveal_windows();
                windows_revealed = true;
            }
            if let Some(ev_name) = ready_event.take() {
                signal_named_event(&ev_name);
            }
            if !priority_lowered {
                priority_lowered = true;
                if cfg.low_priority {
                    lower_process_priority_below_normal();
                }
            }
        }
    }

    drop(glass_shm);

    drop(sound_player);
    drop(bundle_opt);
    drop(host);

    let mem = query_current_process_memory_mb();
    println!(
        "=== DeskPilot Scene Session Ended === frames={rendered_frames}, cold_load={cold_load_ms:.1}ms, ws={:.1}MB, private={:.1}MB",
        mem.working_set_mb, mem.private_mb
    );
    Ok(())
}

/// Advances the next-frame pacing deadline without triggering a 0 ms back-to-back catch-up burst
/// when a frame runs overdue by a full interval or more.
pub(crate) fn advance_next_frame_deadline(
    prev_deadline: Instant,
    now: Instant,
    frame_interval: Duration,
) -> Instant {
    let candidate = prev_deadline + frame_interval;
    if candidate <= now {
        now + frame_interval
    } else {
        candidate
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn advance_next_frame_deadline_prevents_zero_ms_overdue_burst() {
        let t0 = Instant::now();
        let interval = Duration::from_millis(33);

        // On-time wake: stays phase-locked to prev_deadline + interval.
        let on_time = advance_next_frame_deadline(t0, t0 + Duration::from_millis(1), interval);
        assert_eq!(on_time, t0 + interval);

        // Slightly late (< 1 interval): still targets prev_deadline + interval cleanly.
        let slightly_late =
            advance_next_frame_deadline(t0, t0 + Duration::from_millis(10), interval);
        assert_eq!(slightly_late, t0 + interval);

        // Exact boundary (now == prev_deadline + interval): must NOT return `now` (0 ms burst).
        let exact_overdue = advance_next_frame_deadline(t0, t0 + interval, interval);
        assert_eq!(exact_overdue, t0 + interval + interval);

        // Overdue by > 1 interval: re-phases to `now + interval` instead of clamping to `now`.
        let late_now = t0 + Duration::from_millis(55);
        let overdue = advance_next_frame_deadline(t0, late_now, interval);
        assert_eq!(overdue, late_now + interval);
        assert_eq!(overdue.duration_since(late_now), interval);
    }
}
