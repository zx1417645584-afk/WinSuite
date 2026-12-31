//! Resident host hidden message-window procedure & tray context menu.

use super::*;

const VK_ESCAPE_KEY: u32 = 0x1B;
const TIMER_LIVE_ICON_SIZE_COALESCE: usize = 0x5211;
const TIMER_ICON_SIZE_SYNC_DEBOUNCE: usize = 0x5212;
const LIVE_ICON_SIZE_COALESCE_MS: u32 = 16;
const ICON_SIZE_SYNC_DEBOUNCE_MS: u32 = 180;

thread_local! {
    static LAST_LIVE_ICON_SIZE_AT: std::cell::Cell<Option<std::time::Instant>> =
        const { std::cell::Cell::new(None) };
    static PENDING_LIVE_ICON_SIZE: std::cell::Cell<Option<i32>> =
        const { std::cell::Cell::new(None) };
}

fn apply_icon_size_live_frame(hwnd: HWND, sz: i32) {
    let update = ipc::LiveSpatialUpdate::IconSize(sz);
    LAST_LIVE_ICON_SIZE_AT.with(|c| c.set(Some(std::time::Instant::now())));
    PENDING_LIVE_ICON_SIZE.with(|c| c.set(None));
    unsafe {
        KillTimer(hwnd, TIMER_LIVE_ICON_SIZE_COALESCE);
    }
    desktop_layout::set_surface_icon_size_px(sz);
    spatial_zones::SpatialZoneManager::apply_live_spatial_update(&update);
    widgets::WidgetsManager::apply_live_spatial_update(&update);
    custom_widget::CustomWidgetManager::apply_live_spatial_update(&update);
    organizer::OrganizerManager::apply_live_spatial_update(&update);
    island::DynamicIslandManager::apply_live_spatial_update(&update);
}

fn sync_bento_edit_esc_hotkey(host_hwnd: usize, active: bool) {
    if host_hwnd == 0 {
        return;
    }
    let hwnd = host_hwnd as HWND;
    unsafe {
        if active {
            if RegisterHotKey(hwnd, HOTKEY_BENTO_EDIT_ESC, MOD_NOREPEAT, VK_ESCAPE_KEY) == 0 {
                let err1 = GetLastError();
                if RegisterHotKey(hwnd, HOTKEY_BENTO_EDIT_ESC, 0, VK_ESCAPE_KEY) == 0 {
                    let err2 = GetLastError();
                    log_hotkey_diagnostic(&format!(
                        "HOTKEY_BENTO_EDIT_ESC (Esc) registration failed (err1={err1}, err2={err2})"
                    ));
                }
            }
        } else {
            let _ = UnregisterHotKey(hwnd, HOTKEY_BENTO_EDIT_ESC);
        }
    }
}

fn apply_live_spatial_update_to_host_config(
    cfg: &mut config::HostConfig,
    update: &ipc::LiveSpatialUpdate,
) {
    use ipc::LiveSpatialUpdate;
    match update {
        LiveSpatialUpdate::MaxAngle(v) => cfg.spatial_fold_max_angle = v.clamp(0.0, 22.0),
        LiveSpatialUpdate::RimIntensity(v) => cfg.prismatic_rim_intensity = v.clamp(0.0, 1.0),
        LiveSpatialUpdate::FlatCenterRatio(v) => {
            cfg.spatial_fold_flat_center_ratio = v.clamp(0.10, 0.50);
        }
        LiveSpatialUpdate::HoverFlattenRatio(v) => {
            cfg.spatial_fold_hover_flatten_ratio = v.clamp(0.0, 0.60);
        }
        LiveSpatialUpdate::IconSize(v) => {
            cfg.bento_icon_size = if *v <= 0 { 34 } else { (*v).clamp(22, 52) };
        }
        LiveSpatialUpdate::LabelFontSize(v) => cfg.bento_label_font_size = v.clamp(8.0, 14.0),
        LiveSpatialUpdate::CornerRadius(v) => cfg.bento_card_corner_radius = (*v).clamp(0, 28),
        LiveSpatialUpdate::CardOpacity(v) => cfg.bento_card_opacity = v.clamp(0.50, 1.0),
        LiveSpatialUpdate::MagneticGapPx(v) => cfg.bento_magnetic_gap_px = (*v).clamp(4, 24),
        LiveSpatialUpdate::ShowMagneticSeams(b) => cfg.bento_show_magnetic_seams = *b,
        LiveSpatialUpdate::ShowCardHeaders(b) => cfg.bento_show_card_headers = *b,
        LiveSpatialUpdate::FoldEnabled(b) => cfg.spatial_fold_enabled = *b,
        LiveSpatialUpdate::HoverFlatten(b) => cfg.spatial_fold_hover_flatten = *b,
        LiveSpatialUpdate::FoldMode(mode) => cfg.spatial_fold_mode = mode.clone(),
    }
}

fn set_bento_edit_mode_all(host_hwnd: usize, enabled: bool) {
    spatial_zones::set_edit_mode(enabled);
    sync_bento_edit_esc_hotkey(host_hwnd, enabled);
    if !enabled {
        desktop_layout::hide_magnetic_seams();
        desktop_layout::trim_magnetic_seams_if_hidden();
    }
    widgets::WidgetsManager::repaint_all_for_edit_mode();
    custom_widget::CustomWidgetManager::repaint_all_for_edit_mode();
    organizer::OrganizerManager::repaint_all_for_edit_mode();

    if enabled {
        let snap = HOST_UI.with(|cell| {
            cell.try_borrow()
                .ok()
                .map(|st| (st.last_cfg.clone(), st.glass.clone()))
        });
        if let Some((cfg, Some(glass))) = snap {
            HOST_UI.with(|cell| {
                if let Ok(mut st) = cell.try_borrow_mut() {
                    st.tuner.show_for_edit_mode(
                        &cfg,
                        &glass,
                        host_hwnd,
                        WM_LIVE_SPATIAL,
                        WM_EXIT_BENTO_EDIT,
                    );
                }
            });
        }
    } else {
        HOST_UI.with(|cell| {
            if let Ok(mut st) = cell.try_borrow_mut() {
                st.tuner.hide();
            }
        });
    }
}

fn toggle_bento_edit_mode_all(host_hwnd: usize) {
    let next = !spatial_zones::is_edit_mode();
    set_bento_edit_mode_all(host_hwnd, next);
}

fn should_auto_adapt_layout() -> bool {
    config::try_load_host_config(None)
        .map(|c| c.auto_adapt_layout)
        .unwrap_or_else(|| {
            HOST_UI.with(|cell| {
                cell.try_borrow()
                    .ok()
                    .map(|st| st.last_cfg.auto_adapt_layout)
                    .unwrap_or(true)
            })
        })
}

unsafe fn show_tray_context_menu(hwnd: HWND) {
    let menu = unsafe { CreatePopupMenu() };
    if menu.is_null() {
        return;
    }
    let items: &[(usize, &str)] = &[
        (CMD_OPEN_CONSOLE, "打开 DeskPilot 控制台"),
        (CMD_OPEN_ZONES, "桌面分区蓝图"),
        (CMD_OPEN_WALLPAPERS, "壁纸中心"),
        (CMD_OPEN_TRANSLATE, "AI 翻译"),
        (CMD_OPEN_CLEANUP, "清理与卸载"),
        (0, ""),
        (CMD_OPEN_SEARCH, "全局秒搜"),
        (CMD_OPEN_CLIPBOARD, "剪贴板历史"),
        (CMD_OPEN_BOOKMARKS, "全局书签 (Alt+B)"),
        (CMD_TOGGLE_ICONS, "显隐桌面图标"),
        (0, ""),
        (CMD_EXIT, "退出 DeskPilot Host"),
    ];
    for &(id, label) in items {
        if id == 0 {
            unsafe { AppendMenuW(menu, MF_SEPARATOR, 0, null()) };
        } else {
            let w = desktop::to_wide_z(label);
            unsafe { AppendMenuW(menu, MF_STRING, id, w.as_ptr()) };
        }
    }
    let mut pt = POINT { x: 0, y: 0 };
    unsafe {
        GetCursorPos(&mut pt);
        SetForegroundWindow(hwnd);
        TrackPopupMenu(menu, TPM_RIGHTBUTTON | TPM_BOTTOMALIGN, pt.x, pt.y, 0, hwnd, null());
        PostMessageW(hwnd, WM_NULL, 0, 0);
        DestroyMenu(menu);
    }
}

pub(super) unsafe extern "system" fn host_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_INPUT => {
            let mut raw: RAWINPUT = unsafe { core::mem::zeroed() };
            let mut size = core::mem::size_of::<RAWINPUT>() as u32;
            let got = unsafe {
                GetRawInputData(
                    lparam as HRAWINPUT,
                    RID_INPUT,
                    &mut raw as *mut RAWINPUT as *mut _,
                    &mut size,
                    core::mem::size_of::<RAWINPUTHEADER>() as u32,
                )
            };
            if got != u32::MAX && raw.header.dwType == RIM_TYPEMOUSE {
                let flags = unsafe { raw.data.mouse.Anonymous.Anonymous.usButtonFlags };
                handle_raw_mouse_click(flags);
                if (flags & RI_MOUSE_WHEEL) != 0 {
                    let wheel_delta =
                        unsafe { raw.data.mouse.Anonymous.Anonymous.usButtonData } as i16;
                    let shift_down =
                        unsafe { (GetAsyncKeyState(VK_SHIFT as i32) as u16 & 0x8000) != 0 };
                    let ctrl_down =
                        unsafe { (GetAsyncKeyState(VK_CONTROL as i32) as u16 & 0x8000) != 0 };
                    let alt_down =
                        unsafe { (GetAsyncKeyState(VK_MENU as i32) as u16 & 0x8000) != 0 };
                    if shift_down && !ctrl_down && !alt_down && wheel_delta != 0 {
                        let mut pt = POINT { x: 0, y: 0 };
                        if unsafe { GetCursorPos(&mut pt) } != 0
                            && desktop::is_point_on_desktop_surface_sync(pt)
                        {
                            let _ = spatial_zones::pager::handle_shift_wheel_on_desktop(
                                wheel_delta,
                                hwnd as usize,
                            );
                        }
                    }
                }
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_TRAY_CALLBACK => {
            let ev = (lparam & 0xFFFF) as u32;
            if ev == WM_LBUTTONUP || ev == WM_LBUTTONDBLCLK {
                ipc::open_console_tab_on_demand(0);
            } else if ev == WM_RBUTTONUP || ev == WM_CONTEXTMENU {
                unsafe { show_tray_context_menu(hwnd) };
            }
            0
        }
        WM_COMMAND => {
            match wparam & 0xFFFF {
                CMD_OPEN_CONSOLE | CMD_OPEN_ZONES => {
                    ipc::open_console_tab_on_demand(0);
                }
                CMD_OPEN_WALLPAPERS => {
                    ipc::open_console_tab_on_demand(7);
                }
                CMD_OPEN_TRANSLATE => {
                    ipc::open_console_tab_on_demand(8);
                }
                CMD_OPEN_CLEANUP => {
                    ipc::open_console_tab_on_demand(1);
                }
                CMD_TOGGLE_ICONS => {
                    toggle_desktop_and_overlays();
                }
                CMD_OPEN_SEARCH => {
                    let m = config::probe_desktop_metrics();
                    quick_search::QuickSearchManager::toggle_overlay(&m);
                }
                CMD_OPEN_CLIPBOARD => {
                    let m = config::probe_desktop_metrics();
                    clipboard::ClipboardManager::toggle_overlay(&m);
                }
                CMD_OPEN_BOOKMARKS => {
                    bookmarks::BookmarkDrawerManager::toggle_at_cursor();
                }
                CMD_EXIT => {
                    unsafe { PostMessageW(hwnd, WM_REQUEST_EXIT, 0, 0) };
                }
                _ => {}
            }
            0
        }
        WM_HOTKEY => {
            let id = wparam as i32;
            let m = config::probe_desktop_metrics();
            match id {
                HOTKEY_QUICK_SEARCH => quick_search::QuickSearchManager::toggle_overlay(&m),
                HOTKEY_CLIPBOARD => clipboard::ClipboardManager::toggle_overlay(&m),
                HOTKEY_SCREENSHOT_TRANSLATE => {
                    screenshot_translate::ScreenshotTranslateManager::trigger(&m);
                }
                HOTKEY_RADIAL_MENU => {
                    radial_menu::RadialMenuManager::toggle_at_cursor(&m);
                }
                HOTKEY_DOCK_SUMMON => {
                    dock::DockBarManager::summon_raise();
                }
                HOTKEY_BENTO_EDIT => {
                    toggle_bento_edit_mode_all(hwnd as usize);
                }
                HOTKEY_BENTO_EDIT_ESC => {
                    if spatial_zones::is_edit_mode() {
                        set_bento_edit_mode_all(hwnd as usize, false);
                    } else {
                        sync_bento_edit_esc_hotkey(hwnd as usize, false);
                    }
                }
                HOTKEY_PAGE_PREV => {
                    let ov = HOST_UI.with(|cell| {
                        cell.try_borrow().ok().is_none_or(|st| st.overlays_visible)
                    });
                    spatial_zones::DesktopPagerManager::switch_relative(-1, true, ov);
                }
                HOTKEY_PAGE_NEXT => {
                    let ov = HOST_UI.with(|cell| {
                        cell.try_borrow().ok().is_none_or(|st| st.overlays_visible)
                    });
                    spatial_zones::DesktopPagerManager::switch_relative(1, true, ov);
                }
                HOTKEY_BOOKMARK_DRAWER => {
                    bookmarks::BookmarkDrawerManager::toggle_at_cursor();
                }
                _ => {}
            }
            schedule_idle_gfx_trim(hwnd);
            0
        }
        spatial_zones::WM_HOST_TOGGLE_BENTO_EDIT => {
            toggle_bento_edit_mode_all(hwnd as usize);
            schedule_idle_gfx_trim(hwnd);
            0
        }
        spatial_zones::WM_HOST_PAGE_SWITCH => {
            let ov = HOST_UI.with(|cell| {
                cell.try_borrow().ok().is_none_or(|st| st.overlays_visible)
            });
            match wparam {
                0 => spatial_zones::DesktopPagerManager::switch_relative(lparam as i32, false, ov),
                1 => spatial_zones::DesktopPagerManager::switch_relative(lparam as i32, true, ov),
                2 => spatial_zones::DesktopPagerManager::switch_to_page(lparam as u8, ov),
                _ => {}
            }
            schedule_idle_gfx_trim(hwnd);
            0
        }
        WM_EXIT_BENTO_EDIT => {
            if spatial_zones::is_edit_mode() {
                set_bento_edit_mode_all(hwnd as usize, false);
            } else {
                sync_bento_edit_esc_hotkey(hwnd as usize, false);
                HOST_UI.with(|cell| {
                    if let Ok(mut st) = cell.try_borrow_mut() {
                        st.tuner.hide();
                    }
                });
            }
            0
        }
        WM_LIVE_DOCK => {
            let angle = f64::from_bits(LIVE_DOCK_TILT_BITS.load(Ordering::Acquire));
            dock::DockBarManager::apply_live_tilt(angle);
            0
        }
        WM_LIVE_TOPBAR => {
            let angle = f64::from_bits(LIVE_TOPBAR_TILT_BITS.load(Ordering::Acquire));
            topbar_capsule::TopCapsuleWindow::apply_live_tilt(angle);
            0
        }
        WM_LIVE_SPATIAL => {
            let mut updates = take_live_spatial_ipc_updates();
            updates.extend(spatial_tuner::take_pending_updates());
            let mut latest_icon_size: Option<i32> = None;
            for update in updates {
                if let ipc::LiveSpatialUpdate::IconSize(raw_sz) = update {
                    let sz = if raw_sz <= 0 { 34 } else { raw_sz.clamp(22, 52) };
                    latest_icon_size = Some(sz);
                    continue;
                }
                let visual_ctx = HOST_UI.with(|cell| {
                    cell.try_borrow_mut().ok().map(|mut st| {
                        apply_live_spatial_update_to_host_config(&mut st.last_cfg, &update);
                        (
                            st.last_cfg.spatial_fold_config(),
                            st.last_cfg.spatial_fold_flat_center_ratio,
                            st.last_cfg.spatial_fold_hover_flatten_ratio,
                            st.last_cfg.bento_magnetic_gap_px as f64,
                            st.last_cfg.bento_show_magnetic_seams,
                        )
                    })
                });
                if let Some((fold_cfg, flat_center, hover_flatten_ratio, gap_px, show_seams)) =
                    visual_ctx
                {
                    desktop_layout::set_spatial_visual_context(
                        fold_cfg,
                        flat_center,
                        hover_flatten_ratio,
                        gap_px,
                        show_seams,
                    );
                }
                if let ipc::LiveSpatialUpdate::CardOpacity(v) = update {
                    if widgets::base::set_global_card_opacity(v) {
                        island::DynamicIslandManager::repaint_for_card_opacity();
                    }
                }
                spatial_zones::SpatialZoneManager::apply_live_spatial_update(&update);
                widgets::WidgetsManager::apply_live_spatial_update(&update);
                custom_widget::CustomWidgetManager::apply_live_spatial_update(&update);
                organizer::OrganizerManager::apply_live_spatial_update(&update);
                island::DynamicIslandManager::apply_live_spatial_update(&update);
                HOST_UI.with(|cell| {
                    if let Ok(mut st) = cell.try_borrow_mut() {
                        st.tuner.sync_live_update(&update);
                    }
                });
            }
            if let Some(sz) = latest_icon_size {
                let icon_update = ipc::LiveSpatialUpdate::IconSize(sz);
                desktop_layout::set_surface_icon_size_px(sz);
                HOST_UI.with(|cell| {
                    if let Ok(mut st) = cell.try_borrow_mut() {
                        st.last_cfg.bento_icon_size = sz;
                        st.tuner.sync_live_update(&icon_update);
                    }
                });
                let now = std::time::Instant::now();
                let elapsed_ms = LAST_LIVE_ICON_SIZE_AT
                    .with(|c| c.get())
                    .map(|t| now.saturating_duration_since(t).as_millis() as u64)
                    .unwrap_or(u64::MAX);
                if elapsed_ms >= LIVE_ICON_SIZE_COALESCE_MS as u64 {
                    apply_icon_size_live_frame(hwnd, sz);
                } else {
                    let was_pending =
                        PENDING_LIVE_ICON_SIZE.with(|c| c.replace(Some(sz)).is_some());
                    if !was_pending {
                        let wait_ms = (LIVE_ICON_SIZE_COALESCE_MS as u64)
                            .saturating_sub(elapsed_ms)
                            .clamp(1, LIVE_ICON_SIZE_COALESCE_MS as u64)
                            as u32;
                        unsafe {
                            SetTimer(hwnd, TIMER_LIVE_ICON_SIZE_COALESCE, wait_ms, None);
                        }
                    }
                }
                // Trailing 180ms sync after drag/slider stops so widgets & Dock corridor align cleanly.
                unsafe {
                    SetTimer(hwnd, TIMER_ICON_SIZE_SYNC_DEBOUNCE, ICON_SIZE_SYNC_DEBOUNCE_MS, None);
                }
            }
            0
        }
        WM_DESKTOP_UI_REFRESH => {
            spatial_zones::SpatialZoneManager::invalidate_scan();
            organizer::OrganizerManager::invalidate_scan();
            unsafe { PostMessageW(hwnd, WM_SYNC_OVERLAYS, SYNC_OVERLAYS_NOTIFY_CONSOLE, 0) };
            0
        }
        WM_CLIPBOARDUPDATE => {
            clipboard::ClipboardManager::on_clipboard_update();
            0
        }
        WM_OPEN_QUICK_SEARCH => {
            let m = config::probe_desktop_metrics();
            quick_search::QuickSearchManager::toggle_overlay(&m);
            0
        }
        WM_OPEN_CLIPBOARD => {
            let m = config::probe_desktop_metrics();
            clipboard::ClipboardManager::toggle_overlay(&m);
            0
        }
        WM_TOGGLE_ISLAND => {
            island::DynamicIslandManager::toggle_expanded();
            0
        }
        WM_WATCHER_ALERT => {
            let n = wparam;
            spatial_zones::SpatialZoneManager::invalidate_scan();
            organizer::OrganizerManager::invalidate_scan();
            let cfg = config::load_host_config(None);
            if cfg.auto_watch.auto_position_new_icons {
                let smtc_opt = HOST_UI.with(|cell| cell.try_borrow().ok().and_then(|st| st.smtc.clone()));
                if let Some(smtc) = smtc_opt.as_ref() {
                    let lv = config::find_desktop_listview();
                    let live = smtc.read_desktop_icons(lv);
                    if !live.is_empty() && !has_desktop_icon_snapshot() {
                        save_desktop_icon_snapshot_from_live(&live);
                    }
                    let metrics = config::probe_desktop_metrics_with_icons(&live);
                    let _ = zones::arrange_icons_into_zones(&cfg, &metrics, smtc, true);
                }
            }
            if (cfg.spatial_fold_enabled && cfg.show_zone_frames) || cfg.organizer.enabled {
                unsafe { PostMessageW(hwnd, WM_SYNC_OVERLAYS, SYNC_OVERLAYS_NOTIFY_CONSOLE, 0) };
            }
            ipc::notify_console_host_refresh("watcher");
            if n > 0 {
                island::DynamicIslandManager::show_alert(
                    "DeskPilot 桌面守护",
                    &format!("已处理 {} 个桌面新文件（自动归档与入区）", n),
                    4200,
                );
            }
            0
        }
        WM_DAEMON_TRIGGER => {
            // Manual 「收散落并排布」: ignores AutoWatch.Enabled, captures icon restore snapshot,
            // scans both loose files & folders for rule-based archiving, then runs full icon arrange.
            let cfg = config::load_host_config(None);
            let smtc_opt = HOST_UI.with(|cell| cell.try_borrow().ok().and_then(|st| st.smtc.clone()));
            let live_before = smtc_opt
                .as_ref()
                .map(|smtc| smtc.read_desktop_icons(config::find_desktop_listview()))
                .unwrap_or_default();

            let report = watcher::run_manual_desktop_organize(|path| {
                cfg.is_pinned_single_tile(path)
                    || cfg
                        .manual_zone_overrides
                        .contains_key(&config::normalize_desktop_item_path(path))
            });
            if !report.archived_names.is_empty() {
                HOST_UI.with(|cell| {
                    if let Ok(st) = cell.try_borrow() {
                        if let Some(w) = st.watcher.as_ref() {
                            w.record_manual_archive(&report.archived_names);
                        }
                    }
                });
            }

            spatial_zones::SpatialZoneManager::invalidate_scan();
            organizer::OrganizerManager::invalidate_scan();

            let mut moved_icons = 0usize;
            if let Some(smtc) = smtc_opt.as_ref() {
                let lv = config::find_desktop_listview();
                let live_after = smtc.read_desktop_icons(lv);
                let metrics = config::probe_desktop_metrics_with_icons(&live_after);
                moved_icons = zones::arrange_icons_into_zones(&cfg, &metrics, smtc, false);
                if !live_before.is_empty()
                    && (report.archived_files > 0 || moved_icons > 0 || !has_desktop_icon_snapshot())
                {
                    save_desktop_icon_snapshot_from_live(&live_before);
                }
            }

            let scanned_total = report.scanned_files + report.scanned_folders;
            let summary = if report.archived_files > 0 && moved_icons > 0 {
                format!(
                    "已归档 {} 个散落文件，并全量排布 {} 个桌面图标",
                    report.archived_files, moved_icons
                )
            } else if report.archived_files > 0 {
                format!(
                    "已归档 {} 个散落文件，桌面图标已全量整理对齐",
                    report.archived_files
                )
            } else if moved_icons > 0 {
                format!(
                    "已全量排布 {} 个桌面图标（扫描 {} 文件 / {} 文件夹）",
                    moved_icons, report.scanned_files, report.scanned_folders
                )
            } else if scanned_total > 0 {
                format!(
                    "桌面图标已全量整理对齐（已检查 {} 项，无需移动）",
                    scanned_total
                )
            } else {
                "桌面图标已全量整理对齐".to_string()
            };
            island::DynamicIslandManager::show_alert("DeskPilot 一键整理", &summary, 4200);
            unsafe { PostMessageW(hwnd, WM_SYNC_OVERLAYS, SYNC_OVERLAYS_NOTIFY_CONSOLE, 0) };
            0
        }
        WM_ARRANGE_ONLY => {
            let cfg = config::load_host_config(None);
            let smtc_opt = HOST_UI.with(|cell| cell.try_borrow().ok().and_then(|st| st.smtc.clone()));
            if let Some(smtc) = smtc_opt.as_ref() {
                let lv = config::find_desktop_listview();
                let live_before = smtc.read_desktop_icons(lv);
                let metrics = config::probe_desktop_metrics_with_icons(&live_before);
                let moved = zones::arrange_icons_into_zones(&cfg, &metrics, smtc, false);
                if !live_before.is_empty() && (moved > 0 || !has_desktop_icon_snapshot()) {
                    save_desktop_icon_snapshot_from_live(&live_before);
                }
                spatial_zones::SpatialZoneManager::invalidate_scan();
                organizer::OrganizerManager::invalidate_scan();
                let msg_text = if moved > 0 {
                    format!("已按现有分区重排 {} 个桌面图标", moved)
                } else {
                    "桌面图标已按现有分区对齐（无需移动）".to_string()
                };
                island::DynamicIslandManager::show_alert("DeskPilot 仅排布图标", &msg_text, 3800);
                ipc::notify_console_child("RefreshTab", "0");
            } else {
                island::DynamicIslandManager::show_alert(
                    "DeskPilot 仅排布图标",
                    "桌面图标引擎尚未就绪，请稍后重试",
                    3200,
                );
            }
            0
        }
        WM_RESTORE_ICON_LAYOUT => {
            let smtc_opt = HOST_UI.with(|cell| cell.try_borrow().ok().and_then(|st| st.smtc.clone()));
            if let Some(smtc) = smtc_opt.as_ref() {
                match restore_desktop_icon_snapshot(smtc) {
                    Some(res) => {
                        let msg_text = if res.moved_count > 0 {
                            format!("已成功还原 {} 个桌面图标位置", res.moved_count)
                        } else if res.matched_count > 0 {
                            format!(
                                "桌面图标已在快照位置（匹配 {} 项，无需移动）",
                                res.matched_count
                            )
                        } else {
                            "未找到与快照匹配的桌面图标".to_string()
                        };
                        island::DynamicIslandManager::show_alert(
                            "DeskPilot 还原位置",
                            &msg_text,
                            3800,
                        );
                        if res.moved_count > 0 {
                            unsafe {
                                PostMessageW(
                                    hwnd,
                                    WM_SYNC_OVERLAYS,
                                    SYNC_OVERLAYS_NOTIFY_CONSOLE,
                                    0,
                                );
                            }
                        } else {
                            ipc::notify_console_child("RefreshTab", "0");
                        }
                    }
                    None => {
                        island::DynamicIslandManager::show_alert(
                            "DeskPilot 还原位置",
                            "暂无可还原的图标位置快照",
                            3600,
                        );
                    }
                }
            } else {
                island::DynamicIslandManager::show_alert(
                    "DeskPilot 还原位置",
                    "桌面图标引擎尚未就绪，请稍后重试",
                    3200,
                );
            }
            0
        }
        WM_TOGGLE_SPATIAL_EDIT => {
            toggle_bento_edit_mode_all(hwnd as usize);
            schedule_idle_gfx_trim(hwnd);
            0
        }
        WM_REFRESH_TRAY => {
            let _ = ensure_tray_icon_registered(hwnd, true);
            schedule_tray_ensure_timer(hwnd);
            0
        }
        WM_INIT_ASYNC => {
            let _ = ensure_tray_icon_registered(hwnd, false);
            schedule_tray_ensure_timer(hwnd);
            if let Some(g) = glass::NativeGlassLib::try_load() {
                let arc_g = Arc::new(g);
                HOST_UI.with(|cell| {
                    let mut st = cell.borrow_mut();
                    st.zones = Some(zones::ZoneFrameManager::new(Arc::clone(&arc_g)));
                    st.glass = Some(arc_g);
                });
            }
            if let Some(s) = smtc::NativeCoreSmtc::try_load() {
                HOST_UI.with(|cell| {
                    cell.borrow_mut().smtc = Some(Arc::new(s));
                });
            }
            HOST_UI.with(|cell| {
                let mut st = cell.borrow_mut();
                if st.wallpaper.is_none() {
                    let hwnd_raw = hwnd as usize;
                    st.wallpaper = Some(
                        wallpaper_guard::WallpaperSupervisorHandle::start_with_refresh_notifier(
                            move || {
                                if hwnd_raw != 0 {
                                    unsafe {
                                        let _ = PostMessageW(
                                            hwnd_raw as HWND,
                                            WM_REFRESH_GLASS,
                                            0,
                                            0,
                                        );
                                    }
                                }
                            },
                        ),
                    );
                }
            });
            if config::find_desktop_listview().is_null() {
                let hwnd_raw = hwnd as usize;
                std::thread::spawn(move || {
                    for _ in 0..24 {
                        std::thread::sleep(Duration::from_millis(150));
                        if !config::find_desktop_listview().is_null() {
                            break;
                        }
                    }
                    unsafe { PostMessageW(hwnd_raw as HWND, WM_SYNC_OVERLAYS, 0, 0) };
                });
            } else {
                sync_native_overlays();
            }
            0
        }
        WM_REPAINT_GLASS_ONLY => {
            if !LAST_CAPTURE_SAW_LIVE.load(Ordering::Acquire)
                && LIVE_WP_FAST_POLL_REMAINING.load(Ordering::Acquire) == 0
            {
                FAST_POLL_TIMER_ARMED.store(false, Ordering::Release);
                unsafe {
                    KillTimer(hwnd, TIMER_LIVE_WALLPAPER_GLASS);
                }
            }
            repaint_overlays_glass_staged(hwnd, wparam);
            0
        }
        WM_REFRESH_GLASS => {
            arm_fast_wallpaper_catchup(hwnd, LIVE_WALLPAPER_FAST_POLL_TICKS);
            let glass_opt = HOST_UI.with(|cell| {
                cell.try_borrow().ok().and_then(|st| st.glass.clone())
            });
            if let Some(g) = glass_opt {
                let m = config::probe_desktop_metrics();
                request_async_wallpaper_capture(
                    g,
                    hwnd as usize,
                    m.screen_w,
                    m.screen_h,
                    true,
                    true,
                    true,
                );
            }
            0
        }
        WM_SYNC_OVERLAYS => {
            sync_native_overlays();
            if wparam == SYNC_OVERLAYS_NOTIFY_CONSOLE {
                ipc::notify_console_child("RefreshTab", "0");
            }
            let need_wp = HOST_UI.with(|cell| {
                cell.try_borrow().ok().is_some_and(|st| st.wallpaper.is_none())
            });
            if need_wp {
                let hwnd_raw = hwnd as usize;
                let wp = wallpaper_guard::WallpaperSupervisorHandle::start_with_refresh_notifier(
                    move || {
                        if hwnd_raw != 0 {
                            unsafe {
                                let _ = PostMessageW(hwnd_raw as HWND, WM_REFRESH_GLASS, 0, 0);
                            }
                        }
                    },
                );
                HOST_UI.with(|cell| {
                    if let Ok(mut st) = cell.try_borrow_mut() {
                        if st.wallpaper.is_none() {
                            st.wallpaper = Some(wp);
                        }
                    }
                });
            }
            0
        }
        WM_TOGGLE_OVERLAYS => {
            toggle_desktop_and_overlays();
            schedule_idle_gfx_trim(hwnd);
            0
        }
        WM_TIMER => {
            if wparam == TIMER_IDLE_GFX_TRIM {
                unsafe {
                    KillTimer(hwnd, TIMER_IDLE_GFX_TRIM);
                }
                if !glass::is_user_interacting() {
                    let glass_opt = HOST_UI.with(|cell| {
                        cell.try_borrow().ok().and_then(|st| st.glass.clone())
                    });
                    if let Some(g) = glass_opt.as_ref() {
                        g.trim_graphics_idle();
                        let no_active_live_wp = !LAST_CAPTURE_SAW_LIVE.load(Ordering::Acquire)
                            && LIVE_WP_FAST_POLL_REMAINING.load(Ordering::Acquire) == 0;
                        if no_active_live_wp
                            || desktop::is_host_suspended()
                            || dock::is_desktop_occluded_by_foreground()
                        {
                            g.trim_dcomp_fg_caches_all();
                        }
                    }
                    crate::desktop_layout::trim_magnetic_seams_if_hidden();
                    crate::dock::trim_idle_scratch();
                    crate::topbar_capsule::trim_idle_scratch();
                    crate::bookmarks::BookmarkDrawerManager::trim_idle_scratch();
                    unsafe {
                        let heap = windows_sys::Win32::System::Memory::GetProcessHeap();
                        if !heap.is_null() {
                            let _ = windows_sys::Win32::System::Memory::HeapCompact(heap, 0);
                        }
                    }
                }
            } else if wparam == TIMER_GLASS_REPAINT_DEFER {
                unsafe {
                    KillTimer(hwnd, TIMER_GLASS_REPAINT_DEFER);
                }
                let st = NEXT_REPAINT_STAGE.swap(0, Ordering::AcqRel);
                repaint_overlays_glass_staged(hwnd, st);
            } else if wparam == TIMER_GLASS_REPAINT_STAGE {
                unsafe {
                    KillTimer(hwnd, TIMER_GLASS_REPAINT_STAGE);
                }
                let st = NEXT_REPAINT_STAGE.load(Ordering::Acquire);
                repaint_overlays_glass_staged(hwnd, st);
            } else if wparam == TIMER_LIVE_WALLPAPER_GLASS {
                // Bounded fast catch-up (450ms × <=3) after wallpaper switch returns automatically
                // to calm 2400ms steady-state cadence (or stops early when a live frame commits).
                let rem = LIVE_WP_FAST_POLL_REMAINING.load(Ordering::Acquire);
                if rem > 0 {
                    let next_rem = rem - 1;
                    LIVE_WP_FAST_POLL_REMAINING.store(next_rem, Ordering::Release);
                    if next_rem == 0 {
                        FAST_POLL_TIMER_ARMED.store(false, Ordering::Release);
                        unsafe {
                            SetTimer(hwnd, TIMER_LIVE_WALLPAPER_GLASS, LIVE_WALLPAPER_GLASS_POLL_MS, None);
                        }
                    }
                } else if FAST_POLL_TIMER_ARMED.swap(false, Ordering::AcqRel) {
                    unsafe {
                        SetTimer(hwnd, TIMER_LIVE_WALLPAPER_GLASS, LIVE_WALLPAPER_GLASS_POLL_MS, None);
                    }
                }
                let has_live_surface = rem > 0
                    || LAST_CAPTURE_SAW_LIVE.load(Ordering::Acquire)
                    || !desktop::find_live_wallpaper_hwnd().is_null();
                if !has_live_surface {
                    // Static wallpaper confirmed with no catch-up pending -> disarm timer (0% idle CPU).
                    unsafe {
                        KillTimer(hwnd, TIMER_LIVE_WALLPAPER_GLASS);
                    }
                } else {
                    let glass_opt = HOST_UI.with(|cell| {
                        cell.try_borrow()
                            .ok()
                            .and_then(|st| st.glass.clone())
                    });
                    if !glass::is_user_interacting()
                        && !desktop::is_host_suspended()
                        && !dock::is_desktop_occluded_by_foreground()
                        && let Some(g) = glass_opt
                    {
                        let m = config::probe_desktop_metrics();
                        request_async_wallpaper_capture(
                            g,
                            hwnd as usize,
                            m.screen_w,
                            m.screen_h,
                            true,
                            rem > 0,
                            rem > 0,
                        );
                    }
                }
            } else if wparam == TIMER_QUICK_HIDE_IDLE {
                let spatial_active = spatial_zones::SpatialZoneManager::active_count() > 0;
                let native_vis = desktop::is_desktop_icons_visible();
                let (qh, idle_hidden, desktop_currently_shown) = HOST_UI.with(|cell| {
                    cell.try_borrow()
                        .ok()
                        .map(|st| {
                            let shown = st.icon_reversibility.effective_quick_hide_visible(
                                spatial_active,
                                st.overlays_visible,
                                native_vis,
                            );
                            (st.quick_hide.clone(), st.auto_hidden_by_idle, shown)
                        })
                        .unwrap_or((config::QuickHideConfig::default(), false, false))
                });
                if qh.enabled && qh.auto_hide_idle_enabled && !idle_hidden {
                    let now_ms = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_millis() as u64)
                        .unwrap_or(0);
                    let last_ms = LAST_DESKTOP_INPUT_MS.load(Ordering::Relaxed);
                    let delay_ms = (qh.auto_hide_delay_seconds.clamp(5, 600) as u64) * 1000;
                    if last_ms > 0
                        && now_ms.saturating_sub(last_ms) >= delay_ms
                        && !dock::is_exclusive_fullscreen_foreground()
                        && desktop_currently_shown
                    {
                        HOST_UI.with(|cell| {
                            if let Ok(mut st) = cell.try_borrow_mut() {
                                st.auto_hidden_by_idle = true;
                            }
                        });
                        set_desktop_visibility_state(false, qh.hide_zone_frames_too);
                    }
                }
            } else if wparam == TIMER_TRAY_ENSURE {
                let _ = ensure_tray_icon_registered(hwnd, false);
                schedule_tray_ensure_timer(hwnd);
            } else if wparam == TIMER_LIVE_ICON_SIZE_COALESCE {
                unsafe {
                    KillTimer(hwnd, TIMER_LIVE_ICON_SIZE_COALESCE);
                }
                if let Some(sz) = PENDING_LIVE_ICON_SIZE.with(|c| c.take()) {
                    apply_icon_size_live_frame(hwnd, sz);
                }
            } else if wparam == TIMER_ICON_SIZE_SYNC_DEBOUNCE {
                unsafe {
                    KillTimer(hwnd, TIMER_ICON_SIZE_SYNC_DEBOUNCE);
                }
                if !glass::is_user_interacting() {
                    unsafe {
                        PostMessageW(hwnd, WM_SYNC_OVERLAYS, SYNC_OVERLAYS_NOTIFY_CONSOLE, 0);
                    }
                } else {
                    unsafe {
                        SetTimer(
                            hwnd,
                            TIMER_ICON_SIZE_SYNC_DEBOUNCE,
                            ICON_SIZE_SYNC_DEBOUNCE_MS,
                            None,
                        );
                    }
                }
            }
            0
        }
        WM_TRIGGER_TRANSLATE => {
            let m = config::probe_desktop_metrics();
            screenshot_translate::ScreenshotTranslateManager::trigger(&m);
            0
        }
        WM_TRIGGER_RADIAL => {
            let m = config::probe_desktop_metrics();
            radial_menu::RadialMenuManager::toggle_at_cursor(&m);
            0
        }
        WM_TRIGGER_LAUNCHPAD => {
            let cfg = config::load_host_config(None);
            let m = config::probe_desktop_metrics();
            let glass_opt = HOST_UI.with(|cell| cell.try_borrow().ok().and_then(|st| st.glass.clone()));
            let skin = if !cfg.widgets.material_style.trim().is_empty() {
                cfg.widgets.material_style.as_str()
            } else {
                "liquid"
            };
            launchpad::LaunchpadManager::toggle(skin, &m, glass_opt.as_ref());
            schedule_idle_gfx_trim(hwnd);
            0
        }
        WM_CLEAR_CLIPBOARD => {
            let clear_all = wparam != 0;
            let cfg = config::load_host_config(None);
            let (host_hwnd, glass_opt) = HOST_UI.with(|cell| {
                cell.try_borrow()
                    .ok()
                    .map(|st| (st.host_hwnd as HWND, st.glass.clone()))
                    .unwrap_or((null_mut(), None))
            });
            clipboard::ClipboardManager::destroy();
            if clear_all {
                if let Ok(appdata) = std::env::var("APPDATA") {
                    let p = std::path::PathBuf::from(appdata)
                        .join("DeskPilot")
                        .join("clipboard_rust.dpapi");
                    let _ = std::fs::remove_file(p);
                }
            } else {
                let mut store = clipboard::ClipboardStore::new(&cfg.clipboard_history, None);
                store.clear_unpinned();
            }
            clipboard::ClipboardManager::sync(host_hwnd, &cfg.clipboard_history, glass_opt.as_ref());
            0
        }
        WM_RESTORE_TASKBAR => {
            let old_tb = HOST_UI.with(|cell| {
                cell.try_borrow_mut().ok().and_then(|mut st| st.taskbar.take())
            });
            if let Some(mut tb) = old_tb {
                tb.stop_and_restore();
            } else {
                taskbar::restore_native_taskbars();
            }
            0
        }
        WM_WALLPAPER_ACTION => {
            let act = match wparam {
                1 => "apply",
                2 => "stop",
                3 => "stop_for_we",
                4 => "pause",
                5 => "resume",
                _ => "",
            };
            if !act.is_empty() {
                let supervisor_act = match act {
                    "pause" => {
                        NATIVE_WP_MANUAL_PAUSED.store(true, Ordering::Release);
                        "stop"
                    }
                    "resume" => {
                        NATIVE_WP_MANUAL_PAUSED.store(false, Ordering::Release);
                        "apply"
                    }
                    "apply" | "stop" | "stop_for_we" => {
                        NATIVE_WP_MANUAL_PAUSED.store(false, Ordering::Release);
                        act
                    }
                    _ => act,
                };
                HOST_UI.with(|cell| {
                    if let Ok(st) = cell.try_borrow() {
                        if let Some(wp) = st.wallpaper.as_ref() {
                            wp.handle_ipc_action(supervisor_act);
                        }
                    }
                });
                if matches!(act, "apply" | "resume" | "stop" | "stop_for_we" | "pause") {
                    let prefer_live = matches!(act, "apply" | "resume");
                    if prefer_live {
                        arm_fast_wallpaper_catchup(hwnd, LIVE_WALLPAPER_FAST_POLL_TICKS);
                    } else {
                        // Never arm prefer_live fast-polling on stop/pause (would re-ingest dying
                        // SHM frames over static wallpaper); kill live timer and load static directly.
                        LIVE_WP_FAST_POLL_REMAINING.store(0, Ordering::Release);
                        FAST_POLL_TIMER_ARMED.store(false, Ordering::Release);
                        unsafe {
                            KillTimer(hwnd, TIMER_LIVE_WALLPAPER_GLASS);
                        }
                    }
                    let glass_opt = HOST_UI.with(|cell| cell.try_borrow().ok().and_then(|st| st.glass.clone()));
                    if let Some(g) = glass_opt {
                        let m = config::probe_desktop_metrics();
                        request_async_wallpaper_capture(
                            g,
                            hwnd as usize,
                            m.screen_w,
                            m.screen_h,
                            prefer_live,
                            true,
                            prefer_live,
                        );
                    }
                    ipc::notify_console_host_refresh("wallpaper");
                }
            }
            0
        }
        WM_SETTINGCHANGE => {
            if wparam == SPI_SETDESKWALLPAPER {
                arm_fast_wallpaper_catchup(hwnd, LIVE_WALLPAPER_FAST_POLL_TICKS);
                let glass_opt = HOST_UI.with(|cell| cell.try_borrow().ok().and_then(|st| st.glass.clone()));
                if let Some(g) = glass_opt {
                    let m = config::probe_desktop_metrics();
                    request_async_wallpaper_capture(
                        g,
                        hwnd as usize,
                        m.screen_w,
                        m.screen_h,
                        true,
                        true,
                        true,
                    );
                }
            } else if wparam == SPI_SETWORKAREA && should_auto_adapt_layout() {
                unsafe { PostMessageW(hwnd, WM_SYNC_OVERLAYS, SYNC_OVERLAYS_NOTIFY_CONSOLE, 0) };
            }
            0
        }
        WM_DISPLAYCHANGE | WM_DPICHANGED => {
            let _ = ensure_tray_icon_registered(hwnd, false);
            if should_auto_adapt_layout() {
                unsafe { PostMessageW(hwnd, WM_SYNC_OVERLAYS, SYNC_OVERLAYS_NOTIFY_CONSOLE, 0) };
            }
            0
        }
        WM_THEMECHANGED => {
            let _ = ensure_tray_icon_registered(hwnd, false);
            unsafe { PostMessageW(hwnd, WM_SYNC_OVERLAYS, 0, 0) };
            0
        }
        WM_WTSSESSION_CHANGE => {
            if wparam == WTS_SESSION_LOCK {
                desktop::set_session_locked(true);
                HOST_UI.with(|cell| {
                    if let Ok(st) = cell.try_borrow() {
                        if let Some(s) = st.smtc.as_ref() {
                            s.set_suspended(true);
                        }
                        if let Some(g) = st.glass.as_ref() {
                            g.trim_graphics_idle();
                            g.trim_dcomp_fg_caches_all();
                        }
                    }
                });
                unsafe {
                    SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
                }
            } else if wparam == WTS_SESSION_UNLOCK {
                desktop::set_session_locked(false);
                HOST_UI.with(|cell| {
                    if let Ok(st) = cell.try_borrow() {
                        if let Some(s) = st.smtc.as_ref() {
                            s.set_suspended(false);
                        }
                    }
                });
                unsafe { PostMessageW(hwnd, WM_SYNC_OVERLAYS, 0, 0) };
            }
            0
        }
        WM_POWERBROADCAST => {
            if wparam == PBT_APMSUSPEND {
                desktop::set_power_suspended(true);
                HOST_UI.with(|cell| {
                    if let Ok(st) = cell.try_borrow() {
                        if let Some(s) = st.smtc.as_ref() {
                            s.set_suspended(true);
                        }
                        if let Some(g) = st.glass.as_ref() {
                            g.trim_graphics_idle();
                            g.trim_dcomp_fg_caches_all();
                        }
                    }
                });
                unsafe {
                    SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
                }
            } else if wparam == PBT_APMRESUMEAUTOMATIC || wparam == PBT_APMRESUMESUSPEND {
                desktop::set_power_suspended(false);
                HOST_UI.with(|cell| {
                    if let Ok(st) = cell.try_borrow() {
                        if let Some(s) = st.smtc.as_ref() {
                            s.set_suspended(false);
                        }
                    }
                });
                unsafe { PostMessageW(hwnd, WM_SYNC_OVERLAYS, 0, 0) };
            }
            1
        }
        WM_REQUEST_EXIT | WM_CLOSE => {
            spatial_zones::set_edit_mode(false);
            desktop_layout::destroy_magnetic_seams();
            unsafe {
                let _ = UnregisterHotKey(hwnd, HOTKEY_BENTO_EDIT);
                let _ = UnregisterHotKey(hwnd, HOTKEY_BENTO_EDIT_ESC);
                let _ = UnregisterHotKey(hwnd, HOTKEY_PAGE_PREV);
                let _ = UnregisterHotKey(hwnd, HOTKEY_PAGE_NEXT);
                let _ = UnregisterHotKey(hwnd, HOTKEY_BOOKMARK_DRAWER);
            }
            // Gracefully shut down any open on-demand `.NET 8 --console-host` child window
            let _ = ipc::send_pipe_json(
                &ipc::get_console_child_pipe_name(),
                "{\"Command\":\"ExitAll\"}\n",
                120,
            );
            spatial_zones::DesktopPagerManager::destroy();
            spatial_zones::SpatialZoneManager::destroy();
            HOST_UI.with(|cell| {
                if let Ok(mut st) = cell.try_borrow_mut() {
                    st.tuner.destroy();
                }
            });
            let shutdown_action = HOST_UI.with(|cell| {
                cell.try_borrow_mut()
                    .ok()
                    .map(|mut st| st.icon_reversibility.on_shutdown())
                    .unwrap_or(spatial_zones::NativeIconAction::NoChange)
            });
            apply_native_icon_reversibility(shutdown_action);
            let _ = desktop::set_desktop_icons_visible(true);
            HOST_UI.with(|cell| {
                if let Ok(st) = cell.try_borrow() {
                    if let Some(wd) = st.watchdog.as_ref() {
                        wd.publish_desktop_icons_hidden(false);
                    }
                }
            });
            radial_menu::RadialMenuManager::destroy();
            screenshot_translate::ScreenshotTranslateManager::destroy();
            control_center::ControlCenterManager::destroy();
            launchpad::LaunchpadManager::destroy();
            quick_search::QuickSearchManager::destroy();
            clipboard::ClipboardManager::destroy();
            bookmarks::BookmarkDrawerManager::destroy();
            custom_widget::CustomWidgetManager::destroy();
            widgets::WidgetsManager::destroy();
            organizer::OrganizerManager::destroy();
            island::DynamicIslandManager::destroy();
            dock::DockBarManager::destroy();
            topbar_capsule::TopCapsuleWindow::destroy();
            topbar_capsule::set_native_system_icons_hidden(false);
            let drained = HOST_UI.with(|cell| {
                if let Ok(mut st) = cell.try_borrow_mut() {
                    Some((
                        st.taskbar.take(),
                        st.watcher.take(),
                        st.wallpaper.take(),
                        st.zones.take(),
                        st.smtc.take(),
                        st.glass.take(),
                    ))
                } else {
                    None
                }
            });
            if let Some((tb_opt, watcher, wallpaper, zones, smtc, glass)) = drained {
                if let Some(mut tb) = tb_opt {
                    tb.stop_and_restore();
                }
                drop(watcher);
                drop(wallpaper);
                drop(zones);
                drop(smtc);
                if let Some(g) = glass.as_ref() {
                    g.release_and_trim();
                }
                drop(glass);
            }
            unsafe { DestroyWindow(hwnd) };
            0
        }
        WM_DESTROY => {
            spatial_zones::set_edit_mode(false);
            desktop_layout::destroy_magnetic_seams();
            spatial_zones::DesktopPagerManager::destroy();
            spatial_zones::SpatialZoneManager::destroy();
            bookmarks::BookmarkDrawerManager::destroy();
            HOST_UI.with(|cell| {
                if let Ok(mut st) = cell.try_borrow_mut() {
                    st.tuner.destroy();
                }
            });
            let shutdown_action = HOST_UI.with(|cell| {
                cell.try_borrow_mut()
                    .ok()
                    .map(|mut st| st.icon_reversibility.on_shutdown())
                    .unwrap_or(spatial_zones::NativeIconAction::NoChange)
            });
            apply_native_icon_reversibility(shutdown_action);
            desktop::unregister_session_notifications(hwnd);
            unsafe {
                KillTimer(hwnd, TIMER_IDLE_GFX_TRIM);
                KillTimer(hwnd, TIMER_QUICK_HIDE_IDLE);
                KillTimer(hwnd, TIMER_LIVE_WALLPAPER_GLASS);
                KillTimer(hwnd, TIMER_GLASS_REPAINT_DEFER);
                KillTimer(hwnd, TIMER_GLASS_REPAINT_STAGE);
                KillTimer(hwnd, TIMER_TRAY_ENSURE);
                UnregisterHotKey(hwnd, HOTKEY_QUICK_SEARCH);
                UnregisterHotKey(hwnd, HOTKEY_CLIPBOARD);
                UnregisterHotKey(hwnd, HOTKEY_SCREENSHOT_TRANSLATE);
                UnregisterHotKey(hwnd, HOTKEY_RADIAL_MENU);
                UnregisterHotKey(hwnd, HOTKEY_DOCK_SUMMON);
                UnregisterHotKey(hwnd, HOTKEY_BENTO_EDIT);
                UnregisterHotKey(hwnd, HOTKEY_BENTO_EDIT_ESC);
                UnregisterHotKey(hwnd, HOTKEY_PAGE_PREV);
                UnregisterHotKey(hwnd, HOTKEY_PAGE_NEXT);
                UnregisterHotKey(hwnd, HOTKEY_BOOKMARK_DRAWER);
            }
            let rid = RAWINPUTDEVICE {
                usUsagePage: 0x01,
                usUsage: 0x02,
                dwFlags: RIDEV_REMOVE,
                hwndTarget: null_mut(),
            };
            unsafe {
                RegisterRawInputDevices(&rid, 1, core::mem::size_of::<RAWINPUTDEVICE>() as u32);
                PostQuitMessage(0);
            }
            0
        }
        other => {
            let tb_created = TASKBAR_CREATED_MSG.load(Ordering::Relaxed);
            if tb_created != 0 && other == tb_created {
                let _ = ensure_tray_icon_registered(hwnd, true);
                schedule_tray_ensure_timer(hwnd);
                unsafe {
                    PostMessageW(hwnd, WM_SYNC_OVERLAYS, 0, 0);
                }
                return 0;
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
    }
}

