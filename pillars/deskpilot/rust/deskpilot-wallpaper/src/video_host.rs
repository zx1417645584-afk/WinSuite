//! Native Rust Video & Image/GIF wallpaper host for `deskpilot-wallpaper`.
//!
//! Primary paths:
//! - Static & animated images (`.png`, `.jpg`, `.jpeg`, `.gif`, `.webp`, `.bmp`): pure-Rust
//!   decode + `wgpu` (`image_host.rs`) with 0% GPU event-driven sleep for static images and
//!   bounded-RAM streaming decode for GIF/WebP/APNG.
//! - Videos: pure-Rust Windows Media Foundation hardware decode (`VideoTexturePlayer::from_file`
//!   with DXVA D3D11 -> D3D12 zero-copy or `NV12 -> RGBA8` shader) + `VideoQuadRenderer` (`wgpu`),
//!   paired with `VideoFileAudioPlayer` (`MF` audio -> `rodio`), running at ~20 MB RAM with
//!   true 2-second 0-VRAM pause unloading.
//!
//! Automatic fallback:
//! - Unsupported image/video codecs (e.g. `.webm` VP9/AV1, `.svg`, `.avif`) automatically fall
//!   back to `frame_web::MediaWallpaperView` (built-in system WebView2 HTTP 206 byte-range player).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use frame_audio::VideoFileAudioPlayer;
use frame_desktop_host::{
    DesktopHost, DesktopHostConfig, MonitorWindowHandle, SurfaceCompositionHint,
    enable_per_monitor_dpi_awareness, lower_process_priority_below_normal,
    lower_process_tree_priority_below_normal, signal_named_event, trim_process_tree_working_sets,
    trim_process_working_set,
};
use frame_render::{
    Dx12PresentationMode, GpuContext, GpuContextConfig, GpuPowerProfile, GpuTexture,
    SceneAlignment, SceneMonitorSurface, VideoQuadRenderer, VideoTexturePlayer, wgpu,
};
use frame_scene::WallpaperProject;
use frame_web::{MediaWallpaperConfig, MediaWallpaperView, is_image_media_path};

use crate::host_common::{
    HighPrecisionTimerGuard, HighResWaitTimer, LIVE_WP_SHM_DEFAULT_MAX_H,
    LIVE_WP_SHM_DEFAULT_MAX_W, LiveWallpaperShmPublisher, ThreadedDesktopHost, WatchdogHandles,
    all_monitors_paused, build_gpu_and_surfaces, build_offscreen_gpu, make_gpu_config,
    make_pause_policy, query_current_process_memory_mb, resolve_graphics_backend,
    should_unload_vram_now, sync_monitor_surfaces,
};

const MAX_CONSECUTIVE_RECOVERY_FAILURES: u32 = 3;
const VIDEO_GLASS_SHM_INTERVAL: Duration = Duration::from_millis(2500);
const VIDEO_EXTS: &[&str] = &["mp4", "m4v", "webm", "mov", "avi", "wmv", "mkv", "ogv"];

#[derive(Debug, Clone)]
pub struct VideoRunConfig {
    pub video_path: PathBuf,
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
    pub high_precision_timer: bool,
    pub mute: bool,
    pub volume_pct: u32,
    pub synthetic_host: bool,
    pub span_all_monitors: bool,
    pub target_monitor: Option<String>,
    pub backend: Option<String>,
    pub presentation: Option<String>,
    pub fit: String,
    pub glass_max_size: (u32, u32),
}

impl Default for VideoRunConfig {
    fn default() -> Self {
        Self {
            video_path: PathBuf::new(),
            render_out: None,
            check_only: false,
            render_size: (1920, 1080),
            render_time_sec: 0.5,
            target_fps: 60,
            max_seconds: None,
            parent_pid: 0,
            stop_event: None,
            ready_event: None,
            pause_occluded: true,
            free_vram_on_pause: false,
            free_vram_delay_sec: 2,
            // Default to LowPower (iGPU) so Media Foundation DXVA hardware decode runs on the
            // integrated VCN/QSV block without waking a laptop dGPU; CLI `--high-perf` overrides.
            high_perf_gpu: false,
            high_precision_timer: true,
            mute: false,
            volume_pct: 100,
            synthetic_host: false,
            span_all_monitors: false,
            target_monitor: None,
            backend: None,
            presentation: None,
            fit: "cover".to_string(),
            glass_max_size: (
                crate::host_common::LIVE_WP_SHM_DEFAULT_MAX_W,
                crate::host_common::LIVE_WP_SHM_DEFAULT_MAX_H,
            ),
        }
    }
}

/// Resolves either a direct media file or a Wallpaper Engine video folder (`project.json`)
/// into `(media_file_path, optional_title)`.
pub fn resolve_video_input(input: &Path) -> Result<(PathBuf, Option<String>), String> {
    if input.is_file() {
        return Ok((input.to_path_buf(), None));
    }
    if input.is_dir() {
        let proj_path = input.join("project.json");
        if proj_path.is_file() {
            let project =
                WallpaperProject::load_from_dir(input).map_err(|e| e.to_string())?;
            let entry = project
                .resolve_entry_path(input)
                .map_err(|e| e.to_string())?;
            if entry.is_file() {
                return Ok((entry, Some(project.title)));
            }
        }
        if let Ok(entries) = std::fs::read_dir(input) {
            for ent in entries.flatten() {
                let p = ent.path();
                if p.is_file() {
                    let ext = p
                        .extension()
                        .and_then(|e| e.to_str())
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    if VIDEO_EXTS.contains(&ext.as_str()) || is_image_media_path(&p) {
                        return Ok((p, None));
                    }
                }
            }
        }
        return Err(format!(
            "no video or media file found in `{}`",
            input.display()
        ));
    }
    Err(format!("video path not found: `{}`", input.display()))
}

/// Fast headless video/media input probe (`--check-video`).
pub fn check_video(cfg: &VideoRunConfig) -> Result<(), String> {
    let (media_path, title) = resolve_video_input(&cfg.video_path)?;
    let meta = std::fs::metadata(&media_path)
        .map_err(|e| format!("failed to stat `{}`: {e}", media_path.display()))?;
    if meta.len() == 0 {
        return Err(format!("video file is empty: `{}`", media_path.display()));
    }
    println!("=== DeskPilot Video Check OK ===");
    println!("Input : {}", media_path.display());
    println!("Size  : {} bytes", meta.len());
    if let Some(t) = title {
        println!("Title : {t}");
    }
    Ok(())
}

/// Deterministic offscreen PNG render of a video or image frame via pure-Rust `wgpu`.
pub fn render_video_offscreen(cfg: &VideoRunConfig, out_path: &Path) -> Result<(), String> {
    let (media_path, _) = resolve_video_input(&cfg.video_path)?;
    if is_image_media_path(&media_path) {
        return crate::image_host::render_image_offscreen(cfg, &media_path, out_path);
    }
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

    let t0 = Instant::now();
    let gpu = build_offscreen_gpu(gpu_cfg)?;
    let (w, h) = cfg.render_size;
    let max_dim = Some(w.max(h).max(1920));
    let (player, tex) = VideoTexturePlayer::from_file(&gpu, &media_path, "video-offscreen", max_dim)?;
    let quad = VideoQuadRenderer::new(&gpu, wgpu::TextureFormat::Rgba8Unorm);
    let alignment = SceneAlignment::parse(&cfg.fit);
    quad.render_to_png(
        &gpu,
        &player,
        &tex,
        w,
        h,
        cfg.render_time_sec,
        alignment,
        out_path,
    )
    .map_err(|e| e.to_string())?;

    let mem = query_current_process_memory_mb();
    println!("=== DeskPilot Video Render Complete ===");
    println!("Input  : {} ({}x{})", media_path.display(), player.width(), player.height());
    println!("Output : {} ({w}x{h})", out_path.display());
    println!("Timing : {:.1} ms", t0.elapsed().as_secs_f64() * 1000.0);
    println!(
        "Memory : working_set={:.1} MB, private={:.1} MB",
        mem.working_set_mb, mem.private_mb
    );
    Ok(())
}

struct PendingVideoGlassReadback {
    width: u32,
    height: u32,
    padded_bpr: u32,
    is_rgba: bool,
    rx: std::sync::mpsc::Receiver<std::result::Result<(), wgpu::BufferAsyncError>>,
}

struct VideoGlassShmCache {
    width: u32,
    height: u32,
    padded_bpr: u32,
    target: wgpu::Texture,
    view: wgpu::TextureView,
    readback: wgpu::Buffer,
    scratch_bgra: Vec<u8>,
    pending: Option<PendingVideoGlassReadback>,
}

struct LiveVideoBundle {
    gpu: GpuContext,
    surfaces: HashMap<String, SceneMonitorSurface>,
    target_format: wgpu::TextureFormat,
    quad: VideoQuadRenderer,
    player: VideoTexturePlayer,
    texture: GpuTexture,
    glass_cache: Option<VideoGlassShmCache>,
}

impl LiveVideoBundle {
    fn build(
        windows: &[MonitorWindowHandle],
        gpu_cfg: GpuContextConfig,
        media_path: &Path,
    ) -> Result<Self, String> {
        let (gpu, surfaces, target_format, max_w, max_h) = build_gpu_and_surfaces(windows, gpu_cfg)?;
        if gpu.summary().device_type == wgpu::DeviceType::Cpu {
            crate::log_worker_event(
                "WARN",
                "gpu-warp",
                &format!(
                    "video host using software rasterizer (WARP): {} ({:?})",
                    gpu.summary().name,
                    gpu.summary().backend
                ),
            );
        }
        let max_dim = Some(max_w.max(max_h).max(1920));
        let (player, texture) = VideoTexturePlayer::from_file(&gpu, media_path, "dp-video-wall", max_dim)?;
        let quad = VideoQuadRenderer::new(&gpu, target_format);
        trim_process_working_set();
        Ok(Self {
            gpu,
            surfaces,
            target_format,
            quad,
            player,
            texture,
            glass_cache: None,
        })
    }

    /// Kicks off a non-blocking GPU downsample + `map_async` readback of the current video frame
    /// into a reusable staging buffer.
    ///
    /// Returns `Some(true)` when a new readback was submitted, `Some(false)` if one is already
    /// in-flight (zero stall), or `None` on device loss / unsupported swapchain format.
    fn begin_glass_shm_capture(
        &mut self,
        width: u32,
        height: u32,
        alignment: SceneAlignment,
    ) -> Option<bool> {
        if self.gpu.is_device_lost() {
            return None;
        }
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
            return None;
        }

        if self.glass_cache.as_ref().is_some_and(|c| c.pending.is_some()) {
            return Some(false);
        }

        let w = width.max(64);
        let h = height.max(64);
        let unpadded_bpr = w.checked_mul(4)?;
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let padded_bpr = unpadded_bpr.div_ceil(align) * align;
        let extent = wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        };

        let need_alloc = self
            .glass_cache
            .as_ref()
            .is_none_or(|c| c.width != w || c.height != h);
        if need_alloc {
            let target = self.gpu.device().create_texture(&wgpu::TextureDescriptor {
                label: Some("video-glass-shm-target"),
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
            let readback = self.gpu.device().create_buffer(&wgpu::BufferDescriptor {
                label: Some("video-glass-shm-readback"),
                size: buf_size,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            let scratch_bgra = Vec::with_capacity((unpadded_bpr as usize) * (h as usize));
            self.glass_cache = Some(VideoGlassShmCache {
                width: w,
                height: h,
                padded_bpr,
                target,
                view,
                readback,
                scratch_bgra,
                pending: None,
            });
        }

        let cache = self.glass_cache.as_mut()?;
        // Render 1 lightweight fullscreen downsample pass from the already-uploaded `self.texture`.
        self.quad
            .render_to_view(&self.gpu, None, &self.texture, &cache.view, w, h, alignment);

        let mut encoder = self
            .gpu
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("video-glass-shm-copy-encoder"),
            });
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
        self.gpu.queue().submit(Some(encoder.finish()));

        let (tx, rx) = std::sync::mpsc::channel();
        cache
            .readback
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |res| {
                let _ = tx.send(res);
            });
        cache.pending = Some(PendingVideoGlassReadback {
            width: w,
            height: h,
            padded_bpr: cache.padded_bpr,
            is_rgba,
            rx,
        });
        Some(true)
    }

    /// Polls an in-flight async Glass SHM readback without blocking the video render loop.
    fn poll_glass_shm_capture(&mut self) -> Option<(&[u8], u32, u32)> {
        if self.gpu.is_device_lost() {
            if let Some(cache) = self.glass_cache.as_mut() {
                cache.pending = None;
            }
            return None;
        }
        let cache = self.glass_cache.as_mut()?;
        if cache.pending.is_none() {
            return None;
        }
        let _ = self.gpu.device().poll(wgpu::PollType::Poll);
        let recv_res = cache
            .pending
            .as_ref()
            .expect("pending checked")
            .rx
            .try_recv();
        match recv_res {
            Err(std::sync::mpsc::TryRecvError::Empty) => None,
            Ok(Ok(())) => {
                let pending = cache.pending.take().expect("pending checked");
                let row_bytes = (pending.width * 4) as usize;
                let stride = pending.padded_bpr as usize;
                let slice = cache.readback.slice(..);
                let ok = match slice.get_mapped_range() {
                    Ok(mapped) => {
                        cache.scratch_bgra.clear();
                        for row in 0..(pending.height as usize) {
                            let start = row * stride;
                            cache
                                .scratch_bgra
                                .extend_from_slice(&mapped[start..start + row_bytes]);
                        }
                        drop(mapped);
                        if pending.is_rgba {
                            for px in cache.scratch_bgra.chunks_exact_mut(4) {
                                px.swap(0, 2);
                                px[3] = 255;
                            }
                        }
                        true
                    }
                    Err(_) => false,
                };
                cache.readback.unmap();
                if ok {
                    Some((&cache.scratch_bgra, pending.width, pending.height))
                } else {
                    None
                }
            }
            Ok(Err(_)) | Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                cache.pending = None;
                cache.readback.unmap();
                None
            }
        }
    }
}

/// Runs a standalone video or image/GIF wallpaper live beneath desktop icons.
pub fn run_video_live(cfg: &VideoRunConfig) -> Result<(), String> {
    let _dpi = enable_per_monitor_dpi_awareness();
    let (media_path, _title) = resolve_video_input(&cfg.video_path)?;

    if is_image_media_path(&media_path) {
        return match crate::image_host::run_wgpu_image_live(cfg, &media_path) {
            Ok(()) => Ok(()),
            Err(img_err) => {
                let msg = format!("Native image fallback to WebView2 media ({img_err})");
                eprintln!("[deskpilot-wallpaper] {msg}");
                crate::log_worker_event("WARN", "video", &msg);
                run_webview_media_fallback(cfg, &media_path)
            }
        };
    }

    match run_mf_wgpu_video_live(cfg, &media_path) {
        Ok(()) => Ok(()),
        Err(mf_err) => {
            let msg = format!("MF video fallback to WebView2 media ({mf_err})");
            eprintln!("[deskpilot-wallpaper] {msg}");
            crate::log_worker_event("WARN", "video", &msg);
            run_webview_media_fallback(cfg, &media_path)
        }
    }
}

fn run_mf_wgpu_video_live(cfg: &VideoRunConfig, media_path: &Path) -> Result<(), String> {
    let watchdog = WatchdogHandles::open(
        cfg.parent_pid,
        cfg.stop_event.as_deref(),
        cfg.max_seconds,
    );
    if watchdog.should_stop() {
        return Ok(());
    }
    let _timer_guard = cfg.high_precision_timer.then(HighPrecisionTimerGuard::acquire);
    let (gpu_cfg, composition_hint) = make_gpu_config(
        cfg.backend.as_deref(),
        cfg.presentation.as_deref(),
        cfg.high_perf_gpu,
    )?;
    let pause_policy = make_pause_policy(cfg.pause_occluded, cfg.synthetic_host);
    let mut ready_event = cfg.ready_event.clone();
    let host = ThreadedDesktopHost::spawn(DesktopHostConfig {
        composition_hint,
        pause_policy,
        enable_raw_mouse_input: false,
        synthetic_host: cfg.synthetic_host,
        target_monitor: cfg.target_monitor.clone(),
        start_hidden: ready_event.is_some(),
        span_all_monitors: cfg.span_all_monitors,
    })?;
    let mut snap = host.snapshot();
    let mut last_generation = snap.generation;

    let bundle = LiveVideoBundle::build(&snap.windows, gpu_cfg, media_path)?;
    let alignment = SceneAlignment::parse(&cfg.fit);
    if watchdog.should_stop() || host.is_quit_requested() {
        return Ok(());
    }

    let vol = (cfg.volume_pct.min(100) as f32 / 100.0).clamp(0.0, 1.0);
    let mut audio_player = (!cfg.synthetic_host && !cfg.mute && cfg.volume_pct > 0)
        .then(|| VideoFileAudioPlayer::start(media_path, vol, false, false));

    let natural_fps = (1.0 / bundle.player.frame_duration_sec().max(1.0 / 120.0)).round() as u32;
    let fps = cfg.target_fps.min(natural_fps.max(24)).clamp(15, 144);
    let frame_interval = Duration::from_secs_f64(1.0 / f64::from(fps));
    let pause_poll_interval = Duration::from_millis(500);

    let mut bundle_opt = Some(bundle);
    let mut pause_states = host.evaluate_pause_states(&snap);
    let mut last_pause_check = Instant::now();
    let mut paused_since: Option<Instant> = None;
    let mut was_all_paused = false;
    let mut priority_lowered = false;
    let mut windows_revealed = ready_event.is_none();
    let mut next_frame = Instant::now();
    let mut play_time_sec = 0.0f32;
    let mut last_tick: Option<Instant> = None;
    let mut recovery_failures = 0u32;
    let glass_max_w = if cfg.glass_max_size.0 == 0 {
        LIVE_WP_SHM_DEFAULT_MAX_W
    } else {
        cfg.glass_max_size.0
    };
    let glass_max_h = if cfg.glass_max_size.1 == 0 {
        LIVE_WP_SHM_DEFAULT_MAX_H
    } else {
        cfg.glass_max_size.1
    };
    let mut glass_shm = (!cfg.synthetic_host)
        .then(|| {
            LiveWallpaperShmPublisher::create_with_max_dims(
                VIDEO_GLASS_SHM_INTERVAL,
                glass_max_w,
                glass_max_h,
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
                if let Some(ref mut b) = bundle_opt
                    && sync_monitor_surfaces(&b.gpu, &mut b.surfaces, &snap.windows).is_err()
                {
                    bundle_opt = None;
                    pending_glass_meta = None;
                }
            }

            let fg_or_power_dirty = host.take_pause_dirty();
            if fg_or_power_dirty || last_pause_check.elapsed() >= pause_poll_interval {
                last_pause_check = now;
                pause_states = host.evaluate_pause_states(&snap);
                if !cfg.synthetic_host {
                    host.ensure_behind_icons();
                }
            }

            if bundle_opt.as_ref().is_some_and(|b| b.gpu.is_device_lost()) {
                bundle_opt = None;
                pending_glass_meta = None;
                match LiveVideoBundle::build(&snap.windows, gpu_cfg, media_path) {
                    Ok(rebuilt) => {
                        bundle_opt = Some(rebuilt);
                        pending_glass_meta = None;
                        recovery_failures = 0;
                    }
                    Err(err) => {
                        recovery_failures += 1;
                        if recovery_failures >= MAX_CONSECUTIVE_RECOVERY_FAILURES {
                            drop(audio_player);
                            drop(bundle_opt);
                            drop(host);
                            return Err(format!(
                                "video GPU recovery failed {recovery_failures} times: {err}"
                            ));
                        }
                        host.wait_for_wake(Duration::from_millis(500));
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
                                let _ = surf.render_video_frame(
                                    &b.gpu,
                                    &b.quad,
                                    None,
                                    &b.texture,
                                    alignment,
                                );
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
                    lower_process_priority_below_normal();
                }
                if !was_all_paused {
                    was_all_paused = true;
                    if let Some(ref mut ap) = audio_player {
                        ap.set_paused(true);
                    }
                    if let Some(ref b) = bundle_opt {
                        b.gpu.wait_idle();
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
                    trim_process_working_set();
                }
                last_tick = None;
                host.wait_for_wake(Duration::from_millis(400));
                next_frame = Instant::now();
                continue;
            }

            if was_all_paused {
                was_all_paused = false;
                paused_since = None;
                if bundle_opt.is_none() {
                    match LiveVideoBundle::build(&snap.windows, gpu_cfg, media_path) {
                        Ok(rebuilt) => {
                            bundle_opt = Some(rebuilt);
                            pending_glass_meta = None;
                            recovery_failures = 0;
                        }
                        Err(err) => {
                            recovery_failures += 1;
                            if recovery_failures >= MAX_CONSECUTIVE_RECOVERY_FAILURES {
                                drop(audio_player);
                                drop(bundle_opt);
                                drop(host);
                                return Err(format!(
                                    "video resume rebuild failed {recovery_failures} times: {err}"
                                ));
                            }
                            was_all_paused = true;
                            host.wait_for_wake(Duration::from_millis(300));
                            continue;
                        }
                    }
                }
                if let Some(ref mut ap) = audio_player {
                    ap.set_paused(false);
                }
            }

            if now >= next_frame {
                break;
            }
            let remaining = next_frame - now;
            const SPIN_MARGIN: Duration = Duration::from_micros(1200);
            const SLEEP_HEADROOM: Duration = Duration::from_micros(800);
            if remaining > SPIN_MARGIN {
                let sleep_dur = (remaining - SLEEP_HEADROOM).min(Duration::from_millis(200));
                if !host.has_pending_wake() {
                    if let Some(ref timer) = high_res_timer {
                        timer.wait_for(sleep_dur, Some(&watchdog), host.wake_event_handle());
                    } else {
                        host.wait_for_wake(sleep_dur);
                    }
                }
            } else {
                while Instant::now() < next_frame {
                    if watchdog.should_stop()
                        || host.is_quit_requested()
                        || host.has_pending_wake()
                    {
                        break;
                    }
                    std::thread::yield_now();
                }
            }
        }

        let Some(bundle) = bundle_opt.as_mut() else {
            continue;
        };

        let now = Instant::now();
        next_frame = (next_frame + frame_interval).max(now);
        if let Some(prev) = last_tick {
            let dt = now.duration_since(prev).as_secs_f32().clamp(0.0, 0.25);
            play_time_sec += dt;
        }
        last_tick = Some(now);
        bundle.player.request_time(play_time_sec);

        let mut any_rendered = false;
        let mut uploaded = false;
        for (idx, win) in snap.windows.iter().enumerate() {
            let dev = &win.monitor().device_name;
            if pause_states.get(dev).is_some_and(|r| r.is_paused()) {
                continue;
            }
            let mut rendered_ok = false;
            if let Some(surf) = bundle.surfaces.get(dev) {
                let player_ref = if !uploaded {
                    uploaded = true;
                    Some(&bundle.player)
                } else {
                    None
                };
                match surf.render_video_frame(
                    &bundle.gpu,
                    &bundle.quad,
                    player_ref,
                    &bundle.texture,
                    alignment,
                ) {
                    Ok(()) => {
                        any_rendered = true;
                        rendered_ok = true;
                        recovery_failures = 0;
                    }
                    Err(frame_render::RenderError::SurfaceAcquire(_)) => {
                        let w = win.monitor().bounds.width().max(1);
                        let h = win.monitor().bounds.height().max(1);
                        if let Some(ms) = bundle.surfaces.get_mut(dev) {
                            ms.resize(&bundle.gpu, w, h);
                        }
                    }
                    Err(_) => {}
                }
            }
            // Non-blocking async Liquid Glass SHM readback after primary-monitor render
            // (zero wait_indefinitely(), throttled to VIDEO_GLASS_SHM_INTERVAL).
            if rendered_ok && idx == 0 {
                let b = win.monitor().bounds;
                let mon_w = b.width().max(1);
                let mon_h = b.height().max(1);
                if let Some((bgra, sw, sh)) = bundle.poll_glass_shm_capture() {
                    let (ox, oy, cw, ch) = pending_glass_meta
                        .take()
                        .unwrap_or((b.left, b.top, mon_w as i32, mon_h as i32));
                    if let Some(ref mut shm) = glass_shm {
                        shm.publish_bgra(bgra, sw, sh, ox, oy, cw, ch);
                    }
                } else if let Some(ref mut shm) = glass_shm
                    && shm.is_due()
                {
                    let (sw, sh) = shm.target_dims_for(mon_w, mon_h);
                    match bundle.begin_glass_shm_capture(sw, sh, alignment) {
                        Some(true) => {
                            pending_glass_meta = Some((b.left, b.top, mon_w as i32, mon_h as i32));
                            shm.defer_next();
                        }
                        Some(false) => {}
                        None => {
                            shm.defer_next();
                        }
                    }
                }
            }
        }

        if any_rendered {
            if !windows_revealed {
                host.reveal_windows();
                windows_revealed = true;
            }
            if let Some(ev_name) = ready_event.take() {
                signal_named_event(&ev_name);
            }
            if !priority_lowered {
                priority_lowered = true;
                lower_process_priority_below_normal();
                trim_process_working_set();
            }
        }
    }

    drop(glass_shm);
    drop(audio_player);
    drop(bundle_opt);
    drop(host);
    Ok(())
}

fn run_webview_media_fallback(cfg: &VideoRunConfig, media_path: &Path) -> Result<(), String> {
    let watchdog = WatchdogHandles::open(
        cfg.parent_pid,
        cfg.stop_event.as_deref(),
        cfg.max_seconds,
    );
    if watchdog.should_stop() {
        return Ok(());
    }
    let pause_policy = make_pause_policy(cfg.pause_occluded, cfg.synthetic_host);
    let mut ready_event = cfg.ready_event.clone();
    let mut host = DesktopHost::new(DesktopHostConfig {
        composition_hint: SurfaceCompositionHint::LayeredChild,
        pause_policy,
        enable_raw_mouse_input: false,
        synthetic_host: cfg.synthetic_host,
        target_monitor: cfg.target_monitor.clone(),
        start_hidden: ready_event.is_some(),
        span_all_monitors: cfg.span_all_monitors,
    })
    .map_err(|e| e.to_string())?;

    let object_fit = match cfg.fit.to_ascii_lowercase().as_str() {
        "contain" | "fit" => "contain",
        "stretch" | "fill" => "fill",
        "center" | "none" => "none",
        _ => "cover",
    };
    let vol_norm = f64::from(cfg.volume_pct.min(100)) / 100.0;
    let eff_muted = cfg.mute || cfg.synthetic_host || cfg.volume_pct == 0;

    let mut views: HashMap<String, MediaWallpaperView> = HashMap::new();
    for win in host.windows() {
        let mcfg = MediaWallpaperConfig {
            media_path: media_path.to_path_buf(),
            width: win.monitor().bounds.width(),
            height: win.monitor().bounds.height(),
            object_fit: object_fit.to_string(),
            muted: eff_muted,
            volume: vol_norm,
            speed: 1.0,
            css_filter: None,
        };
        let view = MediaWallpaperView::build_for_window(win, mcfg).map_err(|e| e.to_string())?;
        views.insert(win.monitor().device_name.clone(), view);
    }

    if let Some(ev) = ready_event.take() {
        host.reveal_windows();
        signal_named_event(&ev);
    }
    lower_process_priority_below_normal();

    if watchdog.should_stop() {
        return Ok(());
    }
    let pause_poll_interval = Duration::from_millis(500);
    let mut last_pause_check = Instant::now();
    let mut was_all_paused = false;
    let mut did_post_load_trim = false;

    while !watchdog.should_stop() {
        let check_pause = last_pause_check.elapsed() >= pause_poll_interval;
        if check_pause {
            last_pause_check = Instant::now();
        }
        let events = host.poll_events(check_pause).map_err(|e| e.to_string())?;
        if events.quit_requested {
            break;
        }
        if !events.topology_diff.is_empty() {
            for removed in &events.topology_diff.removed {
                views.remove(removed);
            }
            for win in host.windows() {
                let dev = &win.monitor().device_name;
                if let Some(view) = views.get(dev) {
                    view.resize(win.monitor().bounds.width(), win.monitor().bounds.height());
                } else {
                    let mcfg = MediaWallpaperConfig {
                        media_path: media_path.to_path_buf(),
                        width: win.monitor().bounds.width(),
                        height: win.monitor().bounds.height(),
                        object_fit: object_fit.to_string(),
                        muted: eff_muted,
                        volume: vol_norm,
                        speed: 1.0,
                        css_filter: None,
                    };
                    if let Ok(view) = MediaWallpaperView::build_for_window(win, mcfg) {
                        views.insert(dev.clone(), view);
                    }
                }
            }
        }

        for (name, view) in &mut views {
            let should_pause = events.pause_states.get(name).is_some_and(|r| r.is_paused());
            view.set_paused(should_pause);
            view.set_muted(eff_muted);
        }

        if !did_post_load_trim && watchdog.elapsed_secs() >= 4.0 {
            did_post_load_trim = true;
            lower_process_tree_priority_below_normal();
            trim_process_tree_working_sets();
        }
        if events.all_monitors_paused() && !was_all_paused {
            was_all_paused = true;
            trim_process_tree_working_sets();
        } else if !events.all_monitors_paused() {
            was_all_paused = false;
        }

        host.wait_for_events(500);
    }

    drop(views);
    drop(host);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_glass_shm_interval_is_relaxed_and_defaults_enable_high_res_timer() {
        assert_eq!(VIDEO_GLASS_SHM_INTERVAL, Duration::from_millis(2500));
        let cfg = VideoRunConfig::default();
        assert!(cfg.high_precision_timer);
        assert!(!cfg.high_perf_gpu);
    }
}
