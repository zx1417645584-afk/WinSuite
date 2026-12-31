//! Native Rust WebView2 web wallpaper host for `deskpilot-wallpaper`.
//!
//! Powered by `frame-web` (`MIT OR Apache-2.0`, WebView2 + Wallpaper Engine JS API shim):
//! - Zero bundled Chromium/CEF binaries (`0 MB` installer overhead, uses OS Edge WebView2).
//! - Full `window.wallpaperPropertyListener` (`applyUserProperties` / `applyGeneralProperties` /
//!   `setPaused`), WASAPI audio spectrum (`wallpaperRegisterAudioListener`), and Windows SMTC media
//!   integration (`wallpaperRegisterMedia*Listener`).
//! - Watches optional `--props <profile.json>` for instant live effect updates without restarting.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use frame_audio::{
    MediaMetadataSnapshot, MediaPlaybackState as AudioMediaPlaybackState, SmtcMediaMonitor,
    WasapiLoopbackCapture,
};
use frame_desktop_host::{
    DesktopHost, DesktopHostConfig, SurfaceCompositionHint, enable_per_monitor_dpi_awareness,
    lower_process_priority_below_normal, lower_process_tree_priority_below_normal,
    poll_left_mouse_button, signal_named_event, trim_process_tree_working_sets,
};
use frame_web::{
    MediaPlaybackState, MediaPropertiesEvent, MediaTimelineEvent, WebWallpaperConfig,
    WebWallpaperView, resolve_web_wallpaper_input,
};
use serde_json::Value;

use crate::host_common::{WatchdogHandles, make_pause_policy};

#[derive(Debug, Clone)]
pub struct WebRunConfig {
    pub web_path: PathBuf,
    pub props_path: Option<PathBuf>,
    pub target_fps: u32,
    pub max_seconds: Option<u64>,
    pub parent_pid: u32,
    pub stop_event: Option<String>,
    pub ready_event: Option<String>,
    pub pause_occluded: bool,
    pub high_perf_gpu: bool,
    pub low_priority: bool,
    pub render_scale_percent: u8,
    pub mute: bool,
    pub volume_pct: u32,
    pub synthetic_host: bool,
    pub span_all_monitors: bool,
    pub target_monitor: Option<String>,
}

impl Default for WebRunConfig {
    fn default() -> Self {
        Self {
            web_path: PathBuf::new(),
            props_path: None,
            target_fps: 60,
            max_seconds: None,
            parent_pid: 0,
            stop_event: None,
            ready_event: None,
            pause_occluded: true,
            high_perf_gpu: true,
            low_priority: false,
            render_scale_percent: 100,
            mute: false,
            volume_pct: 100,
            synthetic_host: false,
            span_all_monitors: false,
            target_monitor: None,
        }
    }
}

/// Fast headless validation probe (`--check-web`).
pub fn check_web(cfg: &WebRunConfig) -> Result<(), String> {
    let (root_dir, entry_file, project) =
        resolve_web_wallpaper_input(&cfg.web_path).map_err(|e| e.to_string())?;
    println!("=== DeskPilot Web Check OK ===");
    println!("Root  : {}", root_dir.display());
    println!("Entry : {entry_file}");
    if let Some(p) = project {
        println!("Title : {}", p.title);
    }
    Ok(())
}

fn load_props_map(props_path: Option<&Path>) -> Option<(BTreeMap<String, Value>, Option<SystemTime>)> {
    let p = props_path?;
    if !p.is_file() {
        return None;
    }
    let mtime = std::fs::metadata(p).ok().and_then(|m| m.modified().ok());
    let raw = std::fs::read_to_string(p).ok()?;
    let val: Value = serde_json::from_str(&raw).ok()?;
    let obj = val.as_object()?;
    let map: BTreeMap<String, Value> = obj.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    Some((map, mtime))
}

fn push_full_media_snapshot(view: &WebWallpaperView, snap: &MediaMetadataSnapshot) {
    let web_state = match snap.state {
        AudioMediaPlaybackState::Stopped => MediaPlaybackState::Stopped,
        AudioMediaPlaybackState::Playing => MediaPlaybackState::Playing,
        AudioMediaPlaybackState::Paused => MediaPlaybackState::Paused,
    };
    let props_ev = MediaPropertiesEvent {
        title: snap.title.clone(),
        artist: snap.artist.clone(),
        sub_title: snap.sub_title.clone(),
        album_title: snap.album_title.clone(),
        album_artist: snap.album_artist.clone(),
        genres: String::new(),
        content_type: "music".to_string(),
    };
    let _ = view.push_media_status(true);
    let _ = view.push_media_playback(web_state);
    let _ = view.push_media_properties(&props_ev);
    let _ = view.push_media_timeline(MediaTimelineEvent {
        position: snap.position_sec,
        duration: snap.duration_sec,
    });
}

/// Runs a Wallpaper Engine HTML/WebGL wallpaper live via OS Edge WebView2 beneath desktop icons.
pub fn run_web_live(cfg: &WebRunConfig) -> Result<(), String> {
    let watchdog = WatchdogHandles::open(
        cfg.parent_pid,
        cfg.stop_event.as_deref(),
        cfg.max_seconds,
    );
    if watchdog.should_stop() {
        return Ok(());
    }
    let _dpi = enable_per_monitor_dpi_awareness();
    let (root_dir, entry_file, project) =
        resolve_web_wallpaper_input(&cfg.web_path).map_err(|e| e.to_string())?;

    let pause_policy = make_pause_policy(cfg.pause_occluded, cfg.synthetic_host);
    let mut ready_event = cfg.ready_event.clone();
    let mut host = DesktopHost::new(DesktopHostConfig {
        composition_hint: SurfaceCompositionHint::LayeredChild,
        pause_policy,
        enable_raw_mouse_input: !cfg.synthetic_host,
        synthetic_host: cfg.synthetic_host,
        target_monitor: cfg.target_monitor.clone(),
        start_hidden: ready_event.is_some(),
        span_all_monitors: cfg.span_all_monitors,
    })
    .map_err(|e| e.to_string())?;

    let eff_muted = cfg.mute || cfg.synthetic_host || cfg.volume_pct == 0;
    let target_fps = cfg.target_fps.clamp(15, 240);
    let render_scale_percent = cfg.render_scale_percent.clamp(50, 100);
    let mut views: HashMap<String, WebWallpaperView> = HashMap::new();
    for win in host.windows() {
        let wcfg = WebWallpaperConfig {
            root_dir: root_dir.clone(),
            entry_file: entry_file.clone(),
            width: win.monitor().bounds.width(),
            height: win.monitor().bounds.height(),
            target_fps,
            language: "zh-chs".to_string(),
            project: project.clone(),
            devtools: false,
            muted: eff_muted,
            volume_pct: if eff_muted { 0 } else { cfg.volume_pct.min(100) },
            render_scale_percent,
            high_perf_gpu: cfg.high_perf_gpu,
            dpi_scale: win.monitor().dpi_x.max(48) as f32 / 96.0,
            css_filter: None,
        };
        let view = WebWallpaperView::build_for_window(win, wcfg).map_err(|e| e.to_string())?;
        views.insert(win.monitor().device_name.clone(), view);
    }

    let initial_props = load_props_map(cfg.props_path.as_deref());
    let mut last_props_mtime = initial_props.as_ref().and_then(|(_, mt)| *mt);
    let mut pending_initial_props = initial_props.map(|(m, _)| m);

    if let Some(ev) = ready_event.take() {
        host.reveal_windows();
        signal_named_event(&ev);
    }
    if cfg.low_priority {
        lower_process_priority_below_normal();
    }

    if watchdog.should_stop() {
        return Ok(());
    }
    let pause_poll_interval = Duration::from_millis(500);
    let mut last_pause_check = Instant::now();
    let ipc_hz = target_fps.clamp(30, 60);
    let tick_interval = Duration::from_secs_f64(1.0 / f64::from(ipc_hz));
    let mut next_tick = Instant::now();

    let audio_enabled = project.as_ref().is_none_or(|p| p.general.supportsaudioprocessing);
    let mut audio_capture = audio_enabled.then(WasapiLoopbackCapture::start);
    let media_enabled = project.as_ref().is_none_or(|p| p.general.supportsmultimedia);
    let mut smtc_monitor = media_enabled.then(SmtcMediaMonitor::start);
    let mut media_rev = 0u64;
    let mut timeline_rev = 0u64;
    let mut sent_silent_audio = true;
    let mut last_cursor_sent: Option<(String, i32, i32, u8)> = None;
    let mut prev_lbutton_down = false;
    let mut active_drag_monitor: Option<String> = None;
    let mut was_all_paused = false;
    let mut dom_ready_at: Option<Instant> = None;
    let mut did_post_load_trim = false;
    let mut last_props_check = Instant::now();
    let _ = poll_left_mouse_button();
    let _ = host.take_raw_left_button_events();

    'web_loop: while !watchdog.should_stop() {
        let events = loop {
            if watchdog.should_stop() {
                break 'web_loop;
            }
            let now = Instant::now();
            let check_pause = last_pause_check.elapsed() >= pause_poll_interval;
            if check_pause {
                last_pause_check = now;
            }

            let ev = host.poll_events(check_pause).map_err(|e| e.to_string())?;
            if ev.quit_requested {
                break 'web_loop;
            }

            if !ev.topology_diff.is_empty() {
                for removed in &ev.topology_diff.removed {
                    views.remove(removed);
                }
                for updated in &ev.topology_diff.updated {
                    if let Some(v) = views.get_mut(&updated.device_name) {
                        v.set_dpi_scale(updated.dpi_x.max(48) as f32 / 96.0);
                        let _ = v.resize(updated.bounds.width(), updated.bounds.height());
                    }
                }
                for added in &ev.topology_diff.added {
                    if let Some(win) = host
                        .windows()
                        .iter()
                        .find(|w| w.monitor().device_name == added.device_name)
                    {
                        let wcfg = WebWallpaperConfig {
                            root_dir: root_dir.clone(),
                            entry_file: entry_file.clone(),
                            width: added.bounds.width(),
                            height: added.bounds.height(),
                            target_fps,
                            language: "zh-chs".to_string(),
                            project: project.clone(),
                            devtools: false,
                            muted: eff_muted,
                            volume_pct: if eff_muted { 0 } else { cfg.volume_pct.min(100) },
                            render_scale_percent,
                            high_perf_gpu: cfg.high_perf_gpu,
                            dpi_scale: added.dpi_x.max(48) as f32 / 96.0,
                            css_filter: None,
                        };
                        if let Ok(view) = WebWallpaperView::build_for_window(win, wcfg) {
                            views.insert(added.device_name.clone(), view);
                        }
                    }
                }
            }

            let mut any_dom_ready = false;
            for (name, view) in views.iter_mut() {
                for msg in view.pump_ipc() {
                    if matches!(msg, frame_web::WebIpcMessage::DomReady) {
                        any_dom_ready = true;
                    }
                }
                let should_pause = ev.pause_states.get(name).is_some_and(|r| r.is_paused());
                let _ = view.set_paused(should_pause);
                view.set_muted(eff_muted);
            }
            if any_dom_ready {
                if dom_ready_at.is_none() {
                    dom_ready_at = Some(now);
                }
                if let Some(ref props) = pending_initial_props.take() {
                    for view in views.values() {
                        let _ = view.apply_user_properties(props);
                    }
                }
            }

            if last_props_check.elapsed() >= Duration::from_millis(500) {
                last_props_check = now;
                if let Some(ref p) = cfg.props_path
                    && let Ok(meta) = std::fs::metadata(p)
                    && let Ok(mtime) = meta.modified()
                    && Some(mtime) != last_props_mtime
                {
                    last_props_mtime = Some(mtime);
                    if let Some((props, _)) = load_props_map(Some(p)) {
                        for view in views.values() {
                            let _ = view.apply_user_properties(&props);
                        }
                    }
                }
            }

            if audio_capture.is_none() && views.values().any(WebWallpaperView::wants_audio) {
                audio_capture = Some(WasapiLoopbackCapture::start());
                sent_silent_audio = false;
            }
            if smtc_monitor.is_none() && views.values().any(WebWallpaperView::wants_media) {
                smtc_monitor = Some(SmtcMediaMonitor::start());
                media_rev = 0;
                timeline_rev = 0;
            }

            if cfg.low_priority
                && !did_post_load_trim
                && dom_ready_at.is_some_and(|t| t.elapsed() >= Duration::from_secs(30))
            {
                did_post_load_trim = true;
                lower_process_tree_priority_below_normal();
                trim_process_tree_working_sets();
            }

            if ev.all_monitors_paused() {
                if !was_all_paused {
                    was_all_paused = true;
                    if let Some(ref audio) = audio_capture {
                        audio.set_paused(true);
                    }
                    trim_process_tree_working_sets();
                }
                host.wait_for_events(500);
                next_tick = Instant::now();
                continue;
            }
            if was_all_paused {
                was_all_paused = false;
                sent_silent_audio = false;
                if let Some(ref audio) = audio_capture {
                    audio.set_paused(false);
                }
            }

            if now >= next_tick {
                break ev;
            }
            let wait_ms = (next_tick - now).as_millis().min(250) as u32;
            if wait_ms > 0 {
                host.wait_for_events(wait_ms);
            } else {
                std::thread::yield_now();
            }
        };

        let now = Instant::now();
        let active_tick = if active_drag_monitor.is_some() {
            tick_interval.min(Duration::from_millis(16))
        } else {
            tick_interval
        };
        next_tick = (next_tick + active_tick).max(now);

        let (raw_downs, raw_ups) = host.take_raw_left_button_events();
        if let Some(cursor) = host.sample_cursor_now()
            && let Some(view) = views.get(&cursor.monitor_device)
            && !view.is_paused()
        {
            let (lbutton_down, lbutton_pressed) = poll_left_mouse_button();
            let pressed_down = cursor.over_desktop
                && (raw_downs > 0
                    || (lbutton_down && !prev_lbutton_down)
                    || (!prev_lbutton_down && lbutton_pressed));
            let quick_tap = pressed_down && (!lbutton_down || raw_ups > 0);
            let released_up = !quick_tap && (raw_ups > 0 || (!lbutton_down && prev_lbutton_down));

            if pressed_down {
                let _ =
                    view.forward_mouse_move_with_buttons(cursor.local_px.0, cursor.local_px.1, 0);
                active_drag_monitor = Some(cursor.monitor_device.clone());
                let _ = view.forward_mouse_button(cursor.local_px.0, cursor.local_px.1, true);
                if quick_tap {
                    active_drag_monitor = None;
                    let _ = view.forward_mouse_button(cursor.local_px.0, cursor.local_px.1, false);
                }
            }

            let buttons = u8::from(active_drag_monitor.is_some() && lbutton_down);
            let unchanged = last_cursor_sent.as_ref().is_some_and(|(m, x, y, b)| {
                *x == cursor.local_px.0
                    && *y == cursor.local_px.1
                    && *b == buttons
                    && *m == cursor.monitor_device
            });
            if (cursor.over_desktop || active_drag_monitor.is_some()) && !unchanged {
                let _ = view.forward_mouse_move_with_buttons(
                    cursor.local_px.0,
                    cursor.local_px.1,
                    buttons,
                );
                last_cursor_sent = Some((
                    cursor.monitor_device.clone(),
                    cursor.local_px.0,
                    cursor.local_px.1,
                    buttons,
                ));
            }
            if released_up {
                if active_drag_monitor.take().is_some() {
                    let _ = view.forward_mouse_button(cursor.local_px.0, cursor.local_px.1, false);
                }
                last_cursor_sent = None;
            }
            prev_lbutton_down = lbutton_down;
        }

        if let Some(ref audio) = audio_capture {
            let snap = audio.snapshot();
            if !snap.is_silent() || !sent_silent_audio {
                let arr = snap.to_we_web_128();
                for (name, view) in views.iter() {
                    if !events.pause_states.get(name).is_some_and(|r| r.is_paused())
                        && view.wants_audio()
                    {
                        let _ = view.push_audio_spectrum(&arr);
                    }
                }
                sent_silent_audio = snap.is_silent();
            }
        }

        if let Some(ref smtc) = smtc_monitor {
            if let Some(snap) = smtc.snapshot_if_changed(&mut media_rev) {
                for (name, view) in views.iter_mut() {
                    if !events.pause_states.get(name).is_some_and(|r| r.is_paused())
                        && view.wants_media()
                    {
                        let _ = view.take_media_resync_needed();
                        push_full_media_snapshot(view, &snap);
                    }
                }
                let _ = smtc.timeline_if_changed(&mut timeline_rev);
            } else {
                let mut resync_snap: Option<MediaMetadataSnapshot> = None;
                for (name, view) in views.iter_mut() {
                    if !events.pause_states.get(name).is_some_and(|r| r.is_paused())
                        && view.wants_media()
                        && view.take_media_resync_needed()
                    {
                        let snap = resync_snap.get_or_insert_with(|| smtc.latest());
                        push_full_media_snapshot(view, snap);
                    }
                }
                if let Some((position, duration)) = smtc.timeline_if_changed(&mut timeline_rev) {
                    let tl_ev = MediaTimelineEvent { position, duration };
                    for (name, view) in views.iter() {
                        if !events.pause_states.get(name).is_some_and(|r| r.is_paused())
                            && view.wants_media()
                        {
                            let _ = view.push_media_timeline(tl_ev);
                        }
                    }
                }
            }
        }
    }

    drop(views);
    drop(host);
    Ok(())
}
