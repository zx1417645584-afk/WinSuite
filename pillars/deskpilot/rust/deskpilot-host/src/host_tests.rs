//! Unit tests for deskpilot-host resident orchestration & IPC.

use super::*;

#[test]
fn parses_console_ipc_json_payloads() {
    let msg = ipc::parse_ipc_message(r#"{"Command":"OpenTab","TabIndex":7,"Action":"show","Value":"12.5"}"#);
    assert_eq!(msg.command, "OpenTab");
    assert_eq!(msg.tab_index, 7);
    assert_eq!(msg.action, "show");
    assert_eq!(msg.value, "12.5");
    let exit_args = HostLaunchArgs::parse(["deskpilot-host.exe".into(), "--exit".into()]);
    assert!(exit_args.exit_running);
}

#[test]
fn sanitizes_pipe_username_matching_csharp() {
    assert_eq!(ipc::sanitize_pipe_user("Admin User!"), "Admin_User_");
    assert_eq!(ipc::sanitize_pipe_user("  "), "User");
}

#[test]
fn self_test_passes_ipc_and_memory_gate() {
    assert_eq!(run_self_test(), 0);
    let (ws, priv_b) = desktop::query_self_memory_bytes();
    // After live hardware D3D11+DirectComposition+D2D+DWrite init inside debug test harness,
    // WDDM driver commit adds ~35-55 MB; verify bounded footprint with zero runaway leak.
    assert!(ws > 0 && ws < 85 * 1024 * 1024);
    assert!(priv_b > 0 && priv_b < 96 * 1024 * 1024);
}

#[test]
fn parses_deskpilot_config_and_computes_exact_zone_rect() {
    let sample = r##"{
        "ShowDesktopZoneFrames": true,
        "ZoneFrameStyle": "aurora",
        "TopSystemBar": { "Enabled": true, "HideNativeSystemIcons": true, "Skin": "crystal" },
        "Zones": [
            { "Id": "work", "Name": "效率工作", "AccentHex": "#38BDF8", "StartCol": 0, "StartRow": 0, "Cols": 3, "Rows": 4 },
            { "Id": "media", "Name": "影音娱乐", "AccentHex": "#A855F7", "StartCol": 14, "StartRow": 1, "Cols": 3, "Rows": 3 }
        ]
    }"##;
    let cfg = config::parse_host_config_json(sample);
    assert!(cfg.show_zone_frames);
    assert_eq!(cfg.zone_frame_style, "aurora");
    assert!(cfg.top_system_bar_enabled);
    assert_eq!(cfg.top_system_bar_skin, "crystal");
    assert_eq!(cfg.zones.len(), 2);
    assert_eq!(cfg.zones[0].name, "效率工作");
    assert_eq!(cfg.zones[1].start_col, 14);

    let metrics = config::DesktopGridMetrics {
        screen_w: 1920,
        screen_h: 1080,
        work_left: 0,
        work_top: 42,
        work_w: 1920,
        work_h: 1038,
        dpi_scale_x: 1.0,
        dpi_scale_y: 1.0,
        cell_w: 76,
        cell_h: 100,
        grid_origin_x: 21,
        grid_origin_y: 42,
        icon_bounds_offset_x: 0,
        icon_bounds_offset_y: 0,
        icon_bounds_w: 72,
        icon_bounds_h: 88,
        listview_screen_origin_x: 0,
        listview_screen_origin_y: 0,
        top_external_bar_bottom: 42,
    };
    let r0 = config::compute_single_zone_pixel_rect(&cfg.zones[0], &metrics);
    assert!(r0.header_at_bottom); // Row 0 sits right under work_top so header flips cleanly to bottom!
    assert!(r0.frame_top >= metrics.work_top);
    assert!(r0.frame_width >= 200 && r0.frame_height >= 350);

    let r1 = config::compute_single_zone_pixel_rect(&cfg.zones[1], &metrics);
    assert!(!r1.header_at_bottom);
    assert!(r1.frame_left > 1000);
}

#[test]
fn top_capsule_avoids_winrust_topbar_and_routes_commands() {
    let metrics = config::DesktopGridMetrics {
        screen_w: 1920,
        screen_h: 1080,
        work_left: 0,
        work_top: 42,
        work_w: 1920,
        work_h: 1038,
        dpi_scale_x: 1.0,
        dpi_scale_y: 1.0,
        cell_w: 76,
        cell_h: 100,
        grid_origin_x: 21,
        grid_origin_y: 42,
        icon_bounds_offset_x: 0,
        icon_bounds_offset_y: 0,
        icon_bounds_w: 72,
        icon_bounds_h: 88,
        listview_screen_origin_x: 0,
        listview_screen_origin_y: 0,
        top_external_bar_bottom: 42,
    };
    let (x, y, w, h) = topbar_capsule::compute_capsule_rect(&metrics);
    assert_eq!(y, 56); // 42px topbar + 14px TopMarginPx matching Models.cs
    assert!(x > 700 && w >= 200 && h >= 44);
    assert_eq!(topbar_capsule::hit_test_capsule_item(10, 340), Some(0));
    assert_eq!(topbar_capsule::hit_test_capsule_item(330, 340), Some(4));

    // Verify real zone item_count counting from SysListView32 coordinates
    let z0 = config::ZoneConfig {
        id: "work".into(),
        name: "效率工作".into(),
        accent_hex: "#38BDF8".into(),
        start_col: 0,
        start_row: 0,
        cols: 3,
        rows: 4,
        auto_size: true,
        custom_position: false,
        keywords: Vec::new(),
        extensions: Vec::new(),
        ..Default::default()
    };
    let icons = vec![
        smtc::DesktopIconPos { index: 0, x: 21, y: 42, label: "A".into() },
        smtc::DesktopIconPos { index: 1, x: 21 + 76, y: 42 + 100, label: "B".into() },
        smtc::DesktopIconPos { index: 2, x: 21 + 10 * 76, y: 42, label: "Outside".into() },
    ];
    assert_eq!(config::count_icons_in_zone(&z0, &metrics, &icons), 2);

    let (k1, p1) = topbar_capsule::resolve_capsule_command("recycle", Some(r"C:\Program Files\rust-explorer\rust-explorer.exe"));
    assert_eq!(k1, "winrust");
    assert!(p1.ends_with("|--bin"));
    let (k2, p2) = topbar_capsule::resolve_capsule_command("recycle", None);
    assert_eq!(k2, "explorer");
    assert_eq!(p2, "shell:RecycleBinFolder");
}

#[test]
fn parses_dock_and_autowatch_config() {
    let sample = r##"{
        "TaskbarBeauty": { "Enabled": true, "AutoHideTaskbar": true },
        "Dock": {
            "Enabled": true,
            "Style": "glass_pill",
            "HoverEffect": "magnify",
            "IconSize": 50,
            "IconSpacing": 12,
            "HoverScale": 1.55,
            "HoverRadius": 2.5,
            "HoverLiftPx": 14,
            "AnimationSpeed": 0.28,
            "ActivateRunningWindow": true,
            "ShowRunningIndicator": true,
            "Items": [
                { "Id": "a1", "Label": "此电脑", "Kind": "sys", "Target": "thispc", "Arguments": "" },
                { "Id": "sep1", "Label": "", "Kind": "separator", "Target": "", "Arguments": "" },
                { "Id": "a2", "Label": "微信", "Kind": "app", "Target": "C:\\Program Files\\Tencent\\Weixin\\Weixin.exe", "Arguments": "" }
            ]
        },
        "AutoWatch": {
            "Enabled": true,
            "AutoPositionNewIcons": true,
            "AutoFolderLooseFiles": true,
            "CooldownSeconds": 25
        }
    }"##;
    let cfg = config::parse_host_config_json(sample);
    assert!(cfg.taskbar_auto_hide);
    assert!(cfg.dock.enabled);
    assert_eq!(cfg.dock.icon_size, 50);
    assert_eq!(cfg.dock.icon_spacing, 12);
    assert!((cfg.dock.hover_scale - 1.55).abs() < 0.001);
    assert_eq!(cfg.dock.items.len(), 3);
    assert_eq!(cfg.dock.items[0].id, "a1");
    assert_eq!(cfg.dock.items[1].kind, "separator");
    assert_eq!(cfg.dock.items[2].label, "微信");
    assert!(cfg.auto_watch.enabled);
    assert_eq!(cfg.auto_watch.cooldown_seconds, 25);
}

#[test]
fn dock_wave_physics_magnifies_smoothly_and_yields_to_taskbar() {
    let mut dcfg = config::DockBarConfig::default();
    dcfg.enabled = true;
    dcfg.icon_size = 48;
    dcfg.icon_spacing = 10;
    dcfg.hover_scale = 1.5;
    dcfg.hover_radius = 2.5;
    dcfg.hover_lift_px = 14;
    dcfg.items = vec![
        config::DockItemConfig { id: "1".into(), label: "A".into(), kind: "sys".into(), target: "thispc".into(), arguments: String::new() },
        config::DockItemConfig { id: "2".into(), label: "B".into(), kind: "sys".into(), target: "recycle".into(), arguments: String::new() },
        config::DockItemConfig { id: "3".into(), label: "C".into(), kind: "sys".into(), target: "settings".into(), arguments: String::new() },
    ];
    let mut eng = dock::DockWaveEngine::from_config(dcfg);
    let rest_span = eng.live_total_span;
    let center_x = eng.slots[1].rest_center;

    for _ in 0..30 {
        eng.step_wave_physics(1.0 / 60.0, true, center_x);
    }
    assert!(eng.slots[1].current_scale > 1.40);
    assert!(eng.slots[1].current_lift > 10.0);
    assert!(eng.live_total_span > rest_span + 15.0);
    assert_eq!(eng.hit_test_slot(eng.slots[1].live_center), Some(1));

    let mut settled = false;
    for _ in 0..120 {
        let (moving, _) = eng.step_wave_physics(1.0 / 60.0, false, 0.0);
        if !moving {
            settled = true;
            break;
        }
    }
    assert!(settled);
    assert!((eng.slots[1].current_scale - 1.0).abs() < 0.005);

    // Taskbar auto-hide yield check
    assert!(dock::should_pause_hover_for_bottom_taskbar(
        false, 10, true, 960, 1079, 0, 1920, 1080, 1040, 1080, true
    ));
    assert!(!dock::should_pause_hover_for_bottom_taskbar(
        false, 24, true, 960, 1079, 0, 1920, 1080, 1040, 1080, true
    ));
}

#[test]
fn app_linker_classifies_tray_apps_and_hidden_main_windows() {
    assert_eq!(
        app_linker::classify_app_policy("Weixin.exe"),
        app_linker::AppInstancePolicy::SingleInstanceTrayReuse
    );
    assert_eq!(
        app_linker::classify_app_policy("QQ"),
        app_linker::AppInstancePolicy::SingleInstanceTrayReuse
    );
    assert_eq!(
        app_linker::classify_app_policy("Code.exe"),
        app_linker::AppInstancePolicy::MultiWindowReuse
    );
    assert!(app_linker::matches_target_exe("Weixin", "wechat"));
    assert!(app_linker::matches_target_exe("steamwebhelper", "steam"));
    assert!(!app_linker::matches_target_exe("notepad", "chrome"));

    // WeChat 4.0 tray-hidden main window vs IME/ToolWindow rejection
    assert!(app_linker::is_likely_hidden_main_window(
        "Qt51514QWindowIcon",
        "微信",
        1030,
        732,
        0x00CF_0000,
        0x0004_0000
    ));
    assert!(!app_linker::is_likely_hidden_main_window(
        "MSCTFIME UI",
        "Default IME",
        1030,
        732,
        0x00CF_0000,
        0
    ));
    assert!(!app_linker::is_likely_hidden_main_window(
        "Chrome_WidgetWin_1",
        "MiniPopup",
        180,
        120,
        0x00CF_0000,
        0x0000_0080
    ));
}

#[test]
fn launcher_quotes_command_line_and_finds_shell_parent() {
    assert_eq!(
        launcher::build_command_line(r"C:\Program Files\App\app.exe", Some("--flag 1")),
        "\"C:\\Program Files\\App\\app.exe\" --flag 1"
    );
    assert_eq!(
        launcher::build_command_line(r"C:\Windows\notepad.exe", None),
        "\"C:\\Windows\\notepad.exe\""
    );
    let shell_pid = launcher::try_find_shell_parent_pid();
    assert_ne!(shell_pid, std::process::id());
}

#[test]
fn watcher_state_machine_enforces_cooldown_anti_tug_and_live_stop() {
    assert!(watcher::should_ignore_path(r"C:\Users\Admin\Desktop\desktop.ini"));
    assert!(watcher::should_ignore_path(r"C:\Users\Admin\Desktop\file.crdownload"));
    assert!(watcher::should_ignore_path(r"C:\Users\Admin\Desktop\~$report.docx"));
    assert!(!watcher::should_ignore_path(r"C:\Users\Admin\Desktop\notes.pdf"));
    assert!(watcher::is_loose_candidate_path(r"C:\Users\Admin\Desktop\notes.pdf"));
    assert!(!watcher::is_loose_candidate_path(r"C:\Users\Admin\Desktop\Steam.lnk"));

    let mut sm = watcher::WatcherStateMachine::new(10, true, r"C:\Users\Admin\Desktop");
    let t0 = Instant::now();
    // Anti-Tug-of-War: recently archived file dragged back enters 30-min DND
    sm.mark_recently_archived("report.pdf", t0);
    assert!(!sm.on_fs_event(r"C:\Users\Admin\Desktop\report.pdf", true, 1024, t0 + Duration::from_secs(5)));
    assert!(sm.pending.is_empty());

    // User-restored path also enters 30-min DND cleanly
    sm.mark_user_restored(r"C:\Users\Admin\Desktop\restored.txt", t0);
    assert!(!sm.on_fs_event(r"C:\Users\Admin\Desktop\restored.txt", true, 512, t0 + Duration::from_secs(5)));

    // Normal loose file gets sliding cooldown and exponential retry backoff
    assert!(sm.on_fs_event(r"C:\Users\Admin\Desktop\slides.pptx", true, 2048, t0));
    assert_eq!(sm.pending.len(), 1);
    let due = sm.take_due_items(t0 + Duration::from_secs(11));
    assert_eq!(due.len(), 1);
    assert!(sm.schedule_retry(due[0].clone(), t0 + Duration::from_secs(11)));
    assert_eq!(sm.pending.len(), 1);

    // Live overlapped ReadDirectoryChangesW start + instant 0ms clean stop on temp dir
    let tmp = std::env::temp_dir().join(format!("deskpilot_watch_test_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&tmp);
    let aw_cfg = config::AutoWatchConfig {
        enabled: true,
        auto_position_new_icons: true,
        auto_folder_loose_files: true,
        cooldown_seconds: 3,
    };
    let handle = watcher::AutoWatcherHandle::start_for_dirs(vec![tmp.clone()], &aw_cfg, |_| {});
    assert!(handle.is_some());
    let stop_t = Instant::now();
    handle.unwrap().stop();
    assert!(stop_t.elapsed() < Duration::from_secs(2));
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn parses_island_clipboard_quicksearch_and_hotkeys() {
    let sample = r##"{
        "DynamicIsland": { "Enabled": true, "Expanded": false, "Skin": "aurora", "TopMarginPx": 12, "HorizontalOffsetPx": 8 },
        "ClipboardHistory": { "Enabled": true, "Hotkey": "Alt+V", "MaxItems": 80, "FilterSensitive": true, "PersistHistory": true, "PasteBackAutomatically": true },
        "QuickSearch": { "Enabled": true, "Hotkey": "Alt+D", "UseEverythingIpc": true, "FallbackLocalSearch": true, "MaxResults": 40 }
    }"##;
    let cfg = config::parse_host_config_json(sample);
    assert!(cfg.dynamic_island.enabled);
    assert_eq!(cfg.dynamic_island.skin, "aurora");
    assert_eq!(cfg.dynamic_island.top_margin_px, 12);
    assert!(cfg.clipboard_history.enabled);
    assert_eq!(cfg.clipboard_history.hotkey, "Alt+V");
    assert_eq!(cfg.clipboard_history.max_items, 80);
    assert!(cfg.quick_search.enabled);
    assert_eq!(cfg.quick_search.hotkey, "Alt+D");
    assert_eq!(cfg.quick_search.max_results, 40);

    let (m1, vk1) = parse_hotkey_spec("Alt+D").unwrap();
    assert_eq!(m1, MOD_NOREPEAT | MOD_ALT);
    assert_eq!(vk1, b'D' as u32);
    let (m2, vk2) = parse_hotkey_spec("Ctrl+Shift+Space").unwrap();
    assert_eq!(m2, MOD_NOREPEAT | MOD_CONTROL | MOD_SHIFT);
    assert_eq!(vk2, 0x20);
    let (_, vkf2) = parse_hotkey_spec("F2").unwrap();
    assert_eq!(vkf2, 0x71);
}

#[test]
fn dynamic_island_geometry_avoids_topbar_and_hittests_actions() {
    let metrics = config::DesktopGridMetrics {
        screen_w: 1920,
        screen_h: 1080,
        work_left: 0,
        work_top: 42,
        work_w: 1920,
        work_h: 1038,
        dpi_scale_x: 1.0,
        dpi_scale_y: 1.0,
        cell_w: 76,
        cell_h: 100,
        grid_origin_x: 21,
        grid_origin_y: 42,
        icon_bounds_offset_x: 0,
        icon_bounds_offset_y: 0,
        icon_bounds_w: 72,
        icon_bounds_h: 88,
        listview_screen_origin_x: 0,
        listview_screen_origin_y: 0,
        top_external_bar_bottom: 42,
    };
    let cfg = config::DynamicIslandConfig {
        enabled: true,
        expanded: false,
        shelf_enabled: true,
        skin: "liquid".into(),
        top_margin_px: 10,
        horizontal_offset_px: 0,
    };
    let (x, y, w, h) = island::compute_island_rect(island::IslandMode::Collapsed, &cfg, &metrics);
    assert_eq!(y, 52); // 42px WinRust topbar + 10px margin
    assert_eq!((w, h), (328, 38));
    assert!(x > 700);

    let (_, _, ew, eh) = island::compute_island_rect(island::IslandMode::Expanded, &cfg, &metrics);
    assert_eq!((ew, eh), (1044, 196));
    assert_eq!(island::hit_test_expanded_action(200, 20, ew, eh), "collapse");
    assert_eq!(island::hit_test_expanded_action(50, 140, ew, eh), "prev");

    let cols = island::compute_expanded_column_rects(ew as f32, eh as f32, 1.0);
    assert_eq!(
        island::hit_test_expanded_point(cols.col_x[0] + 6.0, cols.pad_y + 6.0, ew as f32, eh as f32, 1.0, 2),
        island::ExpandedHitTarget::OpenConsole
    );
    assert_eq!(
        island::hit_test_expanded_point(cols.col_x[0] + cols.col_w[0] - 18.0, cols.pad_y + 6.0, ew as f32, eh as f32, 1.0, 2),
        island::ExpandedHitTarget::Collapse
    );
    assert_eq!(
        island::hit_test_expanded_point(cols.col_x[2] + cols.col_w[2] - 18.0, cols.pad_y + 6.0, ew as f32, eh as f32, 1.0, 2),
        island::ExpandedHitTarget::CalendarNextMonth
    );
    assert_eq!(
        island::hit_test_expanded_point(cols.col_x[3] + 20.0, cols.pad_y + 30.0, ew as f32, eh as f32, 1.0, 2),
        island::ExpandedHitTarget::TodoToggle(0)
    );
    assert_eq!(
        island::hit_test_expanded_point(cols.col_x[3] + 30.0, eh as f32 - 20.0, ew as f32, eh as f32, 1.0, 2),
        island::ExpandedHitTarget::TodoInput
    );
    assert_eq!(island::hit_test_alert_point(400.0, 424.0, 1.0), "close");
    assert_eq!(island::hit_test_alert_point(120.0, 424.0, 1.0), "activate");

    // Verify notification monitor profile matching & unread count extraction
    let wx = island::match_app_profile("wechat", "微信 (12)", 0x1234, 999).unwrap();
    assert_eq!(wx.app_key, "wechat");
    assert!(wx.title.contains("(12)"));
    assert!(island::match_app_profile("notepad", "Untitled", 0x1234, 888).is_none());

    // Verify 1901-2100 Chinese Lunar calendar parity + wttr.in parser + lossless Todo/Island config persistence
    let lunar_2026 = providers::compute_lunar_info(2026, 12, 26);
    assert_eq!(lunar_2026.month_day_text, "冬月十八");
    let lunar_2025_cny = providers::compute_lunar_info(2025, 1, 29);
    assert_eq!(lunar_2025_cny.month_day_text, "正月初一");
    let lunar_leap6 = providers::compute_lunar_info(2025, 7, 25);
    assert_eq!(lunar_leap6.month_day_text, "闰六月初一");

    let wttr_sample = r#"{"current_condition":[{"temp_C":"19","lang_zh":[{"value":"晴"}]}],"nearest_area":[{"areaName":[{"value":"Shanghai"}]}],"weather":[{"maxtempC":"22","mintempC":"14"}]}"#;
    let w_parsed = providers::parse_wttr_json(wttr_sample, "").unwrap();
    assert_eq!(w_parsed.temp_c, "19°");
    assert_eq!(w_parsed.desc, "晴");

    let base_cfg = r#"{"DynamicIsland":{"Enabled":true,"Expanded":false},"Widgets":{"WeatherCity":"Beijing","TodoItems":[]}}"#;
    let exp_cfg = config::update_dynamic_island_flag_in_config_json(base_cfg, "Expanded", true).unwrap();
    let todos = vec![config::TodoItemConfig {
        id: "t1".into(),
        title: "完成纯Rust灵动岛".into(),
        time_hint: "19:10".into(),
        done: false,
    }];
    let todo_cfg = config::update_todo_items_in_config_json(&exp_cfg, &todos).unwrap();
    let reparsed = config::parse_host_config_json(&todo_cfg);
    assert!(reparsed.dynamic_island.expanded);
    assert_eq!(reparsed.widgets.weather_city, "Beijing");
    assert_eq!(reparsed.widgets.todo_items.len(), 1);
    assert_eq!(reparsed.widgets.todo_items[0].title, "完成纯Rust灵动岛");
}

#[test]
fn clipboard_filters_secrets_and_roundtrips_dpapi_encryption() {
    assert!(clipboard::is_sensitive_text("sk-proj-1234567890abcdefghijklmnop"));
    assert!(clipboard::is_sensitive_text("ghp_1234567890abcdefghij123456"));
    assert!(clipboard::is_sensitive_text("-----BEGIN RSA PRIVATE KEY-----\nMIIE..."));
    assert!(clipboard::is_sensitive_text("Bearer eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.abcdefghijk"));
    assert!(clipboard::is_sensitive_text("api_key = supersecret123"));
    assert!(!clipboard::is_sensitive_text("DeskPilot Rust M2c 普通文本内容"));

    let tmp_file = std::env::temp_dir().join(format!("deskpilot_cb_test_{}.dpapi", std::process::id()));
    let cfg = config::ClipboardHistoryConfig {
        enabled: true,
        hotkey: "Alt+V".into(),
        max_items: 20,
        filter_sensitive: true,
        persist_history: true,
        paste_back_automatically: true,
        material_style: "liquid".into(),
    };
    let mut store = clipboard::ClipboardStore::new(&cfg, Some(tmp_file.clone()));
    assert!(!store.push_text("password=MySecretPassword99"));
    assert!(store.push_text("Hello DeskPilot M2c"));
    assert!(store.push_text("第二条剪贴板记录\n换行内容"));
    assert_eq!(store.entries.len(), 2);

    // Verify on-disk file is DPAPI ciphertext (ZERO plaintext leakage!)
    let raw_disk = std::fs::read(&tmp_file).expect("encrypted file exists");
    let raw_lossy = String::from_utf8_lossy(&raw_disk);
    assert!(!raw_lossy.contains("Hello DeskPilot M2c"));

    // Reload via DPAPI decrypt and verify exact fidelity
    let reloaded = clipboard::ClipboardStore::new(&cfg, Some(tmp_file.clone()));
    assert_eq!(reloaded.entries.len(), 2);
    assert_eq!(reloaded.entries[0].text, "第二条剪贴板记录\n换行内容");
    assert_eq!(reloaded.entries[1].text, "Hello DeskPilot M2c");
    let _ = std::fs::remove_file(&tmp_file);
}

#[test]
fn quick_search_everything_binary_protocol_roundtrips() {
    let qbuf = quick_search::build_everything_query_w(0x1234, 0x4450_5153, "notes.md", 0, 0, 25);
    assert_eq!(u32::from_le_bytes(qbuf[0..4].try_into().unwrap()), 0x1234);
    assert_eq!(u32::from_le_bytes(qbuf[4..8].try_into().unwrap()), 0x4450_5153);
    assert_eq!(u32::from_le_bytes(qbuf[16..20].try_into().unwrap()), 25);

    // Construct synthetic EVERYTHING_IPC_LISTW with 2 items (1 folder, 1 file)
    let mut raw = vec![0u8; 28 + 2 * 12];
    raw[8..12].copy_from_slice(&2u32.to_le_bytes()); // totitems
    raw[20..24].copy_from_slice(&2u32.to_le_bytes()); // numitems

    let append_u16 = |buf: &mut Vec<u8>, s: &str| -> u32 {
        let off = buf.len() as u32;
        for u in s.encode_utf16().chain(Some(0)) {
            buf.extend_from_slice(&u.to_le_bytes());
        }
        off
    };
    let n0 = append_u16(&mut raw, "Projects");
    let p0 = append_u16(&mut raw, r"D:\Work");
    let n1 = append_u16(&mut raw, "notes.md");
    let p1 = append_u16(&mut raw, r"D:\Work\Projects");

    raw[28..32].copy_from_slice(&quick_search::EVERYTHING_IPC_FOLDER.to_le_bytes());
    raw[32..36].copy_from_slice(&n0.to_le_bytes());
    raw[36..40].copy_from_slice(&p0.to_le_bytes());

    raw[40..44].copy_from_slice(&0u32.to_le_bytes());
    raw[44..48].copy_from_slice(&n1.to_le_bytes());
    raw[48..52].copy_from_slice(&p1.to_le_bytes());

    let (total, items) = quick_search::parse_everything_list_w(&raw, 10);
    assert_eq!(total, 2);
    assert_eq!(items.len(), 2);
    assert!(items[0].is_folder);
    assert_eq!(items[0].full_path, r"D:\Work\Projects");
    assert!(!items[1].is_folder);
    assert_eq!(items[1].full_path, r"D:\Work\Projects\notes.md");
}

#[test]
fn parses_m3_launch_flags() {
    let a = HostLaunchArgs::parse([
        "deskpilot-host.exe".into(),
        "--open-console".into(),
        "--open-tab".into(),
        "7".into(),
    ]);
    assert!(!a.self_test);
    assert!(!a.start_tray);
    assert!(a.open_console);
    assert_eq!(a.open_tab, 7);

    let b = HostLaunchArgs::parse(["deskpilot-host.exe".into(), "--tray".into()]);
    assert!(b.start_tray);
    assert!(!b.open_console);
}

#[test]
fn pure_rust_glass_requires_zero_cpp_dll_and_groups_launchers() {
    let g = glass::NativeGlassLib::try_load().expect("static deskpilot-glass always loads");
    assert!(g.is_pure_rust_static());
    assert_eq!(g.version(), glass::EXPECTED_GLASS_ABI);
    assert!(!g.is_live_wgc_enabled()); // Default OFF to guard <=18 MB budget

    // Verify launcher-to-main-app process tree & install directory grouping
    let mut pmap = std::collections::HashMap::new();
    pmap.insert(2002u32, 1001u32); // Game.exe spawned by Launcher.exe (1001)
    assert!(app_linker::matches_app_group(
        "MyGame-Win64-Shipping",
        r"D:\Games\MyGame\Binaries\Win64\MyGame-Win64-Shipping.exe",
        2002,
        "MyGameLauncher",
        app_linker::normalize_install_group_dir(r"D:\Games\MyGame\MyGameLauncher.exe").as_deref(),
        &[1001],
        &pmap
    ));
    assert!(!app_linker::matches_app_group(
        "notepad",
        r"C:\Windows\System32\notepad.exe",
        3003,
        "MyGameLauncher",
        app_linker::normalize_install_group_dir(r"D:\Games\MyGame\MyGameLauncher.exe").as_deref(),
        &[1001],
        &pmap
    ));
}

#[test]
fn dock_divider_drag_and_undo_pin_6s_window_work() {
    assert_eq!(dock::compute_divider_drag_icon_size(48, 900, 880), 58);
    assert_eq!(dock::compute_divider_drag_icon_size(48, 900, 960), 32); // clamped min
    assert_eq!(dock::compute_divider_drag_icon_size(48, 900, 700), 76); // clamped max

    let mut undo = dock::UndoPinBuffer::default();
    let t0 = Instant::now();
    let item = config::DockItemConfig {
        id: "x".into(),
        label: "Code".into(),
        kind: "app".into(),
        target: r"C:\Code\Code.exe".into(),
        arguments: String::new(),
    };
    undo.record_removed(2, item.clone(), t0);
    assert!(undo.can_undo(t0 + Duration::from_secs(5)));
    assert!(!undo.can_undo(t0 + Duration::from_secs(7)));
    let restored = undo.take_if_valid(t0 + Duration::from_secs(3)).unwrap();
    assert_eq!(restored.index, 2);
    assert_eq!(restored.item.label, "Code");
    assert!(undo.take_if_valid(t0 + Duration::from_secs(3)).is_none());

    let dock_items = vec![
        config::DockItemConfig {
            id: "s1".into(),
            label: "此电脑".into(),
            kind: "sys".into(),
            target: "thispc".into(),
            arguments: String::new(),
        },
        config::DockItemConfig {
            id: "sep1".into(),
            label: "|".into(),
            kind: "separator".into(),
            target: String::new(),
            arguments: String::new(),
        },
        config::DockItemConfig {
            id: "gone".into(),
            label: "Uninstalled".into(),
            kind: "app".into(),
            target: r"Z:\NonExistent_PC\Users\Alice\Desktop\GoneApp.lnk".into(),
            arguments: String::new(),
        },
        config::DockItemConfig {
            id: "sep2".into(),
            label: "|".into(),
            kind: "separator".into(),
            target: String::new(),
            arguments: String::new(),
        },
        config::DockItemConfig {
            id: "keep".into(),
            label: "Notepad".into(),
            kind: "app".into(),
            target: r"C:\Windows\System32\notepad.exe".into(),
            arguments: String::new(),
        },
    ];
    let filtered = dock::filter_available_dock_items(&dock_items);
    assert_eq!(filtered.len(), 3);
    assert_eq!(filtered[0].id, "s1");
    assert_eq!(filtered[1].id, "sep1");
    assert_eq!(filtered[2].id, "keep");
}

#[test]
fn top_capsule_extracts_all_five_non_empty_system_sprites() {
    let mut bad = Vec::new();
    for id in [
        "thispc", "user", "recycle", "control", "network",
        "power", "start", "taskmgr", "taskview", "deskpilot",
        "launchpad", "control_center",
    ] {
        let sp = icons::extract_sys_target_sprite(id);
        let opaque = sp.pbgra.chunks_exact(4).filter(|c| c[3] > 20).count();
        let lum_sum: u64 = sp
            .pbgra
            .chunks_exact(4)
            .filter(|c| c[3] > 20)
            .map(|c| c[0] as u64 + c[1] as u64 + c[2] as u64)
            .sum();
        eprintln!("[sys sprite] {id}: {}x{}, opaque={opaque}, lum_sum={lum_sum}", sp.w, sp.h);
        if sp.w < 16 || sp.h < 16 || opaque < 40 {
            bad.push(format!("{id}({}x{}, opaque={opaque})", sp.w, sp.h));
        }
    }
    assert!(bad.is_empty(), "empty/small sys sprites: {bad:?}");
}

#[test]
fn watchdog_args_parse_and_shm_roundtrip_work() {
    let args = vec![
        "deskpilot-host.exe".into(),
        "--watchdog".into(),
        "4242".into(),
        "--shm".into(),
        "Local\\TestShm".into(),
        "--event".into(),
        "Local\\TestEv".into(),
        "--marker".into(),
        r"C:\tmp\m.txt".into(),
    ];
    let parsed = watchdog::parse_watchdog_args(&args).unwrap();
    assert_eq!(parsed.parent_pid, 4242);
    assert_eq!(parsed.shm_name, "Local\\TestShm");
    assert_eq!(parsed.event_name, "Local\\TestEv");
    assert_eq!(parsed.marker_file.as_deref(), Some(r"C:\tmp\m.txt"));

    // Verify SHM publish + graceful shutdown client lifecycle without touching OS taskbar
    let pid = std::process::id();
    let shm = format!("Local\\DeskPilot_TestWD_Shm_{}", pid);
    let ev = format!("Local\\DeskPilot_TestWD_Ev_{}", pid);
    let wd = watchdog::WatchdogGuardClient::start_with_names(pid, &shm, &ev, None)
        .expect("watchdog client created");
    wd.publish_os_state(false, true, false, &[]);
    wd.mark_graceful_exit();
    drop(wd);
}

#[test]
fn tier2_config_narrowing_and_lossless_json_writers_work() {
    let mut cfg = config::HostConfig::default();
    cfg.dock.enabled = true;
    cfg.show_zone_frames = true;
    cfg.zone_frame_style = "liquid".into();
    // Tier 1/2/3 surfaces all run 100% natively in pure-Rust host without delegating to WPF
    assert!(!cfg.requires_flagship_wpf_host());

    cfg.dynamic_island.enabled = true;
    cfg.desktop_organizer_enabled = true;
    cfg.any_desktop_widget_enabled = true;
    assert!(!cfg.requires_flagship_wpf_host());

    // Lossless zone grid update & launchpad pinned path append
    let raw = r##"{
  "TopSystemBar": {
"Enabled": true,
"LayerMode": "smart",
"ShowReflection": true,
"ReflectionOpacity": 0.65,
"ShowTooltip": true,
"TooltipFontSize": 13,
"BackdropRadius": 18
  },
  "TaskbarBeauty": {
"Enabled": true,
"CenterIcons": true,
"SmoothAnimation": true,
"AnimationSpeed": 0.42,
"HorizontalOffsetPx": 12,
"RevealOnFullscreenEdge": true,
"SkipEdgeRevealInGames": true,
"EdgeRevealDelayMs": 160
  },
  "Dock": {
"Enabled": true,
"ShowLaunchpadButton": false,
"ShowControlCenterButton": true,
"TooltipFontSize": 14
  },
  "Launchpad": { "PinnedPaths": ["C:\\Apps\\Foo.exe"] },
  "Zones": [
{ "Id": "work", "Name": "效率工作", "StartCol": 0, "StartRow": 0, "Cols": 3, "Rows": 4 }
  ]
}"##;
    let parsed = config::parse_host_config_json(raw);
    assert_eq!(parsed.top_system_bar.layer_mode, "smart");
    assert!(parsed.top_system_bar.show_reflection);
    assert!((parsed.top_system_bar.reflection_opacity - 0.65).abs() < 0.001);
    assert_eq!(parsed.top_system_bar.tooltip_font_size, 13);
    assert_eq!(parsed.top_system_bar.backdrop_radius, 18);
    assert!(parsed.taskbar_beauty.center_icons);
    assert_eq!(parsed.taskbar_beauty.horizontal_offset_px, 12);
    assert_eq!(parsed.taskbar_beauty.edge_reveal_delay_ms, 160);
    assert!(!parsed.dock.show_launchpad_button);
    assert!(parsed.dock.show_control_center_button);
    assert_eq!(parsed.dock.tooltip_font_size, 14);
    assert_eq!(parsed.launchpad.pinned_paths, vec![r"C:\Apps\Foo.exe".to_string()]);

    let updated_zone = config::update_zone_grid_in_config_json(raw, "work", 5, 2).unwrap();
    let reparsed_z = config::parse_host_config_json(&updated_zone);
    assert_eq!(reparsed_z.zones[0].start_col, 5);
    assert_eq!(reparsed_z.zones[0].start_row, 2);

    let updated_lp =
        config::add_launchpad_pinned_path_in_config_json(&updated_zone, r"C:\Apps\Bar.lnk")
            .unwrap();
    let reparsed_lp = config::parse_host_config_json(&updated_lp);
    assert_eq!(reparsed_lp.launchpad.pinned_paths.len(), 2);
    assert_eq!(reparsed_lp.launchpad.pinned_paths[1], r"C:\Apps\Bar.lnk");
}

#[test]
fn dock_builtin_buttons_and_tooltips_resolve_cleanly() {
    let base = vec![config::DockItemConfig {
        id: "1".into(),
        label: "".into(),
        kind: "sys".into(),
        target: "thispc".into(),
        arguments: String::new(),
    }];
    let with_both = dock::apply_dock_builtin_buttons(base.clone(), true, true);
    assert_eq!(with_both.len(), 3);
    assert_eq!(with_both[0].target, "launchpad");
    assert_eq!(with_both[2].target, "control_center");
    assert_eq!(dock::resolve_dock_item_tooltip(&with_both[0]), "启动台");
    assert_eq!(dock::resolve_dock_item_tooltip(&with_both[2]), "控制中心");

    let only_cc = dock::apply_dock_builtin_buttons(with_both, false, true);
    assert_eq!(only_cc.len(), 2);
    assert_eq!(only_cc[0].target, "thispc");
    assert_eq!(only_cc[1].target, "control_center");
}

#[test]
fn desktop_organizer_config_geometry_and_hittest_work() {
    let raw = r##"{
  "Organizer": {
"Enabled": true,
"Expanded": false,
"ActiveTab": "desktop",
"ActiveZoneId": "all",
"PosX": 1400,
"PosY": 60,
"ExpandedWidth": 360,
"ExpandedHeight": 480
  },
  "ManualZoneOverrides": {
"C:\\Users\\Demo\\Desktop\\MyTool.lnk": "tools"
  }
}"##;
    let parsed = config::parse_host_config_json(raw);
    assert!(parsed.organizer.enabled);
    assert!(!parsed.organizer.expanded);
    assert_eq!(parsed.organizer.active_tab, "desktop");
    assert_eq!(parsed.organizer.expanded_width, 360.0);
    assert_eq!(parsed.organizer.expanded_height, 480.0);
    assert_eq!(
        parsed
            .manual_zone_overrides
            .get(r"c:\users\demo\desktop\mytool.lnk")
            .map(String::as_str),
        Some("tools")
    );

    let updated = config::update_organizer_state_in_config_json(
        raw,
        None,
        Some(true),
        Some("files"),
        Some("work"),
        Some(1200.0),
        Some(88.0),
        Some(420.0),
        Some(540.0),
    )
    .unwrap();
    let reparsed = config::parse_host_config_json(&updated);
    assert!(reparsed.organizer.expanded);
    assert_eq!(reparsed.organizer.active_tab, "files");
    assert_eq!(reparsed.organizer.active_zone_id, "work");
    assert_eq!(reparsed.organizer.pos_x, 1200.0);
    assert_eq!(reparsed.organizer.expanded_width, 420.0);
    assert_eq!(reparsed.organizer.expanded_height, 540.0);

    let metrics = config::DesktopGridMetrics {
        screen_w: 1920,
        screen_h: 1080,
        work_left: 0,
        work_top: 42,
        work_w: 1920,
        work_h: 1038,
        dpi_scale_x: 1.0,
        dpi_scale_y: 1.0,
        cell_w: 76,
        cell_h: 100,
        grid_origin_x: 21,
        grid_origin_y: 42,
        icon_bounds_offset_x: 0,
        icon_bounds_offset_y: 0,
        icon_bounds_w: 72,
        icon_bounds_h: 88,
        listview_screen_origin_x: 0,
        listview_screen_origin_y: 0,
        top_external_bar_bottom: 42,
    };
    let (cx, cy, cw, ch) = organizer::compute_organizer_rect(&parsed.organizer, &metrics);
    assert_eq!((cw, ch), (236, 46));
    assert!(cx > 1200 && cy >= 46);
    let (_, _, ew, eh) = organizer::compute_organizer_rect(&reparsed.organizer, &metrics);
    assert_eq!((ew, eh), (420, 540));

    assert_eq!(organizer::short_zone_pill_name("效率办公 & 文档"), "效率办公");
    assert_eq!(organizer::hit_test_header(20.0, 20.0, 1.0), organizer::OrgHeaderHit::Toggle);
    assert_eq!(organizer::hit_test_header(64.0, 20.0, 1.0), organizer::OrgHeaderHit::DesktopTab);
    assert_eq!(organizer::hit_test_header(124.0, 20.0, 1.0), organizer::OrgHeaderHit::FilesTab);
    assert_eq!(organizer::hit_test_header(200.0, 20.0, 1.0), organizer::OrgHeaderHit::DragBar);
    assert_eq!(
        organizer::hit_test_resize_edge(418.0, 538.0, 420.0, 540.0, 1.0, true),
        organizer::ResizeEdge::BottomRight
    );
    assert_eq!(
        organizer::hit_test_resize_edge(2.0, 250.0, 420.0, 540.0, 1.0, true),
        organizer::ResizeEdge::Left
    );
}

#[test]
fn tier3_widgets_metadata_snap_countdown_and_config_roundtrip_work() {
    use widgets::base::{
        PomodoroPhase, WidgetKind, compute_default_widget_position, snap_widget_coord,
    };
    use widgets::core_widgets::{days_from_civil, parse_ymd, phase_total_seconds};

    assert_eq!(WidgetKind::ALL.len(), 12);
    let cfg = config::DesktopWidgetsConfig::default();
    for kind in WidgetKind::ALL {
        assert!(!kind.is_enabled(&cfg));
        let (lw, lh) = kind.logical_size(&cfg);
        assert!(lw >= 180.0 && lh >= 64.0, "unexpected logical size for {:?}", kind);
        let (xk, yk) = kind.pos_keys();
        assert!(xk.ends_with('X') && yk.ends_with('Y'));
        assert!(kind.enabled_key().ends_with("Enabled"));
    }

    assert_eq!(snap_widget_coord(29, 0, 1920, 12), 24);
    assert_eq!(snap_widget_coord(31, 0, 1920, 12), 36);
    assert_eq!(parse_ymd("2027-01-01"), Some((2027, 1, 1)));
    assert_eq!(days_from_civil(2027, 1, 1) - days_from_civil(2026, 12, 26), 6);
    assert_eq!(phase_total_seconds(&cfg, PomodoroPhase::Focus), 1500);
    assert_eq!(phase_total_seconds(&cfg, PomodoroPhase::ShortBreak), 300);
    assert_eq!(phase_total_seconds(&cfg, PomodoroPhase::LongBreak), 900);

    let metrics = config::DesktopGridMetrics {
        screen_w: 1920,
        screen_h: 1080,
        work_left: 0,
        work_top: 42,
        work_w: 1920,
        work_h: 1038,
        dpi_scale_x: 1.0,
        dpi_scale_y: 1.0,
        cell_w: 76,
        cell_h: 100,
        grid_origin_x: 21,
        grid_origin_y: 42,
        icon_bounds_offset_x: 0,
        icon_bounds_offset_y: 0,
        icon_bounds_w: 72,
        icon_bounds_h: 88,
        listview_screen_origin_x: 0,
        listview_screen_origin_y: 0,
        top_external_bar_bottom: 42,
    };
    let (dx, dy) = compute_default_widget_position(0, 256, 128, &metrics);
    assert!(dx >= 0 && dx + 256 <= 1920 && dy >= 42 && dy + 128 <= 1080);

    let raw = r#"{"Widgets":{"ClockEnabled":true,"ClockX":100,"ClockY":120,"ClockStyle":"card"}}"#;
    let p1 = config::update_widget_position_in_config_json(raw, "ClockX", "ClockY", 480.0, 240.0).unwrap();
    let p2 = config::update_widget_string_in_config_json(&p1, "ClockStyle", "analog").unwrap();
    let p3 = config::update_widget_bool_in_config_json(&p2, "ClockEnabled", false).unwrap();
    let parsed = config::parse_host_config_json(&p3);
    assert!(!parsed.widgets.clock_enabled);
    assert_eq!(parsed.widgets.clock_x, 480.0);
    assert_eq!(parsed.widgets.clock_y, 240.0);
    assert_eq!(parsed.widgets.clock_style, "analog");
}

#[test]
fn tier3_custom_widget_manifest_template_and_qjs_runtime_work() {
    let manifest_json = r#"{
        "id": "demo-counter",
        "name": "Demo Counter",
        "width": 260,
        "height": 140,
        "refreshSeconds": 10,
        "layout": { "type": "text", "text": "Count: {{count}}" }
    }"#;
    let m = custom_widget::parse_manifest_json(manifest_json).expect("manifest parsed");
    assert_eq!(m.id, "demo-counter");
    assert_eq!(m.width, 260.0);
    assert_eq!(m.height, 140.0);

    let state = custom_widget::parse_json_val(r#"{"count":42,"nested":{"tag":"ok"}}"#).unwrap();
    assert_eq!(custom_widget::resolve_template("Count: {{count}} ({{nested.tag}})", &state), "Count: 42 (ok)");

    let mut rt = custom_widget::QjsWidgetRuntime::create().expect("QuickJS runtime initialized");
    let meta = custom_widget::CustomWidgetUserMeta::default();
    let ctx = custom_widget::build_context_json(&m, &meta);
    let raw_out = rt
        .invoke_render("function render(ctx) { return { count: 7, name: ctx.widgetName }; }", &ctx)
        .expect("QuickJS invoke_render succeeded");
    let parsed_out = custom_widget::parse_json_val(&raw_out).expect("render json parsed");
    assert_eq!(custom_widget::resolve_template("{{count}}", &parsed_out), "7");
}

#[test]
fn dock_reflection_style_and_wallpaper_guard_resolver_work() {
    let mut dc = config::DockBarConfig::default();
    dc.style = "reflection".into();
    dc.show_reflection = true;
    assert!(!dock::dock_style_uses_pill(&dc.style));
    assert!(dock::dock_style_shows_reflection(&dc));
    let eng_ref = dock::DockWaveEngine::from_config(dc.clone());
    dc.style = "liquid".into();
    dc.show_reflection = true;
    assert!(dock::dock_style_uses_pill(&dc.style));
    assert!(!dock::dock_style_shows_reflection(&dc));
    let eng_liq = dock::DockWaveEngine::from_config(dc);
    assert!(eng_ref.win_h > eng_liq.win_h, "reflection mode must reserve height for reflections");

    // Verify saved wallpaper arg resolver on a temp scene project + assets dir
    let tmp = std::env::temp_dir().join(format!("dp_wp_guard_test_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let assets = tmp.join("DeskPilotRuntime").join("Renderer").join("assets");
    let proj_dir = tmp.join("wp_scene_1");
    std::fs::create_dir_all(assets.join("shaders")).unwrap();
    std::fs::create_dir_all(assets.join("materials")).unwrap();
    std::fs::create_dir_all(&proj_dir).unwrap();
    let proj_json = proj_dir.join("project.json");
    std::fs::write(&proj_json, r#"{"type":"scene","file":"scene.json"}"#).unwrap();

    let p_esc = proj_json.to_string_lossy().replace('\\', "\\\\");
    let renderer_cfg = format!(
        r#"{{"Administrator":{{"general":{{"user":{{"fps":60,"audioinputvolume":25,"pausevram":false,"playbackfullscreen":"pause"}},"wallpaperconfig":{{"selectedwallpapers":{{"Monitor0":{{"file":"{}"}}}}}}}}}}}}"#,
        p_esc
    );
    let args = wallpaper_guard::resolve_saved_wallpaper_launch_args(
        &tmp,
        r#"{"NativeWallpaper":{"Enabled":false,"SuppressWeAutoRestore":false}}"#,
        Some(&renderer_cfg),
        4321,
    )
    .expect("resolved scene wallpaper launch args");
    assert!(args.contains(&"--scene".to_string()));
    assert!(args.contains(&"--assets".to_string()));
    assert!(args.contains(&"4321".to_string()));
    assert!(args.contains(&"60".to_string()));

    // Suppressed auto-restore must yield None
    let suppressed = wallpaper_guard::resolve_saved_wallpaper_launch_args(
        &tmp,
        r#"{"NativeWallpaper":{"Enabled":false,"SuppressWeAutoRestore":true}}"#,
        Some(&renderer_cfg),
        4321,
    );
    assert!(suppressed.is_none());
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn refcell_take_before_drop_prevents_reentrant_borrow_panic() {
    use std::cell::RefCell;

    thread_local! {
        static REENTRANT_SLOT: RefCell<Option<DropProbe>> = const { RefCell::new(None) };
    }
    struct DropProbe {
        reentered_ok: Arc<AtomicBool>,
    }
    impl Drop for DropProbe {
        fn drop(&mut self) {
            // Simulates DestroyWindow synchronously re-entering wnd_proc on the same thread.
            REENTRANT_SLOT.with(|cell| {
                if let Ok(guard) = cell.try_borrow_mut() {
                    assert!(guard.is_none());
                    self.reentered_ok.store(true, Ordering::Release);
                }
            });
        }
    }

    let flag = Arc::new(AtomicBool::new(false));
    REENTRANT_SLOT.with(|cell| {
        *cell.borrow_mut() = Some(DropProbe {
            reentered_ok: Arc::clone(&flag),
        });
    });
    let old = REENTRANT_SLOT.with(|cell| {
        cell.try_borrow_mut().ok().and_then(|mut g| g.take())
    });
    drop(old);
    assert!(
        flag.load(Ordering::Acquire),
        "taking value out of RefCell before drop must allow safe re-entrant try_borrow_mut"
    );
}

#[test]
fn widget_sync_signature_skips_unrelated_widget_changes() {
    let mut wcfg = config::DesktopWidgetsConfig::default();
    let metrics = config::probe_desktop_metrics();
    let rect = (100, 120, 260, 140);

    let sig_clock_1 = widgets::compute_widget_sync_sig(
        widgets::base::WidgetKind::Clock,
        &wcfg,
        &metrics,
        rect,
        true,
    );
    // Toggling Calendar or changing Weather city must NOT invalidate Clock's sync signature
    wcfg.calendar_enabled = !wcfg.calendar_enabled;
    wcfg.weather_city = "Shanghai".into();
    let sig_clock_2 = widgets::compute_widget_sync_sig(
        widgets::base::WidgetKind::Clock,
        &wcfg,
        &metrics,
        rect,
        true,
    );
    assert_eq!(
        sig_clock_1, sig_clock_2,
        "unrelated widget changes must keep Clock signature identical"
    );

    // Changing Clock style or material MUST invalidate Clock's sync signature
    wcfg.material_style = "matte".into();
    let sig_clock_3 = widgets::compute_widget_sync_sig(
        widgets::base::WidgetKind::Clock,
        &wcfg,
        &metrics,
        rect,
        true,
    );
    assert_ne!(
        sig_clock_1, sig_clock_3,
        "material_style change must invalidate Clock signature"
    );
}

#[test]
fn telemetry_sample_is_nonblocking_with_async_pdh() {
    providers::release_perf_resources();
    let t0 = Instant::now();
    let _snap = providers::sample_telemetry_now();
    let dt = t0.elapsed();
    assert!(
        dt.as_millis() < 250,
        "cold telemetry sample must not block UI thread on PDH init, took {}ms",
        dt.as_millis()
    );
    providers::release_perf_resources();
}

#[test]
fn quick_hide_with_active_spatial_zones_never_restores_native_icons() {
    use spatial_zones::{NativeIconAction, NativeIconReversibilityState};

    let mut state = NativeIconReversibilityState::default();

    // Spatial zones active even if native icons were already hidden before sync
    assert!(state.effective_quick_hide_visible(true, true, false));
    assert!(!state.effective_quick_hide_visible(true, false, false));
    assert!(state.effective_quick_hide_visible(true, true, true));

    // Double-click QuickHide hide & show while spatial_active == true must NEVER emit
    // RestoreNativeIcons and must toggle overlays even when hide_zone_frames_too == false.
    let (act_hide, eff_hide) = state.reconcile_on_quick_hide(true, false, false, false);
    assert_eq!(act_hide, NativeIconAction::NoChange);
    assert!(eff_hide);

    let (act_show, eff_show) = state.reconcile_on_quick_hide(true, true, false, false);
    assert_eq!(act_show, NativeIconAction::NoChange);
    assert!(eff_show);

    // If Explorer or another tool exposed native SysListView32 icons while 3D zones are active,
    // QuickHide must immediately force HideNativeIcons (never RestoreNativeIcons) and record ownership.
    let (act_force_hide, eff_force) = state.reconcile_on_quick_hide(true, true, true, true);
    assert_eq!(act_force_hide, NativeIconAction::HideNativeIcons);
    assert!(eff_force);
    assert!(state.spatial_zones_hid_native_icons);

    // Disabling spatial zones or shutting down still 100% restores native icons.
    let mut shutdown_clone = state;
    assert_eq!(
        shutdown_clone.on_shutdown(),
        NativeIconAction::RestoreNativeIcons
    );
    assert!(!shutdown_clone.spatial_zones_hid_native_icons);

    assert_eq!(
        state.reconcile_on_sync(false, true, false),
        NativeIconAction::RestoreNativeIcons
    );
    assert!(!state.spatial_zones_hid_native_icons);

    // Classic 2D mode (spatial_active == false, not owned by spatial zones) toggles native icons normally.
    assert!(state.effective_quick_hide_visible(false, false, true));
    assert!(!state.effective_quick_hide_visible(false, true, false));
    assert_eq!(
        state.reconcile_on_quick_hide(false, false, false, true),
        (NativeIconAction::HideNativeIcons, false)
    );
    assert_eq!(
        state.reconcile_on_quick_hide(false, true, true, false),
        (NativeIconAction::RestoreNativeIcons, true)
    );
}
