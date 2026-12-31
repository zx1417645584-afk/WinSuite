//! Unit tests for Dual-Wing 4-Column Bento Grid, Golden Auto-Arranger, Pinned Tiles,
//! inverse-homography hit-testing, and crash-proof native icon reversibility.

use std::collections::HashMap;

use deskpilot_glass::{build_dcomp_wing_fold_matrix, compute_spatial_pose, project_point_2d};

use crate::config::{DesktopGridMetrics, HostConfig, PinnedSingleTileConfig, ZoneConfig};

use super::bento_grid::compute_card_body_bounds;
use super::scan::{ScanEntryInput, partition_items_for_zones_and_tiles};
use super::types::{BentoCardSource, WM_HOST_SYNC_OVERLAYS};
use super::*;

fn test_metrics(dpi: f32) -> DesktopGridMetrics {
    DesktopGridMetrics {
        screen_w: (1920.0 * dpi).round() as i32,
        screen_h: (1080.0 * dpi).round() as i32,
        work_left: 0,
        work_top: 0,
        work_w: (1920.0 * dpi).round() as i32,
        work_h: (1032.0 * dpi).round() as i32, // 1080 - 48px Windows taskbar
        dpi_scale_x: dpi,
        dpi_scale_y: dpi,
        cell_w: (84.0 * dpi).round() as i32,
        cell_h: (100.0 * dpi).round() as i32,
        grid_origin_x: (16.0 * dpi).round() as i32,
        grid_origin_y: (16.0 * dpi).round() as i32,
        icon_bounds_offset_x: (-14.0 * dpi).round() as i32,
        icon_bounds_offset_y: (3.0 * dpi).round() as i32,
        icon_bounds_w: (80.0 * dpi).round() as i32,
        icon_bounds_h: (90.0 * dpi).round() as i32,
        listview_screen_origin_x: 0,
        listview_screen_origin_y: 0,
        top_external_bar_bottom: 0,
    }
}

fn make_zone(id: &str, start_col: i32, start_row: i32, cols: i32, rows: i32) -> ZoneConfig {
    ZoneConfig {
        id: id.to_string(),
        name: id.to_string(),
        accent_hex: "#38BDF8".to_string(),
        start_col,
        start_row,
        cols,
        rows,
        auto_size: false,
        custom_position: false,
        keywords: Vec::new(),
        extensions: Vec::new(),
        ..Default::default()
    }
}

fn specs_overlap(a: &BentoBoxSpec, b: &BentoBoxSpec) -> bool {
    if a.wing != b.wing {
        return false;
    }
    a.col < b.col + b.cols
        && a.col + a.cols > b.col
        && a.row < b.row + b.rows
        && a.row + a.rows > b.row
}

#[test]
fn compact_wing_width_caps_wide_banner_zones() {
    let metrics = test_metrics(1.25);
    let mut cfg = HostConfig::default();
    cfg.dock.enabled = false;
    let mut wide_left = make_zone("wide_left", 0, 0, 8, 4);
    wide_left.bento_wing = "left".to_string();
    let mut narrow_left = make_zone("narrow_left", 0, 5, 2, 3);
    narrow_left.bento_wing = "left".to_string();
    let mut wide_right = make_zone("wide_right", 14, 0, 10, 5);
    wide_right.bento_wing = "right".to_string();
    cfg.zones = vec![wide_left, narrow_left, wide_right];

    let layouts = compute_compact_zone_layouts(&cfg.zones, &cfg, &metrics);
    assert_eq!(layouts.len(), 3);

    let max_allowed_w = (306.0 * metrics.dpi_scale_x).round() as i32;
    let min_allowed_w = (264.0 * metrics.dpi_scale_x).round() as i32;
    let outer_margin = (18.0 * metrics.dpi_scale_x).round() as i32;
    let gap_y = (10.0 * metrics.dpi_scale_y).round() as i32;

    for &(_, lay) in &layouts {
        assert!(
            (3..=5).contains(&lay.compact_cols),
            "compact_cols must be 3..=5, got {}",
            lay.compact_cols
        );
        assert!(
            lay.logical_w >= min_allowed_w && lay.logical_w <= max_allowed_w,
            "logical_w {} must be in {}..={}",
            lay.logical_w,
            min_allowed_w,
            max_allowed_w
        );
    }

    let (grid, _) = compute_bento_layout_with_obstacles(&cfg.zones, &[], None, &cfg, &metrics, &[]);
    let left_a = layouts[0].1;
    let left_b = layouts[1].1;
    assert_eq!(left_a.wing, ZoneWing::Left);
    assert_eq!(left_b.wing, ZoneWing::Left);
    assert_eq!(left_a.logical_x, grid.left_origin_x);
    assert_eq!(left_b.logical_x, grid.left_origin_x);
    assert!(left_a.logical_x >= metrics.work_left + outer_margin);
    assert!(
        left_b.logical_y >= left_a.logical_y + left_a.logical_h + gap_y,
        "vertically adjacent wing zones must keep >= {}px gap (a_bot={}, b_top={})",
        gap_y,
        left_a.logical_y + left_a.logical_h,
        left_b.logical_y
    );

    let right_a = layouts[2].1;
    assert_eq!(right_a.wing, ZoneWing::Right);
    assert_eq!(right_a.logical_x, grid.right_origin_x);
    assert!(right_a.logical_x + right_a.logical_w <= metrics.work_left + metrics.work_w - outer_margin);
}

#[test]
fn full_height_bottom_bound_reaches_taskbar_top_when_dock_disabled() {
    let metrics = test_metrics(1.0);
    let mut cfg = HostConfig::default();
    cfg.dock.enabled = false;
    cfg.zones = vec![
        make_zone("left_1", 0, 0, 4, 3),
        make_zone("left_2", 0, 3, 4, 3),
        make_zone("left_3", 0, 6, 4, 3),
        make_zone("left_4", 0, 9, 4, 3),
    ];

    assert_eq!(compute_dock_reserved_bottom_px(&cfg, &metrics), 0);
    let expected_bottom = metrics.work_top + metrics.work_h - 14;
    let (grid_no_dock, placed_no_dock) = compute_bento_layout(&cfg.zones, &[], None, &cfg, &metrics);
    assert_eq!(grid_no_dock.usable_bottom, expected_bottom);

    let max_bottom_no_dock = placed_no_dock
        .iter()
        .map(|p| p.layout.logical_y + p.layout.logical_h)
        .max()
        .unwrap_or(0);
    assert!(max_bottom_no_dock <= expected_bottom);

    // When horizontal Dock IS enabled, usable_bottom stays full-height (0 global bottom reservation)
    // because the centered Dock is handled as a local SystemReserved capsule obstacle instead.
    cfg.dock.enabled = true;
    cfg.dock.orientation = "horizontal".to_string();
    let reserved = compute_dock_reserved_bottom_px(&cfg, &metrics);
    assert_eq!(reserved, 0);
    let (grid_with_dock, placed_with_dock) =
        compute_bento_layout(&cfg.zones, &[], None, &cfg, &metrics);
    assert_eq!(grid_with_dock.usable_bottom, expected_bottom);
    assert_eq!(
        grid_no_dock.usable_bottom, grid_with_dock.usable_bottom,
        "enabling centered Dock must not clip bottom-left/right usable_bottom"
    );
    for p in &placed_with_dock {
        let bot = p.layout.logical_y + p.layout.logical_h;
        assert!(
            bot <= expected_bottom,
            "with Dock enabled, bottom {} must stay within usable_bottom {}",
            bot,
            expected_bottom
        );
    }
}

#[test]
fn inverse_homography_hits_exact_icon_cell_and_header_under_3d_wing_perspective() {
    let metrics = test_metrics(1.0);
    let mut cfg = HostConfig::default();
    cfg.dock.enabled = false;
    cfg.spatial_fold_enabled = true;
    cfg.spatial_fold_max_angle = 12.0;
    cfg.zones = vec![make_zone("apps", 0, 0, 4, 4)];

    let fold_cfg = cfg.spatial_fold_config();
    let (_, layout) = compute_compact_zone_layouts(&cfg.zones, &cfg, &metrics)[0];
    let (pad_x, pad_y) = compute_zone_fold_padding(
        layout.logical_x,
        layout.logical_y,
        layout.logical_w,
        layout.logical_h,
        &metrics,
        &fold_cfg,
    );
    let pose = compute_spatial_pose(
        layout.logical_x as f32 + layout.logical_w as f32 * 0.5,
        layout.logical_y as f32 + layout.logical_h as f32 * 0.5,
        metrics.work_left as f32,
        metrics.work_top as f32,
        metrics.work_w as f32,
        metrics.work_h as f32,
        &fold_cfg,
        0.0,
        1.0,
    );
    let mat = build_dcomp_wing_fold_matrix(
        (layout.logical_x - pad_x) as f32,
        (layout.logical_y - pad_y) as f32,
        metrics.work_left as f32,
        metrics.work_top as f32,
        metrics.work_w as f32,
        metrics.work_h as f32,
        pose.yaw_deg,
    )
    .expect("left-wing zone must produce active 3D perspective matrix");

    // 1. Project header center into 3D client space, then unproject and hit-test -> Header
    let hdr_surf_x = pad_x as f32 + layout.logical_w as f32 * 0.5;
    let hdr_surf_y = pad_y as f32 + layout.header_h as f32 * 0.5;
    let (hdr_cli_x, hdr_cli_y) = project_point_2d(&mat, hdr_surf_x, hdr_surf_y);
    let (hdr_card_x, hdr_card_y) =
        map_client_to_card_with_matrix(hdr_cli_x, hdr_cli_y, pad_x, pad_y, Some(&mat));
    assert_eq!(
        hit_test_card_point(hdr_card_x, hdr_card_y, &layout, 1.0, 1.0, 0.0, 10, false),
        Some(SpatialHitTarget::Header)
    );

    // 2. Project item index 5 (row 1, col 1 for 4 cols) into 3D client space -> Item(5)
    let target_idx = 5usize;
    let col = (target_idx % layout.compact_cols as usize) as f32;
    let row = (target_idx / layout.compact_cols as usize) as f32;
    let (pad_bx, body_top, _) = compute_card_body_bounds(&layout, 1.0, 1.0);
    let item_card_x = pad_bx + (col + 0.5) * layout.cell_w as f32;
    let item_card_y = body_top + (row + 0.5) * layout.cell_h as f32;
    let (it_cli_x, it_cli_y) =
        project_point_2d(&mat, pad_x as f32 + item_card_x, pad_y as f32 + item_card_y);
    let (unproj_x, unproj_y) =
        map_client_to_card_with_matrix(it_cli_x, it_cli_y, pad_x, pad_y, Some(&mat));
    assert!((unproj_x - item_card_x).abs() < 0.25);
    assert!((unproj_y - item_card_y).abs() < 0.25);
    assert_eq!(
        hit_test_card_point(unproj_x, unproj_y, &layout, 1.0, 1.0, 0.0, 10, false),
        Some(SpatialHitTarget::Item(target_idx))
    );
}

#[test]
fn reversible_native_icon_state_machine_handles_all_transitions_safely() {
    let mut st = NativeIconReversibilityState::default();

    assert_eq!(
        st.reconcile_on_sync(true, true, true),
        NativeIconAction::HideNativeIcons
    );
    assert!(st.spatial_zones_hid_native_icons);

    assert_eq!(
        st.reconcile_on_sync(true, true, false),
        NativeIconAction::NoChange
    );

    assert_eq!(
        st.reconcile_on_sync(true, true, true),
        NativeIconAction::HideNativeIcons
    );

    assert_eq!(
        st.reconcile_on_sync(true, false, false),
        NativeIconAction::NoChange
    );
    assert!(st.spatial_zones_hid_native_icons);

    assert_eq!(
        st.reconcile_on_sync(false, true, false),
        NativeIconAction::RestoreNativeIcons
    );
    assert!(!st.spatial_zones_hid_native_icons);

    assert_eq!(
        st.reconcile_on_sync(true, true, true),
        NativeIconAction::HideNativeIcons
    );
    assert_eq!(st.on_shutdown(), NativeIconAction::RestoreNativeIcons);
    assert!(!st.spatial_zones_hid_native_icons);
    assert_eq!(st.on_shutdown(), NativeIconAction::NoChange);

    assert_eq!(
        st.reconcile_on_sync(true, true, true),
        NativeIconAction::HideNativeIcons
    );
    assert_eq!(
        st.reconcile_on_sync(false, false, false),
        NativeIconAction::NoChange
    );
    assert!(!st.spatial_zones_hid_native_icons);

    assert_eq!(
        st.reconcile_on_sync(true, true, false),
        NativeIconAction::NoChange
    );
    assert!(!st.spatial_zones_hid_native_icons);
}

#[test]
fn legacy_center_band_zone_routes_to_balanced_left_or_right_wing_without_obstructing_center() {
    let metrics = test_metrics(1.0);
    let mut cfg = HostConfig::default();
    cfg.dock.enabled = false;
    cfg.zones = vec![
        make_zone("left_apps", 0, 0, 4, 4),
        make_zone("center_docs", 9, 0, 4, 4),
        make_zone("center_media", 10, 4, 4, 3),
    ];

    let layouts = compute_compact_zone_layouts(&cfg.zones, &cfg, &metrics);
    assert_eq!(layouts.len(), 3);

    let center_band_l = metrics.work_left + (metrics.work_w as f32 * 0.31) as i32;
    let center_band_r = metrics.work_left + (metrics.work_w as f32 * 0.69) as i32;

    assert_eq!(layouts[0].1.wing, ZoneWing::Left);
    assert_eq!(layouts[1].1.wing, ZoneWing::Right);
    assert!(matches!(layouts[2].1.wing, ZoneWing::Left | ZoneWing::Right));

    for &(_, lay) in &layouts {
        assert_ne!(lay.wing, ZoneWing::Center);
        let zone_r = lay.logical_x + lay.logical_w;
        let overlaps_center = lay.logical_x < center_band_r && zone_r > center_band_l;
        assert!(
            !overlaps_center,
            "zone {:?} intruded into center clearance band [{center_band_l}..{center_band_r}]",
            lay
        );
        assert!(lay.logical_y >= metrics.work_top + 18);
    }
}

#[test]
fn estimate_backdrop_luma_distinguishes_dark_and_bright_pbgra() {
    let w = 64i32;
    let h = 64i32;
    let n = (w * h) as usize;

    let mut dark = vec![0u8; n * 4];
    for px in dark.chunks_exact_mut(4) {
        px[0] = 24;
        px[1] = 17;
        px[2] = 14;
        px[3] = 220;
    }
    let luma_dark = crate::glass::estimate_backdrop_luma_norm(&dark, w, h);
    assert!(luma_dark < 0.2, "expected dark backdrop luma < 0.2, got {luma_dark}");

    let mut bright = vec![0u8; n * 4];
    for px in bright.chunks_exact_mut(4) {
        px[0] = 214;
        px[1] = 211;
        px[2] = 209;
        px[3] = 220;
    }
    let luma_bright = crate::glass::estimate_backdrop_luma_norm(&bright, w, h);
    assert!(
        luma_bright > 0.8,
        "expected bright backdrop luma > 0.8, got {luma_bright}"
    );

    let empty = vec![0u8; n * 4];
    assert!((crate::glass::estimate_backdrop_luma_norm(&empty, w, h) - 0.38).abs() < 1e-4);
}

#[test]
fn pinned_single_tiles_occupy_exact_bento_cells_and_never_overwritten_by_auto_zones() {
    let metrics = test_metrics(1.0);
    let mut cfg = HostConfig::default();
    cfg.dock.enabled = false;
    cfg.zones = vec![
        make_zone("apps", 0, 0, 4, 4),
        make_zone("docs", 16, 0, 4, 4),
        make_zone("tools", 0, 4, 4, 2),
    ];
    cfg.pinned_single_tiles = vec![
        PinnedSingleTileConfig {
            id: "t_left".to_string(),
            path: r"C:\Apps\VSCode.lnk".to_string(),
            wing: "left".to_string(),
            col: 0,
            row: 0,
            custom_label: "Code".to_string(),
            ..Default::default()
        },
        PinnedSingleTileConfig {
            id: "t_right".to_string(),
            path: r"C:\Apps\Terminal.lnk".to_string(),
            wing: "right".to_string(),
            col: 3,
            row: 1,
            custom_label: "Term".to_string(),
            ..Default::default()
        },
    ];

    let mut stats = HashMap::new();
    stats.insert("apps".to_string(), ZoneContentStats { item_count: 10, non_app_count: 0 });
    stats.insert("docs".to_string(), ZoneContentStats { item_count: 6, non_app_count: 5 });
    stats.insert("tools".to_string(), ZoneContentStats { item_count: 3, non_app_count: 0 });

    let (_, placed) =
        compute_bento_layout(&cfg.zones, &cfg.pinned_single_tiles, Some(&stats), &cfg, &metrics);
    assert_eq!(placed.len(), 5);

    let tile_left = placed
        .iter()
        .find(|p| p.source == BentoCardSource::SingleTile(0))
        .expect("tile 0 placed");
    assert_eq!(tile_left.spec.wing, ZoneWing::Left);
    assert_eq!((tile_left.spec.col, tile_left.spec.row), (0, 0));
    assert_eq!((tile_left.spec.cols, tile_left.spec.rows), (1, 1));
    assert_eq!(tile_left.layout.card_kind, BentoCardKind::SingleTile);
    assert_eq!(tile_left.layout.header_h, 0);

    let tile_right = placed
        .iter()
        .find(|p| p.source == BentoCardSource::SingleTile(1))
        .expect("tile 1 placed");
    assert_eq!(tile_right.spec.wing, ZoneWing::Right);
    assert_eq!((tile_right.spec.col, tile_right.spec.row), (3, 1));
    assert_eq!((tile_right.spec.cols, tile_right.spec.rows), (1, 1));

    // Zero cell collisions across ALL placed tiles and auto zones
    for i in 0..placed.len() {
        for j in (i + 1)..placed.len() {
            assert!(
                !specs_overlap(&placed[i].spec, &placed[j].spec),
                "collision between {:?} and {:?}",
                placed[i].spec,
                placed[j].spec
            );
        }
    }
}

#[test]
fn pinned_single_tile_extraction_precedes_auto_classification_and_keeps_manual_groups() {
    let mut cfg = HostConfig::default();
    let mut manual_z = make_zone("work_manual", 0, 0, 2, 2);
    manual_z.bento_group_kind = "manual_group".to_string();
    let mut apps_z = make_zone("apps", 0, 2, 4, 2);
    apps_z.keywords = vec!["code".to_string(), "chrome".to_string()];
    let mut docs_z = make_zone("docs", 16, 0, 4, 2);
    docs_z.extensions = vec![".pdf".to_string(), ".docx".to_string()];
    cfg.zones = vec![apps_z, docs_z, manual_z];

    cfg.pinned_single_tiles = vec![PinnedSingleTileConfig {
        id: "pin_code".to_string(),
        path: r"C:\Users\Me\Desktop\VS Code.lnk".to_string(),
        wing: "left".to_string(),
        col: 0,
        row: 0,
        custom_label: "VSCode".to_string(),
        ..Default::default()
    }];
    cfg.manual_zone_overrides.insert(
        r"c:\users\me\desktop\roadmap.pdf".to_string(),
        "work_manual".to_string(),
    );

    let entries = vec![
        ScanEntryInput {
            full_path: r"C:\Users\Me\Desktop\VS Code.lnk".to_string(),
            file_name: "VS Code.lnk".to_string(),
            display_label: "VS Code".to_string(),
            ext: ".lnk".to_string(),
            is_dir: false,
        },
        ScanEntryInput {
            full_path: r"C:\Users\Me\Desktop\Chrome.lnk".to_string(),
            file_name: "Chrome.lnk".to_string(),
            display_label: "Chrome".to_string(),
            ext: ".lnk".to_string(),
            is_dir: false,
        },
        ScanEntryInput {
            full_path: r"C:\Users\Me\Desktop\roadmap.pdf".to_string(),
            file_name: "roadmap.pdf".to_string(),
            display_label: "roadmap".to_string(),
            ext: ".pdf".to_string(),
            is_dir: false,
        },
    ];
    let active_ids = vec![
        "apps".to_string(),
        "docs".to_string(),
        "work_manual".to_string(),
    ];

    let res = partition_items_for_zones_and_tiles(&cfg, &active_ids, &entries, 48, false);
    let tile_item = res
        .by_tile
        .get("pin_code")
        .expect("pinned tile must be extracted into by_tile");
    assert_eq!(tile_item.label, "VSCode");

    // Pinned item MUST NEVER appear in any auto-classified zone bucket
    for (zid, list) in &res.by_zone {
        assert!(
            !list
                .iter()
                .any(|it| it.full_path.eq_ignore_ascii_case(r"C:\Users\Me\Desktop\VS Code.lnk")),
            "pinned tile leaked into zone '{zid}'"
        );
    }

    // ManualGroup keeps its manually overridden item cleanly
    let manual_items = res
        .by_zone
        .get("work_manual")
        .expect("ManualGroup zone must stay present");
    assert_eq!(manual_items.len(), 1);
    assert_eq!(manual_items[0].label, "roadmap");
}

#[test]
fn golden_smart_auto_arranger_picks_shapes_view_modes_and_balances_wings() {
    let metrics = test_metrics(1.0);
    let mut cfg = HostConfig::default();
    cfg.dock.enabled = false;
    // Place all zones in center band so Golden Smart Auto-Arranger balances Left vs Right
    cfg.zones = vec![
        make_zone("docs", 10, 0, 4, 2),
        make_zone("quick", 10, 2, 4, 2),
        make_zone("work", 10, 4, 4, 2),
        make_zone("games", 10, 6, 4, 2),
        make_zone("reports", 10, 8, 4, 2),
    ];

    let mut stats = HashMap::new();
    stats.insert("docs".to_string(), ZoneContentStats { item_count: 5, non_app_count: 4 });
    stats.insert("quick".to_string(), ZoneContentStats { item_count: 3, non_app_count: 0 });
    stats.insert("work".to_string(), ZoneContentStats { item_count: 7, non_app_count: 1 });
    stats.insert("games".to_string(), ZoneContentStats { item_count: 12, non_app_count: 0 });
    stats.insert("reports".to_string(), ZoneContentStats { item_count: 4, non_app_count: 3 });

    let (_, placed) = compute_bento_layout(&cfg.zones, &[], Some(&stats), &cfg, &metrics);
    assert_eq!(placed.len(), 5);

    let find = |idx: usize| {
        placed
            .iter()
            .find(|p| p.source == BentoCardSource::Zone(idx))
            .unwrap()
    };

    // docs -> 4×2 Grid (Auto always resolves multi-row cards to Grid unless explicitly List)
    assert_eq!((find(0).spec.cols, find(0).spec.rows), (4, 2));
    assert_eq!(find(0).spec.view_mode, BentoViewMode::Grid);
    // quick (3 items) -> 4×2 Grid (minimum 2 outer rows prevents 4×1 header+label clipping)
    assert_eq!((find(1).spec.cols, find(1).spec.rows), (4, 2));
    assert_eq!(find(1).spec.view_mode, BentoViewMode::Grid);
    // work (7 items) -> 4×2 Grid
    assert_eq!((find(2).spec.cols, find(2).spec.rows), (4, 2));
    assert_eq!(find(2).spec.view_mode, BentoViewMode::Grid);
    // games (12 items) -> 4×3 Grid
    assert_eq!((find(3).spec.cols, find(3).spec.rows), (4, 3));
    assert_eq!(find(3).spec.view_mode, BentoViewMode::Grid);
    // reports (4 items) -> 4×2 Grid (minimum 2 outer rows prevents 4×1 label truncation)
    assert_eq!((find(4).spec.cols, find(4).spec.rows), (4, 2));
    assert_eq!(find(4).spec.view_mode, BentoViewMode::Grid);

    let left_cells: i32 = placed
        .iter()
        .filter(|p| p.spec.wing == ZoneWing::Left)
        .map(|p| p.spec.cols * p.spec.rows)
        .sum();
    let right_cells: i32 = placed
        .iter()
        .filter(|p| p.spec.wing == ZoneWing::Right)
        .map(|p| p.spec.cols * p.spec.rows)
        .sum();
    assert!(left_cells > 0 && right_cells > 0, "both wings must be balanced");
    assert!(
        (left_cells - right_cells).abs() <= 12,
        "wing weight imbalance too large: left={left_cells}, right={right_cells}"
    );
}

#[test]
fn snap_bento_resize_shape_and_resolve_effective_view_mode_cover_all_bento_shapes() {
    assert_eq!(snap_bento_resize_shape(1.0, 1.0, true), (1, 1));
    assert_eq!(snap_bento_resize_shape(3.4, 2.8, true), (1, 1));
    assert_eq!(snap_bento_resize_shape(1.0, 1.0, false), (2, 1));
    assert_eq!(snap_bento_resize_shape(2.1, 1.9, false), (2, 2));
    assert_eq!(snap_bento_resize_shape(3.8, 1.1, false), (4, 1));
    assert_eq!(snap_bento_resize_shape(1.1, 3.9, false), (1, 4));
    assert_eq!(snap_bento_resize_shape(3.9, 2.1, false), (4, 2));
    assert_eq!(snap_bento_resize_shape(4.0, 3.2, false), (4, 3));
    assert_eq!(snap_bento_resize_shape(4.0, 4.0, false), (4, 4));
    assert_eq!(snap_bento_resize_shape(3.8, 3.9, false), (4, 4));
    assert_eq!(snap_bento_resize_shape(2.0, 3.0, false), (2, 3));
    assert_eq!(snap_bento_resize_shape(2.0, 4.1, false), (2, 4));

    assert_eq!(
        resolve_effective_view_mode(1, 1, BentoViewMode::Auto, BentoCardKind::SingleTile, true),
        BentoViewMode::Icons
    );
    assert_eq!(
        resolve_effective_view_mode(4, 1, BentoViewMode::Auto, BentoCardKind::AutoGroup, true),
        BentoViewMode::Icons
    );
    assert_eq!(
        resolve_effective_view_mode(1, 4, BentoViewMode::List, BentoCardKind::AutoGroup, true),
        BentoViewMode::Icons
    );
    assert_eq!(
        resolve_effective_view_mode(2, 2, BentoViewMode::Auto, BentoCardKind::AutoGroup, false),
        BentoViewMode::Grid
    );
    assert_eq!(
        resolve_effective_view_mode(4, 2, BentoViewMode::Auto, BentoCardKind::AutoGroup, true),
        BentoViewMode::Grid
    );
    assert_eq!(
        resolve_effective_view_mode(4, 2, BentoViewMode::List, BentoCardKind::AutoGroup, true),
        BentoViewMode::Grid
    );
    assert_eq!(
        resolve_effective_view_mode(4, 2, BentoViewMode::Auto, BentoCardKind::AutoGroup, false),
        BentoViewMode::Grid
    );
}

#[test]
fn screen_point_to_bento_cell_maps_full_desktop_to_free_global_cols_and_rejects_outside_bounds() {
    let metrics = test_metrics(1.0);
    let cfg = HostConfig::default();
    let grid = compute_bento_grid_metrics(&cfg, &metrics);

    assert_eq!(
        screen_point_to_bento_cell(
            grid.left_origin_x as f32 + 20.0,
            grid.usable_top as f32 + 20.0,
            &grid
        ),
        Some((ZoneWing::Free, 0, 0))
    );
    let step_x = (grid.cell_w + grid.gap_x) as f32;
    let step_y = (grid.cell_h + grid.gap_y) as f32;
    assert_eq!(
        screen_point_to_bento_cell(
            grid.right_origin_x as f32 + 3.0 * step_x + 15.0,
            grid.usable_top as f32 + 2.0 * step_y + 15.0,
            &grid
        ),
        Some((ZoneWing::Free, grid.total_cols - 1, 2))
    );
    // Center desktop lane maps directly to a Free center global column (never forced back to edges)
    let center_hit = screen_point_to_bento_cell(
        metrics.work_w as f32 * 0.5,
        grid.usable_top as f32 + 40.0,
        &grid,
    );
    let (center_wing, center_col, center_row) = center_hit.expect("center lane must map to Free cell");
    assert_eq!(center_wing, ZoneWing::Free);
    assert!((BENTO_WING_COLS..grid.total_cols - BENTO_WING_COLS).contains(&center_col));
    assert_eq!(center_row, 0);
    // Out-of-bounds vertical coordinates return None
    assert_eq!(screen_point_to_bento_cell(500.0, -40.0, &grid), None);
}

#[test]
fn hit_test_card_point_supports_single_tile_list_column_and_edit_mode_resize_handle() {
    let metrics = test_metrics(1.0);
    let cfg = HostConfig::default();
    let grid = compute_bento_grid_metrics(&cfg, &metrics);

    // 1. 1×1 SingleTile: hits Item(0) everywhere, NEVER ResizeHandle even in edit mode
    let tile_layout = CompactZoneLayout {
        logical_x: grid.left_origin_x,
        logical_y: grid.usable_top,
        logical_w: grid.cell_w,
        logical_h: grid.cell_h,
        header_h: 0,
        compact_cols: 1,
        cell_w: grid.cell_w,
        cell_h: grid.cell_h,
        wing: ZoneWing::Left,
        card_kind: BentoCardKind::SingleTile,
        bento_col: 0,
        bento_row: 0,
        bento_cols: 1,
        bento_rows: 1,
        view_mode: BentoViewMode::Icons,
    };
    assert_eq!(
        hit_test_card_point(34.0, 34.0, &tile_layout, 1.0, 1.0, 0.0, 1, false),
        Some(SpatialHitTarget::Item(0))
    );
    assert_eq!(
        hit_test_card_point(
            tile_layout.logical_w as f32 - 4.0,
            tile_layout.logical_h as f32 - 4.0,
            &tile_layout,
            1.0,
            1.0,
            0.0,
            1,
            true
        ),
        Some(SpatialHitTarget::Item(0))
    );

    // 2. 4×2 List card: 2 columns of 28px rows + ResizeHandle ONLY in edit mode
    let list_w = grid.wing_w;
    let list_h = 2 * grid.cell_h + grid.gap_y;
    let list_layout = CompactZoneLayout {
        logical_x: grid.left_origin_x,
        logical_y: grid.usable_top,
        logical_w: list_w,
        logical_h: list_h,
        header_h: 30,
        compact_cols: 2,
        cell_w: (list_w - 20) / 2,
        cell_h: 28,
        wing: ZoneWing::Left,
        card_kind: BentoCardKind::AutoGroup,
        bento_col: 0,
        bento_row: 0,
        bento_cols: 4,
        bento_rows: 2,
        view_mode: BentoViewMode::List,
    };
    let (pad_x, body_top, _) = compute_card_body_bounds(&list_layout, 1.0, 1.0);
    assert_eq!(
        hit_test_card_point(60.0, 12.0, &list_layout, 1.0, 1.0, 0.0, 6, false),
        Some(SpatialHitTarget::Header)
    );
    assert_eq!(
        hit_test_card_point(
            pad_x + list_layout.cell_w as f32 + 12.0,
            body_top + 10.0,
            &list_layout,
            1.0,
            1.0,
            0.0,
            6,
            false
        ),
        Some(SpatialHitTarget::Item(1))
    );
    assert_eq!(
        hit_test_card_point(
            pad_x + 12.0,
            body_top + 28.0 + 10.0,
            &list_layout,
            1.0,
            1.0,
            0.0,
            6,
            false
        ),
        Some(SpatialHitTarget::Item(2))
    );
    // Corner resize handle: strictly hittable ONLY in edit mode (edit_mode == true);
    // in normal mode (edit_mode == false), bottom-right clicks fall through cleanly to body/items!
    let rx = list_layout.logical_w as f32 - 6.0;
    let ry = list_layout.logical_h as f32 - 6.0;
    assert_eq!(
        hit_test_card_point(rx, ry, &list_layout, 1.0, 1.0, 0.0, 6, true),
        Some(SpatialHitTarget::ResizeEdge(ResizeEdge::SE))
    );
    let normal_corner_hit = hit_test_card_point(rx, ry, &list_layout, 1.0, 1.0, 0.0, 6, false);
    assert!(
        normal_corner_hit.and_then(SpatialHitTarget::resize_edge).is_none(),
        "normal mode must NEVER hit ResizeEdge"
    );
    assert_eq!(normal_corner_hit, Some(SpatialHitTarget::BodyEmpty));
    // When an item occupies the bottom-right region inside body_bounds, normal mode hits the item
    // while edit mode intercepts it as ResizeEdge(SE).
    let rx_in_body = list_layout.logical_w as f32 - 14.0;
    let ry_in_body = list_layout.logical_h as f32 - 14.0;
    assert_eq!(
        hit_test_card_point(rx_in_body, ry_in_body, &list_layout, 1.0, 1.0, 0.0, 8, true),
        Some(SpatialHitTarget::ResizeEdge(ResizeEdge::SE))
    );
    assert_eq!(
        hit_test_card_point(rx_in_body, ry_in_body, &list_layout, 1.0, 1.0, 0.0, 8, false),
        Some(SpatialHitTarget::Item(7))
    );

    // 3. 1×4 Vertical column: items stacked vertically in column 0
    let col_h = 4 * grid.cell_h + 3 * grid.gap_y;
    let col_layout = CompactZoneLayout {
        logical_x: grid.left_origin_x,
        logical_y: grid.usable_top,
        logical_w: grid.cell_w,
        logical_h: col_h,
        header_h: 24,
        compact_cols: 1,
        cell_w: grid.cell_w - 12,
        cell_h: 64,
        wing: ZoneWing::Left,
        card_kind: BentoCardKind::ManualGroup,
        bento_col: 0,
        bento_row: 0,
        bento_cols: 1,
        bento_rows: 4,
        view_mode: BentoViewMode::Icons,
    };
    let (cpad_x, cbody_top, _) = compute_card_body_bounds(&col_layout, 1.0, 1.0);
    assert_eq!(
        hit_test_card_point(cpad_x + 20.0, cbody_top + 64.0 * 2.0 + 20.0, &col_layout, 1.0, 1.0, 0.0, 4, false),
        Some(SpatialHitTarget::Item(2))
    );
}

#[test]
fn edit_mode_toggle_and_wm_constant_non_colliding() {
    assert_eq!(WM_HOST_TOGGLE_BENTO_EDIT, 0x8000 + 61);
    assert_ne!(WM_HOST_TOGGLE_BENTO_EDIT, WM_HOST_SYNC_OVERLAYS);

    set_edit_mode(false);
    assert!(!is_edit_mode());
    assert!(toggle_edit_mode());
    assert!(is_edit_mode());
    assert!(!toggle_edit_mode());
    assert!(!is_edit_mode());
}

const BENTO_SAMPLE_CONFIG_JSON: &str = r##"{
  "Ai": {
    "ApiKey": "dpapi:AQAA_KEEP_SECRET_INTACT"
  },
  "Zones": [
    {
      "Id": "apps",
      "Name": "常用软件",
      "Accent": "#38BDF8",
      "StartCol": 0,
      "StartRow": 0,
      "Cols": 4,
      "Rows": 2,
      "AutoSize": true,
      "CustomPosition": false,
      "BentoGroupKind": "auto_group"
    },
    {
      "Id": "docs",
      "Name": "文档资料",
      "Accent": "#A855F7",
      "StartCol": 16,
      "StartRow": 0,
      "Cols": 4,
      "Rows": 2,
      "AutoSize": true,
      "CustomPosition": false,
      "BentoGroupKind": "auto_group"
    }
  ],
  "PinnedSingleTiles": [
    {
      "Id": "tile_code",
      "Path": "C:\\Desktop\\VSCode.lnk",
      "Wing": "left",
      "Col": 0,
      "Row": 0,
      "CustomLabel": "VSCode",
      "CustomIconPath": "",
      "Accent": "#38BDF8"
    },
    {
      "Id": "tile_term",
      "Path": "C:\\Desktop\\Terminal.lnk",
      "Wing": "right",
      "Col": 3,
      "Row": 1,
      "CustomLabel": "Terminal",
      "CustomIconPath": "",
      "Accent": "#38BDF8"
    }
  ],
  "ManualZoneOverrides": {
    "C:\\Desktop\\Chrome.lnk": "apps"
  }
}"##;

#[test]
fn bento_drop_tear_off_from_auto_group_creates_pinned_tile_and_clears_override() {
    let source = BentoDragItemSource {
        item_path: r"C:\Desktop\Chrome.lnk".to_string(),
        item_label: "Chrome".to_string(),
        source_card_kind: BentoCardKind::AutoGroup,
        source_id: "apps".to_string(),
        source_remaining_items: 0,
    };
    let target = BentoDropTarget::EmptyCell {
        wing: ZoneWing::Left,
        col: 2,
        row: 3,
    };

    let updated = apply_bento_item_drop_to_config_json(BENTO_SAMPLE_CONFIG_JSON, &source, &target)
        .expect("tear-off must succeed");
    assert!(updated.contains("dpapi:AQAA_KEEP_SECRET_INTACT"));

    let cfg = crate::config::parse_host_config_json(&updated);
    // AutoGroup is NEVER dissolved even when remaining items == 0
    assert!(cfg.zones.iter().any(|z| z.id == "apps"));
    assert!(
        !cfg.manual_zone_overrides
            .contains_key(r"c:\desktop\chrome.lnk"),
        "ManualZoneOverrides must be cleared when torn off to 1×1 tile"
    );
    let pinned = cfg
        .pinned_single_tiles
        .iter()
        .find(|t| t.path.eq_ignore_ascii_case(r"C:\Desktop\Chrome.lnk"))
        .expect("new 1×1 PinnedSingleTile must be appended");
    assert!(pinned.id.starts_with("tile_"));
    assert_eq!(pinned.wing, "left");
    assert_eq!((pinned.col, pinned.row), (2, 3));
}

#[test]
fn bento_drop_merge_two_single_tiles_creates_manual_group_2x2_and_overrides() {
    let source = BentoDragItemSource {
        item_path: r"C:\Desktop\VSCode.lnk".to_string(),
        item_label: "VSCode".to_string(),
        source_card_kind: BentoCardKind::SingleTile,
        source_id: "tile_code".to_string(),
        source_remaining_items: 0,
    };
    let target = BentoDropTarget::SingleTile {
        tile_id: "tile_term".to_string(),
        path: r"C:\Desktop\Terminal.lnk".to_string(),
        wing: ZoneWing::Right,
        col: 3,
        row: 1,
    };

    let updated = apply_bento_item_drop_to_config_json(BENTO_SAMPLE_CONFIG_JSON, &source, &target)
        .expect("merge two tiles must succeed");
    assert!(updated.contains("dpapi:AQAA_KEEP_SECRET_INTACT"));

    let cfg = crate::config::parse_host_config_json(&updated);
    assert!(
        cfg.pinned_single_tiles.is_empty(),
        "both merged tiles must be removed from PinnedSingleTiles"
    );
    let group = cfg
        .zones
        .iter()
        .find(|z| z.bento_group_kind.eq_ignore_ascii_case("manual_group"))
        .expect("new manual_group zone must be created");
    assert!(group.id.starts_with("bento_group_"));
    assert_eq!(group.name, "自由组合");
    assert_eq!(group.bento_wing, "right");
    // col=3 clamps to 2 so 2×2 stays strictly inside the 4-column wing
    assert_eq!((group.bento_col, group.bento_row), (2, 1));
    assert_eq!((group.bento_cols, group.bento_rows), (2, 2));
    assert_eq!(group.bento_view_mode, "grid");
    assert!(group.custom_position);

    assert_eq!(
        cfg.manual_zone_overrides
            .get(r"c:\desktop\vscode.lnk")
            .map(String::as_str),
        Some(group.id.as_str())
    );
    assert_eq!(
        cfg.manual_zone_overrides
            .get(r"c:\desktop\terminal.lnk")
            .map(String::as_str),
        Some(group.id.as_str())
    );
}

#[test]
fn bento_drop_absorb_single_tile_into_existing_auto_group_updates_override() {
    let source = BentoDragItemSource {
        item_path: r"C:\Desktop\VSCode.lnk".to_string(),
        item_label: "VSCode".to_string(),
        source_card_kind: BentoCardKind::SingleTile,
        source_id: "tile_code".to_string(),
        source_remaining_items: 0,
    };
    let target = BentoDropTarget::MultiBox {
        zone_id: "docs".to_string(),
    };

    let updated = apply_bento_item_drop_to_config_json(BENTO_SAMPLE_CONFIG_JSON, &source, &target)
        .expect("absorb tile into box must succeed");
    let cfg = crate::config::parse_host_config_json(&updated);

    assert_eq!(cfg.pinned_single_tiles.len(), 1);
    assert_eq!(cfg.pinned_single_tiles[0].id, "tile_term");
    assert_eq!(
        cfg.manual_zone_overrides
            .get(r"c:\desktop\vscode.lnk")
            .map(String::as_str),
        Some("docs")
    );
}

#[test]
fn bento_drop_last_item_out_of_manual_group_auto_dissolves_to_empty_cell_and_to_box() {
    let json_with_manual = r##"{
  "Zones": [
    { "Id": "apps", "Name": "软件", "Accent": "#38BDF8", "StartCol": 0, "StartRow": 0, "Cols": 4, "Rows": 2, "AutoSize": true, "CustomPosition": false, "BentoGroupKind": "auto_group" },
    { "Id": "bento_group_demo", "Name": "自由组合", "Accent": "#38BDF8", "StartCol": 0, "StartRow": 2, "Cols": 2, "Rows": 2, "AutoSize": false, "CustomPosition": true, "BentoWing": "left", "BentoCol": 0, "BentoRow": 2, "BentoCols": 2, "BentoRows": 2, "BentoViewMode": "grid", "BentoGroupKind": "manual_group" }
  ],
  "PinnedSingleTiles": [],
  "ManualZoneOverrides": {
    "C:\\Desktop\\Solo.lnk": "bento_group_demo"
  }
}"##;

    // 1. Dragging last item out of ManualGroup onto EmptyCell -> creates tile AND dissolves ManualGroup
    let src_last = BentoDragItemSource {
        item_path: r"C:\Desktop\Solo.lnk".to_string(),
        item_label: "Solo".to_string(),
        source_card_kind: BentoCardKind::ManualGroup,
        source_id: "bento_group_demo".to_string(),
        source_remaining_items: 0,
    };
    let out_empty = apply_bento_item_drop_to_config_json(
        json_with_manual,
        &src_last,
        &BentoDropTarget::EmptyCell {
            wing: ZoneWing::Right,
            col: 1,
            row: 0,
        },
    )
    .expect("tear-off from manual group");
    let cfg_empty = crate::config::parse_host_config_json(&out_empty);
    assert!(
        !cfg_empty.zones.iter().any(|z| z.id == "bento_group_demo"),
        "empty ManualGroup must auto-dissolve when last item is torn off"
    );
    assert_eq!(cfg_empty.pinned_single_tiles.len(), 1);
    assert_eq!(cfg_empty.pinned_single_tiles[0].wing, "right");
    assert!(!cfg_empty
        .manual_zone_overrides
        .contains_key(r"c:\desktop\solo.lnk"));

    // 2. Dragging last item out of ManualGroup into AutoGroup -> moves override AND dissolves ManualGroup
    let out_box = apply_bento_item_drop_to_config_json(
        json_with_manual,
        &src_last,
        &BentoDropTarget::MultiBox {
            zone_id: "apps".to_string(),
        },
    )
    .expect("move last item into apps");
    let cfg_box = crate::config::parse_host_config_json(&out_box);
    assert!(
        !cfg_box.zones.iter().any(|z| z.id == "bento_group_demo"),
        "empty ManualGroup must auto-dissolve when last item is moved to another box"
    );
    assert_eq!(
        cfg_box
            .manual_zone_overrides
            .get(r"c:\desktop\solo.lnk")
            .map(String::as_str),
        Some("apps")
    );

    // 3. If source_remaining_items > 0, ManualGroup MUST stay alive
    let src_not_last = BentoDragItemSource {
        source_remaining_items: 1,
        ..src_last
    };
    let out_keep = apply_bento_item_drop_to_config_json(
        json_with_manual,
        &src_not_last,
        &BentoDropTarget::MultiBox {
            zone_id: "apps".to_string(),
        },
    )
    .expect("move non-last item");
    let cfg_keep = crate::config::parse_host_config_json(&out_keep);
    assert!(cfg_keep.zones.iter().any(|z| z.id == "bento_group_demo"));
}

#[test]
fn bento_drop_move_single_tile_to_empty_cell_updates_coordinates() {
    let source = BentoDragItemSource {
        item_path: r"C:\Desktop\VSCode.lnk".to_string(),
        item_label: "VSCode".to_string(),
        source_card_kind: BentoCardKind::SingleTile,
        source_id: "tile_code".to_string(),
        source_remaining_items: 0,
    };
    let target = BentoDropTarget::EmptyCell {
        wing: ZoneWing::Right,
        col: 2,
        row: 4,
    };

    let updated = apply_bento_item_drop_to_config_json(BENTO_SAMPLE_CONFIG_JSON, &source, &target)
        .expect("move single tile must succeed");
    let cfg = crate::config::parse_host_config_json(&updated);
    assert_eq!(cfg.pinned_single_tiles.len(), 2);
    let moved = cfg
        .pinned_single_tiles
        .iter()
        .find(|t| t.id == "tile_code")
        .expect("moved tile must remain present");
    assert_eq!(moved.wing, "right");
    assert_eq!((moved.col, moved.row), (2, 4));
}

#[test]
fn bento_unpin_single_tile_removes_tile_and_restores_auto_classification() {
    let updated = apply_unpin_single_tile_to_config_json(
        BENTO_SAMPLE_CONFIG_JSON,
        "tile_code",
        r"C:\Desktop\VSCode.lnk",
    )
    .expect("unpin tile must succeed");
    assert!(updated.contains("dpapi:AQAA_KEEP_SECRET_INTACT"));

    let cfg = crate::config::parse_host_config_json(&updated);
    assert_eq!(cfg.pinned_single_tiles.len(), 1);
    assert_eq!(cfg.pinned_single_tiles[0].id, "tile_term");
    assert!(!cfg
        .manual_zone_overrides
        .contains_key(r"c:\desktop\vscode.lnk"));
}

#[test]
fn bento_shape_badge_and_free_single_cell_helpers_work_accurately() {
    assert_eq!(format_bento_shape_badge(4, 1, BentoViewMode::Icons), "4×1 横条");
    assert_eq!(format_bento_shape_badge(2, 2, BentoViewMode::Grid), "2×2 方盒");
    assert_eq!(format_bento_shape_badge(1, 4, BentoViewMode::Icons), "1×4 竖条");
    assert_eq!(format_bento_shape_badge(4, 2, BentoViewMode::List), "4×2 列表");
    assert_eq!(format_bento_shape_badge(4, 3, BentoViewMode::Grid), "4×3 网格");
    assert_eq!(format_bento_shape_badge(4, 4, BentoViewMode::Grid), "4×4 大网格");
    assert_eq!(format_bento_shape_badge(4, 4, BentoViewMode::List), "4×4 列表");

    let occupied = vec![
        (ZoneWing::Left, 0, 0, 4, 2),
        (ZoneWing::Left, 0, 2, 1, 1),
    ];
    assert_eq!(
        find_first_free_single_cell(&occupied, 8, ZoneWing::Left),
        (ZoneWing::Left, 1, 2)
    );
}

#[test]
fn bento_box_move_swaps_and_pushes_colliding_boxes_without_pass2_bounce_back() {
    let metrics = test_metrics(1.0);

    // Case 1: Equal-height swap — Zone B (index 1) dragged onto Zone A's (index 0) slot (0, 0)
    let json_equal = r##"{
  "Ai": { "ApiKey": "dpapi:KEEP_ME" },
  "Zones": [
    {
      "Id": "zone_a",
      "Name": "分区A",
      "Accent": "#38BDF8",
      "StartCol": 0, "StartRow": 0, "Cols": 4, "Rows": 2,
      "AutoSize": false, "CustomPosition": true,
      "BentoWing": "left", "BentoCol": 0, "BentoRow": 0, "BentoCols": 4, "BentoRows": 2,
      "BentoViewMode": "grid", "BentoGroupKind": "auto_group"
    },
    {
      "Id": "zone_b",
      "Name": "分区B",
      "Accent": "#A855F7",
      "StartCol": 0, "StartRow": 2, "Cols": 4, "Rows": 2,
      "AutoSize": false, "CustomPosition": true,
      "BentoWing": "left", "BentoCol": 0, "BentoRow": 2, "BentoCols": 4, "BentoRows": 2,
      "BentoViewMode": "grid", "BentoGroupKind": "auto_group"
    }
  ]
}"##;
    let cfg_eq = crate::config::parse_host_config_json(json_equal);
    let grid = compute_bento_grid_metrics(&cfg_eq, &metrics);
    let updated = apply_bento_box_move_to_config_json(
        json_equal,
        &cfg_eq,
        "zone_b",
        ZoneWing::Left,
        0,
        0,
        4,
        2,
        BentoViewMode::Grid,
        &grid,
    )
    .expect("swap move must succeed");
    assert!(updated.contains("dpapi:KEEP_ME"));

    let cfg_after = crate::config::parse_host_config_json(&updated);
    let (_, placed) = compute_bento_layout(&cfg_after.zones, &[], None, &cfg_after, &metrics);
    let pos_a = placed
        .iter()
        .find(|p| p.source == BentoCardSource::Zone(0))
        .expect("zone_a placed");
    let pos_b = placed
        .iter()
        .find(|p| p.source == BentoCardSource::Zone(1))
        .expect("zone_b placed");
    assert_eq!((pos_b.spec.wing, pos_b.spec.col, pos_b.spec.row), (ZoneWing::Left, 0, 0));
    assert_eq!((pos_a.spec.wing, pos_a.spec.col, pos_a.spec.row), (ZoneWing::Left, 0, 2));
    assert!(!specs_overlap(&pos_a.spec, &pos_b.spec));

    // Case 2: Taller Zone B (4×3 at row 2) dragged onto Zone A (4×2 at row 0) -> Zone A pushes to row 3
    let json_asym = r##"{
  "Zones": [
    {
      "Id": "zone_a",
      "Name": "分区A",
      "Accent": "#38BDF8",
      "StartCol": 0, "StartRow": 0, "Cols": 4, "Rows": 2,
      "AutoSize": false, "CustomPosition": true,
      "BentoWing": "left", "BentoCol": 0, "BentoRow": 0, "BentoCols": 4, "BentoRows": 2,
      "BentoViewMode": "grid", "BentoGroupKind": "auto_group"
    },
    {
      "Id": "zone_b",
      "Name": "分区B",
      "Accent": "#A855F7",
      "StartCol": 0, "StartRow": 2, "Cols": 4, "Rows": 3,
      "AutoSize": false, "CustomPosition": true,
      "BentoWing": "left", "BentoCol": 0, "BentoRow": 2, "BentoCols": 4, "BentoRows": 3,
      "BentoViewMode": "grid", "BentoGroupKind": "auto_group"
    }
  ]
}"##;
    let cfg_asym = crate::config::parse_host_config_json(json_asym);
    let updated_asym = apply_bento_box_move_to_config_json(
        json_asym,
        &cfg_asym,
        "zone_b",
        ZoneWing::Left,
        0,
        0,
        4,
        3,
        BentoViewMode::Grid,
        &grid,
    )
    .expect("push move must succeed");
    let cfg_asym_after = crate::config::parse_host_config_json(&updated_asym);
    let (_, placed_asym) =
        compute_bento_layout(&cfg_asym_after.zones, &[], None, &cfg_asym_after, &metrics);
    let pa = placed_asym
        .iter()
        .find(|p| p.source == BentoCardSource::Zone(0))
        .expect("zone_a placed");
    let pb = placed_asym
        .iter()
        .find(|p| p.source == BentoCardSource::Zone(1))
        .expect("zone_b placed");
    assert_eq!((pb.spec.wing, pb.spec.col, pb.spec.row), (ZoneWing::Left, 0, 0));
    assert_eq!((pa.spec.wing, pa.spec.col, pa.spec.row), (ZoneWing::Left, 0, 3));
    assert!(!specs_overlap(&pa.spec, &pb.spec));
}

#[test]
fn grid_4x3_bottom_clip_prevents_next_row_peek_at_zero_scroll_across_dpis() {
    for dpi in [1.0f32, 1.25, 1.5, 2.0] {
        let metrics = test_metrics(dpi);
        let mut cfg = HostConfig::default();
        cfg.dock.enabled = false;
        let mut z = make_zone("apps", 0, 0, 4, 3);
        z.bento_wing = "left".to_string();
        z.bento_col = 0;
        z.bento_row = 0;
        z.bento_cols = 4;
        z.bento_rows = 3;
        z.bento_view_mode = "grid".to_string();
        z.custom_position = true;
        cfg.zones = vec![z];

        let mut stats = HashMap::new();
        stats.insert(
            "apps".to_string(),
            ZoneContentStats {
                item_count: 18,
                non_app_count: 0,
            },
        );
        let (_, placed) = compute_bento_layout(&cfg.zones, &[], Some(&stats), &cfg, &metrics);
        let layout = placed[0].layout;
        assert_eq!((layout.bento_cols, layout.bento_rows), (4, 3));
        assert_eq!(layout.view_mode, BentoViewMode::Grid);

        let (_, body_top, body_bottom) = compute_card_body_bounds(&layout, dpi, dpi);
        let row3_top = body_top + 3.0 * layout.cell_h as f32;
        assert!(
            row3_top >= body_bottom + 2.0 * dpi,
            "dpi={dpi}: row 3 top ({row3_top}) must start strictly >= body_bottom + 2*dpi ({})",
            body_bottom + 2.0 * dpi
        );
        // 2 rows fit inside 4×3 body with zero scrollbar; overflowing rows scroll cleanly
        let two_row_items = (layout.compact_cols as usize) * 2;
        assert_eq!(compute_max_scroll_y(&layout, dpi, two_row_items), 0.0);
        // 18 items -> scrollable
        assert!(compute_max_scroll_y(&layout, dpi, 18) > 20.0 * dpi);
    }
}

#[test]
fn nearest_free_single_cell_fallback_handles_center_lane_and_occupied_wings() {
    let metrics = test_metrics(1.0);
    let cfg = HostConfig::default();
    let grid = compute_bento_grid_metrics(&cfg, &metrics);

    // Cursor/box origin in center lane maps directly to Free global column (never yanked to Left/Right edge)
    let center_x = grid.global_col_to_x(10) + 12.0;
    let center_y = grid.usable_top as f32 + 12.0;
    let (hit_wing, hit_col, hit_row) =
        screen_point_to_bento_cell(center_x, center_y, &grid).expect("center lane cell");
    assert_eq!(hit_wing, ZoneWing::Free);
    let (snap_wing, snap_col, snap_row) =
        snap_screen_point_to_nearest_bento_cell(center_x, center_y, 1, 1, &grid);
    assert_eq!((snap_wing, snap_col, snap_row), (ZoneWing::Free, hit_col, hit_row));

    // If target center cell is occupied, nearest free stays in Free coordinate space adjacent to it
    let occupied = vec![(ZoneWing::Free, snap_col, snap_row, 1, 1)];
    let (wing, col, row) =
        find_nearest_free_single_cell(&occupied, grid.max_rows, snap_wing, snap_col, snap_row);
    assert_eq!(wing, ZoneWing::Free);
    assert_ne!((col, row), (snap_col, snap_row));
    assert!((col - snap_col).abs() <= 1 && (row - snap_row).abs() <= 1);

    // Explicit Left-wing request skips occupied rows 0..2 cleanly
    let occupied_left = vec![(ZoneWing::Left, 0, 0, 4, 2)];
    let (lwing, lcol, lrow) =
        find_nearest_free_single_cell(&occupied_left, grid.max_rows, ZoneWing::Left, 0, 0);
    assert_eq!(lwing, ZoneWing::Left);
    assert!(lrow >= 2, "must skip occupied rows 0..2, got ({lcol}, {lrow})");
}

#[test]
fn legacy_custom_position_zones_without_bento_meta_keep_symmetric_full_wing_width_and_mirror_margins() {
    for dpi in [1.0f32, 1.25, 1.5] {
        let metrics = test_metrics(dpi);
        let mut cfg = HostConfig::default();
        cfg.dock.enabled = false;

        let mut left_legacy = make_zone("legacy_left", 0, 0, 3, 2);
        left_legacy.custom_position = true;
        left_legacy.bento_cols = 0;
        left_legacy.bento_wing = String::new();

        let mut right_legacy = make_zone("legacy_right", 14, 0, 6, 3);
        right_legacy.custom_position = true;
        right_legacy.bento_cols = 0;
        right_legacy.bento_wing = String::new();

        cfg.zones = vec![left_legacy, right_legacy];

        let mut stats = HashMap::new();
        stats.insert(
            "legacy_left".to_string(),
            ZoneContentStats {
                item_count: 3,
                non_app_count: 0,
            },
        );
        stats.insert(
            "legacy_right".to_string(),
            ZoneContentStats {
                item_count: 10,
                non_app_count: 0,
            },
        );

        let (grid, placed) = compute_bento_layout(&cfg.zones, &[], Some(&stats), &cfg, &metrics);
        assert_eq!(placed.len(), 2);

        let left_margin_f = grid.grid_origin_x - grid.work_left as f32;
        let right_margin_f = (grid.work_left + grid.work_w) as f32
            - (grid.global_col_to_x(grid.total_cols - BENTO_WING_COLS) + grid.wing_w as f32);
        assert!(
            (left_margin_f - right_margin_f).abs() < 1e-3,
            "dpi={dpi}: float grid wing margins must mirror exactly (left={left_margin_f}, right={right_margin_f})"
        );
        let left_margin = grid.left_origin_x - grid.work_left;
        let right_margin = (grid.work_left + grid.work_w) - (grid.right_origin_x + grid.wing_w);
        assert!(
            (left_margin - right_margin).abs() <= 1,
            "dpi={dpi}: integer wing margins must mirror within 1px rounding (left={left_margin}, right={right_margin})"
        );

        let expected_wing_w = 4 * grid.cell_w + 3 * grid.gap_x;
        let left_card = placed
            .iter()
            .find(|p| p.source == BentoCardSource::Zone(0))
            .expect("legacy_left placed");
        let right_card = placed
            .iter()
            .find(|p| p.source == BentoCardSource::Zone(1))
            .expect("legacy_right placed");

        assert_eq!(left_card.spec.wing, ZoneWing::Left);
        assert_eq!(right_card.spec.wing, ZoneWing::Right);
        assert_eq!(left_card.spec.cols, 4, "dpi={dpi}: legacy Cols=3 must not shrink to 2-col");
        assert_eq!(right_card.spec.cols, 4);
        assert_eq!(left_card.layout.logical_w, expected_wing_w);
        assert_eq!(right_card.layout.logical_w, expected_wing_w);
        assert_eq!(left_card.layout.logical_w, right_card.layout.logical_w);
        assert!(
            ((left_card.layout.logical_x - grid.work_left)
                - ((grid.work_left + grid.work_w)
                    - (right_card.layout.logical_x + right_card.layout.logical_w)))
                .abs()
                <= 1
        );
    }
}

#[test]
fn drag_ghost_pill_formatting_truncation_and_drop_target_halo_transitions() {
    assert_eq!(
        format_drag_ghost_pill(&DragGhostMode::TearOffSingle),
        "✦ 独立为 1×1 晶块"
    );
    assert_eq!(
        format_drag_ghost_pill(&DragGhostMode::MoveSingle),
        "✦ 移动到此格"
    );
    assert_eq!(
        format_drag_ghost_pill(&DragGhostMode::MergeIntoNewBox),
        "⊕ 松手合并为自由盒"
    );
    assert_eq!(
        format_drag_ghost_pill(&DragGhostMode::AbsorbIntoBox("常用软件".to_string())),
        "↘ 归入「常用软件」"
    );
    assert_eq!(
        format_drag_ghost_pill(&DragGhostMode::AbsorbIntoBox("超长自定义工作项目分区".to_string())),
        "↘ 归入「超长自定义…」"
    );
    assert_eq!(
        format_drag_ghost_pill(&DragGhostMode::AbsorbIntoBox("   ".to_string())),
        "↘ 归入「分区」"
    );
    assert_eq!(truncate_ghost_text("Visual Studio Code Insiders", 14), "Visual Studio…");
    assert_eq!(truncate_ghost_text("短名称", 14), "短名称");

    SpatialZoneManager::set_active_drop_target(0, DropTargetHalo::None);
    assert_eq!(SpatialZoneManager::active_drop_target(), (0, DropTargetHalo::None));

    SpatialZoneManager::set_active_drop_target(0x1001, DropTargetHalo::MergeSingle);
    assert_eq!(
        SpatialZoneManager::active_drop_target(),
        (0x1001, DropTargetHalo::MergeSingle)
    );

    SpatialZoneManager::set_active_drop_target(0x2002, DropTargetHalo::AbsorbBox);
    assert_eq!(
        SpatialZoneManager::active_drop_target(),
        (0x2002, DropTargetHalo::AbsorbBox)
    );

    // Passing hwnd == 0 or halo == None normalizes cleanly back to (0, None)
    SpatialZoneManager::set_active_drop_target(0x2002, DropTargetHalo::None);
    assert_eq!(SpatialZoneManager::active_drop_target(), (0, DropTargetHalo::None));

    SpatialZoneManager::set_active_drop_target(0, DropTargetHalo::MergeSingle);
    assert_eq!(SpatialZoneManager::active_drop_target(), (0, DropTargetHalo::None));
}

#[test]
fn free_wing_center_bento_box_stays_at_exact_center_col_and_never_yanked_to_edges() {
    let metrics = test_metrics(1.0);
    let json = r##"{
  "Zones": [
    {
      "Id": "center_box",
      "Name": "中心盒",
      "Accent": "#38BDF8",
      "StartCol": 0, "StartRow": 0, "Cols": 4, "Rows": 2,
      "AutoSize": false, "CustomPosition": false,
      "BentoGroupKind": "auto_group"
    }
  ]
}"##;
    let cfg0 = crate::config::parse_host_config_json(json);
    let grid0 = compute_bento_grid_metrics(&cfg0, &metrics);
    let moved_json = apply_bento_box_move_to_config_json(
        json,
        &cfg0,
        "center_box",
        ZoneWing::Free,
        10,
        2,
        4,
        2,
        BentoViewMode::Grid,
        &grid0,
    )
    .expect("move to Free center column must succeed");

    let cfg_after = crate::config::parse_host_config_json(&moved_json);
    assert_eq!(cfg_after.zones[0].bento_wing, "free");
    assert_eq!((cfg_after.zones[0].bento_col, cfg_after.zones[0].bento_row), (10, 2));

    let (grid, placed) = compute_bento_layout_with_obstacles(
        &cfg_after.zones,
        &[],
        None,
        &cfg_after,
        &metrics,
        &[],
    );
    assert_eq!(placed.len(), 1);
    let card = placed[0];
    assert_eq!(card.spec.wing, ZoneWing::Free);
    assert_eq!((card.spec.col, card.spec.row), (10, 2));
    let step_x = (grid.cell_w + grid.gap_x) as f32;
    let expected_x = (grid.grid_origin_x + 10.0 * step_x).round() as i32;
    assert_eq!(card.layout.logical_x, expected_x);
    assert!(card.layout.logical_x > grid.left_origin_x + grid.wing_w);
    assert!(card.layout.logical_x + card.layout.logical_w < grid.right_origin_x);
}

#[test]
fn bento_layout_with_obstacles_avoids_top_system_capsule_and_active_widgets_zero_overlap() {
    use crate::desktop_layout::{DesktopObstacle, RectF, SurfaceKind};

    let metrics = test_metrics(1.0);
    let mut cfg = HostConfig::default();
    cfg.dock.enabled = false;
    cfg.zones = vec![
        make_zone("apps", 0, 0, 4, 2),
        make_zone("docs", 16, 0, 4, 2),
        make_zone("tools", 16, 2, 4, 2),
    ];
    cfg.pinned_single_tiles = vec![PinnedSingleTileConfig {
        id: "pin_tr".to_string(),
        path: r"C:\Desktop\Pin.lnk".to_string(),
        wing: "right".to_string(),
        col: 2,
        row: 0,
        ..Default::default()
    }];

    let grid_preview = compute_bento_grid_metrics(&cfg, &metrics);
    let obstacles = vec![
        // TopSystemCapsule occupying top-right wing rows 0..1
        DesktopObstacle {
            id: "sys_top_capsule".to_string(),
            kind: SurfaceKind::SystemReserved,
            rect: RectF::new(
                grid_preview.right_origin_x as f32,
                grid_preview.usable_top as f32,
                grid_preview.wing_w as f32,
                grid_preview.cell_h as f32,
            ),
        },
        // Active BuiltinWidget occupying left wing rows 0..2
        DesktopObstacle {
            id: "widget_clock".to_string(),
            kind: SurfaceKind::BuiltinWidget,
            rect: RectF::new(
                grid_preview.left_origin_x as f32,
                grid_preview.usable_top as f32,
                grid_preview.wing_w as f32,
                (grid_preview.cell_h * 2 + grid_preview.gap_y) as f32,
            ),
        },
    ];

    let (_, placed) = compute_bento_layout_with_obstacles(
        &cfg.zones,
        &cfg.pinned_single_tiles,
        None,
        &cfg,
        &metrics,
        &obstacles,
    );
    assert_eq!(placed.len(), 4);

    for p in &placed {
        let r = RectF::new(
            p.layout.logical_x as f32,
            p.layout.logical_y as f32,
            p.layout.logical_w as f32,
            p.layout.logical_h as f32,
        );
        for obs in &obstacles {
            let min_gap = if obs.kind == SurfaceKind::SystemReserved { 4.0 } else { 6.0 };
            assert!(
                !r.intersects_with_gap(obs.rect, min_gap),
                "placed card {:?} collided with obstacle {}",
                p.spec,
                obs.id
            );
        }
    }
}

#[test]
fn overflowing_auto_zones_overflow_inward_with_zero_overlapping_rects() {
    use crate::desktop_layout::RectF;

    let metrics = test_metrics(1.0);
    let mut cfg = HostConfig::default();
    cfg.dock.enabled = false;
    // 16 zones of 4×2 easily exceed both outer 4-col wings (~12 rows each)
    cfg.zones = (0..16)
        .map(|i| make_zone(&format!("auto_{i}"), if i % 2 == 0 { 0 } else { 16 }, 0, 4, 2))
        .collect();

    let (_, placed) = compute_bento_layout_with_obstacles(&cfg.zones, &[], None, &cfg, &metrics, &[]);
    assert_eq!(placed.len(), 16, "all 16 overflowing zones must fit on full desktop grid");
    assert!(
        placed.iter().any(|p| p.spec.wing == ZoneWing::Free),
        "overflowing zones must spill cleanly into inward Free columns"
    );

    for i in 0..placed.len() {
        let ra = RectF::new(
            placed[i].layout.logical_x as f32,
            placed[i].layout.logical_y as f32,
            placed[i].layout.logical_w as f32,
            placed[i].layout.logical_h as f32,
        );
        for j in (i + 1)..placed.len() {
            let rb = RectF::new(
                placed[j].layout.logical_x as f32,
                placed[j].layout.logical_y as f32,
                placed[j].layout.logical_w as f32,
                placed[j].layout.logical_h as f32,
            );
            assert!(
                !ra.intersects_with_gap(rb, 1.0),
                "overlap between card {i} ({:?}) and card {j} ({:?})",
                placed[i].spec,
                placed[j].spec
            );
        }
    }
}

#[test]
fn bento_drop_tear_off_to_center_creates_free_wing_pinned_tile_at_center_column() {
    let source = BentoDragItemSource {
        item_path: r"C:\Desktop\Chrome.lnk".to_string(),
        item_label: "Chrome".to_string(),
        source_card_kind: BentoCardKind::AutoGroup,
        source_id: "apps".to_string(),
        source_remaining_items: 2,
    };
    let target = BentoDropTarget::EmptyCell {
        wing: ZoneWing::Free,
        col: 11,
        row: 3,
    };

    let updated = apply_bento_item_drop_to_config_json(BENTO_SAMPLE_CONFIG_JSON, &source, &target)
        .expect("tear-off to Free center cell must succeed");
    let cfg = crate::config::parse_host_config_json(&updated);
    let tile = cfg
        .pinned_single_tiles
        .iter()
        .find(|t| t.path.eq_ignore_ascii_case(r"C:\Desktop\Chrome.lnk"))
        .expect("torn-off tile must exist");
    assert_eq!(tile.wing, "free");
    assert_eq!((tile.col, tile.row), (11, 3));

    let metrics = test_metrics(1.0);
    let (grid, placed) = compute_bento_layout_with_obstacles(
        &cfg.zones,
        &cfg.pinned_single_tiles,
        None,
        &cfg,
        &metrics,
        &[],
    );
    let placed_tile = placed
        .iter()
        .find(|p| matches!(p.source, BentoCardSource::SingleTile(i) if cfg.pinned_single_tiles[i].id == tile.id))
        .expect("Free tile must be placed");
    assert_eq!(placed_tile.spec.wing, ZoneWing::Free);
    assert_eq!((placed_tile.spec.col, placed_tile.spec.row), (11, 3));
    assert_eq!(
        placed_tile.layout.logical_x,
        grid.global_col_to_x(11).round() as i32
    );
}

#[test]
fn tight_outer_wings_prefer_outer_wing_row_fit_before_inward_spill() {
    use crate::desktop_layout::{DesktopObstacle, RectF, SurfaceKind};

    let metrics = test_metrics(1.0);
    let mut cfg = HostConfig::default();
    cfg.dock.enabled = false;
    let grid = compute_bento_grid_metrics(&cfg, &metrics);
    // Case 1: Leave 2 free rows on BOTH outer wings -> outer-wing 4×3 card stays strictly flush
    // on the Left outer wing by fitting compactly to 4×2 (preserving clean center wallpaper).
    let blocked_rows_2free = (grid.max_rows - 2).max(1);
    let blocked_h_2free =
        (blocked_rows_2free * grid.cell_h + (blocked_rows_2free - 1) * grid.gap_y) as f32;
    let obstacles_2free = vec![
        DesktopObstacle {
            id: "obs_left_wing".to_string(),
            kind: SurfaceKind::BuiltinWidget,
            rect: RectF::new(
                grid.left_origin_x as f32,
                grid.usable_top as f32,
                grid.wing_w as f32,
                blocked_h_2free,
            ),
        },
        DesktopObstacle {
            id: "obs_right_wing".to_string(),
            kind: SurfaceKind::BuiltinWidget,
            rect: RectF::new(
                grid.right_origin_x as f32,
                grid.usable_top as f32,
                grid.wing_w as f32,
                blocked_h_2free,
            ),
        },
    ];

    let mut tall_zone = make_zone("games_4x3", 0, 0, 4, 3);
    tall_zone.bento_wing = "left".to_string();
    tall_zone.bento_col = 0;
    tall_zone.bento_row = 0;
    tall_zone.bento_cols = 4;
    tall_zone.bento_rows = 3;
    tall_zone.bento_view_mode = "grid".to_string();
    cfg.zones = vec![tall_zone];

    let (_, placed) = compute_bento_layout_with_obstacles(
        &cfg.zones,
        &[],
        None,
        &cfg,
        &metrics,
        &obstacles_2free,
    );
    assert_eq!(placed.len(), 1);
    let card = placed[0];
    assert_eq!(card.spec.wing, ZoneWing::Left);
    assert_eq!(card.layout.logical_x, grid.left_origin_x);
    assert_eq!(
        (card.spec.cols, card.spec.rows),
        (4, 2),
        "outer-wing 4×3 card should fit cleanly into 2 free outer rows instead of invading center"
    );

    // Case 2: When BOTH outer wings have < 2 free rows (saturated), card overflows cleanly
    // into adjacent left inward band (col 4..8) at full 4×3 height.
    let blocked_rows_1free = (grid.max_rows - 1).max(1);
    let blocked_h_1free =
        (blocked_rows_1free * grid.cell_h + (blocked_rows_1free - 1) * grid.gap_y) as f32;
    let obstacles_1free = vec![
        DesktopObstacle {
            id: "obs_left_full".to_string(),
            kind: SurfaceKind::BuiltinWidget,
            rect: RectF::new(
                grid.left_origin_x as f32,
                grid.usable_top as f32,
                grid.wing_w as f32,
                blocked_h_1free,
            ),
        },
        DesktopObstacle {
            id: "obs_right_full".to_string(),
            kind: SurfaceKind::BuiltinWidget,
            rect: RectF::new(
                grid.right_origin_x as f32,
                grid.usable_top as f32,
                grid.wing_w as f32,
                blocked_h_1free,
            ),
        },
    ];
    let (_, placed_spill) = compute_bento_layout_with_obstacles(
        &cfg.zones,
        &[],
        None,
        &cfg,
        &metrics,
        &obstacles_1free,
    );
    assert_eq!(placed_spill.len(), 1);
    let spill = placed_spill[0];
    assert_eq!((spill.spec.cols, spill.spec.rows), (4, 3));
    assert_eq!(spill.spec.wing, ZoneWing::Free);
    assert_eq!(spill.spec.col, BENTO_WING_COLS);
    let expected_h = 3 * grid.cell_h + 2 * grid.gap_y;
    assert_eq!(spill.layout.logical_h, expected_h);

    // Also verify build_compact_layout_from_spec NEVER shifts logical_y upward over earlier rows
    // when a 4×4 spec is positioned at the bottom row; it anchors at raw_y and trims height cleanly.
    let bottom_4x4 = BentoBoxSpec {
        wing: ZoneWing::Left,
        col: 0,
        row: grid.max_rows - 1,
        cols: 4,
        rows: 4,
        view_mode: BentoViewMode::Grid,
    };
    let lay_4x4 =
        super::bento_grid::build_compact_layout_from_spec(bottom_4x4, BentoCardKind::AutoGroup, &grid);
    let expected_raw_y = grid.usable_top + (grid.max_rows - 1) * (grid.cell_h + grid.gap_y);
    assert_eq!(lay_4x4.logical_y, expected_raw_y);
    assert!(lay_4x4.logical_h >= grid.cell_h);
    assert!(lay_4x4.logical_y + lay_4x4.logical_h <= grid.usable_bottom);
    assert!(lay_4x4.logical_y >= grid.usable_top);
}

#[test]
fn per_card_icon_override_and_bento_grid_parameterization_preserve_defaults() {
    assert_eq!(resolve_effective_icon_size(34, 0), 34);
    assert_eq!(resolve_effective_icon_size(40, 0), 40);
    assert_eq!(resolve_effective_icon_size(40, 26), 40);
    assert_eq!(resolve_effective_icon_size(12, 46), 22);
    assert_eq!(resolve_effective_icon_size(80, 26), 52);
    assert_eq!(resolve_effective_icon_size(0, 46), 34);

    let metrics = test_metrics(1.0);
    let default_cfg = HostConfig::default();
    let vis_default = SpatialVisualState::from_host_config(&default_cfg);
    assert_eq!(vis_default.bento_icon_size, 34);
    assert_eq!(vis_default.bento_magnetic_gap_px, 10);
    assert!(vis_default.bento_show_magnetic_seams);
    assert!((vis_default.flat_center_ratio - 0.30).abs() < 1e-6);
    assert!((vis_default.hover_flatten_ratio - 0.32).abs() < 1e-6);

    let grid_default = compute_bento_grid_metrics(&default_cfg, &metrics);
    assert_eq!(grid_default.cell_w, 68);
    assert_eq!(grid_default.cell_h, 68);
    assert_eq!(grid_default.gap_x, 10);
    assert_eq!(grid_default.gap_y, 10);
    assert!(grid_default.wing_w <= 306);

    let mut custom_cfg = HostConfig::default();
    custom_cfg.bento_icon_size = 46;
    custom_cfg.bento_magnetic_gap_px = 16;
    let grid_custom = compute_bento_grid_metrics(&custom_cfg, &metrics);
    assert_eq!(grid_custom.gap_x, 16);
    assert_eq!(grid_custom.gap_y, 16);
    // Changing icon size scales cell size proportionally via compute_surface_cell_logical_px (46 + 34 = 80)
    assert_eq!(grid_custom.cell_w, 80);
    assert_eq!(grid_custom.cell_h, 80);
}

#[test]
fn coplanar_pose_supports_22deg_trifold_vs_adaptive_and_dynamic_ratios() {
    use crate::desktop_layout::compute_unified_coplanar_pose_with_ratios;
    use deskpilot_glass::{SpatialFoldConfig, SpatialFoldMode};

    // 1. Default anchors match 100%
    let def_cfg = SpatialFoldConfig::default();
    let def_left = compute_unified_coplanar_pose_with_ratios(def_cfg, 180.0, 0.0, 1920.0, 0.0, 0.30, 0.32);
    assert!((def_left.yaw_deg - 10.0).abs() < 1e-5);
    let def_hover = compute_unified_coplanar_pose_with_ratios(def_cfg, 180.0, 0.0, 1920.0, 1.0, 0.30, 0.32);
    assert!((def_hover.yaw_deg - 6.8).abs() < 1e-4);

    // 2. Max angle expanded up to 22.0°
    let steep_cfg = SpatialFoldConfig {
        enabled: true,
        mode: SpatialFoldMode::Adaptive,
        max_angle_deg: 22.0,
        hover_flatten: false,
        prismatic_rim_intensity: 0.78,
    };
    let steep_left = compute_unified_coplanar_pose_with_ratios(steep_cfg, 180.0, 0.0, 1920.0, 1.0, 0.30, 0.50);
    assert!((steep_left.yaw_deg - 22.0).abs() < 1e-4);
    assert!((steep_left.tilt_factor - 1.0).abs() < 1e-5);

    // 3. Adaptive (flat+0.08) vs Trifold (flat+0.10): at nx = -0.39 (cx = 0.305 * 1920 = 585.6),
    //    Adaptive has locked full wing tilt (1.0) so col 2 stays coplanar with col 1, while Trifold
    //    is still ramping; at nx = -0.34 (cx = 633.6), Adaptive is at its smoothstep midpoint.
    let adapt_cfg = SpatialFoldConfig {
        enabled: true,
        mode: SpatialFoldMode::Adaptive,
        max_angle_deg: 10.0,
        hover_flatten: true,
        prismatic_rim_intensity: 0.78,
    };
    let tri_cfg = SpatialFoldConfig {
        mode: SpatialFoldMode::Trifold,
        ..adapt_cfg
    };
    let p_adapt_wing = compute_unified_coplanar_pose_with_ratios(adapt_cfg, 585.6, 0.0, 1920.0, 0.0, 0.30, 0.32);
    let p_tri_ramp = compute_unified_coplanar_pose_with_ratios(tri_cfg, 585.6, 0.0, 1920.0, 0.0, 0.30, 0.32);
    let p_adapt_mid = compute_unified_coplanar_pose_with_ratios(adapt_cfg, 633.6, 0.0, 1920.0, 0.0, 0.30, 0.32);
    assert!((p_adapt_wing.tilt_factor - 1.0).abs() < 1e-5);
    assert!(p_tri_ramp.tilt_factor < 1.0 && p_tri_ramp.tilt_factor > 0.0);
    assert!((p_adapt_mid.tilt_factor - 0.5).abs() < 0.02);

    // 4. Custom flat_center_ratio and hover_flatten_ratio (nx = +0.40 is outside default 0.30 but inside 0.45)
    let p_wide_flat = compute_unified_coplanar_pose_with_ratios(adapt_cfg, 1344.0, 0.0, 1920.0, 0.0, 0.45, 0.50);
    assert_eq!(p_wide_flat.yaw_deg, 0.0);
    let p_deep_hover = compute_unified_coplanar_pose_with_ratios(adapt_cfg, 180.0, 0.0, 1920.0, 1.0, 0.30, 0.50);
    assert!((p_deep_hover.yaw_deg - 5.0).abs() < 1e-4);
}

#[test]
fn wheel_icon_resize_strictly_gated_behind_edit_mode_and_clamped() {
    use super::interact::step_bento_icon_size_from_wheel;

    assert_eq!(step_bento_icon_size_from_wheel(34, 120, false, true), None);
    assert_eq!(step_bento_icon_size_from_wheel(34, -120, false, false), None);
    assert_eq!(step_bento_icon_size_from_wheel(34, 120, true, false), None);
    assert_eq!(step_bento_icon_size_from_wheel(34, 120, true, true), Some(36));
    assert_eq!(step_bento_icon_size_from_wheel(34, -120, true, true), Some(32));
    assert_eq!(step_bento_icon_size_from_wheel(52, 120, true, true), Some(52));
    assert_eq!(step_bento_icon_size_from_wheel(22, -120, true, true), Some(22));
}

#[test]
fn icon_resize_zero_card_shift_dynamic_columns_and_zero_label_clipping() {
    let metrics = test_metrics(1.0);
    let mut cfg_small = HostConfig::default();
    cfg_small.bento_icon_size = 26;
    cfg_small.zones = vec![ZoneConfig {
        id: "dev".into(),
        name: "开发".into(),
        bento_wing: "left".into(),
        bento_col: 0,
        bento_row: 0,
        bento_cols: 4,
        bento_rows: 2,
        bento_view_mode: "grid".into(),
        ..Default::default()
    }];
    let mut cfg_large = cfg_small.clone();
    cfg_large.bento_icon_size = 52;

    let (_, placed_small) =
        compute_bento_layout_with_obstacles(&cfg_small.zones, &[], None, &cfg_small, &metrics, &[]);
    let (_, placed_large) =
        compute_bento_layout_with_obstacles(&cfg_large.zones, &[], None, &cfg_large, &metrics, &[]);
    let ls = placed_small[0].layout;
    let ll = placed_large[0].layout;

    // Top-left origin stays anchored while outer card dimensions scale dynamically with icon cell size
    assert_eq!((ls.logical_x, ls.logical_y), (ll.logical_x, ll.logical_y));
    assert_eq!((ls.logical_w, ls.logical_h), (270, 130));
    assert_eq!((ll.logical_w, ll.logical_h), (374, 182));
    // Larger 52px icons do not exceed small-icon column density and enlarge row height
    assert!(ll.compact_cols <= ls.compact_cols, "52px should not exceed small-icon cols: {} vs {}", ll.compact_cols, ls.compact_cols);
    assert!(ll.cell_h > ls.cell_h + 20, "52px row height must grow generously: {} vs {}", ll.cell_h, ls.cell_h);

    let (pad_x, body_top, body_bottom) = compute_card_body_bounds(&ll, 1.0, 1.0);
    let body_w = ll.logical_w as f32 - pad_x * 2.0;
    let body_h = body_bottom - body_top;
    let m52 = compute_card_icon_grid_layout(body_w, body_h, 52, 10.0, 1.0, 1.0, false);
    assert!((m52.icon_draw - 52.0).abs() < 0.01, "52px icon must not be clamped down: {}", m52.icon_draw);
    // Verify bottom label fits cleanly inside row_h with >= 2px bottom margin (zero clipping)
    let icon_bottom = 3.0 + m52.icon_draw;
    let lbl_top = icon_bottom + 2.0;
    let lbl_avail = m52.row_h - lbl_top - 2.0;
    assert!(lbl_avail >= m52.label_font_px * 1.4, "label space too tight: {lbl_avail}");
    // Vertical scroll enables automatically when 6 items exceed 1 visible row
    assert!(compute_max_scroll_y(&ll, 1.0, 6) > 20.0);
}

#[test]
fn headerless_pure_icon_mode_sharp_corners_and_unlocked_6x5_resize() {
    use super::render::resolve_card_corner_radius;

    // 1. Sharp corners: 0px stays 0.0 for both MultiBox and 1×1 SingleTile
    let cfg_sharp = crate::config::parse_host_config_json(r#"{"BentoCardCornerRadius": 0}"#);
    assert_eq!(cfg_sharp.bento_card_corner_radius, 0);
    let vis_sharp = SpatialVisualState::from_host_config(&cfg_sharp);
    assert_eq!(vis_sharp.bento_card_corner_radius, 0);
    assert_eq!(resolve_card_corner_radius(0, false, 1.0), 0.0);
    assert_eq!(resolve_card_corner_radius(0, true, 1.0), 0.0);
    assert_eq!(resolve_card_corner_radius(0, true, 1.5), 0.0);
    assert!(resolve_card_corner_radius(18, false, 1.0) >= 18.0);
    assert!(resolve_card_corner_radius(8, true, 1.0) >= 5.0);

    // 2. Global + per-card header toggle (`header_h == 0` when hidden)
    let metrics = test_metrics(1.0);
    let mut cfg = HostConfig::default();
    cfg.bento_show_card_headers = false;
    cfg.zones = vec![
        ZoneConfig {
            id: "z_inherit".into(),
            name: "跟随".into(),
            bento_wing: "left".into(),
            bento_col: 0,
            bento_row: 0,
            bento_cols: 4,
            bento_rows: 2,
            bento_header_mode: "inherit".into(),
            ..Default::default()
        },
        ZoneConfig {
            id: "z_force_show".into(),
            name: "强制显示".into(),
            bento_wing: "left".into(),
            bento_col: 0,
            bento_row: 2,
            bento_cols: 4,
            bento_rows: 2,
            bento_header_mode: "show".into(),
            ..Default::default()
        },
        ZoneConfig {
            id: "z_wide_6x5".into(),
            name: "超大工作台".into(),
            bento_wing: "free".into(),
            bento_col: 6,
            bento_row: 0,
            bento_cols: 6,
            bento_rows: 5,
            bento_header_mode: "hide".into(),
            ..Default::default()
        },
    ];

    let (_, placed) =
        compute_bento_layout_with_obstacles(&cfg.zones, &[], None, &cfg, &metrics, &[]);
    assert_eq!(placed.len(), 3);
    assert_eq!(placed[0].layout.header_h, 0, "global hide -> header_h must be 0");
    assert!(placed[1].layout.header_h >= 24, "per-card show overrides global hide");
    assert_eq!(placed[2].layout.header_h, 0, "per-card hide -> header_h must be 0");
    // Unlocked 6×5 size must NOT be clamped to 4×4!
    assert_eq!((placed[2].spec.cols, placed[2].spec.rows), (6, 5));
    assert_eq!((placed[2].layout.bento_cols, placed[2].layout.bento_rows), (6, 5));
    assert_eq!(snap_bento_resize_shape(6.1, 4.9, false), (6, 5));
    assert_eq!(snap_bento_resize_shape(8.0, 4.0, false), (8, 4));
    // Headerless card top strip must not hit Header
    assert_ne!(
        hit_test_card_point(40.0, 4.0, &placed[0].layout, 1.0, 1.0, 0.0, 4, true),
        Some(SpatialHitTarget::Header)
    );
}

#[test]
fn right_wing_strict_mirror_flush_and_drag_nudge_never_flings_across_screen() {
    use crate::desktop_layout::{DesktopObstacle, RectF, SurfaceKind, resolve_non_overlapping_rect};

    let metrics = test_metrics(1.0);
    let mut cfg = HostConfig::default();
    cfg.zones = vec![
        ZoneConfig {
            id: "left_card".into(),
            name: "左翼".into(),
            bento_wing: "left".into(),
            bento_col: 0,
            bento_row: 0,
            bento_cols: 4,
            bento_rows: 2,
            ..Default::default()
        },
        ZoneConfig {
            id: "right_card".into(),
            name: "右翼".into(),
            bento_wing: "right".into(),
            bento_col: 0,
            bento_row: 0,
            bento_cols: 4,
            bento_rows: 2,
            ..Default::default()
        },
    ];
    let (grid, placed) =
        compute_bento_layout_with_obstacles(&cfg.zones, &[], None, &cfg, &metrics, &[]);
    let left_l = placed[0].layout;
    let right_l = placed[1].layout;
    let work_center_x = metrics.work_left + metrics.work_w / 2;
    assert_eq!(left_l.logical_x, metrics.work_left + grid.outer_margin_x);
    assert_eq!(
        right_l.logical_x + right_l.logical_w,
        metrics.work_left + metrics.work_w - grid.outer_margin_x
    );
    assert_eq!(
        left_l.logical_x + (right_l.logical_x + right_l.logical_w),
        2 * work_center_x
    );

    // Dropping a 4×2 box flush at right wing anchors strictly to ZoneWing::Right (col=0)
    let (snap_w, snap_c, snap_r) = snap_screen_point_to_nearest_bento_cell(
        grid.right_origin_x as f32 + 4.0,
        grid.usable_top as f32 + 2.0,
        4,
        2,
        &grid,
    );
    assert_eq!((snap_w, snap_c, snap_r), (ZoneWing::Right, 0, 0));

    // Dropping a 2×2 box one cell inward from the right edge stays ZoneWing::Free (never yanked to Right)
    let near_right_col = grid.total_cols - 3;
    let (nr_w, nr_c, nr_r) = snap_screen_point_to_nearest_bento_cell(
        grid.global_col_to_x(near_right_col),
        grid.usable_top as f32 + 2.0,
        2,
        2,
        &grid,
    );
    assert_eq!((nr_w, nr_c, nr_r), (ZoneWing::Free, near_right_col, 0));

    // Crowded obstacles around desired point must NEVER fling card far away (tight <= 96px nudge cap)
    let work = RectF::new(0.0, 0.0, 1920.0, 1040.0);
    let crowded = vec![
        DesktopObstacle { id: "a".into(), kind: SurfaceKind::BuiltinWidget, rect: RectF::new(100.0, 100.0, 300.0, 240.0) },
        DesktopObstacle { id: "b".into(), kind: SurfaceKind::BuiltinWidget, rect: RectF::new(410.0, 100.0, 300.0, 240.0) },
        DesktopObstacle { id: "c".into(), kind: SurfaceKind::BuiltinWidget, rect: RectF::new(100.0, 350.0, 300.0, 240.0) },
        DesktopObstacle { id: "d".into(), kind: SurfaceKind::BuiltinWidget, rect: RectF::new(410.0, 350.0, 300.0, 240.0) },
    ];
    let desired = RectF::new(260.0, 220.0, 280.0, 200.0);
    let resolved = resolve_non_overlapping_rect(desired, &crowded, work, 1.0);
    let drift = (resolved.x - desired.x).hypot(resolved.y - desired.y);
    assert!(
        drift <= 96.5,
        "card nudge must stay strictly local <= 96px: drift={drift}, resolved={resolved:?}"
    );
}

#[test]
fn init_default_legacy_and_realistic_user_zones_strictly_stay_flush_on_outer_wings() {
    use crate::desktop_layout::{DesktopObstacle, RectF, SurfaceKind};

    let assert_all_flush_outer_wings =
        |label: &str, metrics: &DesktopGridMetrics, grid: &BentoGridMetrics, placed: &[BentoPlacedItem]| {
            let right_edge_expected = metrics.work_left + metrics.work_w - grid.outer_margin_x;
            let mut left_count = 0usize;
            let mut right_count = 0usize;
            for p in placed {
                assert_ne!(
                    p.spec.wing,
                    ZoneWing::Free,
                    "[{label}] default/auto card {:?} leaked into center lane instead of staying on outer wings",
                    p.spec
                );
                assert_ne!(p.spec.wing, ZoneWing::Center);
                match p.spec.wing {
                    ZoneWing::Left => {
                        left_count += 1;
                        assert_eq!(
                            p.layout.logical_x,
                            grid.left_origin_x,
                            "[{label}] left-wing card {:?} must align strictly flush left",
                            p.spec
                        );
                    }
                    ZoneWing::Right => {
                        right_count += 1;
                        assert_eq!(
                            p.layout.logical_x + p.layout.logical_w,
                            right_edge_expected,
                            "[{label}] right-wing card {:?} must align strictly flush right",
                            p.spec
                        );
                    }
                    _ => unreachable!(),
                }
            }
            assert!(
                left_count > 0 && right_count > 0,
                "[{label}] expected cards on both left and right wings (left={left_count}, right={right_count})"
            );
        };

    // 1. Fresh default config initialization (CreateDefaultZones shape, BentoWing="" / BentoCols=0)
    // across both 100% and 125% DPI with horizontal Dock enabled.
    for &dpi in &[1.0f32, 1.25f32] {
        let metrics = test_metrics(dpi);
        let mut cfg = HostConfig::default();
        cfg.dock.enabled = true;
        cfg.dock.orientation = "horizontal".to_string();
        cfg.dock.icon_size = 32;
        cfg.dock.bottom_margin_px = 91;
        cfg.top_system_bar_enabled = true;
        cfg.top_system_bar_hide_native_icons = true;
        cfg.zones = vec![
            make_zone("system", 10, 0, 4, 1),
            make_zone("ecommerce", 0, 0, 4, 3),
            make_zone("design", 0, 3, 4, 3),
            make_zone("dev", 0, 6, 4, 3),
            make_zone("tools", 18, 0, 4, 4),
            make_zone("social", 18, 5, 4, 4),
        ];
        let mut stats = HashMap::new();
        for id in ["ecommerce", "design", "dev", "tools", "social"] {
            stats.insert(id.to_string(), ZoneContentStats { item_count: 11, non_app_count: 1 });
        }
        let (grid, placed) = compute_bento_layout_with_obstacles(
            &cfg.zones,
            &[],
            Some(&stats),
            &cfg,
            &metrics,
            &[],
        );
        assert_eq!(placed.len(), 5, "fresh init must place all 5 non-system zones at dpi={dpi}");
        assert_all_flush_outer_wings(&format!("fresh_default_dpi_{dpi}"), &metrics, &grid, &placed);
    }

    // 2. Legacy CustomPosition=true config without Bento metadata
    {
        let metrics = test_metrics(1.0);
        let mut cfg = HostConfig::default();
        cfg.dock.enabled = true;
        cfg.dock.orientation = "horizontal".to_string();
        cfg.top_system_bar_enabled = true;
        cfg.top_system_bar_hide_native_icons = true;
        let mut zones = vec![
            make_zone("system", 11, 1, 3, 1),
            make_zone("ecommerce", 0, 0, 3, 1),
            make_zone("design", 0, 3, 3, 2),
            make_zone("dev", 0, 6, 4, 3),
            make_zone("tools", 19, 1, 6, 3),
            make_zone("social", 21, 6, 4, 3),
        ];
        for z in &mut zones {
            z.custom_position = true;
        }
        cfg.zones = zones;
        let (grid, placed) =
            compute_bento_layout_with_obstacles(&cfg.zones, &[], None, &cfg, &metrics, &[]);
        assert_eq!(placed.len(), 5);
        assert_all_flush_outer_wings("legacy_custom_position", &metrics, &grid, &placed);
    }

    // 3. Realistic user setup: Left 3 + Right 2 + TopSystemCapsule + DynamicIsland + Dock + bottom-right Calendar
    {
        let metrics = DesktopGridMetrics {
            screen_w: 1920,
            screen_h: 1080,
            work_left: 0,
            work_top: 0,
            work_w: 1920,
            work_h: 1080,
            dpi_scale_x: 1.0,
            dpi_scale_y: 1.0,
            cell_w: 76,
            cell_h: 100,
            grid_origin_x: 16,
            grid_origin_y: 16,
            icon_bounds_offset_x: -14,
            icon_bounds_offset_y: 3,
            icon_bounds_w: 76,
            icon_bounds_h: 90,
            listview_screen_origin_x: 0,
            listview_screen_origin_y: 0,
            top_external_bar_bottom: 0,
        };
        let mut cfg = HostConfig::default();
        cfg.dock.enabled = true;
        cfg.dock.orientation = "horizontal".to_string();
        cfg.dock.icon_size = 32;
        cfg.dock.bottom_margin_px = 91;
        cfg.bento_magnetic_gap_px = 10;
        cfg.top_system_bar_enabled = true;
        cfg.top_system_bar_hide_native_icons = true;
        cfg.zones = vec![
            make_zone("system", 11, 1, 3, 1),
            make_zone("ecommerce", 0, 0, 4, 3),
            make_zone("design", 0, 3, 4, 3),
            make_zone("dev", 0, 6, 4, 3),
            make_zone("tools", 19, 1, 6, 3),
            make_zone("social", 21, 6, 4, 3),
        ];
        let mut stats = HashMap::new();
        for id in ["ecommerce", "design", "dev", "tools", "social"] {
            stats.insert(id.to_string(), ZoneContentStats { item_count: 10, non_app_count: 1 });
        }
        let obstacles = vec![
            DesktopObstacle {
                id: "system:top_capsule".to_string(),
                kind: SurfaceKind::SystemReserved,
                rect: RectF::new(1647.0, 16.0, 220.0, 90.0),
            },
            DesktopObstacle {
                id: "system:dynamic_island".to_string(),
                kind: SurfaceKind::SystemReserved,
                rect: RectF::new(796.0, 10.0, 328.0, 38.0),
            },
            DesktopObstacle {
                id: "system:floating_dock".to_string(),
                kind: SurfaceKind::SystemReserved,
                rect: RectF::new(629.0, 862.0, 661.0, 141.0),
            },
            DesktopObstacle {
                id: "widget:calendar".to_string(),
                kind: SurfaceKind::BuiltinWidget,
                rect: RectF::new(1512.0, 590.0, 348.0, 228.0),
            },
        ];

        let (grid, placed) = compute_bento_layout_with_obstacles(
            &cfg.zones,
            &[],
            Some(&stats),
            &cfg,
            &metrics,
            &obstacles,
        );
        assert_eq!(placed.len(), 5);
        assert_all_flush_outer_wings("realistic_with_calendar_and_system", &metrics, &grid, &placed);
        // Zero overlap with any external obstacle (TopCapsule / Island / Dock / Calendar)
        for p in &placed {
            let r = RectF::new(
                p.layout.logical_x as f32,
                p.layout.logical_y as f32,
                p.layout.logical_w as f32,
                p.layout.logical_h as f32,
            );
            for obs in &obstacles {
                let min_gap = if obs.kind == SurfaceKind::SystemReserved { 4.0 } else { 6.0 };
                assert!(
                    !r.intersects_with_gap(obs.rect, min_gap),
                    "card {:?} overlapped obstacle {}",
                    p.spec,
                    obs.id
                );
            }
        }

        // 4. Explicit user-saved near-right-edge "free" card (col=21) MUST stay strictly locked
        // at Free col=21 across gap changes and obstacle edge grazing (never hijacked to Right).
        cfg.bento_magnetic_gap_px = 4;
        cfg.zones[4].custom_position = true;
        cfg.zones[4].bento_wing = "free".to_string();
        cfg.zones[4].bento_col = 21;
        cfg.zones[4].bento_row = 2;
        cfg.zones[4].bento_cols = 4;
        cfg.zones[4].bento_rows = 3;
        let (_grid_g4, placed_g4) = compute_bento_layout_with_obstacles(
            &cfg.zones,
            &[],
            Some(&stats),
            &cfg,
            &metrics,
            &obstacles,
        );
        let tools_g4 = placed_g4
            .iter()
            .find(|p| p.source == BentoCardSource::Zone(4))
            .expect("tools placed");
        assert_eq!(tools_g4.spec.wing, ZoneWing::Free);
        assert_eq!((tools_g4.spec.col, tools_g4.spec.row), (21, 2));
    }

    // 5. Dragging a Left-wing card onto a Left-wing sibling keeps the sibling on outer wings (never center Free)
    let json = r#"{
        "BentoMagneticGapPx": 10,
        "Zones": [
            { "Id": "a", "Name": "A", "StartCol": 0, "StartRow": 0, "Cols": 4, "Rows": 2, "BentoWing": "left", "BentoCol": 0, "BentoRow": 2, "BentoCols": 4, "BentoRows": 2 },
            { "Id": "b", "Name": "B", "StartCol": 0, "StartRow": 3, "Cols": 4, "Rows": 3, "BentoWing": "left", "BentoCol": 0, "BentoRow": 4, "BentoCols": 4, "BentoRows": 3 },
            { "Id": "c", "Name": "C", "StartCol": 0, "StartRow": 6, "Cols": 4, "Rows": 3, "BentoWing": "left", "BentoCol": 0, "BentoRow": 7, "BentoCols": 4, "BentoRows": 3 }
        ]
    }"#;
    let cfg_move = crate::config::parse_host_config_json(json);
    let metrics = test_metrics(1.0);
    let grid = compute_bento_grid_metrics(&cfg_move, &metrics);
    let updated = apply_bento_box_move_to_config_json(
        json,
        &cfg_move,
        "b",
        ZoneWing::Left,
        0,
        6,
        4,
        3,
        BentoViewMode::Grid,
        &grid,
    )
    .expect("wing drag collision must succeed");
    let after = crate::config::parse_host_config_json(&updated);
    let z_c = after.zones.iter().find(|z| z.id == "c").expect("zone c");
    assert!(
        z_c.bento_wing == "left" || z_c.bento_wing == "right",
        "colliding Left-wing sibling must stay on outer wing, got wing='{}' col={}",
        z_c.bento_wing,
        z_c.bento_col
    );
}

#[test]
fn desktop_glass_text_uses_gpu_gaussian_legible_white_and_concentric_radii_and_utf8_ext_safe() {
    use deskpilot_glass::{OverlayPrimitive, OverlayRichText, OverlayTextAlign};
    use crate::glass::{
        DESKTOP_TEXT_PRIMARY, DESKTOP_TEXT_SHADOW, push_desktop_glass_text,
        resolve_concentric_inner_radius_px, resolve_unified_outer_radius_px,
    };
    use super::render::extract_short_ext_badge;

    // 1. Constant crisp white + single GPU Gaussian shadow (no multi-offset text cloning, no black flip)
    let mut prims: Vec<OverlayPrimitive<'_>> = Vec::new();
    push_desktop_glass_text(
        &mut prims,
        OverlayRichText {
            text: "常用软件".to_string(),
            left: 10.0,
            top: 4.0,
            right: 220.0,
            bottom: 30.0,
            font_size: 12.0,
            bold: true,
            color_argb: DESKTOP_TEXT_PRIMARY,
            align: OverlayTextAlign::Leading,
            valign_top: false,
            wrap: false,
            ellipsis: true,
        },
        1.25,
    );
    assert_eq!(prims.len(), 1, "GPU Gaussian legible text must emit exactly 1 primitive");
    match &prims[0] {
        OverlayPrimitive::LegibleText(lt) => {
            assert_eq!(lt.text.color_argb, DESKTOP_TEXT_PRIMARY);
            assert_eq!(lt.shadow_argb, DESKTOP_TEXT_SHADOW);
            assert!(lt.shadow_blur_px > 1.5 && lt.shadow_offset_y > 0.5);
        }
        _ => panic!("expected OverlayPrimitive::LegibleText"),
    }

    // 2. Unified outer + concentric inner corner radius (0px => strictly 0.0 everywhere)
    assert_eq!(resolve_unified_outer_radius_px(0, 1.0, 300.0, 200.0), 0.0);
    assert_eq!(resolve_concentric_inner_radius_px(0.0, 5.0, 290.0, 30.0), 0.0);
    let outer_8 = resolve_unified_outer_radius_px(8, 1.0, 300.0, 200.0);
    assert!((outer_8 - 8.0).abs() < 1e-4);
    assert!((resolve_concentric_inner_radius_px(outer_8, 3.0, 294.0, 194.0) - 5.0).abs() < 1e-4);
    let outer_18 = resolve_unified_outer_radius_px(18, 1.0, 300.0, 200.0);
    assert!((outer_18 - 18.0).abs() < 1e-4);
    assert!((resolve_concentric_inner_radius_px(outer_18, 8.0, 40.0, 17.0) - 8.5).abs() < 1e-4);

    // 3. Non-ASCII extension must never panic when truncated to 4 chars
    let utf8_item = SpatialZoneItem {
        full_path: r"C:\Desktop\测试.中文扩展名".to_string(),
        label: "测试".to_string(),
        is_dir: false,
        sys_id: None,
        sprite: None,
    };
    assert_eq!(extract_short_ext_badge(&utf8_item), "中文扩展");
}

#[test]
fn manual_near_right_free_drop_and_obstacle_graze_stay_locked_and_siblings_never_cross_wing() {
    use crate::desktop_layout::{DesktopObstacle, RectF, SurfaceKind};

    let metrics = test_metrics(1.0);
    let mut cfg = HostConfig::default();
    cfg.dock.enabled = false;
    let grid = compute_bento_grid_metrics(&cfg, &metrics);

    // 1. User drops a 4×2 box at near-right Free column (1 col inward from flush right edge)
    //    and slightly grazes an external BuiltinWidget obstacle by 2px.
    let target_col = grid.total_cols - 5;
    let drop_x = grid.global_col_to_x(target_col);
    let drop_y = grid.usable_top as f32 + 2.0 * (grid.cell_h + grid.gap_y) as f32;
    let (snap_wing, snap_col, snap_row) =
        snap_screen_point_to_nearest_bento_cell(drop_x, drop_y, 4, 2, &grid);
    assert_eq!((snap_wing, snap_col, snap_row), (ZoneWing::Free, target_col, 2));

    let mut moved_zone = make_zone("manual_near_right", 0, 0, 4, 2);
    moved_zone.custom_position = true;
    moved_zone.bento_wing = snap_wing.as_config_str().to_string();
    moved_zone.bento_col = snap_col;
    moved_zone.bento_row = snap_row;
    moved_zone.bento_cols = 4;
    moved_zone.bento_rows = 2;
    cfg.zones = vec![moved_zone];

    // Grazing obstacle overlapping right edge by 2px (plus 6px margin inflation)
    let card_rect = grid.cell_rect(target_col, 2, 4, 2);
    let grazing_obs = vec![DesktopObstacle {
        id: "widget:graze".to_string(),
        kind: SurfaceKind::BuiltinWidget,
        rect: RectF::new(card_rect.right() - 2.0, card_rect.y, 260.0, 200.0),
    }];

    let (_, placed) = compute_bento_layout_with_obstacles(
        &cfg.zones,
        &[],
        None,
        &cfg,
        &metrics,
        &grazing_obs,
    );
    assert_eq!(placed.len(), 1);
    assert_eq!(placed[0].spec.wing, ZoneWing::Free);
    assert_eq!((placed[0].spec.col, placed[0].spec.row), (target_col, 2));
    assert_eq!(placed[0].layout.logical_x, card_rect.x.round() as i32);
    assert_eq!(placed[0].layout.logical_y, card_rect.y.round() as i32);

    // 2. Saturated Left wing collision: dragging a Free card onto a full Left wing MUST NEVER
    //    fling any Left-wing sibling across the desktop to ZoneWing::Right.
    let saturated_json = r#"{
        "BentoMagneticGapPx": 10,
        "Zones": [
            { "Id": "l1", "Name": "L1", "StartCol": 0, "StartRow": 0, "Cols": 4, "Rows": 4, "CustomPosition": true, "BentoWing": "left", "BentoCol": 0, "BentoRow": 0, "BentoCols": 4, "BentoRows": 4 },
            { "Id": "l2", "Name": "L2", "StartCol": 0, "StartRow": 4, "Cols": 4, "Rows": 4, "CustomPosition": true, "BentoWing": "left", "BentoCol": 0, "BentoRow": 4, "BentoCols": 4, "BentoRows": 4 },
            { "Id": "l3", "Name": "L3", "StartCol": 0, "StartRow": 8, "Cols": 4, "Rows": 4, "CustomPosition": true, "BentoWing": "left", "BentoCol": 0, "BentoRow": 8, "BentoCols": 4, "BentoRows": 4 },
            { "Id": "mover", "Name": "M", "StartCol": 8, "StartRow": 0, "Cols": 4, "Rows": 4, "CustomPosition": true, "BentoWing": "free", "BentoCol": 8, "BentoRow": 0, "BentoCols": 4, "BentoRows": 4 }
        ]
    }"#;
    let cfg_sat = crate::config::parse_host_config_json(saturated_json);
    let grid_sat = compute_bento_grid_metrics(&cfg_sat, &metrics);
    let after_json = apply_bento_box_move_to_config_json(
        saturated_json,
        &cfg_sat,
        "mover",
        ZoneWing::Left,
        0,
        4,
        4,
        4,
        BentoViewMode::Grid,
        &grid_sat,
    )
    .expect("move into saturated left wing must succeed");
    let cfg_after = crate::config::parse_host_config_json(&after_json);
    let l2 = cfg_after.zones.iter().find(|z| z.id == "l2").expect("l2 exists");
    assert_ne!(
        l2.bento_wing,
        "right",
        "colliding left-wing sibling MUST NEVER be flung across screen to right wing"
    );

    // 3. SingleTile 25%-inset center merge hit zone ignores edge pass-by
    assert!(!super::point_in_merge_center_zone(102, 102, 100, 100, 100, 100));
    assert!(super::point_in_merge_center_zone(150, 150, 100, 100, 100, 100));
}

fn assert_pairwise_zero_overlap(placed: &[BentoPlacedItem], context: &str) {
    for i in 0..placed.len() {
        for j in (i + 1)..placed.len() {
            let a = placed[i].layout;
            let b = placed[j].layout;
            assert!(
                !super::bento_grid::compact_layouts_overlap(&a, &b),
                "{context}: cards {i} ({},{},{}x{}) and {j} ({},{},{}x{}) overlapped!",
                a.logical_x,
                a.logical_y,
                a.logical_w,
                a.logical_h,
                b.logical_x,
                b.logical_y,
                b.logical_w,
                b.logical_h,
            );
        }
    }
}

#[test]
fn fresh_init_all_zero_bento_cols_places_five_cards_on_outer_wings_zero_overlap() {
    let metrics = test_metrics(1.0);
    let mut cfg = HostConfig::default();
    cfg.dock.enabled = false;
    cfg.zones = vec![
        make_zone("apps", 0, 0, 4, 3),
        make_zone("docs", 4, 0, 4, 2),
        make_zone("media", 8, 0, 4, 2),
        make_zone("folders", 12, 0, 4, 2),
        make_zone("misc", 16, 0, 4, 1),
    ];
    for z in &mut cfg.zones {
        z.bento_wing.clear();
        z.bento_col = 0;
        z.bento_row = 0;
        z.bento_cols = 0;
        z.bento_rows = 0;
    }

    let (grid, placed) =
        compute_bento_layout_with_obstacles(&cfg.zones, &[], None, &cfg, &metrics, &[]);
    assert_eq!(placed.len(), 5);
    assert_pairwise_zero_overlap(&placed, "fresh_init_5_cards");

    for card in &placed {
        assert!(
            card.spec.wing == ZoneWing::Left || card.spec.wing == ZoneWing::Right,
            "fresh init card {:?} should stay on outer Left/Right wing, got {:?} col={}",
            card.source,
            card.spec.wing,
            card.spec.col
        );
        assert!(
            card.layout.logical_x == grid.left_origin_x
                || card.layout.logical_x == grid.right_origin_x,
            "fresh init card should flush to outer wing origin, got x={}",
            card.layout.logical_x
        );
    }
}

#[test]
fn live_five_card_config_with_dock_91px_and_widgets_stays_zero_overlap_on_outer_wings() {
    let metrics = test_metrics(1.0);
    let mut cfg = HostConfig::default();
    cfg.dock.enabled = true;
    cfg.dock.orientation = "horizontal".to_string();
    cfg.dock.icon_size = 44;
    cfg.dock.bottom_margin_px = 91;
    cfg.top_system_bar_enabled = true;
    cfg.top_system_bar_hide_native_icons = true;

    cfg.zones = vec![
        make_zone("apps", 0, 0, 4, 2),
        make_zone("docs", 0, 2, 4, 2),
        make_zone("games", 0, 4, 4, 2),
        make_zone("tools", 14, 0, 4, 2),
        make_zone("archive", 14, 2, 4, 2),
    ];
    for z in &mut cfg.zones {
        z.bento_wing.clear();
        z.bento_cols = 0;
        z.bento_rows = 0;
    }

    let obstacles = vec![
        // TopSystemBar (center top)
        DesktopObstacle {
            id: "top_system_bar".to_string(),
            kind: SurfaceKind::SystemReserved,
            rect: RectF::new(720.0, 10.0, 480.0, 48.0),
        },
        // DynamicIsland (top center-left)
        DesktopObstacle {
            id: "dynamic_island".to_string(),
            kind: SurfaceKind::BuiltinWidget,
            rect: RectF::new(780.0, 68.0, 360.0, 56.0),
        },
        // Calendar widget (upper center-right)
        DesktopObstacle {
            id: "calendar".to_string(),
            kind: SurfaceKind::BuiltinWidget,
            rect: RectF::new(1160.0, 80.0, 280.0, 260.0),
        },
        // Desktop Organizer panel (center-bottom above dock)
        DesktopObstacle {
            id: "organizer".to_string(),
            kind: SurfaceKind::BuiltinWidget,
            rect: RectF::new(760.0, 660.0, 400.0, 140.0),
        },
    ];

    let (grid, placed) =
        compute_bento_layout_with_obstacles(&cfg.zones, &[], None, &cfg, &metrics, &obstacles);
    assert_eq!(placed.len(), 5);
    assert_pairwise_zero_overlap(&placed, "live_5_cards_dock_91px");

    for card in &placed {
        assert!(
            card.spec.wing == ZoneWing::Left || card.spec.wing == ZoneWing::Right,
            "card {:?} must anchor to outer Left/Right wing, got {:?}",
            card.source,
            card.spec.wing
        );
        assert!(
            card.layout.logical_y + card.layout.logical_h <= grid.usable_bottom,
            "card bottom {} exceeded usable_bottom {}",
            card.layout.logical_y + card.layout.logical_h,
            grid.usable_bottom
        );
    }
}

#[test]
fn short_screen_bottom_compression_never_overlaps_or_inflates_max_rows() {
    let mut metrics = test_metrics(1.0);
    metrics.screen_h = 300;
    metrics.work_h = 260;
    let mut cfg = HostConfig::default();
    cfg.dock.enabled = true;
    cfg.dock.orientation = "horizontal".to_string();
    cfg.dock.icon_size = 44;
    cfg.dock.bottom_margin_px = 91;

    let grid = compute_bento_grid_metrics(&cfg, &metrics);
    let actual_fit_rows = ((grid.usable_h + grid.gap_y) / (grid.cell_h + grid.gap_y)).max(1);
    assert_eq!(
        grid.max_rows, actual_fit_rows,
        "max_rows must never exceed usable_h capacity"
    );
    assert!(grid.max_rows < 4, "expected compressed screen max_rows < 4, got {}", grid.max_rows);

    cfg.zones = vec![
        make_zone("z1", 0, 0, 4, 2),
        make_zone("z2", 0, 2, 4, 2),
        make_zone("z3", 14, 0, 4, 2),
        make_zone("z4", 14, 2, 4, 2),
        make_zone("z5", 0, 4, 4, 2),
    ];
    let (_, placed) =
        compute_bento_layout_with_obstacles(&cfg.zones, &[], None, &cfg, &metrics, &[]);
    assert!(!placed.is_empty());
    assert_pairwise_zero_overlap(&placed, "short_screen_compression");
    for card in &placed {
        assert!(card.layout.logical_y >= grid.usable_top);
        assert!(card.layout.logical_y + card.layout.logical_h <= grid.usable_bottom);
    }
}

#[test]
fn free_canvas_zone_preserves_exact_dip_coords_without_78px_snapping_and_blocks_legacy_overlap() {
    use crate::desktop_layout::{DesktopObstacle, RectF, SurfaceKind};

    let metrics = test_metrics(1.25);
    let mut cfg = HostConfig::default();
    cfg.dock.enabled = false;
    cfg.bento_magnetic_gap_px = 6;

    let mut free_zone = make_zone("free_apps", 0, 0, 4, 2);
    free_zone.free_x = Some(213.0);
    free_zone.free_y = Some(137.0);
    free_zone.free_w = Some(335.0);
    free_zone.free_h = Some(191.0);

    let legacy_zone = make_zone("legacy_docs", 0, 0, 4, 2);
    cfg.zones = vec![free_zone, legacy_zone];

    let dock_obs = DesktopObstacle {
        id: "system:floating_dock".to_string(),
        kind: SurfaceKind::SystemReserved,
        rect: RectF::new(800.0, 1180.0, 600.0, 80.0),
    };
    let (_, placed) = compute_bento_layout_with_obstacles(
        &cfg.zones,
        &[],
        None,
        &cfg,
        &metrics,
        &[dock_obs],
    );
    assert_eq!(placed.len(), 2);
    assert_pairwise_zero_overlap(&placed, "free_plus_legacy");

    let free_placed = placed
        .iter()
        .find(|p| p.source == BentoCardSource::Zone(0))
        .expect("free zone placed");
    let expected_x = (213.0 * 1.25_f32).round() as i32;
    let expected_y = (137.0 * 1.25_f32).round() as i32;
    let expected_w = (335.0 * 1.25_f32).round() as i32;
    let expected_h = (191.0 * 1.25_f32).round() as i32;
    assert_eq!(free_placed.layout.logical_x, expected_x);
    assert_eq!(free_placed.layout.logical_y, expected_y);
    assert_eq!(free_placed.layout.logical_w, expected_w);
    assert_eq!(free_placed.layout.logical_h, expected_h);
    assert!(free_placed.layout.compact_cols >= 3);
}

#[test]
fn eight_way_resize_hit_test_and_geometry_with_obstacle_clamping() {
    use crate::desktop_layout::{DesktopObstacle, RectF, SurfaceKind};

    let layout = CompactZoneLayout {
        logical_x: 200,
        logical_y: 200,
        logical_w: 300,
        logical_h: 200,
        header_h: 32,
        compact_cols: 4,
        cell_w: 70,
        cell_h: 64,
        wing: ZoneWing::Free,
        card_kind: BentoCardKind::AutoGroup,
        bento_col: 0,
        bento_row: 0,
        bento_cols: 4,
        bento_rows: 2,
        view_mode: BentoViewMode::Grid,
    };

    // All 8 directions in edit mode
    assert_eq!(hit_test_card_point(6.0, 6.0, &layout, 1.0, 1.0, 0.0, 8, true), Some(SpatialHitTarget::ResizeEdge(ResizeEdge::NW)));
    assert_eq!(hit_test_card_point(294.0, 6.0, &layout, 1.0, 1.0, 0.0, 8, true), Some(SpatialHitTarget::ResizeEdge(ResizeEdge::NE)));
    assert_eq!(hit_test_card_point(6.0, 194.0, &layout, 1.0, 1.0, 0.0, 8, true), Some(SpatialHitTarget::ResizeEdge(ResizeEdge::SW)));
    assert_eq!(hit_test_card_point(294.0, 194.0, &layout, 1.0, 1.0, 0.0, 8, true), Some(SpatialHitTarget::ResizeEdge(ResizeEdge::SE)));
    assert_eq!(hit_test_card_point(150.0, 4.0, &layout, 1.0, 1.0, 0.0, 8, true), Some(SpatialHitTarget::ResizeEdge(ResizeEdge::N)));
    assert_eq!(hit_test_card_point(150.0, 196.0, &layout, 1.0, 1.0, 0.0, 8, true), Some(SpatialHitTarget::ResizeEdge(ResizeEdge::S)));
    assert_eq!(hit_test_card_point(4.0, 100.0, &layout, 1.0, 1.0, 0.0, 8, true), Some(SpatialHitTarget::ResizeEdge(ResizeEdge::W)));
    assert_eq!(hit_test_card_point(296.0, 100.0, &layout, 1.0, 1.0, 0.0, 8, true), Some(SpatialHitTarget::ResizeEdge(ResizeEdge::E)));
    // Center header still hits Header for whole-card drag
    assert_eq!(hit_test_card_point(150.0, 20.0, &layout, 1.0, 1.0, 0.0, 8, true), Some(SpatialHitTarget::Header));
    // Normal mode disables all 8 resize handles
    assert_eq!(hit_test_card_point(150.0, 4.0, &layout, 1.0, 1.0, 0.0, 8, false), Some(SpatialHitTarget::Header));

    // Geometry: NW drag moves top-left while keeping bottom-right anchored
    let safe = RectF::new(18.0, 18.0, 1884.0, 1000.0);
    let start = RectF::new(200.0, 200.0, 300.0, 200.0);
    let nw = compute_eight_way_resized_rect(start, ResizeEdge::NW, -40.0, -30.0, 100.0, 80.0, safe);
    assert!((nw.x - 160.0).abs() < 0.01 && (nw.y - 170.0).abs() < 0.01);
    assert!((nw.right() - start.right()).abs() < 0.01 && (nw.bottom() - start.bottom()).abs() < 0.01);

    // Clamping against a right-side neighbor obstacle stops East edge flush at exact gap
    let neighbor = DesktopObstacle {
        id: "w_right".to_string(),
        kind: SurfaceKind::BuiltinWidget,
        rect: RectF::new(560.0, 180.0, 200.0, 240.0),
    };
    let expanded_e = compute_eight_way_resized_rect(start, ResizeEdge::E, 120.0, 0.0, 100.0, 80.0, safe);
    let clamped_e = clamp_resized_rect_against_obstacles(
        expanded_e,
        start,
        ResizeEdge::E,
        &[neighbor],
        100.0,
        80.0,
        8.0,
    );
    assert!((clamped_e.right() - 552.0).abs() < 0.01, "expected right edge stopped at 560 - 8 = 552, got {}", clamped_e.right());
}

#[test]
fn spatial_fold_interactive_helper_and_dedup_never_skip_settle_transition() {
    // 1. All 8 boolean combinations of (dragging, resizing, fold_anim_active)
    for dragging in [false, true] {
        for resizing in [false, true] {
            for fold_anim_active in [false, true] {
                assert_eq!(
                    is_spatial_fold_interactive(dragging, resizing, fold_anim_active),
                    dragging || resizing || fold_anim_active
                );
            }
        }
    }

    let mat_a = build_dcomp_wing_fold_matrix(40.0, 80.0, 0.0, 0.0, 1920.0, 1032.0, 10.0)
        .expect("10deg wing fold matrix");
    let mat_b = build_dcomp_wing_fold_matrix(40.0, 80.0, 0.0, 0.0, 1920.0, 1032.0, 6.0)
        .expect("6deg wing fold matrix");

    // 2. First application is never skipped
    assert!(!should_skip_spatial_fold_apply(
        false,
        None,
        None,
        false,
        false
    ));
    assert!(!should_skip_spatial_fold_apply(
        false,
        Some(&mat_a),
        Some(&mat_a),
        false,
        false
    ));

    // 3. Identical matrix + identical interactive state can be deduplicated
    assert!(should_skip_spatial_fold_apply(
        true,
        Some(&mat_a),
        Some(&mat_a),
        false,
        false
    ));
    assert!(should_skip_spatial_fold_apply(
        true,
        Some(&mat_a),
        Some(&mat_a),
        true,
        true
    ));
    assert!(should_skip_spatial_fold_apply(
        true,
        None,
        None,
        false,
        false
    ));

    // 4. CRITICAL: interactive true -> false at IDENTICAL matrix must NEVER be skipped
    // so the settled card always flushes interactive=false before 2x RGSS-8 bake!
    assert!(!should_skip_spatial_fold_apply(
        true,
        Some(&mat_a),
        Some(&mat_a),
        true,
        false
    ));
    assert!(!should_skip_spatial_fold_apply(
        true,
        None,
        None,
        true,
        false
    ));

    // 5. interactive false -> true at identical matrix must NEVER be skipped
    assert!(!should_skip_spatial_fold_apply(
        true,
        Some(&mat_a),
        Some(&mat_a),
        false,
        true
    ));

    // 6. Different matrix with same interactive state must NEVER be skipped
    assert!(!should_skip_spatial_fold_apply(
        true,
        Some(&mat_a),
        Some(&mat_b),
        true,
        true
    ));
    assert!(!should_skip_spatial_fold_apply(
        true,
        Some(&mat_a),
        None,
        false,
        false
    ));
}

#[test]
fn pass2_custom_card_avoids_calendar_and_system_obstacles_and_legacy_startcol_balances_wings() {
    use crate::desktop_layout::{DesktopObstacle, RectF, SurfaceKind};

    let metrics = test_metrics(1.0);
    let mut cfg = HostConfig::default();
    cfg.dock.enabled = false;
    let grid = compute_bento_grid_metrics(&cfg, &metrics);

    // 1. Pass 2 custom_position card directly overlapping Calendar widget must relocate cleanly
    let cal_rect = RectF::new(
        grid.right_origin_x as f32,
        (grid.usable_top + 2 * (grid.cell_h + grid.gap_y)) as f32,
        grid.wing_w as f32,
        (grid.cell_h * 3 + grid.gap_y * 2) as f32,
    );
    let sys_rect = RectF::new(
        grid.right_origin_x as f32,
        grid.usable_top as f32,
        grid.wing_w as f32,
        grid.cell_h as f32,
    );
    let obstacles = vec![
        DesktopObstacle {
            id: "system:top_capsule".to_string(),
            kind: SurfaceKind::SystemReserved,
            rect: sys_rect,
        },
        DesktopObstacle {
            id: "widget:calendar".to_string(),
            kind: SurfaceKind::BuiltinWidget,
            rect: cal_rect,
        },
    ];

    let mut custom_clashing = make_zone("custom_right", 19, 2, 4, 2);
    custom_clashing.custom_position = true;
    custom_clashing.bento_wing = "right".to_string();
    custom_clashing.bento_col = 0;
    custom_clashing.bento_row = 2;
    custom_clashing.bento_cols = 4;
    custom_clashing.bento_rows = 2;

    cfg.zones = vec![custom_clashing];
    let (_, placed_custom) = compute_bento_layout_with_obstacles(
        &cfg.zones,
        &[],
        None,
        &cfg,
        &metrics,
        &obstacles,
    );
    assert_eq!(placed_custom.len(), 1);
    let r = RectF::new(
        placed_custom[0].layout.logical_x as f32,
        placed_custom[0].layout.logical_y as f32,
        placed_custom[0].layout.logical_w as f32,
        placed_custom[0].layout.logical_h as f32,
    );
    assert!(
        !r.intersects_with_gap(cal_rect, 4.0) && !r.intersects_with_gap(sys_rect, 2.0),
        "Pass 2 custom card must not overlap Calendar or SystemReserved: {r:?}"
    );

    // 2. Five auto zones all carrying legacy StartCol=19/21 (empty bento_wing) with Calendar on
    // right wing must balance onto Left & Right wings by actual free grid space (never cram right).
    cfg.zones = vec![
        make_zone("z1", 19, 0, 4, 2),
        make_zone("z2", 21, 2, 4, 2),
        make_zone("z3", 19, 4, 4, 2),
        make_zone("z4", 21, 6, 4, 2),
        make_zone("z5", 19, 8, 4, 2),
    ];
    let (_, placed_bal) = compute_bento_layout_with_obstacles(
        &cfg.zones,
        &[],
        None,
        &cfg,
        &metrics,
        &obstacles,
    );
    assert_eq!(placed_bal.len(), 5);
    assert_pairwise_zero_overlap(&placed_bal, "legacy_startcol_balanced");
    let left_cnt = placed_bal
        .iter()
        .filter(|p| p.spec.wing == ZoneWing::Left)
        .count();
    let right_cnt = placed_bal
        .iter()
        .filter(|p| p.spec.wing == ZoneWing::Right)
        .count();
    assert!(
        left_cnt >= 2 && right_cnt >= 1,
        "legacy StartCol=19/21 with right Calendar must balance onto left wing: left={left_cnt}, right={right_cnt}"
    );
    for p in &placed_bal {
        assert!(
            p.spec.rows >= 2,
            "auto-arranged cards must stay >= 2 rows to prevent 4x1 label clipping: {:?}",
            p.spec
        );
        let pr = RectF::new(
            p.layout.logical_x as f32,
            p.layout.logical_y as f32,
            p.layout.logical_w as f32,
            p.layout.logical_h as f32,
        );
        assert!(!pr.intersects_with_gap(cal_rect, 4.0));
        assert!(!pr.intersects_with_gap(sys_rect, 2.0));
    }

    // 3. Tight 4x1 card (68px height with header) dynamically adapts icon/label metrics so text
    // bottom stays strictly inside body_bottom without PushClip truncation.
    let mut strip = CompactZoneLayout {
        logical_x: grid.left_origin_x,
        logical_y: grid.usable_top,
        logical_w: grid.wing_w,
        logical_h: 68,
        header_h: 22,
        compact_cols: 4,
        cell_w: 68,
        cell_h: 68,
        wing: ZoneWing::Left,
        card_kind: BentoCardKind::AutoGroup,
        bento_col: 0,
        bento_row: 0,
        bento_cols: 4,
        bento_rows: 1,
        view_mode: BentoViewMode::Icons,
    };
    apply_card_inner_layout_metrics(&mut strip, true, 34, 10.0, 1.0, 1.0);
    let (pad_x, body_top, body_bottom) = compute_card_body_bounds(&strip, 1.0, 1.0);
    let body_w = strip.logical_w as f32 - pad_x * 2.0;
    let body_h = body_bottom - body_top;
    let gm = compute_card_icon_grid_layout(body_w, body_h, 34, 10.0, 1.0, 1.0, true);
    let lbl_top = body_top + 3.0 + gm.icon_draw + 2.0;
    let lbl_bottom = (body_top + gm.row_h - 2.0).max(lbl_top + gm.label_font_px * 1.2);
    assert!(
        lbl_bottom <= body_bottom + 0.01,
        "4x1 strip label must not clip below body_bottom: lbl_bottom={lbl_bottom}, body_bottom={body_bottom}"
    );
}

#[test]
fn auto_adapt_layout_false_preserves_saved_positions_with_obstacle_safety() {
    let metrics = test_metrics(1.0);
    let mut cfg = HostConfig::default();
    cfg.dock.enabled = false;
    cfg.auto_adapt_layout = false;

    // Saved zone in center column with 3 rows and only 2 items: with auto_adapt_layout=false,
    // it must NOT be auto-resized to 4x2 or forcibly moved to an outer wing.
    let saved_center = make_zone("saved_center", 10, 3, 4, 3);
    cfg.zones = vec![saved_center];

    let mut stats = HashMap::new();
    stats.insert(
        "saved_center".to_string(),
        ZoneContentStats {
            item_count: 2,
            non_app_count: 0,
        },
    );

    let (_, placed) = compute_bento_layout_with_obstacles(
        &cfg.zones,
        &[],
        Some(&stats),
        &cfg,
        &metrics,
        &[],
    );
    assert_eq!(placed.len(), 1);
    assert_eq!(placed[0].spec.wing, ZoneWing::Free);
    assert_eq!((placed[0].spec.col, placed[0].spec.row), (10, 3));
    assert_eq!((placed[0].spec.cols, placed[0].spec.rows), (4, 3));
}
