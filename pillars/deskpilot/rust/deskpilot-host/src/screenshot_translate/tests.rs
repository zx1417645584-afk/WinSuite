//! Unit tests for pure-Rust screenshot OCR & DeepSeek translation overlay.

use super::*;
use crate::translate_ocr;

#[test]
fn parses_deepseek_endpoints_and_message_content() {
    let p = translate_ocr::parse_https_endpoint("https://api.deepseek.com/v1").unwrap();
    assert_eq!(p, (true, "api.deepseek.com".into(), 443, "/v1/chat/completions".into()));

    let resp = r#"{"choices":[{"message":{"role":"assistant","content":"你好，世界\n第二行"}}]}"#;
    assert_eq!(
        translate_ocr::extract_openai_message_content(resp).as_deref(),
        Some("你好，世界\n第二行")
    );
}

#[test]
fn base64_and_foreign_text_detection_work() {
    assert_eq!(translate_ocr::decode_base64("SGVsbG8=").unwrap(), b"Hello");
    assert!(translate_ocr::has_translatable_foreign_text("Hello world"));
    assert!(!translate_ocr::has_translatable_foreign_text("纯中文测试文本"));
}

#[test]
fn crop_bgra_extracts_exact_subrect() {
    let mut src = vec![0u8; 40 * 40 * 4];
    for px in src.chunks_exact_mut(4) {
        px.copy_from_slice(&[10, 20, 30, 255]);
    }
    let (cw, ch, out) = crop_bgra(&src, 40, 40, 25, 25, 5, 5).unwrap();
    assert_eq!((cw, ch), (20, 20));
    assert_eq!(out.len(), 20 * 20 * 4);
    assert_eq!(&out[0..4], &[10, 20, 30, 255]);
}

#[test]
fn optical_glass_panel_renders_premultiplied_bevel_without_flat_fill() {
    let glass = NativeGlassLib::try_load().unwrap();
    let (rw, rh) = (320i32, 180i32);
    let mut raw = vec![0u8; (rw * rh * 4) as usize];
    for y in 0..rh as usize {
        for x in 0..rw as usize {
            let o = (y * rw as usize + x) * 4;
            raw[o] = ((x * 2) % 255) as u8;
            raw[o + 1] = ((y * 2) % 255) as u8;
            raw[o + 2] = 160;
            raw[o + 3] = 255;
        }
    }
    let mut bank = GlassPlateBank::default();
    let plate = ensure_optical_glass_slot(
        &mut bank.toolbar,
        &mut bank.crisp_scratch,
        &mut bank.blur_scratch_buf,
        &mut bank.blur_scratch,
        &glass,
        false,
        0,
        0,
        &raw,
        rw,
        rh,
        24.0,
        40.0,
        240.0,
        44.0,
        12.0,
    );
    assert_eq!(plate.len(), 240 * 44 * 4);
    for px in plate.chunks_exact(4) {
        assert!(px[0] <= px[3] && px[1] <= px[3] && px[2] <= px[3]);
    }
    // Top rim highlight vs center body must differ (4-stage rolled bevel + refraction!)
    let rim = plate[(120) * 4 + 1];
    let mid = plate[(22 * 240 + 120) * 4 + 1];
    assert_ne!(rim, mid);
}

#[test]
fn pinned_mode_nchittest_passes_through_transparent_padding() {
    let sel = (14.0, 14.0, 314.0, 214.0);
    let tb = (14.0, 224.0, 794.0, 268.0);
    // Inside transparent margin top-left -> HTTRANSPARENT
    assert_eq!(pinned_hit_test(4.0, 4.0, sel, tb, None, None, None), HTTRANSPARENT as isize);
    // Empty space to right of narrow card, above toolbar -> HTTRANSPARENT
    assert_eq!(pinned_hit_test(500.0, 100.0, sel, tb, None, None, None), HTTRANSPARENT as isize);
    // Inside card -> HTCLIENT
    assert_eq!(pinned_hit_test(100.0, 100.0, sel, tb, None, None, None), HTCLIENT as isize);
    // Inside toolbar -> HTCLIENT
    assert_eq!(pinned_hit_test(500.0, 240.0, sel, tb, None, None, None), HTCLIENT as isize);
    // Inside compare panel when open -> HTCLIENT
    let cmp = Some((324.0, 14.0, 624.0, 214.0));
    assert_eq!(pinned_hit_test(500.0, 100.0, sel, tb, cmp, None, None), HTCLIENT as isize);
}

#[test]
fn multi_monitor_clamp_handles_negative_coordinates_without_overflow() {
    // Secondary monitor to the left of primary: [-1920, 0] .. [0, 1040]
    assert_eq!(
        clamp_rect_to_work_area(-1500, 100, 800, 300, -1920, 0, 0, 1040),
        (-1500, 100)
    );
    // Clamp left edge
    assert_eq!(
        clamp_rect_to_work_area(-2200, -50, 800, 300, -1920, 0, 0, 1040),
        (-1920, 0)
    );
    // Clamp right & bottom edge on negative monitor
    assert_eq!(
        clamp_rect_to_work_area(-200, 900, 800, 300, -1920, 0, 0, 1040),
        (-800, 740)
    );
}

#[test]
fn persists_target_lang_losslessly_and_formats_bilingual_text() {
    let cfg = r#"{"Ai":{"ApiKey":"dpapi:AAA"},"Translate":{"SourceLang":"auto","TargetLang":"zh"}}"#;
    let updated = update_translate_target_lang_in_config_json(cfg, "ja").unwrap();
    assert!(updated.contains(r#""TargetLang":"ja""#));
    assert!(updated.contains(r#""ApiKey":"dpapi:AAA""#));

    let no_tr = r#"{"ShowDesktopZoneFrames":true}"#;
    let inserted = update_translate_target_lang_in_config_json(no_tr, "ko").unwrap();
    assert!(inserted.contains(r#""Translate": { "TargetLang": "ko" }"#));

    assert_eq!(
        format_bilingual_text("Hello", "你好"),
        "原文：\nHello\n\n译文：\n你好"
    );
}

#[test]
fn resolve_fresh_translate_config_recovers_disk_ai_key_and_falls_back_when_missing() {
    let unique = format!(
        "deskpilot_tr_cfg_test_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    );
    let dir = std::env::temp_dir().join(unique);
    fs::create_dir_all(&dir).expect("create temp dir");
    let cfg_path = dir.join("config.json");

    // 1. Missing config.json -> cleanly falls back to cached
    let mut cached_ai = AiConfig::default();
    cached_ai.api_key = "sk-cached-fallback".to_string();
    let mut cached_tr = TranslateHotkeyConfig::default();
    cached_tr.target_lang = "en".to_string();
    let (fb_ai, fb_tr) =
        resolve_fresh_translate_config((cached_ai.clone(), cached_tr.clone()), Some(&cfg_path));
    assert_eq!(fb_ai.api_key, "sk-cached-fallback");
    assert_eq!(fb_tr.target_lang, "en");

    // 2. Cached has empty api_key, fresh config.json written on disk -> recovers all AI & translate fields
    fs::write(
        &cfg_path,
        r#"{
            "Ai": {
                "Enabled": true,
                "BaseUrl": "https://api.deepseek.com/v1",
                "ApiKey": "sk-fresh-from-disk",
                "Model": "deepseek-reasoner"
            },
            "Translate": {
                "TargetLang": "ja"
            }
        }"#,
    )
    .expect("write config.json");
    let stale_cached = (AiConfig::default(), TranslateHotkeyConfig::default());
    assert!(stale_cached.0.api_key.is_empty());
    let (fresh_ai, fresh_tr) = resolve_fresh_translate_config(stale_cached, Some(&cfg_path));
    assert!(fresh_ai.enabled);
    assert_eq!(fresh_ai.api_key, "sk-fresh-from-disk");
    assert_eq!(fresh_ai.base_url, "https://api.deepseek.com/v1");
    assert_eq!(fresh_ai.model, "deepseek-reasoner");
    assert_eq!(fresh_tr.target_lang, "ja");

    let _ = fs::remove_dir_all(&dir);
}
