//! Native Rust Application wallpaper (`type: "application"`) host for `deskpilot-wallpaper`.
//!
//! Uses `frame_desktop_host::EmbeddedAppWallpaper` (Job Object kill-on-close + chrome stripping
//! + cooperative/visibility pause).

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use frame_desktop_host::{
    AppWallpaperConfig, DesktopHost, DesktopHostConfig, EmbeddedAppWallpaper,
    SurfaceCompositionHint, enable_per_monitor_dpi_awareness, lower_process_priority_below_normal,
    signal_named_event, trim_process_working_set,
};
use frame_scene::WallpaperProject;

use crate::host_common::{WatchdogHandles, make_pause_policy};

#[derive(Debug, Clone)]
pub struct AppRunConfig {
    pub app_path: PathBuf,
    pub check_only: bool,
    pub max_seconds: Option<u64>,
    pub parent_pid: u32,
    pub stop_event: Option<String>,
    pub ready_event: Option<String>,
    pub pause_occluded: bool,
    pub synthetic_host: bool,
    pub target_monitor: Option<String>,
}

/// Resolves an executable path or Wallpaper Engine application folder (`project.json`).
pub fn resolve_app_input(input: &Path) -> Result<(PathBuf, PathBuf), String> {
    if input.is_file() {
        let wd = input.parent().unwrap_or_else(|| Path::new(".")).to_path_buf();
        return Ok((input.to_path_buf(), wd));
    }
    if input.is_dir() {
        let proj = input.join("project.json");
        if proj.is_file() {
            let project = WallpaperProject::load_from_dir(input).map_err(|e| e.to_string())?;
            let exe = project.resolve_entry_path(input).map_err(|e| e.to_string())?;
            if exe.is_file() {
                return Ok((exe, input.to_path_buf()));
            }
        }
        if let Ok(entries) = std::fs::read_dir(input) {
            for ent in entries.flatten() {
                let p = ent.path();
                if p.is_file() && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")) {
                    return Ok((p, input.to_path_buf()));
                }
            }
        }
    }
    Err(format!("application wallpaper executable not found: `{}`", input.display()))
}

pub fn check_app(cfg: &AppRunConfig) -> Result<(), String> {
    let (exe, wd) = resolve_app_input(&cfg.app_path)?;
    println!("=== DeskPilot App Check OK ===");
    println!("Exe : {}", exe.display());
    println!("Dir : {}", wd.display());
    Ok(())
}

pub fn run_app_live(cfg: &AppRunConfig) -> Result<(), String> {
    let _dpi = enable_per_monitor_dpi_awareness();
    let (exe_path, working_dir) = resolve_app_input(&cfg.app_path)?;

    let pause_policy = make_pause_policy(cfg.pause_occluded, cfg.synthetic_host);
    let mut host = DesktopHost::new(DesktopHostConfig {
        composition_hint: SurfaceCompositionHint::LayeredChild,
        pause_policy,
        enable_raw_mouse_input: false,
        synthetic_host: cfg.synthetic_host,
        target_monitor: cfg.target_monitor.clone(),
        start_hidden: false,
        span_all_monitors: false,
    })
    .map_err(|e| e.to_string())?;

    let first_win = host
        .windows()
        .first()
        .ok_or_else(|| "no wallpaper monitor windows created".to_string())?;
    let monitor_dev = first_win.monitor().device_name.clone();

    let mut app_cfg = AppWallpaperConfig::new(exe_path);
    app_cfg.working_dir = Some(working_dir);
    let mut embedded =
        EmbeddedAppWallpaper::launch_into(first_win, &app_cfg).map_err(|e| e.to_string())?;

    if let Some(ref ev) = cfg.ready_event {
        signal_named_event(ev);
    }
    lower_process_priority_below_normal();
    trim_process_working_set();

    let watchdog = WatchdogHandles::open(
        cfg.parent_pid,
        cfg.stop_event.as_deref(),
        cfg.max_seconds,
    );
    let pause_poll_interval = Duration::from_millis(500);
    let mut last_pause_check = Instant::now();
    let mut was_paused = false;

    while !watchdog.should_stop() {
        if !embedded.is_alive() {
            break;
        }
        let check_pause = last_pause_check.elapsed() >= pause_poll_interval;
        if check_pause {
            last_pause_check = Instant::now();
        }
        let ev = host.poll_events(check_pause).map_err(|e| e.to_string())?;
        if ev.quit_requested {
            break;
        }
        if !ev.topology_diff.is_empty()
            && let Some(win) = host
                .windows()
                .iter()
                .find(|w| w.monitor().device_name == monitor_dev)
                .or_else(|| host.windows().first())
        {
            embedded.resize(win.monitor().bounds.width(), win.monitor().bounds.height());
        }

        let is_paused = ev
            .pause_states
            .get(&monitor_dev)
            .is_some_and(|r| r.is_paused());
        embedded.set_paused(is_paused);
        if is_paused && !was_paused {
            was_paused = true;
            trim_process_working_set();
        } else if !is_paused {
            was_paused = false;
        }

        host.wait_for_events(500);
    }

    drop(embedded);
    drop(host);
    Ok(())
}
