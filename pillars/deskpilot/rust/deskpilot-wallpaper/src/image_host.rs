//! Native Rust static & animated image wallpaper host for `deskpilot-wallpaper`.
//!
//! Replaces the Chromium/WebView2 fallback for `.png`, `.jpg`, `.jpeg`, `.gif`, `.webp`, and `.bmp`:
//! - Static images: decode once (with EXIF orientation & GPU dimension capping), upload to a single
//!   `GpuTexture`, render once per monitor, then sleep event-driven at 0% GPU / ~0% CPU.
//! - Animated images (GIF / animated WebP / APNG): stream-decode frame-by-frame from an in-memory
//!   compressed byte buffer (`Arc<[u8]>`) so RAM stays bounded (~12-30 MB even for long GIFs),
//!   updating a single reused `GpuTexture` via `queue.write_texture` on each frame's real delay.
//! - Full multi-monitor topology sync, glitch-free `--ready-event` reveal, bounded `DeviceLost`
//!   recovery, and true 2-second fullscreen-occluded 0-VRAM unloading.

use std::collections::{HashMap, HashSet};
use std::io::Cursor;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use frame_desktop_host::{
    DesktopHostConfig, MonitorWindowHandle, enable_per_monitor_dpi_awareness,
    lower_process_priority_below_normal, signal_named_event, trim_process_working_set,
};
use frame_pkg::TEX_FLAG_CLAMP_UVS;
use frame_render::{
    Dx12PresentationMode, GpuContext, GpuContextConfig, GpuPowerProfile, GpuTexture,
    SceneAlignment, SceneMonitorSurface, VideoQuadRenderer, wgpu,
};
use image::codecs::gif::GifDecoder;
use image::codecs::png::PngDecoder;
use image::codecs::webp::WebPDecoder;
use image::imageops::FilterType;
use image::{AnimationDecoder, Frames, ImageDecoder, ImageFormat, ImageReader, RgbaImage};

use crate::host_common::{
    LiveWallpaperShmPublisher, ThreadedDesktopHost, WatchdogHandles, all_monitors_paused,
    build_gpu_and_surfaces, build_offscreen_gpu, make_gpu_config, make_pause_policy,
    query_current_process_memory_mb, resolve_graphics_backend, should_unload_vram_now,
    sync_monitor_surfaces,
};
use crate::video_host::VideoRunConfig;

const MAX_CONSECUTIVE_RECOVERY_FAILURES: u32 = 3;
const MAX_IMAGE_FILE_BYTES: u64 = 128 * 1024 * 1024;
const DEFAULT_MIN_FRAME_MS: u64 = 16;
const GIF_ZERO_DELAY_FALLBACK_MS: u64 = 100;
const MAX_FRAME_DELAY_MS: u64 = 10_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AnimatedFormat {
    Gif,
    WebP,
    Apng,
}

struct DecodedFrame {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
    delay: Duration,
}

struct AnimatedStream {
    format: AnimatedFormat,
    bytes: Arc<[u8]>,
    frames: Frames<'static>,
    target_w: u32,
    target_h: u32,
    pending_second: Option<DecodedFrame>,
}

impl AnimatedStream {
    fn open(format: AnimatedFormat, bytes: Arc<[u8]>) -> Result<Frames<'static>, String> {
        let cursor = Cursor::new(bytes);
        match format {
            AnimatedFormat::Gif => {
                let dec = GifDecoder::new(cursor).map_err(|e| format!("GIF decode error: {e}"))?;
                Ok(dec.into_frames())
            }
            AnimatedFormat::WebP => {
                let dec =
                    WebPDecoder::new(cursor).map_err(|e| format!("WebP decode error: {e}"))?;
                Ok(dec.into_frames())
            }
            AnimatedFormat::Apng => {
                let dec = PngDecoder::new(cursor).map_err(|e| format!("PNG decode error: {e}"))?;
                let apng = dec
                    .apng()
                    .map_err(|e| format!("APNG decode error: {e}"))?;
                Ok(apng.into_frames())
            }
        }
    }

    fn next_frame(&mut self) -> Result<DecodedFrame, String> {
        if let Some(frame) = self.pending_second.take() {
            return Ok(frame);
        }
        if let Some(res) = self.frames.next() {
            let frame = res.map_err(|e| format!("animation frame decode error: {e}"))?;
            return Ok(prepare_animation_frame(frame, self.target_w, self.target_h));
        }

        // Reached end of stream -> loop cleanly from in-memory compressed bytes (0 disk I/O).
        self.frames = Self::open(self.format, Arc::clone(&self.bytes))?;
        let first = self
            .frames
            .next()
            .ok_or_else(|| "animated image produced zero frames on loop restart".to_string())?
            .map_err(|e| format!("animation loop frame decode error: {e}"))?;
        Ok(prepare_animation_frame(first, self.target_w, self.target_h))
    }
}

struct LoadedImageSource {
    natural_size: (u32, u32),
    texture_size: (u32, u32),
    first_frame: DecodedFrame,
    animation: Option<AnimatedStream>,
}

impl LoadedImageSource {
    fn is_animated(&self) -> bool {
        self.animation.is_some()
    }
}

/// Computes an aspect-preserving target size capped at `max_dim` on its longest edge.
pub(crate) fn compute_capped_size(width: u32, height: u32, max_dim: u32) -> (u32, u32) {
    let w = width.max(1);
    let h = height.max(1);
    let cap = max_dim.max(1);
    let longest = w.max(h);
    if longest <= cap {
        return (w, h);
    }
    let scale = f64::from(cap) / f64::from(longest);
    let nw = ((f64::from(w) * scale).round() as u32).clamp(1, cap);
    let nh = ((f64::from(h) * scale).round() as u32).clamp(1, cap);
    (nw, nh)
}

/// Normalizes GIF/WebP/APNG frame delays using browser conventions:
/// 0..=10ms delays default to 100ms, clamped to `[min_ms, MAX_FRAME_DELAY_MS]`.
pub(crate) fn normalize_frame_delay(numer_ms: u32, denom_ms: u32, target_fps: u32) -> Duration {
    let raw_ms = if denom_ms == 0 {
        0.0
    } else {
        f64::from(numer_ms) / f64::from(denom_ms)
    };
    let effective_ms = if raw_ms <= 10.0 {
        GIF_ZERO_DELAY_FALLBACK_MS as f64
    } else {
        raw_ms
    };
    let fps_floor_ms = if target_fps > 0 {
        (1000.0 / f64::from(target_fps.clamp(1, 144))).ceil() as u64
    } else {
        DEFAULT_MIN_FRAME_MS
    };
    let min_ms = fps_floor_ms.max(DEFAULT_MIN_FRAME_MS);
    let clamped = (effective_ms.round() as u64).clamp(min_ms, MAX_FRAME_DELAY_MS);
    Duration::from_millis(clamped)
}

/// Composites semi-transparent RGBA pixels onto opaque black so `BlendState::REPLACE`
/// presentation matches standard browser/desktop wallpaper black backing without alpha artifacts.
pub(crate) fn composite_rgba_onto_black(rgba: &mut [u8]) {
    for px in rgba.chunks_exact_mut(4) {
        let a = px[3];
        if a == 255 {
            continue;
        }
        if a == 0 {
            px[0] = 0;
            px[1] = 0;
            px[2] = 0;
            px[3] = 255;
        } else {
            let alpha = u16::from(a);
            px[0] = ((u16::from(px[0]) * alpha + 127) / 255) as u8;
            px[1] = ((u16::from(px[1]) * alpha + 127) / 255) as u8;
            px[2] = ((u16::from(px[2]) * alpha + 127) / 255) as u8;
            px[3] = 255;
        }
    }
}

fn prepare_animation_frame(frame: image::Frame, target_w: u32, target_h: u32) -> DecodedFrame {
    let (numer, denom) = frame.delay().numer_denom_ms();
    let delay = normalize_frame_delay(numer, denom, 0);
    let mut img: RgbaImage = frame.into_buffer();
    if img.width() != target_w || img.height() != target_h {
        img = image::imageops::resize(&img, target_w, target_h, FilterType::Triangle);
    }
    let (w, h) = img.dimensions();
    let mut rgba = img.into_raw();
    composite_rgba_onto_black(&mut rgba);
    DecodedFrame {
        width: w,
        height: h,
        rgba,
        delay,
    }
}

fn detect_animated_format(bytes: &[u8], guessed: Option<ImageFormat>) -> Option<AnimatedFormat> {
    match guessed {
        Some(ImageFormat::Gif) => Some(AnimatedFormat::Gif),
        Some(ImageFormat::WebP) => {
            let dec = WebPDecoder::new(Cursor::new(bytes)).ok()?;
            dec.has_animation().then_some(AnimatedFormat::WebP)
        }
        Some(ImageFormat::Png) => {
            let dec = PngDecoder::new(Cursor::new(bytes)).ok()?;
            dec.is_apng().ok()?.then_some(AnimatedFormat::Apng)
        }
        _ => None,
    }
}

fn load_image_source(path: &Path, max_dim: u32) -> Result<LoadedImageSource, String> {
    let meta = std::fs::metadata(path)
        .map_err(|e| format!("failed to stat image `{}`: {e}", path.display()))?;
    if meta.len() == 0 {
        return Err(format!("image file is empty: `{}`", path.display()));
    }
    if meta.len() > MAX_IMAGE_FILE_BYTES {
        return Err(format!(
            "image file exceeds {} MiB limit: `{}` ({} bytes)",
            MAX_IMAGE_FILE_BYTES / (1024 * 1024),
            path.display(),
            meta.len()
        ));
    }

    let raw_bytes = std::fs::read(path)
        .map_err(|e| format!("failed to read image `{}`: {e}", path.display()))?;
    let guessed = ImageReader::new(Cursor::new(&raw_bytes))
        .with_guessed_format()
        .map_err(|e| format!("failed to inspect image format `{}`: {e}", path.display()))?
        .format();

    // Try streaming animated decode first for GIF / animated WebP / APNG.
    if let Some(anim_fmt) = detect_animated_format(&raw_bytes, guessed) {
        let shared: Arc<[u8]> = Arc::from(raw_bytes);
        if let Ok(mut frames) = AnimatedStream::open(anim_fmt, Arc::clone(&shared))
            && let Some(Ok(first_raw)) = frames.next()
        {
            let nat_w = first_raw.buffer().width().max(1);
            let nat_h = first_raw.buffer().height().max(1);
            let (tex_w, tex_h) = compute_capped_size(nat_w, nat_h, max_dim);
            let first_frame = prepare_animation_frame(first_raw, tex_w, tex_h);

            // Peek frame 2: if a GIF/WebP/APNG actually has only 1 frame, demote to zero-GPU static mode.
            let second_opt = match frames.next() {
                Some(Ok(second_raw)) => Some(prepare_animation_frame(second_raw, tex_w, tex_h)),
                _ => None,
            };

            if let Some(second_frame) = second_opt {
                return Ok(LoadedImageSource {
                    natural_size: (nat_w, nat_h),
                    texture_size: (tex_w, tex_h),
                    first_frame,
                    animation: Some(AnimatedStream {
                        format: anim_fmt,
                        bytes: shared,
                        frames,
                        target_w: tex_w,
                        target_h: tex_h,
                        pending_second: Some(second_frame),
                    }),
                });
            }

            return Ok(LoadedImageSource {
                natural_size: (nat_w, nat_h),
                texture_size: (tex_w, tex_h),
                first_frame,
                animation: None,
            });
        }
        // If animation probe failed, fall through to static decoder below using a fresh read.
        let fresh = std::fs::read(path)
            .map_err(|e| format!("failed to re-read image `{}`: {e}", path.display()))?;
        return decode_static_image(&fresh, path, max_dim);
    }

    decode_static_image(&raw_bytes, path, max_dim)
}

fn decode_static_image(
    raw_bytes: &[u8],
    path: &Path,
    max_dim: u32,
) -> Result<LoadedImageSource, String> {
    let reader = ImageReader::new(Cursor::new(raw_bytes))
        .with_guessed_format()
        .map_err(|e| format!("failed to detect image format `{}`: {e}", path.display()))?;
    let mut decoder = reader
        .into_decoder()
        .map_err(|e| format!("unsupported image format `{}`: {e}", path.display()))?;
    let orientation = decoder.orientation().ok();
    let mut dyn_img = image::DynamicImage::from_decoder(decoder)
        .map_err(|e| format!("failed to decode image `{}`: {e}", path.display()))?;
    if let Some(orient) = orientation {
        dyn_img.apply_orientation(orient);
    }

    let nat_w = dyn_img.width().max(1);
    let nat_h = dyn_img.height().max(1);
    let (tex_w, tex_h) = compute_capped_size(nat_w, nat_h, max_dim);
    let rgba_img = if nat_w != tex_w || nat_h != tex_h {
        dyn_img.resize_exact(tex_w, tex_h, FilterType::Lanczos3).to_rgba8()
    } else {
        dyn_img.to_rgba8()
    };
    let mut rgba = rgba_img.into_raw();
    composite_rgba_onto_black(&mut rgba);

    Ok(LoadedImageSource {
        natural_size: (nat_w, nat_h),
        texture_size: (tex_w, tex_h),
        first_frame: DecodedFrame {
            width: tex_w,
            height: tex_h,
            rgba,
            delay: Duration::from_secs(1),
        },
        animation: None,
    })
}

fn upload_frame_into_texture(gpu: &GpuContext, tex: &GpuTexture, frame: &DecodedFrame) {
    let (tw, th) = tex.texture_size;
    if frame.width != tw || frame.height != th {
        return;
    }
    let expected = (tw as usize) * (th as usize) * 4;
    if frame.rgba.len() < expected {
        return;
    }
    gpu.queue().write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &tex.texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        &frame.rgba[..expected],
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(tw * 4),
            rows_per_image: Some(th),
        },
        wgpu::Extent3d {
            width: tw,
            height: th,
            depth_or_array_layers: 1,
        },
    );
}

fn make_image_texture(gpu: &GpuContext, loaded: &LoadedImageSource, label: &str) -> GpuTexture {
    let mut tex = GpuTexture::from_rgba_pixels(
        gpu,
        loaded.texture_size.0,
        loaded.texture_size.1,
        &loaded.first_frame.rgba,
        TEX_FLAG_CLAMP_UVS,
        label,
    );
    tex.natural_size = loaded.natural_size;
    tex
}

struct LiveImageBundle {
    gpu: GpuContext,
    surfaces: HashMap<String, SceneMonitorSurface>,
    quad: VideoQuadRenderer,
    texture: GpuTexture,
    animation: Option<AnimatedStream>,
    current_delay: Duration,
    glass_shm: Option<LiveWallpaperShmPublisher>,
}

impl LiveImageBundle {
    fn build(
        windows: &[MonitorWindowHandle],
        gpu_cfg: GpuContextConfig,
        media_path: &Path,
        target_fps: u32,
        glass_max_size: (u32, u32),
    ) -> Result<Self, String> {
        let (gpu, surfaces, target_format, max_w, max_h) = build_gpu_and_surfaces(windows, gpu_cfg)?;
        let gpu_cap = gpu.device().limits().max_texture_dimension_2d.min(8192);
        let max_dim = max_w.max(max_h).clamp(1920, 4096).min(gpu_cap);
        let loaded = load_image_source(media_path, max_dim)?;
        let texture = make_image_texture(&gpu, &loaded, "dp-image-wall");
        let quad = VideoQuadRenderer::new(&gpu, target_format);
        let min_delay = if target_fps > 0 {
            Duration::from_millis(
                (1000.0 / f64::from(target_fps.clamp(1, 144))).ceil() as u64,
            )
            .max(Duration::from_millis(DEFAULT_MIN_FRAME_MS))
        } else {
            Duration::from_millis(DEFAULT_MIN_FRAME_MS)
        };
        let current_delay = loaded.first_frame.delay.max(min_delay);
        let animation = loaded.animation;
        let mut glass_shm = LiveWallpaperShmPublisher::create_with_max_dims(
            Duration::from_millis(1500),
            glass_max_size.0,
            glass_max_size.1,
        );
        if let (Some(shm), Some(primary)) = (glass_shm.as_mut(), windows.first()) {
            let b = primary.monitor().bounds;
            shm.publish_rgba_downsampled(
                &loaded.first_frame.rgba,
                loaded.first_frame.width,
                loaded.first_frame.height,
                b.left,
                b.top,
                b.width().max(1) as i32,
                b.height().max(1) as i32,
            );
            if animation.is_none() {
                shm.clear_scratch();
            }
        }
        // Drop `loaded.first_frame.rgba` immediately so static images keep 0 CPU pixel buffer.
        drop(loaded.first_frame);
        trim_process_working_set();
        Ok(Self {
            gpu,
            surfaces,
            quad,
            texture,
            animation,
            current_delay,
            glass_shm,
        })
    }

    fn is_animated(&self) -> bool {
        self.animation.is_some()
    }
}

/// Deterministic offscreen PNG render of a static or animated image via pure-Rust decode + `wgpu`.
pub fn render_image_offscreen(
    cfg: &VideoRunConfig,
    media_path: &Path,
    out_path: &Path,
) -> Result<(), String> {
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
    let gpu_cap = gpu.device().limits().max_texture_dimension_2d.min(8192);
    let max_dim = w.max(h).clamp(1920, 4096).min(gpu_cap);

    let mut loaded = load_image_source(media_path, max_dim)?;
    let is_anim = loaded.is_animated();
    let tex = make_image_texture(&gpu, &loaded, "image-offscreen");

    // Advance animation to requested `render_time_sec` for deterministic animated snapshot tests.
    if cfg.render_time_sec > 0.001
        && let Some(ref mut anim) = loaded.animation
    {
        let mut elapsed = loaded.first_frame.delay.as_secs_f32();
        let mut steps = 0u32;
        while elapsed < cfg.render_time_sec && steps < 600 {
            let next = anim.next_frame()?;
            upload_frame_into_texture(&gpu, &tex, &next);
            elapsed += next.delay.as_secs_f32().max(0.016);
            steps += 1;
        }
    }

    let quad = VideoQuadRenderer::new(&gpu, wgpu::TextureFormat::Rgba8Unorm);
    let alignment = SceneAlignment::parse(&cfg.fit);
    quad.render_texture_to_png(&gpu, &tex, w, h, alignment, out_path)
        .map_err(|e| e.to_string())?;

    let mem = query_current_process_memory_mb();
    println!("=== DeskPilot Native Image Render Complete ===");
    println!(
        "Input  : {} ({}x{}, {})",
        media_path.display(),
        loaded.natural_size.0,
        loaded.natural_size.1,
        if is_anim { "animated" } else { "static" }
    );
    println!("Output : {} ({w}x{h})", out_path.display());
    println!("Timing : {:.1} ms", t0.elapsed().as_secs_f64() * 1000.0);
    println!(
        "Memory : working_set={:.1} MB, private={:.1} MB",
        mem.working_set_mb, mem.private_mb
    );
    Ok(())
}

/// Runs a standalone pure-Rust static or animated image wallpaper beneath desktop icons.
pub fn run_wgpu_image_live(cfg: &VideoRunConfig, media_path: &Path) -> Result<(), String> {
    let watchdog = WatchdogHandles::open(
        cfg.parent_pid,
        cfg.stop_event.as_deref(),
        cfg.max_seconds,
    );
    if watchdog.should_stop() {
        return Ok(());
    }
    let _dpi = enable_per_monitor_dpi_awareness();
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

    let bundle = LiveImageBundle::build(
        &snap.windows,
        gpu_cfg,
        media_path,
        cfg.target_fps,
        cfg.glass_max_size,
    )?;
    let alignment = SceneAlignment::parse(&cfg.fit);
    if watchdog.should_stop() || host.is_quit_requested() {
        return Ok(());
    }

    let min_anim_delay = if cfg.target_fps > 0 {
        Duration::from_millis((1000.0 / f64::from(cfg.target_fps.clamp(1, 144))).ceil() as u64)
            .max(Duration::from_millis(DEFAULT_MIN_FRAME_MS))
    } else {
        Duration::from_millis(DEFAULT_MIN_FRAME_MS)
    };
    let pause_poll_interval = Duration::from_millis(500);

    let mut bundle_opt = Some(bundle);
    let mut pause_states = host.evaluate_pause_states(&snap);
    let mut last_pause_check = Instant::now();
    let mut paused_since: Option<Instant> = None;
    let mut was_all_paused = false;
    let mut prev_paused_monitors: HashSet<String> = HashSet::new();
    let mut priority_lowered = false;
    let mut windows_revealed = ready_event.is_none();
    let mut needs_redraw = true;
    let mut first_frame_presented = false;
    let mut next_anim_frame = Instant::now();
    let mut recovery_failures = 0u32;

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
                    if sync_monitor_surfaces(&b.gpu, &mut b.surfaces, &snap.windows).is_err() {
                        bundle_opt = None;
                    } else {
                        needs_redraw = true;
                    }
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
                match LiveImageBundle::build(
                    &snap.windows,
                    gpu_cfg,
                    media_path,
                    cfg.target_fps,
                    cfg.glass_max_size,
                ) {
                    Ok(rebuilt) => {
                        bundle_opt = Some(rebuilt);
                        needs_redraw = true;
                        first_frame_presented = false;
                        next_anim_frame = Instant::now();
                        recovery_failures = 0;
                    }
                    Err(err) => {
                        recovery_failures += 1;
                        if recovery_failures >= MAX_CONSECUTIVE_RECOVERY_FAILURES {
                            drop(bundle_opt);
                            drop(host);
                            return Err(format!(
                                "image GPU recovery failed {recovery_failures} times: {err}"
                            ));
                        }
                        host.wait_for_wake(Duration::from_millis(500));
                        continue;
                    }
                }
            }

            // Track per-monitor unpause transitions so static wallpapers repaint that monitor once.
            let mut cur_paused: HashSet<String> = HashSet::new();
            for win in &snap.windows {
                let dev = &win.monitor().device_name;
                if pause_states.get(dev).is_some_and(|r| r.is_paused()) {
                    cur_paused.insert(dev.clone());
                } else if prev_paused_monitors.contains(dev) {
                    needs_redraw = true;
                }
            }
            prev_paused_monitors = cur_paused;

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
                    trim_process_working_set();
                }
                host.wait_for_wake(Duration::from_millis(500));
                continue;
            }

            if was_all_paused {
                was_all_paused = false;
                paused_since = None;
                if bundle_opt.is_none() {
                    match LiveImageBundle::build(
                        &snap.windows,
                        gpu_cfg,
                        media_path,
                        cfg.target_fps,
                        cfg.glass_max_size,
                    ) {
                        Ok(rebuilt) => {
                            bundle_opt = Some(rebuilt);
                            first_frame_presented = false;
                            recovery_failures = 0;
                        }
                        Err(err) => {
                            recovery_failures += 1;
                            if recovery_failures >= MAX_CONSECUTIVE_RECOVERY_FAILURES {
                                drop(bundle_opt);
                                drop(host);
                                return Err(format!(
                                    "image resume rebuild failed {recovery_failures} times: {err}"
                                ));
                            }
                            was_all_paused = true;
                            host.wait_for_wake(Duration::from_millis(300));
                            continue;
                        }
                    }
                }
                needs_redraw = true;
                next_anim_frame = Instant::now();
            }

            let is_animated = bundle_opt.as_ref().is_some_and(LiveImageBundle::is_animated);
            if needs_redraw {
                break;
            }
            if is_animated {
                if now >= next_anim_frame {
                    break;
                }
                let wait_ms = (next_anim_frame - now).as_millis().min(200) as u64;
                if wait_ms > 0 {
                    host.wait_for_wake(Duration::from_millis(wait_ms));
                } else {
                    std::thread::yield_now();
                }
            } else {
                // Static image already presented: zero GPU work, zero busy loop.
                host.wait_for_wake(Duration::from_millis(500));
            }
        }

        let Some(bundle) = bundle_opt.as_mut() else {
            continue;
        };

        // Advance animated frame only after the initial frame has already been shown.
        if bundle.is_animated() {
            let now = Instant::now();
            if first_frame_presented && now >= next_anim_frame {
                if let Some(ref mut anim) = bundle.animation {
                    match anim.next_frame() {
                        Ok(next) => {
                            upload_frame_into_texture(&bundle.gpu, &bundle.texture, &next);
                            if let (Some(shm), Some(primary)) =
                                (bundle.glass_shm.as_mut(), snap.windows.first())
                                && shm.is_due()
                            {
                                let b = primary.monitor().bounds;
                                shm.publish_rgba_downsampled(
                                    &next.rgba,
                                    next.width,
                                    next.height,
                                    b.left,
                                    b.top,
                                    b.width().max(1) as i32,
                                    b.height().max(1) as i32,
                                );
                            }
                            bundle.current_delay = next.delay.max(min_anim_delay);
                        }
                        Err(err) => {
                            eprintln!("[deskpilot-wallpaper] animated frame warning: {err}");
                        }
                    }
                }
                next_anim_frame = now + bundle.current_delay;
            } else if !first_frame_presented {
                next_anim_frame = now + bundle.current_delay;
            }
        }

        let mut any_rendered = false;
        let mut need_retry = false;
        for win in &snap.windows {
            let dev = &win.monitor().device_name;
            if pause_states.get(dev).is_some_and(|r| r.is_paused()) {
                continue;
            }
            if let Some(surf) = bundle.surfaces.get(dev) {
                match surf.render_video_frame(
                    &bundle.gpu,
                    &bundle.quad,
                    None,
                    &bundle.texture,
                    alignment,
                ) {
                    Ok(()) => {
                        any_rendered = true;
                        recovery_failures = 0;
                    }
                    Err(frame_render::RenderError::SurfaceAcquire(_)) => {
                        let w = win.monitor().bounds.width().max(1);
                        let h = win.monitor().bounds.height().max(1);
                        if let Some(ms) = bundle.surfaces.get_mut(dev) {
                            ms.resize(&bundle.gpu, w, h);
                        }
                        need_retry = true;
                    }
                    Err(_) => {}
                }
            }
        }

        if any_rendered {
            first_frame_presented = true;
            needs_redraw = need_retry;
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

    drop(bundle_opt);
    drop(host);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::codecs::gif::GifEncoder;
    use image::{Delay, Frame, Rgba};

    #[test]
    fn capped_size_preserves_aspect_and_bounds() {
        assert_eq!(compute_capped_size(1920, 1080, 4096), (1920, 1080));
        assert_eq!(compute_capped_size(7680, 4320, 3840), (3840, 2160));
        assert_eq!(compute_capped_size(4000, 8000, 2000), (1000, 2000));
    }

    #[test]
    fn delay_normalization_handles_zero_and_fps_cap() {
        assert_eq!(
            normalize_frame_delay(0, 1, 0),
            Duration::from_millis(GIF_ZERO_DELAY_FALLBACK_MS)
        );
        assert_eq!(
            normalize_frame_delay(10, 1, 0),
            Duration::from_millis(GIF_ZERO_DELAY_FALLBACK_MS)
        );
        assert_eq!(normalize_frame_delay(50, 1, 0), Duration::from_millis(50));
        assert_eq!(normalize_frame_delay(20, 1, 30), Duration::from_millis(34));
    }

    #[test]
    fn alpha_composite_premultiplies_onto_opaque_black() {
        let mut px = [200u8, 100, 50, 0, 200, 100, 50, 128, 200, 100, 50, 255];
        composite_rgba_onto_black(&mut px);
        assert_eq!(&px[0..4], &[0, 0, 0, 255]);
        assert_eq!(&px[4..8], &[100, 50, 25, 255]);
        assert_eq!(&px[8..12], &[200, 100, 50, 255]);
    }

    #[test]
    fn decodes_static_png_and_multiframe_gif_loop() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "deskpilot_image_host_test_{}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&tmp_dir);

        // 1. Static PNG with transparency
        let png_path = tmp_dir.join("static.png");
        let mut static_img = RgbaImage::from_pixel(8, 4, Rgba([40, 120, 200, 255]));
        static_img.put_pixel(0, 0, Rgba([255, 0, 0, 0]));
        static_img.save(&png_path).expect("save static png");

        let loaded_static = load_image_source(&png_path, 4096).expect("load static png");
        assert!(!loaded_static.is_animated());
        assert_eq!(loaded_static.natural_size, (8, 4));
        assert_eq!(&loaded_static.first_frame.rgba[0..4], &[0, 0, 0, 255]);
        assert_eq!(&loaded_static.first_frame.rgba[4..8], &[40, 120, 200, 255]);

        // 2. Two-frame animated GIF + loop restart verification
        let gif_path = tmp_dir.join("anim.gif");
        {
            let file = std::fs::File::create(&gif_path).expect("create gif");
            let mut enc = GifEncoder::new(file);
            let f1 = Frame::from_parts(
                RgbaImage::from_pixel(4, 4, Rgba([255, 0, 0, 255])),
                0,
                0,
                Delay::from_numer_denom_ms(40, 1),
            );
            let f2 = Frame::from_parts(
                RgbaImage::from_pixel(4, 4, Rgba([0, 255, 0, 255])),
                0,
                0,
                Delay::from_numer_denom_ms(60, 1),
            );
            enc.encode_frames([f1, f2]).expect("encode gif frames");
        }

        let mut loaded_gif = load_image_source(&gif_path, 4096).expect("load animated gif");
        assert!(loaded_gif.is_animated());
        assert_eq!(loaded_gif.natural_size, (4, 4));
        assert!(loaded_gif.first_frame.rgba[0] > 200 && loaded_gif.first_frame.rgba[1] < 50);

        let anim = loaded_gif.animation.as_mut().expect("animation stream");
        let frame2 = anim.next_frame().expect("frame 2");
        assert!(frame2.rgba[1] > 200 && frame2.rgba[0] < 50);
        // Advancing again must loop cleanly back to frame 1 (red).
        let looped = anim.next_frame().expect("looped frame 1");
        assert!(looped.rgba[0] > 200 && looped.rgba[1] < 50);

        // 3. Single-frame GIF automatically demotes to zero-GPU static mode
        let single_gif = tmp_dir.join("single.gif");
        {
            let file = std::fs::File::create(&single_gif).expect("create single gif");
            let mut enc = GifEncoder::new(file);
            let f1 = Frame::from_parts(
                RgbaImage::from_pixel(4, 4, Rgba([0, 0, 255, 255])),
                0,
                0,
                Delay::from_numer_denom_ms(50, 1),
            );
            enc.encode_frame(f1).expect("encode single gif");
        }
        let loaded_single = load_image_source(&single_gif, 4096).expect("load single gif");
        assert!(!loaded_single.is_animated());

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn offscreen_wgpu_renders_static_and_animated_images() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "deskpilot_image_offscreen_test_{}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&tmp_dir);

        let png_path = tmp_dir.join("solid_blue.png");
        let out_static = tmp_dir.join("out_static.png");
        RgbaImage::from_pixel(16, 16, Rgba([20, 80, 220, 255]))
            .save(&png_path)
            .expect("save solid blue");

        let cfg = VideoRunConfig {
            video_path: png_path.clone(),
            render_size: (64, 64),
            render_time_sec: 0.0,
            fit: "cover".to_string(),
            ..Default::default()
        };
        render_image_offscreen(&cfg, &png_path, &out_static).expect("render static offscreen");
        let rendered = image::open(&out_static)
            .expect("open rendered static png")
            .to_rgba8();
        assert_eq!(rendered.dimensions(), (64, 64));
        let center = rendered.get_pixel(32, 32).0;
        assert!(center[2] > 180 && center[0] < 50, "unexpected center pixel: {center:?}");

        // Animated GIF: frame 1 red (50ms), frame 2 green (50ms); render at t=0.07s -> green!
        let gif_path = tmp_dir.join("rg.gif");
        let out_anim = tmp_dir.join("out_anim.png");
        {
            let file = std::fs::File::create(&gif_path).expect("create rg gif");
            let mut enc = GifEncoder::new(file);
            let f1 = Frame::from_parts(
                RgbaImage::from_pixel(16, 16, Rgba([240, 10, 10, 255])),
                0,
                0,
                Delay::from_numer_denom_ms(50, 1),
            );
            let f2 = Frame::from_parts(
                RgbaImage::from_pixel(16, 16, Rgba([10, 230, 20, 255])),
                0,
                0,
                Delay::from_numer_denom_ms(50, 1),
            );
            enc.encode_frames([f1, f2]).expect("encode rg gif");
        }
        let anim_cfg = VideoRunConfig {
            video_path: gif_path.clone(),
            render_size: (64, 64),
            render_time_sec: 0.07,
            fit: "cover".to_string(),
            ..Default::default()
        };
        render_image_offscreen(&anim_cfg, &gif_path, &out_anim).expect("render anim offscreen");
        let rendered_anim = image::open(&out_anim)
            .expect("open rendered anim png")
            .to_rgba8();
        let center_anim = rendered_anim.get_pixel(32, 32).0;
        assert!(
            center_anim[1] > 180 && center_anim[0] < 50,
            "expected frame 2 green pixel, got {center_anim:?}"
        );

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }
}
