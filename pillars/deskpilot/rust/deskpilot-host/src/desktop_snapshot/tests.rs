use super::*;

fn sample_default_zones() -> Vec<ZoneConfig> {
    vec![
        ZoneConfig {
            id: "system".into(),
            name: "系统核心".into(),
            accent_hex: "#94A3B8".into(),
            start_col: 0,
            start_row: 0,
            cols: 2,
            rows: 3,
            auto_size: true,
            custom_position: false,
            keywords: vec!["chrome".into(), "此电脑".into()],
            extensions: vec![".exe".into()],
            ..Default::default()
        },
        ZoneConfig {
            id: "ecommerce".into(),
            name: "跨境电商".into(),
            accent_hex: "#F59E0B".into(),
            start_col: 0,
            start_row: 4,
            cols: 3,
            rows: 4,
            auto_size: true,
            custom_position: false,
            keywords: vec![
                "紫鸟".into(),
                "superbrowser".into(),
                "amazon".into(),
                "跨境".into(),
                "erp".into(),
            ],
            extensions: vec![".xlsx".into(), ".csv".into()],
            ..Default::default()
        },
        ZoneConfig {
            id: "design".into(),
            name: "视觉设计".into(),
            accent_hex: "#EC4899".into(),
            start_col: 3,
            start_row: 4,
            cols: 3,
            rows: 4,
            auto_size: true,
            custom_position: false,
            keywords: vec![
                "upscayl".into(),
                "美图".into(),
                "photoshop".into(),
                "figma".into(),
            ],
            extensions: vec![".psd".into(), ".png".into()],
            ..Default::default()
        },
        ZoneConfig {
            id: "dev".into(),
            name: "开发 & AI".into(),
            accent_hex: "#38BDF8".into(),
            start_col: 6,
            start_row: 4,
            cols: 3,
            rows: 4,
            auto_size: true,
            custom_position: false,
            keywords: vec![
                "git".into(),
                "visual studio code".into(),
                "vscode".into(),
                "antigravity".into(),
                "cursor".into(),
            ],
            extensions: vec![".rs".into(), ".json".into()],
            ..Default::default()
        },
        ZoneConfig {
            id: "social".into(),
            name: "社交娱乐".into(),
            accent_hex: "#A855F7".into(),
            start_col: 9,
            start_row: 4,
            cols: 3,
            rows: 4,
            auto_size: true,
            custom_position: false,
            keywords: vec![
                "qq".into(),
                "飞书".into(),
                "微信".into(),
                "steam".into(),
                "雷电模拟器".into(),
            ],
            extensions: vec![".mp3".into()],
            ..Default::default()
        },
        ZoneConfig {
            id: "tools".into(),
            name: "效率工具".into(),
            accent_hex: "#10B981".into(),
            start_col: 12,
            start_row: 4,
            cols: 3,
            rows: 4,
            auto_size: true,
            custom_position: false,
            keywords: vec!["chrome".into(), "todesk".into(), "edge".into()],
            extensions: vec![".pdf".into(), ".zip".into()],
            ..Default::default()
        },
    ]
}

fn test_metrics() -> DesktopGridMetrics {
    DesktopGridMetrics {
        screen_w: 1920,
        screen_h: 1080,
        work_left: 0,
        work_top: 0,
        work_w: 1920,
        work_h: 1040,
        dpi_scale_x: 1.0,
        dpi_scale_y: 1.0,
        cell_w: 80,
        cell_h: 100,
        grid_origin_x: 16,
        grid_origin_y: 12,
        icon_bounds_offset_x: -14,
        icon_bounds_offset_y: 3,
        icon_bounds_w: 80,
        icon_bounds_h: 90,
        listview_screen_origin_x: 0,
        listview_screen_origin_y: 0,
        top_external_bar_bottom: 0,
    }
}

#[test]
fn live_syslistview_zone_priority_overrides_keyword_classification() {
    let zones = sample_default_zones();
    let metrics = test_metrics();
    let live_icons = vec![DesktopIconPos {
        index: 0,
        x: 16 + 6 * 80,
        y: 12 + 4 * 100,
        label: "紫鸟".into(),
    }];
    let live_map = build_live_icon_zone_map(&zones, &metrics, &live_icons);
    let empty = HashMap::new();

    assert_eq!(
        classify_desktop_entry(
            r"D:\Users\Admin\Desktop\紫鸟.lnk",
            "紫鸟.lnk",
            "紫鸟",
            false,
            &zones,
            &empty,
            Some(&live_map),
        ),
        "dev"
    );
    assert_eq!(
        classify_desktop_entry(
            r"D:\Users\Admin\Desktop\紫鸟.lnk",
            "紫鸟.lnk",
            "紫鸟",
            false,
            &zones,
            &empty,
            None,
        ),
        "ecommerce"
    );
}

#[test]
fn manual_zone_overrides_win_when_not_in_live_map() {
    let zones = sample_default_zones();
    let mut overrides = HashMap::new();
    overrides.insert(r"d:\users\admin\desktop\紫鸟.lnk".into(), "tools".into());
    overrides.insert(r"shell::virtual\回收站".into(), "dev".into());

    assert_eq!(
        classify_desktop_entry(
            r"D:\Users\Admin\Desktop\紫鸟.lnk",
            "紫鸟.lnk",
            "紫鸟",
            false,
            &zones,
            &overrides,
            None,
        ),
        "tools"
    );
    assert_eq!(
        classify_desktop_entry(
            r"shell::virtual\回收站",
            "回收站",
            "回收站",
            false,
            &zones,
            &overrides,
            None,
        ),
        "dev"
    );
}

#[test]
fn keyword_and_extension_classification_matches_desktop_engine_parity() {
    let zones = sample_default_zones();
    let empty = HashMap::new();

    assert_eq!(classify_desktop_entry(r"C:\Desktop\紫鸟.lnk", "紫鸟.lnk", "紫鸟", false, &zones, &empty, None), "ecommerce");
    assert_eq!(classify_desktop_entry(r"C:\Desktop\Upscayl.lnk", "Upscayl.lnk", "Upscayl", false, &zones, &empty, None), "design");
    assert_eq!(classify_desktop_entry(r"C:\Desktop\美图秀秀批处理.lnk", "美图秀秀批处理.lnk", "美图秀秀批处理", false, &zones, &empty, None), "design");
    assert_eq!(classify_desktop_entry(r"C:\Desktop\Git Bash.lnk", "Git Bash.lnk", "Git Bash", false, &zones, &empty, None), "dev");
    assert_eq!(classify_desktop_entry(r"C:\Desktop\Visual Studio Code.lnk", "Visual Studio Code.lnk", "Visual Studio Code", false, &zones, &empty, None), "dev");
    assert_eq!(classify_desktop_entry(r"C:\Desktop\Antigravity.lnk", "Antigravity.lnk", "Antigravity", false, &zones, &empty, None), "dev");
    assert_eq!(classify_desktop_entry(r"C:\Desktop\QQ.lnk", "QQ.lnk", "QQ", false, &zones, &empty, None), "social");
    assert_eq!(classify_desktop_entry(r"C:\Desktop\飞书.lnk", "飞书.lnk", "飞书", false, &zones, &empty, None), "social");
    assert_eq!(classify_desktop_entry(r"C:\Desktop\Steam.lnk", "Steam.lnk", "Steam", false, &zones, &empty, None), "social");
    assert_eq!(classify_desktop_entry(r"C:\Desktop\雷电模拟器9.lnk", "雷电模拟器9.lnk", "雷电模拟器9", false, &zones, &empty, None), "social");
    assert_eq!(classify_desktop_entry(r"C:\Desktop\Google Chrome.lnk", "Google Chrome.lnk", "Google Chrome", false, &zones, &empty, None), "tools");
    assert_eq!(classify_desktop_entry(r"C:\Desktop\ToDesk.lnk", "ToDesk.lnk", "ToDesk", false, &zones, &empty, None), "tools");
    assert_eq!(classify_desktop_entry(r"C:\Desktop\Default.rdp", "Default.rdp", "Default.rdp", false, &zones, &empty, None), "tools");
    assert_eq!(classify_desktop_entry(r"C:\Desktop\报表.xlsx", "报表.xlsx", "报表.xlsx", false, &zones, &empty, None), "ecommerce");
    assert_eq!(classify_desktop_entry(r"C:\Desktop\海报.png", "海报.png", "海报.png", false, &zones, &empty, None), "design");
    assert_eq!(classify_desktop_entry("shell:MyComputerFolder", "此电脑", "此电脑", false, &zones, &empty, None), "system");
}

#[test]
fn pe_metadata_and_url_protocol_classify_unfamiliar_apps_across_pcs() {
    let zones = sample_default_zones();
    let empty = HashMap::new();

    // Unfamiliar app name "MyLauncher" with JetBrains PE CompanyName -> "dev"
    let jb_pe = PeVersionInfo {
        company: "JetBrains s.r.o.".into(),
        product: "RustRover".into(),
        description: "Integrated Development Environment".into(),
    };
    assert_eq!(
        classify_desktop_entry_with_meta(
            r"C:\Desktop\MyLauncher.lnk",
            "MyLauncher.lnk",
            "MyLauncher",
            false,
            &zones,
            &empty,
            None,
            None,
            r"D:\Programs\JetBrains\RustRover\bin\rustrover64.exe",
            "",
            &jb_pe,
            None,
            &[],
        ),
        "dev"
    );

    // Unfamiliar app name "Studio" with Adobe PE CompanyName -> "design"
    let adobe_pe = PeVersionInfo {
        company: "Adobe Inc.".into(),
        product: "Creative Tool".into(),
        description: "Photo Editor".into(),
    };
    assert_eq!(
        classify_desktop_entry_with_meta(
            r"C:\Desktop\Studio.lnk",
            "Studio.lnk",
            "Studio",
            false,
            &zones,
            &empty,
            None,
            None,
            r"E:\Adobe\PS\app.exe",
            "",
            &adobe_pe,
            None,
            &[],
        ),
        "design"
    );

    // Steam .url game -> "social", except Wallpaper Engine -> "tools"
    assert_eq!(
        classify_desktop_entry_with_meta(
            r"C:\Desktop\Cyberpunk.url",
            "Cyberpunk.url",
            "Cyberpunk",
            false,
            &zones,
            &empty,
            None,
            Some("steam://rungameid/1091500"),
            "",
            "",
            &PeVersionInfo::default(),
            None,
            &[],
        ),
        "social"
    );
    assert_eq!(
        classify_desktop_entry_with_meta(
            r"C:\Desktop\Wallpaper Engine.url",
            "Wallpaper Engine.url",
            "Wallpaper Engine",
            false,
            &zones,
            &empty,
            None,
            Some("steam://rungameid/431960"),
            "",
            "",
            &PeVersionInfo::default(),
            None,
            &[],
        ),
        "tools"
    );

    // Custom user zones (completely different IDs!) dynamically match via Keywords & PE haystack
    let custom_zones = vec![
        ZoneConfig {
            id: "finance".into(),
            name: "财务报表".into(),
            accent_hex: "#22C55E".into(),
            start_col: 0,
            start_row: 0,
            cols: 3,
            rows: 3,
            auto_size: true,
            custom_position: false,
            keywords: vec!["kingdee".into(), "金蝶".into()],
            extensions: vec![".kds".into()],
            ..Default::default()
        },
        ZoneConfig {
            id: "study".into(),
            name: "学习资料".into(),
            accent_hex: "#38BDF8".into(),
            start_col: 3,
            start_row: 0,
            cols: 3,
            rows: 3,
            auto_size: true,
            custom_position: false,
            keywords: vec!["anki".into(), "obsidian".into()],
            extensions: vec![".apkg".into()],
            ..Default::default()
        },
    ];
    let pe_kd = PeVersionInfo {
        company: "Kingdee Software".into(),
        product: "Cloud ERP".into(),
        description: "".into(),
    };
    assert_eq!(
        classify_desktop_entry_with_meta(
            r"C:\Desktop\财务客户端.lnk",
            "财务客户端.lnk",
            "财务客户端",
            false,
            &custom_zones,
            &empty,
            None,
            None,
            "",
            "",
            &pe_kd,
            None,
            &[],
        ),
        "finance"
    );
    assert_eq!(
        classify_desktop_entry(
            r"C:\Desktop\英语单词.apkg",
            "英语单词.apkg",
            "英语单词.apkg",
            false,
            &custom_zones,
            &empty,
            None,
        ),
        "study"
    );
}

#[test]
fn lnk_binary_parser_extracts_unicode_linkinfo_and_comment() {
    // Construct a valid minimal MS-SHLLINK binary with HasLinkInfo (0x2) | HasName (0x4) | IsUnicode (0x80)
    let mut buf = vec![0u8; 76];
    buf[0..4].copy_from_slice(&0x4Cu32.to_le_bytes());
    buf[20..24].copy_from_slice(&(0x0002u32 | 0x0004 | 0x0080).to_le_bytes());

    // LinkInfo with HeaderSize = 0x24 (Unicode LocalBasePath)
    let target = r"D:\Apps\Visual Studio Code\Code.exe";
    let target_u16: Vec<u16> = target.encode_utf16().chain(std::iter::once(0)).collect();
    let li_hdr_size = 0x24u32;
    let li_size = li_hdr_size + (target_u16.len() * 2) as u32;
    let mut li = vec![0u8; li_size as usize];
    li[0..4].copy_from_slice(&li_size.to_le_bytes());
    li[4..8].copy_from_slice(&li_hdr_size.to_le_bytes());
    li[28..32].copy_from_slice(&li_hdr_size.to_le_bytes()); // LocalBasePathOffsetUnicode
    for (i, w) in target_u16.iter().enumerate() {
        li[li_hdr_size as usize + i * 2..li_hdr_size as usize + i * 2 + 2]
            .copy_from_slice(&w.to_le_bytes());
    }
    buf.extend_from_slice(&li);

    // StringData: Name (Comment) in UTF-16LE
    let comment = "Code Editor";
    let comment_u16: Vec<u16> = comment.encode_utf16().collect();
    buf.extend_from_slice(&(comment_u16.len() as u16).to_le_bytes());
    for w in comment_u16 {
        buf.extend_from_slice(&w.to_le_bytes());
    }

    let parsed = parse_lnk_metadata_bytes(&buf, None);
    assert_eq!(parsed.target_path, target);
    assert_eq!(parsed.comment, comment);
}

#[test]
fn folder_content_classifier_detects_dev_design_and_ecommerce_dirs() {
    let zones = sample_default_zones();
    let empty = HashMap::new();
    let base = std::env::temp_dir().join(format!("dp_folder_cls_{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);

    // 1. Dev repo folder (contains Cargo.toml)
    let dev_dir = base.join("RandomProj");
    fs::create_dir_all(&dev_dir).unwrap();
    fs::write(dev_dir.join("Cargo.toml"), "[package]").unwrap();
    assert_eq!(
        classify_desktop_entry(
            &dev_dir.to_string_lossy(),
            "RandomProj",
            "RandomProj",
            true,
            &zones,
            &empty,
            None,
        ),
        "dev"
    );

    // 2. Design folder (contains 3 PNGs)
    let design_dir = base.join("新建文件夹777");
    fs::create_dir_all(&design_dir).unwrap();
    fs::write(design_dir.join("a.png"), b"1").unwrap();
    fs::write(design_dir.join("b.png"), b"2").unwrap();
    fs::write(design_dir.join("c.jpg"), b"3").unwrap();
    assert_eq!(
        classify_desktop_entry(
            &design_dir.to_string_lossy(),
            "新建文件夹777",
            "新建文件夹777",
            true,
            &zones,
            &empty,
            None,
        ),
        "design"
    );

    // 3. Ecommerce spreadsheets folder
    let ecom_dir = base.join("已做表格");
    fs::create_dir_all(&ecom_dir).unwrap();
    fs::write(ecom_dir.join("order1.xlsx"), b"1").unwrap();
    fs::write(ecom_dir.join("order2.csv"), b"2").unwrap();
    assert_eq!(
        classify_desktop_entry(
            &ecom_dir.to_string_lossy(),
            "已做表格",
            "已做表格",
            true,
            &zones,
            &empty,
            None,
        ),
        "ecommerce"
    );

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn files_tab_item_separates_folders_and_data_files_from_apps() {
    assert!(is_files_tab_item(true, ""));
    assert!(is_files_tab_item(false, "xlsx"));
    assert!(is_files_tab_item(false, ".txt"));
    assert!(is_files_tab_item(false, "zip"));
    assert!(is_files_tab_item(false, "png"));
    assert!(!is_files_tab_item(false, "lnk"));
    assert!(!is_files_tab_item(false, ".exe"));
    assert!(!is_files_tab_item(false, "rdp"));
    assert!(!is_files_tab_item(false, "url"));
    assert!(!is_files_tab_item(false, "bat"));
}

#[test]
fn design_media_formats_and_manual_group_skip_match_csharp() {
    let mut zones = sample_default_zones();
    // Put a manual_group zone FIRST in the list with broad keywords/extensions
    zones.insert(
        0,
        ZoneConfig {
            id: "bento_group_1".into(),
            name: "手动组合".into(),
            bento_group_kind: "manual_group".into(),
            keywords: vec!["photo".into(), "misc".into()],
            extensions: vec![".xyz".into()],
            ..Default::default()
        },
    );
    let empty = HashMap::new();

    for fname in [
        "IMG_001.heic",
        "IMG_002.HEIC",
        "hero.avif",
        "photo.jfif",
        "scan.tif",
        "poster.TIFF",
    ] {
        let path = format!(r"C:\Desktop\{fname}");
        assert_eq!(
            classify_desktop_entry(&path, fname, fname, false, &zones, &empty, None),
            "design",
            "expected {fname} to classify into design"
        );
    }

    // Unmatched custom extension must NOT fall into manual_group even if it's first or matches extension/keyword
    assert_eq!(
        classify_desktop_entry(
            r"C:\Desktop\misc_item.xyz",
            "misc_item.xyz",
            "misc_item.xyz",
            false,
            &zones,
            &empty,
            None,
        ),
        "tools"
    );

    // Explicit manual override MUST still route into manual_group
    let mut overrides = HashMap::new();
    overrides.insert(r"c:\desktop\misc_item.xyz".to_string(), "bento_group_1".to_string());
    assert_eq!(
        classify_desktop_entry(
            r"C:\Desktop\misc_item.xyz",
            "misc_item.xyz",
            "misc_item.xyz",
            false,
            &zones,
            &overrides,
            None,
        ),
        "bento_group_1"
    );
}

#[test]
fn preferred_icon_px_image_extensions_and_rounded_thumbnail_scaling() {
    assert_eq!(preferred_desktop_icon_extract_px(1.0), 64);
    assert_eq!(preferred_desktop_icon_extract_px(1.25), 80);
    assert_eq!(preferred_desktop_icon_extract_px(1.5), 96);
    assert_eq!(preferred_desktop_icon_extract_px(2.0), 96);
    assert_eq!(preferred_desktop_icon_extract_px(0.0), 64);

    for ext in [
        ".png", ".JPG", "jpeg", ".webp", ".bmp", ".gif", ".jfif", ".tif", ".tiff", ".heic",
        ".avif", ".ico",
    ] {
        assert!(is_thumbnail_image_ext(ext), "expected {ext} to be thumbnail image ext");
    }
    assert!(!is_thumbnail_image_ext(".lnk"));
    assert!(!is_thumbnail_image_ext(".pdf"));
    assert!(is_thumbnail_image_path(r"C:\Users\Me\Desktop\photo.WEBP"));
    assert!(!is_thumbnail_image_path(r"C:\Users\Me\Desktop\notes.txt"));

    // Landscape 200x100 solid coral PBGRA -> centered aspect-preserving 64x64 rounded thumbnail
    let (sw, sh) = (200i32, 100i32);
    let mut src = vec![0u8; (sw * sh * 4) as usize];
    for px in src.chunks_exact_mut(4) {
        px[0] = 80;  // B
        px[1] = 140; // G
        px[2] = 240; // R
        px[3] = 255; // A
    }
    let sp = scale_and_round_thumbnail_pbgra(&src, sw, sh, 64).expect("scaled thumbnail");
    assert_eq!((sp.w, sp.h), (64, 64));
    // Top-left slot corner & top letterbox band must stay transparent (aspect ratio preserved!)
    assert_eq!(sp.pbgra[3], 0);
    assert_eq!(sp.pbgra[((2 * 64 + 32) * 4) + 3], 0);
    // Center pixel must be opaque coral
    let center_off = ((32 * 64 + 32) * 4) as usize;
    assert_eq!(sp.pbgra[center_off + 3], 255);
    assert!(sp.pbgra[center_off + 2] >= 235);
    // PBGRA invariant across every pixel
    assert!(
        sp.pbgra
            .chunks_exact(4)
            .all(|c| c[0] <= c[3] && c[1] <= c[3] && c[2] <= c[3]),
        "thumbnail must preserve premultiplied BGRA invariant"
    );
}
