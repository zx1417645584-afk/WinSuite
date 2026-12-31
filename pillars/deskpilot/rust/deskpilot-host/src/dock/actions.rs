//! Floating Dock item execution, power popup menu, icon sprites & shadow margins.

use super::*;

fn find_winrust_settings_exe() -> Option<PathBuf> {
    let pf = std::env::var("ProgramFiles").ok()?;
    let p = PathBuf::from(&pf).join("rust-settings").join("rust-settings.exe");
    p.is_file().then_some(p)
}

fn send_atomic_key_chord(vks: &[u16]) {
    if vks.is_empty() {
        return;
    }
    let mut inputs: Vec<INPUT> = Vec::with_capacity(vks.len() * 2);
    for &vk in vks {
        inputs.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: 0,
                    dwFlags: 0,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        });
    }
    for &vk in vks.iter().rev() {
        inputs.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: 0,
                    dwFlags: KEYEVENTF_KEYUP,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        });
    }
    unsafe {
        SendInput(
            inputs.len() as u32,
            inputs.as_ptr(),
            core::mem::size_of::<INPUT>() as i32,
        );
    }
}

fn sys_target_reuse_candidates(target: &str) -> &'static [&'static str] {
    match target.trim().to_ascii_lowercase().as_str() {
        "deskpilot" => &["DeskPilot.exe"],
        "thispc" | "recycle" => &["rust-explorer.exe", "explorer.exe"],
        "taskmgr" => &["Taskmgr.exe"],
        _ => &[],
    }
}

fn is_deskpilot_exe_target(target: &str) -> bool {
    let clean = target.trim().trim_matches('"');
    if clean.is_empty() {
        return false;
    }
    if std::path::Path::new(clean)
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("deskpilot.exe"))
    {
        return true;
    }
    app_linker::resolve_executable_name(clean).eq_ignore_ascii_case("deskpilot")
}

fn spawn_wake_relaunch(target: String, arguments: Option<String>) {
    let _ = std::thread::Builder::new()
        .name("dp-dock-wake".to_string())
        .spawn(move || {
            let _ = launcher::launch_detached(&target, arguments.as_deref(), None);
        });
}

/// Executes a Dock item click, reusing running windows when enabled. Returns `true` when
/// cold-launching a new app instance so the Dock can play a macOS-style elastic launch bounce
/// on the clicked icon.
pub fn execute_dock_item_returning_cold_launch(
    item: &DockItemConfig,
    activate_running: bool,
    force_new: bool,
) -> bool {
    let shift_down = unsafe { (GetAsyncKeyState(VK_SHIFT as i32) as u16 & 0x8000) != 0 };
    let should_reuse = !force_new && !shift_down && activate_running;

    if item.kind.eq_ignore_ascii_case("sys") {
        if should_reuse {
            for &candidate in sys_target_reuse_candidates(&item.target) {
                match app_linker::try_activate_or_toggle_running_app(candidate) {
                    DockActivateResult::ActivatedOrToggled
                    | DockActivateResult::RunningInTrayBlockedDuplicate => return false,
                    DockActivateResult::WakeByRelaunch => {
                        spawn_wake_relaunch(candidate.to_string(), None);
                        return false;
                    }
                    DockActivateResult::NotRunning => {}
                }
            }
        }
        execute_dock_item(item, activate_running, force_new);
        return false;
    }
    if item.target.trim().is_empty() {
        return false;
    }

    if should_reuse {
        match app_linker::try_activate_or_toggle_running_app(&item.target) {
            DockActivateResult::ActivatedOrToggled
            | DockActivateResult::RunningInTrayBlockedDuplicate => return false,
            DockActivateResult::WakeByRelaunch => {
                let target = item.target.clone();
                let args = (!item.arguments.trim().is_empty()).then(|| item.arguments.clone());
                spawn_wake_relaunch(target, args);
                return false;
            }
            DockActivateResult::NotRunning => {}
        }
    }
    let args = if item.arguments.trim().is_empty() {
        None
    } else {
        Some(item.arguments.as_str())
    };
    if args.is_none() && is_deskpilot_exe_target(&item.target) {
        let _ = ipc::restore_console_window_on_demand();
        return true;
    }
    let _ = launcher::launch_detached(&item.target, args, None);
    true
}

/// Executes a Dock item click with 1:1 parity to `DockBarWindow.ExecuteDockItem`.
pub fn execute_dock_item(item: &DockItemConfig, activate_running: bool, force_new: bool) {
    if item.kind.eq_ignore_ascii_case("sys") {
        let tgt = item.target.to_ascii_lowercase();
        match tgt.as_str() {
            "deskpilot" => {
                ipc::open_console_tab_on_demand(0);
            }
            "launchpad" | "control_center" => {
                ipc::open_console_tab_on_demand(2);
            }
            "start" => send_atomic_key_chord(&[VK_LWIN]),
            "showdesktop" => send_atomic_key_chord(&[VK_LWIN, VK_D]),
            "toggleicons" => {
                desktop::toggle_desktop_icons();
            }
            "taskview" => send_atomic_key_chord(&[VK_LWIN, VK_TAB]),
            "recycle" => {
                let wr = topbar_capsule::find_winrust_explorer_exe()
                    .map(|p| p.to_string_lossy().into_owned());
                let (kind, payload) = topbar_capsule::resolve_capsule_command("recycle", wr.as_deref());
                if kind == "winrust" {
                    if let Some((exe, arg)) = payload.split_once('|') {
                        let _ = launcher::launch_detached(exe, Some(arg), None);
                    }
                } else {
                    let _ = launcher::launch_detached("explorer.exe", Some(&payload), None);
                }
            }
            "thispc" => {
                let wr = topbar_capsule::find_winrust_explorer_exe()
                    .map(|p| p.to_string_lossy().into_owned());
                let (kind, payload) = topbar_capsule::resolve_capsule_command("thispc", wr.as_deref());
                if kind == "winrust" {
                    if let Some((exe, arg)) = payload.split_once('|') {
                        let _ = launcher::launch_detached(exe, Some(arg), None);
                    }
                } else {
                    let _ = launcher::launch_detached("explorer.exe", Some(&payload), None);
                }
            }
            "screenshot" => {
                if !launcher::launch_detached("ms-screenclip:", None, None) {
                    send_atomic_key_chord(&[VK_LWIN, VK_SHIFT, VK_S]);
                }
            }
            "settings" => {
                if let Some(wr_set) = find_winrust_settings_exe() {
                    let _ = launcher::launch_detached(&wr_set.to_string_lossy(), None, None);
                } else {
                    let _ = launcher::launch_detached("ms-settings:", None, None);
                }
            }
            "taskmgr" => {
                let _ = launcher::launch_detached("taskmgr.exe", None, None);
            }
            "run" => send_atomic_key_chord(&[VK_LWIN, VK_R]),
            "clipboard" => send_atomic_key_chord(&[VK_LWIN, VK_V]),
            "lock" => unsafe {
                LockWorkStation();
            },
            _ => {
                ipc::open_console_tab_on_demand(0);
            }
        }
        return;
    }

    if item.target.trim().is_empty() {
        return;
    }

    let shift_down = unsafe { (GetAsyncKeyState(VK_SHIFT as i32) as u16 & 0x8000) != 0 };
    let should_reuse = !force_new && !shift_down && activate_running;
    if should_reuse {
        match app_linker::try_activate_or_toggle_running_app(&item.target) {
            DockActivateResult::ActivatedOrToggled
            | DockActivateResult::RunningInTrayBlockedDuplicate => return,
            DockActivateResult::WakeByRelaunch => {
                let target = item.target.clone();
                let args = (!item.arguments.trim().is_empty()).then(|| item.arguments.clone());
                spawn_wake_relaunch(target, args);
                return;
            }
            DockActivateResult::NotRunning => {}
        }
    }
    let args = if item.arguments.trim().is_empty() {
        None
    } else {
        Some(item.arguments.as_str())
    };
    let _ = launcher::launch_detached(&item.target, args, None);
}

// --- 32-bit Premultiplied-BGRA Icon Extraction & Software-Assisted DComp Surface Renderer ---

#[derive(Clone)]
pub(super) struct SpritePbgra {
    pub(super) w: i32,
    pub(super) h: i32,
    pub(super) pbgra: Vec<u8>,
    pub(super) glow_bgr: [u8; 3],
}

pub(super) fn make_procedural_badge(w: i32, h: i32, b: u8, g: u8, r: u8) -> SpritePbgra {
    let mut buf = vec![0u8; (w * h * 4) as usize];
    let cx = (w as f32) * 0.5;
    let cy = (h as f32) * 0.5;
    let rad = (w.min(h) as f32) * 0.42;
    for y in 0..h {
        for x in 0..w {
            let dx = (x as f32 + 0.5 - cx).abs();
            let dy = (y as f32 + 0.5 - cy).abs();
            let d = (dx * dx + dy * dy).sqrt();
            let a = ((rad - d + 1.0).clamp(0.0, 1.0) * 235.0) as u8;
            if a > 0 {
                let grad = 1.0 - ((y as f32) / (h as f32)) * 0.25;
                let pb = ((b as f32 * grad) * (a as f32 / 255.0)) as u8;
                let pg = ((g as f32 * grad) * (a as f32 / 255.0)) as u8;
                let pr = ((r as f32 * grad) * (a as f32 / 255.0)) as u8;
                let off = ((y * w + x) * 4) as usize;
                buf[off] = pb;
                buf[off + 1] = pg;
                buf[off + 2] = pr;
                buf[off + 3] = a;
            }
        }
    }
    SpritePbgra {
        w,
        h,
        pbgra: buf,
        glow_bgr: [b, g, r],
    }
}

pub(super) fn show_power_popup_menu(hwnd: HWND) {
    unsafe {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return;
        }
        let s_lock = to_wide_z("锁定屏幕");
        let s_sleep = to_wide_z("睡眠");
        let s_restart = to_wide_z("重启电脑");
        let s_shutdown = to_wide_z("关闭电脑");
        AppendMenuW(menu, MF_STRING, 1, s_lock.as_ptr());
        AppendMenuW(menu, MF_STRING, 2, s_sleep.as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        AppendMenuW(menu, MF_STRING, 3, s_restart.as_ptr());
        AppendMenuW(menu, MF_STRING, 4, s_shutdown.as_ptr());
        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(
            menu,
            TPM_RIGHTBUTTON | TPM_BOTTOMALIGN | TPM_RETURNCMD | TPM_NONOTIFY,
            pt.x,
            pt.y,
            0,
            hwnd,
            null(),
        );
        DestroyMenu(menu);
        match cmd {
            1 => {
                LockWorkStation();
            }
            2 => {
                let rundll = icons::system32_dir().join("rundll32.exe");
                let _ = launcher::launch_detached(
                    &rundll.to_string_lossy(),
                    Some("powrprof.dll,SetSuspendState 0,1,0"),
                    None,
                );
            }
            3 => {
                let shut = icons::system32_dir().join("shutdown.exe");
                let _ = launcher::launch_detached(&shut.to_string_lossy(), Some("/r /t 0"), None);
            }
            4 => {
                let shut = icons::system32_dir().join("shutdown.exe");
                let _ = launcher::launch_detached(&shut.to_string_lossy(), Some("/s /t 0"), None);
            }
            _ => {}
        }
    }
}

pub(super) fn extract_shell_icon_sprite_sized(item: &DockItemConfig, size_px: i32) -> SpritePbgra {
    let sz = size_px.clamp(48, 128);
    let raw_opt = if item.kind.eq_ignore_ascii_case("sys") {
        Some(icons::extract_sys_target_sprite_sized(&item.target, sz))
    } else {
        icons::extract_file_icon_sprite_sized(&item.target, sz)
    };
    if let Some(raw) = raw_opt {
        let is_calibrated_glyph = item.kind.eq_ignore_ascii_case("sys")
            && matches!(
                item.target.trim().to_ascii_lowercase().as_str(),
                "launchpad" | "control_center"
            );
        if is_calibrated_glyph {
            return SpritePbgra {
                w: raw.w,
                h: raw.h,
                pbgra: raw.pbgra,
                glow_bgr: [235, 238, 245],
            };
        }
        let (balanced, glow_bgr) = balance_icon_pbgra(&raw.pbgra, raw.w as usize, raw.h as usize);
        return SpritePbgra {
            w: raw.w,
            h: raw.h,
            pbgra: balanced,
            glow_bgr,
        };
    }
    make_procedural_badge(48, 48, 0xF8, 0xBD, 0x38)
}

pub(super) fn blend_premul_over(dst: &mut [u8], sb: u8, sg: u8, sr: u8, sa: u8) {
    if sa == 0 {
        return;
    }
    let inv = 255u16 - sa as u16;
    dst[0] = (sb as u16 + (dst[0] as u16 * inv + 127) / 255).min(255) as u8;
    dst[1] = (sg as u16 + (dst[1] as u16 * inv + 127) / 255).min(255) as u8;
    dst[2] = (sr as u16 + (dst[2] as u16 * inv + 127) / 255).min(255) as u8;
    dst[3] = (sa as u16 + (dst[3] as u16 * inv + 127) / 255).min(255) as u8;
}

#[allow(clippy::too_many_arguments)]
pub(super) fn blit_sprite_scaled(
    canvas: &mut [u8],
    cw: i32,
    ch: i32,
    sp: &SpritePbgra,
    dst_x: i32,
    dst_y: i32,
    dst_w: i32,
    dst_h: i32,
    flip_y: bool,
    opacity: f32,
) {
    crate::icons::blit_pbgra_bilinear(
        canvas, cw, ch, &sp.pbgra, sp.w, sp.h, dst_x, dst_y, dst_w, dst_h, flip_y, opacity,
    );
}

/// Computes soft floating outer drop-shadow margins `(s_l, s_t, s_r, s_b)` clamped strictly
/// inside the Dock window's available transparent padding so `pill_rect()` and hit-testing
/// geometry never change and out-of-bounds buffer access is impossible even when edge-clamped.
pub fn compute_dock_shadow_margins(
    pill_x: i32,
    pill_y: i32,
    pill_w: i32,
    pill_h: i32,
    win_w: i32,
    win_h: i32,
    scale: f64,
) -> (i32, i32, i32, i32) {
    let s = if scale.is_finite() && scale > 0.25 {
        scale.clamp(0.5, 4.0)
    } else {
        1.0
    };
    let want_l = (16.0 * s).round().clamp(6.0, 24.0) as i32;
    let want_t = (10.0 * s).round().clamp(4.0, 16.0) as i32;
    let want_r = want_l;
    let want_b = (24.0 * s).round().clamp(8.0, 36.0) as i32;
    let avail_l = pill_x.max(0);
    let avail_t = pill_y.max(0);
    let avail_r = (win_w - pill_x - pill_w).max(0);
    let avail_b = (win_h - pill_y - pill_h).max(0);
    (
        avail_l.min(want_l),
        avail_t.min(want_t),
        avail_r.min(want_r),
        avail_b.min(want_b),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sys_target_reuse_candidates_cover_resident_system_apps() {
        assert_eq!(sys_target_reuse_candidates("deskpilot"), &["DeskPilot.exe"]);
        assert_eq!(sys_target_reuse_candidates("DeskPilot"), &["DeskPilot.exe"]);
        assert_eq!(
            sys_target_reuse_candidates("thispc"),
            &["rust-explorer.exe", "explorer.exe"]
        );
        assert_eq!(
            sys_target_reuse_candidates("recycle"),
            &["rust-explorer.exe", "explorer.exe"]
        );
        assert_eq!(sys_target_reuse_candidates("taskmgr"), &["Taskmgr.exe"]);
        assert!(sys_target_reuse_candidates("showdesktop").is_empty());
        assert!(sys_target_reuse_candidates("lock").is_empty());
    }

    #[test]
    fn is_deskpilot_exe_target_matches_filename_and_full_paths_only() {
        assert!(is_deskpilot_exe_target("DeskPilot.exe"));
        assert!(is_deskpilot_exe_target("deskpilot.exe"));
        assert!(is_deskpilot_exe_target(r"C:\Program Files\DeskPilot\DeskPilot.exe"));
        assert!(is_deskpilot_exe_target(r#""D:/Tools/DESKPILOT.EXE""#));
        assert!(!is_deskpilot_exe_target("deskpilot-host.exe"));
        assert!(!is_deskpilot_exe_target("notepad.exe"));
        assert!(!is_deskpilot_exe_target(""));
    }
}
