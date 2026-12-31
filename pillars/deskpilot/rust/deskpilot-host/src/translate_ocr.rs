//! High-precision Pure-Rust Windows OCR (adaptive 1.8x-3.0x super-sampling, edge padding,
//! dark-UI contrast inversion, word bounding-box extraction, UI icon token stripping,
//! CJK spacing normalization) + DeepSeek block-aligned JSON translation & AI Summarize/Polish.
//!
//! 1:1 port of `WindowsOcrService.cs`, `DeepSeekTranslateService.cs`, and
//! `ScreenshotTranslatePopupWindow.Renderer.cs`.

use std::ffi::c_void;
use std::ptr::{null, null_mut};

use deskpilot_glass::measure_text_size;
use windows::Globalization::Language;
use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::DataWriter;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows_sys::Win32::Foundation::{HLOCAL, LocalFree};
use windows_sys::Win32::Networking::WinHttp::{
    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_QUERY_FLAG_NUMBER,
    WINHTTP_QUERY_STATUS_CODE, WinHttpAddRequestHeaders, WinHttpCloseHandle, WinHttpConnect,
    WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable, WinHttpQueryHeaders,
    WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetTimeouts,
};
use windows_sys::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptUnprotectData,
};

use crate::config::{AiConfig, TranslateHotkeyConfig};
use crate::desktop::to_wide_z;

pub const SOURCE_LANGUAGES: &[(&str, &str)] = &[
    ("auto", "自动检测"),
    ("en", "英语"),
    ("zh", "简体中文"),
    ("zh-tw", "繁体中文"),
    ("ja", "日语"),
    ("ko", "韩语"),
    ("fr", "法语"),
    ("de", "德语"),
    ("es", "西班牙语"),
    ("ru", "俄语"),
];

pub const TARGET_LANGUAGES: &[(&str, &str)] = &[
    ("auto", "智能互译"),
    ("zh", "简体中文"),
    ("zh-tw", "繁体中文"),
    ("en", "英语"),
    ("ja", "日语"),
    ("ko", "韩语"),
    ("fr", "法语"),
    ("de", "德语"),
    ("es", "西班牙语"),
    ("ru", "俄语"),
];

pub fn get_compact_language_label(code: &str, for_target: bool) -> &'static str {
    match code.trim().to_ascii_lowercase().as_str() {
        "" => if for_target { "简体中文" } else { "自动检测" },
        "auto" => if for_target { "智能互译" } else { "自动检测" },
        "zh" | "zh-cn" | "zh-hans" => "简体中文",
        "zh-tw" | "zh-hant" => "繁体中文",
        "en" | "en-us" | "en-gb" => "英语",
        "ja" | "jp" | "ja-jp" => "日语",
        "ko" | "kr" | "ko-kr" => "韩语",
        "fr" | "fr-fr" => "法语",
        "de" | "de-de" => "德语",
        "es" | "es-es" => "西班牙语",
        "ru" | "ru-ru" => "俄语",
        "tl" | "fil" => "菲律宾语",
        _ => if for_target { "简体中文" } else { "自动检测" },
    }
}

#[derive(Debug, Clone)]
pub struct OcrTextBlock {
    pub id: usize,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub avg_line_height: f32,
    pub line_count: usize,
    pub text: String,
    pub translated_text: String,
    // Pre-computed in-place overlay rendering layout (in crop pixel coordinates)
    pub should_paint: bool,
    pub bg_argb: u32,
    pub fg_argb: u32,
    pub erase_rect: (f32, f32, f32, f32),
    pub ext_bg_rect: Option<(f32, f32, f32, f32)>,
    pub draw_rect: (f32, f32, f32, f32),
    pub font_size: f32,
    pub center_align: bool,
    pub single_line: bool,
}

#[derive(Debug, Clone)]
pub struct BlockTranslateOutcome {
    pub detected_lang: String,
    #[allow(dead_code)]
    pub effective_target: String,
    pub blocks: Vec<OcrTextBlock>,
    pub original_text: String,
    pub translated_text: String,
}

#[derive(Debug, Clone)]
struct RawOcrWord {
    text: String,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

#[derive(Debug, Clone)]
struct RawOcrLine {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    text: String,
}

#[inline]
pub fn is_cjk_or_full_width(ch: char) -> bool {
    let cp = ch as u32;
    (0x4E00..=0x9FFF).contains(&cp)
        || (0x3400..=0x4DBF).contains(&cp)
        || (0x3000..=0x303F).contains(&cp)
        || (0x3040..=0x30FF).contains(&cp)
        || (0xAC00..=0xD7AF).contains(&cp)
        || (0xFF00..=0xFFEF).contains(&cp)
}

fn should_insert_space(prev_last: char, cur_first: char) -> bool {
    if is_cjk_or_full_width(prev_last) && is_cjk_or_full_width(cur_first) {
        return false;
    }
    if matches!(
        cur_first,
        '.' | ',' | ';' | ':' | '!' | '?' | ')' | ']' | '}' | '！' | '？' | '，' | '。' | '；' | '：' | '、' | '）' | '】' | '》'
    ) {
        return false;
    }
    if matches!(prev_last, '(' | '[' | '{') {
        return false;
    }
    true
}

/// Cleans spurious spaces Windows zh-Hans OCR inserts between CJK characters
/// while preserving normal spaces between Latin words and numbers.
pub fn normalize_line_text(words: &[String]) -> String {
    let mut out = String::new();
    for w in words {
        let cur = w.trim();
        if cur.is_empty() {
            continue;
        }
        if let (Some(prev_last), Some(cur_first)) = (out.chars().last(), cur.chars().next()) {
            if should_insert_space(prev_last, cur_first) {
                out.push(' ');
            }
        }
        out.push_str(cur);
    }
    out.trim().to_string()
}

fn is_likely_leading_ui_icon_token(text: &str) -> bool {
    let t = text.trim();
    let cnt = t.chars().count();
    if cnt == 0 || cnt > 2 {
        return false;
    }
    if cnt == 2 {
        return matches!(t, "()" | "[]" | "{}" | "->" | ">>" | "::" | "..");
    }
    let Some(c) = t.chars().next() else {
        return false;
    };
    if is_cjk_or_full_width(c) {
        return false;
    }
    if matches!(
        c,
        '@' | '©' | '®' | '•' | '·' | '*' | '+' | '-' | '>'
            | '○' | '●' | '◎' | '□' | '■' | '▪' | '▫'
            | '✓' | '✔' | '✕' | '✖' | '◇' | '◆' | '△' | '▶' | '▷'
            | '☆' | '★' | 'O' | 'o' | '0' | 'Q' | 'V' | 'v' | 'C' | 'c'
    ) {
        return true;
    }
    !c.is_alphanumeric()
}

fn score_ocr_lines(lines: &[RawOcrLine]) -> f64 {
    let mut score = 0.0;
    for l in lines {
        for c in l.text.chars() {
            if is_cjk_or_full_width(c) {
                score += 2.0;
            } else if c.is_alphanumeric() {
                score += 1.0;
            }
        }
    }
    score
}

pub fn average_luma(bgra: &[u8]) -> f64 {
    if bgra.is_empty() {
        return 128.0;
    }
    let step = (bgra.len() / 4 / 256).max(1);
    let mut sum = 0.0;
    let mut cnt = 0usize;
    let mut i = 0usize;
    while i * 4 + 3 < bgra.len() {
        let o = i * 4;
        sum += 0.299 * bgra[o + 2] as f64 + 0.587 * bgra[o + 1] as f64 + 0.114 * bgra[o] as f64;
        cnt += 1;
        i += step;
    }
    if cnt > 0 { sum / cnt as f64 } else { 128.0 }
}

fn sample_edge_bgra(src: &[u8], w: i32, h: i32) -> [u8; 4] {
    if w <= 0 || h <= 0 || src.len() < (w as usize * h as usize * 4) {
        return [255, 255, 255, 255];
    }
    let step_x = (w / 16).max(1);
    let step_y = (h / 16).max(1);
    let mut sb = 0u64;
    let mut sg = 0u64;
    let mut sr = 0u64;
    let mut cnt = 0u64;
    let stride = w as usize * 4;

    let mut x = 0;
    while x < w {
        let o1 = x as usize * 4;
        let o2 = (h as usize - 1) * stride + x as usize * 4;
        sb += src[o1] as u64 + src[o2] as u64;
        sg += src[o1 + 1] as u64 + src[o2 + 1] as u64;
        sr += src[o1 + 2] as u64 + src[o2 + 2] as u64;
        cnt += 2;
        x += step_x;
    }
    let mut y = 0;
    while y < h {
        let o1 = y as usize * stride;
        let o2 = y as usize * stride + (w as usize - 1) * 4;
        sb += src[o1] as u64 + src[o2] as u64;
        sg += src[o1 + 1] as u64 + src[o2 + 1] as u64;
        sr += src[o1 + 2] as u64 + src[o2 + 2] as u64;
        cnt += 2;
        y += step_y;
    }
    if cnt == 0 {
        [255, 255, 255, 255]
    } else {
        [(sb / cnt) as u8, (sg / cnt) as u8, (sr / cnt) as u8, 255]
    }
}

/// Adaptive 1.8x-3.0x bilinear super-sampling + 24px edge-color padding + optional dark-UI inversion
/// with 1.15x contrast boost (1:1 port of `WindowsOcrService.PrepareOcrPngBytes`).
pub fn prepare_upsampled_ocr_bgra(
    src: &[u8],
    sw: i32,
    sh: i32,
    invert_contrast: bool,
) -> (i32, i32, f64, i32, Vec<u8>) {
    let max_dim = sw.max(sh).max(1);
    let mut scale = if max_dim <= 420 {
        3.0f64
    } else if max_dim <= 900 {
        2.4f64
    } else if max_dim <= 1400 {
        1.8f64
    } else {
        1.0f64
    };
    const MAX_ALLOWED_DIM: f64 = 2500.0;
    if (max_dim as f64) * scale > MAX_ALLOWED_DIM {
        scale = (MAX_ALLOWED_DIM / (max_dim as f64)).max(1.0);
    }

    let pad_px = 24i32;
    let scaled_w = ((sw as f64) * scale).round().max(1.0) as i32;
    let scaled_h = ((sh as f64) * scale).round().max(1.0) as i32;
    let out_w = scaled_w + pad_px * 2;
    let out_h = scaled_h + pad_px * 2;

    let mut edge = sample_edge_bgra(src, sw, sh);
    if invert_contrast {
        edge[0] = 255 - edge[0];
        edge[1] = 255 - edge[1];
        edge[2] = 255 - edge[2];
    }

    let mut out = vec![0u8; (out_w as usize) * (out_h as usize) * 4];
    for px in out.chunks_exact_mut(4) {
        px.copy_from_slice(&edge);
    }

    let inv_sx = (sw as f64) / (scaled_w as f64);
    let inv_sy = (sh as f64) / (scaled_h as f64);
    let sw_u = sw as usize;
    let sh_u = sh as usize;
    let out_w_u = out_w as usize;

    let apply_inv = |v: f64| -> u8 {
        if !invert_contrast {
            v.round().clamp(0.0, 255.0) as u8
        } else {
            // Invert + 1.15x gentle contrast boost around midpoint
            let inv = 255.0 - v;
            let boosted = (inv - 127.5) * 1.15 + 127.5;
            boosted.round().clamp(0.0, 255.0) as u8
        }
    };

    for dy in 0..scaled_h {
        let fy = ((dy as f64 + 0.5) * inv_sy - 0.5).clamp(0.0, (sh - 1).max(0) as f64);
        let y0 = fy.floor() as usize;
        let y1 = (y0 + 1).min(sh_u - 1);
        let ty = fy - y0 as f64;
        let wy0 = 1.0 - ty;
        let dst_row = ((dy + pad_px) as usize) * out_w_u;

        for dx in 0..scaled_w {
            let fx = ((dx as f64 + 0.5) * inv_sx - 0.5).clamp(0.0, (sw - 1).max(0) as f64);
            let x0 = fx.floor() as usize;
            let x1 = (x0 + 1).min(sw_u - 1);
            let tx = fx - x0 as f64;
            let wx0 = 1.0 - tx;

            let i00 = (y0 * sw_u + x0) * 4;
            let i10 = (y0 * sw_u + x1) * 4;
            let i01 = (y1 * sw_u + x0) * 4;
            let i11 = (y1 * sw_u + x1) * 4;

            let w00 = wx0 * wy0;
            let w10 = tx * wy0;
            let w01 = wx0 * ty;
            let w11 = tx * ty;

            let b = src[i00] as f64 * w00 + src[i10] as f64 * w10 + src[i01] as f64 * w01 + src[i11] as f64 * w11;
            let g = src[i00 + 1] as f64 * w00 + src[i10 + 1] as f64 * w10 + src[i01 + 1] as f64 * w01 + src[i11 + 1] as f64 * w11;
            let r = src[i00 + 2] as f64 * w00 + src[i10 + 2] as f64 * w10 + src[i01 + 2] as f64 * w01 + src[i11 + 2] as f64 * w11;

            let doff = (dst_row + (dx + pad_px) as usize) * 4;
            out[doff] = apply_inv(b);
            out[doff + 1] = apply_inv(g);
            out[doff + 2] = apply_inv(r);
            out[doff + 3] = 255;
        }
    }

    (out_w, out_h, scale, pad_px, out)
}

fn find_best_ocr_engine(preferred_source_lang: &str) -> Result<OcrEngine, String> {
    let pref = preferred_source_lang.trim().to_ascii_lowercase();
    let mut installed = Vec::new();
    if let Ok(langs) = OcrEngine::AvailableRecognizerLanguages() {
        let count = langs.Size().unwrap_or(0);
        for i in 0..count {
            if let Ok(l) = langs.GetAt(i) {
                if let Ok(tag) = l.LanguageTag() {
                    let s = tag.to_string();
                    if !s.is_empty() {
                        installed.push(s);
                    }
                }
            }
        }
    }

    let pick_prefix = |prefixes: &[&str]| -> Option<String> {
        for p in prefixes {
            if let Some(hit) = installed
                .iter()
                .find(|t| t.to_ascii_lowercase().starts_with(&p.to_ascii_lowercase()))
            {
                return Some(hit.clone());
            }
        }
        None
    };

    let matched = match pref.as_str() {
        "zh" | "zh-cn" | "zh-hans" => pick_prefix(&["zh-Hans", "zh-CN"]),
        "zh-tw" | "zh-hant" => pick_prefix(&["zh-Hant", "zh-TW"]),
        "tl" | "fil" => pick_prefix(&["fil", "tl", "en"]),
        "" | "auto" => pick_prefix(&["zh-Hans", "zh-CN"]).or_else(|| installed.first().cloned()),
        other => pick_prefix(&[other]).or_else(|| pick_prefix(&["zh-Hans", "zh-CN"])),
    };

    if let Some(tag) = matched {
        if let Ok(lang) = Language::CreateLanguage(&windows::core::HSTRING::from(tag)) {
            if let Ok(eng) = OcrEngine::TryCreateFromLanguage(&lang) {
                return Ok(eng);
            }
        }
    }

    OcrEngine::TryCreateFromUserProfileLanguages()
        .map_err(|e| format!("未找到可用 Windows OCR 语言包：{e}"))
}

fn run_ocr_pass_blocks(
    engine: &OcrEngine,
    src_bgra: &[u8],
    orig_w: i32,
    orig_h: i32,
    invert_contrast: bool,
) -> Result<Vec<RawOcrLine>, String> {
    let (up_w, up_h, scale, pad_px, up_bgra) =
        prepare_upsampled_ocr_bgra(src_bgra, orig_w, orig_h, invert_contrast);

    let writer = DataWriter::new().map_err(|e| format!("DataWriter: {e}"))?;
    writer.WriteBytes(&up_bgra).map_err(|e| format!("WriteBytes: {e}"))?;
    let ibuf = writer.DetachBuffer().map_err(|e| format!("DetachBuffer: {e}"))?;
    let sb = SoftwareBitmap::CreateCopyFromBuffer(&ibuf, BitmapPixelFormat::Bgra8, up_w, up_h)
        .map_err(|e| format!("SoftwareBitmap: {e}"))?;
    let op = engine.RecognizeAsync(&sb).map_err(|e| format!("RecognizeAsync: {e}"))?;
    let res = op.join().map_err(|e| format!("OCR join: {e}"))?;
    let lines = res.Lines().map_err(|e| format!("OCR Lines: {e}"))?;
    let line_cnt = lines.Size().unwrap_or(0);

    let mut out = Vec::with_capacity(line_cnt as usize);
    for li in 0..line_cnt {
        let Ok(line) = lines.GetAt(li) else {
            continue;
        };
        let Ok(words) = line.Words() else {
            continue;
        };
        let wcnt = words.Size().unwrap_or(0);
        let mut parsed = Vec::with_capacity(wcnt as usize);
        for wi in 0..wcnt {
            let Ok(word) = words.GetAt(wi) else {
                continue;
            };
            let wt = word.Text().map(|t| t.to_string()).unwrap_or_default();
            let trimmed = wt.trim().to_string();
            let Ok(rc) = word.BoundingRect() else {
                continue;
            };
            if trimmed.is_empty() || rc.Width <= 0.0 || rc.Height <= 0.0 {
                continue;
            }
            parsed.push(RawOcrWord {
                text: trimmed,
                x: (rc.X as f64 - pad_px as f64) / scale,
                y: (rc.Y as f64 - pad_px as f64) / scale,
                width: (rc.Width as f64) / scale,
                height: (rc.Height as f64) / scale,
            });
        }
        if parsed.is_empty() {
            continue;
        }

        // Strip leading misread UI icon token separated by icon-to-label gap
        if parsed.len() >= 2 && is_likely_leading_ui_icon_token(&parsed[0].text) {
            let w0 = &parsed[0];
            let w1 = &parsed[1];
            let gap01 = w1.x - (w0.x + w0.width);
            let avg_h = parsed.iter().map(|pw| pw.height).sum::<f64>() / parsed.len() as f64;
            let aspect = w0.width / w0.height.max(1.0);
            let mut typical_gap = avg_h * 0.35;
            if parsed.len() >= 3 {
                let mut gaps: Vec<f64> = (1..parsed.len() - 1)
                    .map(|gi| parsed[gi + 1].x - (parsed[gi].x + parsed[gi].width))
                    .filter(|&g| g > 0.5)
                    .collect();
                if !gaps.is_empty() {
                    gaps.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
                    typical_gap = gaps[gaps.len() / 2].max(2.0);
                }
            }
            let is_non_alnum = w0.text.chars().count() == 1
                && w0.text.chars().next().is_some_and(|c| !c.is_alphanumeric());
            let has_icon_gap = gap01 >= (avg_h * 0.58).max(6.5) || (gap01 >= typical_gap * 2.1 && gap01 >= 5.5);
            let looks_square = (0.55..=1.65).contains(&aspect);
            if has_icon_gap && (is_non_alnum || looks_square) {
                parsed.remove(0);
            }
        }

        let mut min_x = f64::MAX;
        let mut min_y = f64::MAX;
        let mut max_x = f64::MIN;
        let mut max_y = f64::MIN;
        let mut texts = Vec::with_capacity(parsed.len());
        for pw in &parsed {
            texts.push(pw.text.clone());
            min_x = min_x.min(pw.x);
            min_y = min_y.min(pw.y);
            max_x = max_x.max(pw.x + pw.width);
            max_y = max_y.max(pw.y + pw.height);
        }
        if texts.is_empty() || min_x >= max_x || min_y >= max_y {
            continue;
        }
        let joined = normalize_line_text(&texts);
        if joined.is_empty() {
            continue;
        }

        let ox = min_x.max(0.0);
        let oy = min_y.max(0.0);
        let ox2 = max_x.min(orig_w as f64);
        let oy2 = max_y.min(orig_h as f64);
        out.push(RawOcrLine {
            x: ox,
            y: oy,
            width: (ox2 - ox).max(4.0),
            height: (oy2 - oy).max(6.0),
            text: joined,
        });
    }

    Ok(out)
}

/// Runs super-sampled Windows WinRT OCR with automatic dark-UI inversion fallback and returns
/// reading-order sorted `OcrTextBlock` items with exact original-crop bounding rectangles.
pub fn recognize_blocks_winrt_ocr(
    bgra: &[u8],
    w: i32,
    h: i32,
    source_lang: &str,
) -> Result<Vec<OcrTextBlock>, String> {
    if w < 8 || h < 8 || bgra.len() < (w as usize * h as usize * 4) {
        return Err("截图选区过小".to_string());
    }
    unsafe {
        let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
        let need_uninit = hr.is_ok();
        let res = (|| -> Result<Vec<OcrTextBlock>, String> {
            let engine = find_best_ocr_engine(source_lang)?;
            let primary = run_ocr_pass_blocks(&engine, bgra, w, h, false)?;
            let mut best = primary;
            if average_luma(bgra) < 118.0 || best.is_empty() {
                if let Ok(inv) = run_ocr_pass_blocks(&engine, bgra, w, h, true) {
                    if score_ocr_lines(&inv) > score_ocr_lines(&best) * 1.08 {
                        best = inv;
                    }
                }
            }

            best.sort_by(|a, b| {
                let row_a = (a.y / 6.0).round() as i64;
                let row_b = (b.y / 6.0).round() as i64;
                row_a
                    .cmp(&row_b)
                    .then_with(|| a.x.partial_cmp(&b.x).unwrap_or(std::cmp::Ordering::Equal))
            });

            let mut blocks = Vec::with_capacity(best.len());
            for (idx, ln) in best.into_iter().enumerate() {
                let bx = (ln.x as f32).max(0.0);
                let by = (ln.y as f32).max(0.0);
                let bw = (w as f32 - bx).min((ln.width as f32).max(10.0)).max(6.0);
                let bh = (h as f32 - by).min((ln.height as f32).max(10.0)).max(8.0);
                blocks.push(OcrTextBlock {
                    id: idx,
                    x: bx,
                    y: by,
                    width: bw,
                    height: bh,
                    avg_line_height: ln.height as f32,
                    line_count: 1,
                    text: ln.text.trim().to_string(),
                    translated_text: String::new(),
                    should_paint: false,
                    bg_argb: 0xFFFF_FFFF,
                    fg_argb: 0xFF11_1827,
                    erase_rect: (bx, by, bx + bw, by + bh),
                    ext_bg_rect: None,
                    draw_rect: (bx, by, bx + bw, by + bh),
                    font_size: 14.0,
                    center_align: false,
                    single_line: true,
                });
            }
            Ok(blocks)
        })();
        if need_uninit {
            CoUninitialize();
        }
        res
    }
}

/// Samples median RGB color from a 4px perimeter ring around `blk` in `crop_bgra`
/// (exact 1:1 port of `ScreenshotTranslatePopupWindow.SampleBlockBorderColor`).
pub fn sample_block_border_color(crop_bgra: &[u8], w: i32, h: i32, blk: &OcrTextBlock) -> [u8; 3] {
    if w <= 0 || h <= 0 || crop_bgra.len() < (w as usize * h as usize * 4) {
        return [255, 255, 255];
    }
    let x1 = ((blk.x.floor() as i32) - 4).clamp(0, w - 1);
    let y1 = ((blk.y.floor() as i32) - 4).clamp(0, h - 1);
    let x2 = (((blk.x + blk.width).ceil() as i32) + 4).clamp(0, w - 1);
    let y2 = (((blk.y + blk.height).ceil() as i32) + 4).clamp(0, h - 1);

    let step_x = ((x2 - x1) / 14).max(1);
    let step_y = ((y2 - y1) / 8).max(1);
    let mut rs = Vec::with_capacity(64);
    let mut gs = Vec::with_capacity(64);
    let mut bs = Vec::with_capacity(64);
    let wu = w as usize;

    let mut push_px = |px: i32, py: i32| {
        let o = (py as usize * wu + px as usize) * 4;
        bs.push(crop_bgra[o]);
        gs.push(crop_bgra[o + 1]);
        rs.push(crop_bgra[o + 2]);
    };

    let mut x = x1;
    while x <= x2 {
        push_px(x, y1);
        push_px(x, y2);
        x += step_x;
    }
    let mut y = y1;
    while y <= y2 {
        push_px(x1, y);
        push_px(x2, y);
        y += step_y;
    }
    if rs.is_empty() {
        return [255, 255, 255];
    }
    rs.sort_unstable();
    gs.sort_unstable();
    bs.sort_unstable();
    let mid = rs.len() / 2;
    [rs[mid], gs[mid], bs[mid]]
}

/// Computes exact in-place overlay erase boxes, column left-alignment snapping,
/// neighbor collision-free bounds, and DirectWrite auto-fitted font sizes (zero truncation!).
pub fn layout_translated_blocks(crop_bgra: &[u8], w: i32, h: i32, blocks: &mut [OcrTextBlock]) {
    if blocks.is_empty() || w <= 0 || h <= 0 {
        return;
    }
    let wf = w as f32;
    let hf = h as f32;
    let n = blocks.len();

    for blk in blocks.iter_mut() {
        blk.should_paint = false;
        if blk.translated_text.trim().is_empty() {
            continue;
        }
        let compact_raw = blk.text.replace(' ', "");
        let compact_tr = blk.translated_text.replace(' ', "");
        let unchanged = !has_translatable_foreign_text(&blk.text)
            && compact_raw.eq_ignore_ascii_case(&compact_tr);
        if unchanged {
            continue;
        }
        blk.should_paint = true;
        let [r, g, b] = sample_block_border_color(crop_bgra, w, h, blk);
        blk.bg_argb = 0xFF00_0000 | ((r as u32) << 16) | ((g as u32) << 8) | (b as u32);
        let luma = 0.299 * r as f64 + 0.587 * g as f64 + 0.114 * b as f64;
        blk.fg_argb = if luma > 140.0 {
            0xFF11_1827 // Deep slate on light background
        } else {
            0xFFF8_FAFC // Crisp snow white on dark background
        };
        let ex = (blk.x - 4.0).max(0.0);
        let ey = (blk.y - 3.0).max(0.0);
        let er = (blk.x + blk.width + 4.0).min(wf);
        let eb = (blk.y + blk.height + 3.0).min(hf);
        blk.erase_rect = (ex, ey, er, eb);
    }

    // Column left-alignment snapping + harmonized line height
    let mut aligned_left_x: Vec<f32> = blocks.iter().map(|b| b.x).collect();
    let mut harmonized_h: Vec<f32> = blocks
        .iter()
        .map(|b| if b.avg_line_height > 0.0 { b.avg_line_height } else { b.height })
        .collect();
    let mut visited = vec![false; n];
    for i in 0..n {
        if visited[i] {
            continue;
        }
        visited[i] = true;
        let mut members = vec![i];
        let ref_x = blocks[i].x;
        for j in (i + 1)..n {
            if !visited[j] && (blocks[j].x - ref_x).abs() <= 10.0 {
                visited[j] = true;
                members.push(j);
            }
        }
        if members.len() >= 2 {
            let mut xs: Vec<f32> = members.iter().map(|&idx| blocks[idx].x).collect();
            xs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            let snap_x = xs[xs.len() / 2];

            let mut hs: Vec<f32> = members.iter().map(|&idx| harmonized_h[idx]).collect();
            hs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            let med_h = hs[hs.len() / 2];

            for &idx in &members {
                aligned_left_x[idx] = snap_x;
                if (harmonized_h[idx] - med_h).abs() <= (med_h * 0.30).max(4.0) {
                    harmonized_h[idx] = med_h;
                }
            }
        }
    }

    // Snapshot raw rects for collision checks
    let raw_rects: Vec<(f32, f32, f32, f32)> = blocks
        .iter()
        .map(|b| (b.x, b.y, b.width, b.height))
        .collect();

    for i in 0..n {
        if !blocks[i].should_paint {
            continue;
        }
        let blk_top = raw_rects[i].1;
        let blk_bot = raw_rects[i].1 + raw_rects[i].3;
        let blk_left = aligned_left_x[i];
        let blk_right = raw_rects[i].0 + raw_rects[i].2;
        let blk_w = raw_rects[i].2;
        let blk_h = raw_rects[i].3;

        let mut safe_left = 4.0f32;
        let mut safe_right = (wf - 4.0).max(16.0);
        let mut safe_bottom = (hf - 2.0).max(16.0);

        for (j, &(ox, oy, ow, oh)) in raw_rects.iter().enumerate() {
            if j == i {
                continue;
            }
            let v_overlap = (oy < blk_bot + 2.0) && (oy + oh > blk_top - 2.0);
            if v_overlap {
                if ox + ow <= blk_left + 2.0 {
                    safe_left = safe_left.max(ox + ow + 6.0);
                }
                if ox >= blk_right - 2.0 {
                    safe_right = safe_right.min(ox - 6.0);
                }
            }
            let h_overlap = (ox < blk_right + 4.0) && (ox + ow > blk_left - 4.0);
            if h_overlap && oy >= blk_bot - 2.0 {
                safe_bottom = safe_bottom.min(oy - 3.0);
            }
        }

        let is_single_line =
            blocks[i].line_count <= 1 || blk_h <= (blocks[i].avg_line_height * 1.45).max(26.0);
        let base_x = safe_left.max(blk_left);
        let base_y = (blk_top - 2.0).max(1.0);
        let base_w = (blk_w + 4.0).max(24.0);
        let base_h = (blk_h + 4.0).max(16.0);

        let max_right_w = base_w.max(safe_right - base_x);
        let max_full_w = base_w.max(safe_right - safe_left);
        let max_avail_h = base_h.max(safe_bottom - base_y);

        let start_size = (harmonized_h[i] * 0.84).clamp(11.0, 28.0);
        let mut center_align = false;
        if n == 1 && is_single_line {
            let left_gap = blk_left - safe_left;
            let right_gap = safe_right - blk_right;
            if left_gap >= 24.0 && right_gap >= 24.0 && (left_gap - right_gap).abs() <= 12.0 {
                center_align = true;
            }
        }
        let active_max_w = if center_align { max_full_w } else { max_right_w };

        let mut chosen_size = start_size;
        let mut draw_x = base_x;
        let draw_y = base_y;
        let mut draw_w = base_w;
        let mut draw_h = base_h;
        let mut fitted = false;
        let mut single_line_fit = false;

        let text = blocks[i].translated_text.clone();
        if is_single_line {
            let mut sz = start_size;
            while sz >= 8.5 {
                let (mw, mh) = measure_text_size(&text, sz, false, 4000.0, false);
                let need_w = mw + 6.0;
                if need_w <= active_max_w && mh <= (base_h + 4.0).max(max_avail_h + 2.0) {
                    chosen_size = sz;
                    draw_w = base_w.max(need_w);
                    if center_align {
                        let cx = blk_left + blk_w * 0.5;
                        draw_x = (cx - draw_w * 0.5).clamp(safe_left, (safe_right - draw_w).max(safe_left));
                    } else {
                        draw_x = base_x;
                        draw_w = draw_w.min((safe_right - draw_x).max(20.0));
                    }
                    draw_h = base_h.max(mh + 2.0);
                    fitted = true;
                    single_line_fit = true;
                    break;
                }
                sz -= 0.5;
            }
        }

        if !fitted {
            let mut sz = start_size;
            while sz >= 8.0 {
                let (mw, mh) = measure_text_size(&text, sz, false, (active_max_w - 4.0).max(20.0), true);
                if mh <= max_avail_h + 2.0 && mw <= active_max_w {
                    chosen_size = sz;
                    draw_w = base_w.max(active_max_w.min(mw + 6.0));
                    draw_x = if center_align {
                        let cx = blk_left + blk_w * 0.5;
                        (cx - draw_w * 0.5).clamp(safe_left, (safe_right - draw_w).max(safe_left))
                    } else {
                        base_x
                    };
                    draw_h = base_h.max(max_avail_h.min(mh + 2.0));
                    fitted = true;
                    break;
                }
                sz -= 0.5;
            }
        }

        if !fitted {
            chosen_size = 8.5;
            draw_x = if center_align { safe_left } else { base_x };
            draw_w = (safe_right - draw_x).max(20.0);
            draw_h = max_avail_h;
        }

        let ext_bg = if draw_x < blk_left - 4.0
            || draw_x + draw_w > blk_right + 4.0
            || draw_y + draw_h > blk_bot + 3.0
        {
            let ex = (draw_x - 2.0).max(0.0);
            let ey = (draw_y - 1.0).max(0.0);
            let er = (ex + draw_w + 4.0).min(wf);
            let eb = (ey + draw_h + 2.0).min(hf);
            Some((ex, ey, er, eb))
        } else {
            None
        };

        blocks[i].ext_bg_rect = ext_bg;
        blocks[i].draw_rect = (draw_x, draw_y, draw_x + draw_w.max(12.0), draw_y + draw_h.max(12.0));
        blocks[i].font_size = chosen_size;
        blocks[i].center_align = center_align;
        blocks[i].single_line = single_line_fit;
    }
}

// ============================================================================
// DPAPI + Language Detection + WinHTTP DeepSeek Block Translation & AI Actions
// ============================================================================

pub fn decode_base64(input: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity((input.len() * 3) / 4);
    let mut vals = [0u8; 4];
    let mut cnt = 0usize;
    let mut pad = 0usize;
    for b in input.bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => {
                pad += 1;
                0
            }
            _ => return None,
        };
        vals[cnt] = v;
        cnt += 1;
        if cnt == 4 {
            out.push((vals[0] << 2) | (vals[1] >> 4));
            if pad < 2 {
                out.push((vals[1] << 4) | (vals[2] >> 2));
            }
            if pad == 0 {
                out.push((vals[2] << 6) | vals[3]);
            }
            cnt = 0;
            pad = 0;
        }
    }
    Some(out)
}

/// Decrypts `DesktopEngine.ProtectSecret` DPAPI strings (`dpapi:<base64>`, null entropy, CurrentUser).
pub fn unprotect_api_key(stored: &str) -> String {
    let trimmed = stored.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let Some(b64) = trimmed.strip_prefix("dpapi:") else {
        return trimmed.to_string();
    };
    let Some(mut cipher) = decode_base64(b64) else {
        return String::new();
    };
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: cipher.len() as u32,
        pbData: cipher.as_mut_ptr(),
    };
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: null_mut(),
    };
    unsafe {
        if CryptUnprotectData(
            &in_blob,
            null_mut(),
            null(),
            null_mut(),
            null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        ) == 0
        {
            return String::new();
        }
        let plain = if !out_blob.pbData.is_null() && out_blob.cbData > 0 {
            let slice = core::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize);
            String::from_utf8_lossy(slice).into_owned()
        } else {
            String::new()
        };
        if !out_blob.pbData.is_null() {
            LocalFree(out_blob.pbData as HLOCAL);
        }
        plain
    }
}

pub fn has_translatable_foreign_text(text: &str) -> bool {
    let mut latin_run = 0usize;
    for ch in text.chars() {
        let cp = ch as u32;
        if (0x3040..=0x30FF).contains(&cp)
            || (0xAC00..=0xD7AF).contains(&cp)
            || (0x0400..=0x04FF).contains(&cp)
            || (0x0370..=0x03FF).contains(&cp)
            || (0x0600..=0x06FF).contains(&cp)
            || (0x0E00..=0x0E7F).contains(&cp)
        {
            return true;
        }
        if ch.is_ascii_alphabetic()
            || (0x00C0..=0x024F).contains(&cp)
            || (0x1E00..=0x1EFF).contains(&cp)
        {
            latin_run += 1;
            if latin_run >= 2 {
                return true;
            }
        } else {
            latin_run = 0;
        }
    }
    false
}

fn has_cjk_script(text: &str) -> bool {
    text.chars().any(|ch| {
        let cp = ch as u32;
        (0x4E00..=0x9FFF).contains(&cp) || (0x3400..=0x4DBF).contains(&cp)
    })
}

pub fn resolve_effective_target_lang(source_lang: &str, target_lang: &str, text: &str) -> String {
    let src = source_lang.trim().to_ascii_lowercase();
    let dst = target_lang.trim().to_ascii_lowercase();
    let has_foreign = has_translatable_foreign_text(text);
    let has_cjk = has_cjk_script(text);

    if dst.is_empty() || dst == "auto" {
        return if has_foreign {
            "zh".to_string()
        } else if has_cjk {
            "en".to_string()
        } else {
            "zh".to_string()
        };
    }
    if (src.is_empty() || src == "auto") && dst == "zh" && has_cjk && !has_foreign {
        return "en".to_string();
    }
    dst
}

pub fn guess_detected_lang(text: &str) -> String {
    let mut cjk = 0usize;
    let mut kana = 0usize;
    let mut hangul = 0usize;
    let mut cyr = 0usize;
    let mut latin = 0usize;
    for ch in text.chars() {
        let cp = ch as u32;
        if (0x3040..=0x30FF).contains(&cp) {
            kana += 1;
        } else if (0xAC00..=0xD7AF).contains(&cp) {
            hangul += 1;
        } else if (0x0400..=0x04FF).contains(&cp) {
            cyr += 1;
        } else if (0x4E00..=0x9FFF).contains(&cp) {
            cjk += 1;
        } else if ch.is_ascii_alphabetic() {
            latin += 1;
        }
    }
    if kana >= 2 {
        "ja".to_string()
    } else if hangul >= 2 {
        "ko".to_string()
    } else if cyr >= 3 {
        "ru".to_string()
    } else if cjk >= 2 && cjk * 2 >= latin {
        "zh".to_string()
    } else if latin >= 2 {
        "en".to_string()
    } else if cjk > 0 {
        "zh".to_string()
    } else {
        "en".to_string()
    }
}

pub fn parse_https_endpoint(url: &str) -> Option<(bool, String, u16, String)> {
    let trimmed = url.trim().trim_end_matches('/');
    let full = if trimmed.ends_with("/chat/completions") {
        trimmed.to_string()
    } else {
        format!("{}/chat/completions", trimmed)
    };
    let (https, rest) = if let Some(r) = full.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = full.strip_prefix("http://") {
        (false, r)
    } else {
        return None;
    };
    let (host_port, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], rest[idx..].to_string()),
        None => (rest, "/v1/chat/completions".to_string()),
    };
    let default_port = if https { 443 } else { 80 };
    let (host, port) = if let Some(after_open) = host_port.strip_prefix('[') {
        let close = after_open.find(']')?;
        let h = &after_open[..close];
        let after_close = &after_open[close + 1..];
        let p = after_close
            .strip_prefix(':')
            .and_then(|ps| ps.parse::<u16>().ok())
            .unwrap_or(default_port);
        (h.to_string(), p)
    } else {
        match host_port.rsplit_once(':') {
            Some((h, p)) => (h.to_string(), p.parse::<u16>().unwrap_or(default_port)),
            None => (host_port.to_string(), default_port),
        }
    };
    if host.is_empty() {
        return None;
    }
    Some((https, host, port, path))
}

/// Returns `true` when `host` refers to a local loopback / LAN-local inference server
/// (e.g. Ollama, LM Studio, llama.cpp, vLLM) that does not require a cloud API key.
pub fn is_local_endpoint_host(host: &str) -> bool {
    let h = host.trim().trim_matches(|c| c == '[' || c == ']').to_ascii_lowercase();
    matches!(
        h.as_str(),
        "localhost" | "127.0.0.1" | "::1" | "0.0.0.0" | "host.docker.internal"
    ) || h.ends_with(".localhost")
        || h.ends_with(".local")
}

/// Parses `base_url` and verifies credentials: remote cloud endpoints require a non-empty
/// API key, whereas local endpoints (`localhost` / `127.0.0.1` / `::1` / Ollama) are allowed keyless.
pub fn validate_endpoint_credentials(
    base_url: &str,
    api_key: &str,
) -> Result<(bool, String, u16, String), String> {
    let effective_url = if base_url.trim().is_empty() {
        "https://api.deepseek.com/v1"
    } else {
        base_url.trim()
    };
    let (https, host, port, path) =
        parse_https_endpoint(effective_url).ok_or_else(|| "AI BaseUrl 格式无效".to_string())?;
    if api_key.trim().is_empty() && !is_local_endpoint_host(&host) {
        return Err("未配置 DeepSeek API Key，请在控制台「AI 翻译」页配置。".to_string());
    }
    Ok((https, host, port, path))
}

/// Resolves endpoint URL and decrypts `ai.api_key` via Windows DPAPI, distinguishing a missing key
/// from a corrupted/unreadable `dpapi:` payload on non-local endpoints.
pub fn resolve_endpoint_and_api_key(
    ai: &AiConfig,
) -> Result<(bool, String, u16, String, String), String> {
    let base_url = if ai.base_url.trim().is_empty() {
        "https://api.deepseek.com/v1"
    } else {
        ai.base_url.trim()
    };
    let api_key = unprotect_api_key(&ai.api_key);
    if api_key.trim().is_empty() && ai.api_key.trim().starts_with("dpapi:") {
        let (_, host, _, _) =
            parse_https_endpoint(base_url).ok_or_else(|| "AI BaseUrl 格式无效".to_string())?;
        if !is_local_endpoint_host(&host) {
            return Err(
                "DeepSeek API Key 解密失败（DPAPI），请在控制台「AI 翻译」页重新保存一次配置。"
                    .to_string(),
            );
        }
    }
    let (https, host, port, path) = validate_endpoint_credentials(base_url, &api_key)?;
    Ok((https, host, port, path, api_key))
}

fn escape_json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 16);
    for ch in s.chars() {
        match ch {
            '"' => out.push_str(r#"\""#),
            '\\' => out.push_str(r"\\"),
            '\n' => out.push_str(r"\n"),
            '\r' => out.push_str(r"\r"),
            '\t' => out.push_str(r"\t"),
            c if (c as u32) < 0x20 => {}
            c => out.push(c),
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq)]
enum JsonValue {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<JsonValue>),
    Object(Vec<(String, JsonValue)>),
}

impl JsonValue {
    fn get(&self, key: &str) -> Option<&JsonValue> {
        if let JsonValue::Object(entries) = self {
            entries.iter().find(|(k, _)| k == key).map(|(_, v)| v)
        } else {
            None
        }
    }

    fn as_str(&self) -> Option<&str> {
        if let JsonValue::String(s) = self {
            Some(s.as_str())
        } else {
            None
        }
    }

    fn as_array(&self) -> Option<&[JsonValue]> {
        if let JsonValue::Array(arr) = self {
            Some(arr.as_slice())
        } else {
            None
        }
    }

    fn as_usize(&self) -> Option<usize> {
        if let JsonValue::Number(n) = self {
            if n.is_finite() && *n >= 0.0 {
                return Some(*n as usize);
            }
        }
        None
    }
}

struct JsonParser<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(src: &'a str) -> Self {
        let pos = if src.as_bytes().starts_with(&[0xEF, 0xBB, 0xBF]) {
            3
        } else {
            0
        };
        Self {
            src,
            bytes: src.as_bytes(),
            pos,
        }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() && matches!(self.bytes[self.pos], b' ' | b'\t' | b'\r' | b'\n') {
            self.pos += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn parse_value(&mut self, depth: usize) -> Option<JsonValue> {
        if depth > 64 {
            return None;
        }
        self.skip_ws();
        match self.peek()? {
            b'"' => self.parse_string().map(JsonValue::String),
            b'{' => self.parse_object(depth + 1),
            b'[' => self.parse_array(depth + 1),
            b't' => self.consume_lit(b"true").then_some(JsonValue::Bool(true)),
            b'f' => self.consume_lit(b"false").then_some(JsonValue::Bool(false)),
            b'n' => self.consume_lit(b"null").then_some(JsonValue::Null),
            b'-' | b'0'..=b'9' => self.parse_number(),
            _ => None,
        }
    }

    fn consume_lit(&mut self, lit: &[u8]) -> bool {
        if self.bytes[self.pos..].starts_with(lit) {
            self.pos += lit.len();
            true
        } else {
            false
        }
    }

    fn parse_hex4(&mut self) -> Option<u16> {
        if self.pos + 4 > self.bytes.len() {
            return None;
        }
        let s = std::str::from_utf8(&self.bytes[self.pos..self.pos + 4]).ok()?;
        let val = u16::from_str_radix(s, 16).ok()?;
        self.pos += 4;
        Some(val)
    }

    fn parse_string(&mut self) -> Option<String> {
        if self.peek()? != b'"' {
            return None;
        }
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'"' {
                self.pos += 1;
                return Some(out);
            }
            if b == b'\\' {
                self.pos += 1;
                let esc = *self.bytes.get(self.pos)?;
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{0008}'),
                    b'f' => out.push('\u{000C}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let u1 = self.parse_hex4()?;
                        if (0xD800..=0xDBFF).contains(&u1) {
                            // UTF-16 high surrogate: pair with following \uXXXX low surrogate
                            let saved = self.pos;
                            if self.pos + 2 <= self.bytes.len()
                                && self.bytes[self.pos] == b'\\'
                                && self.bytes[self.pos + 1] == b'u'
                            {
                                self.pos += 2;
                                if let Some(u2) = self.parse_hex4() {
                                    if (0xDC00..=0xDFFF).contains(&u2) {
                                        let cp = 0x10000
                                            + ((((u1 as u32) - 0xD800) << 10)
                                                | ((u2 as u32) - 0xDC00));
                                        if let Some(ch) = char::from_u32(cp) {
                                            out.push(ch);
                                            continue;
                                        }
                                    }
                                }
                                self.pos = saved;
                            }
                            out.push('\u{FFFD}');
                        } else if (0xDC00..=0xDFFF).contains(&u1) {
                            out.push('\u{FFFD}');
                        } else if let Some(ch) = char::from_u32(u1 as u32) {
                            out.push(ch);
                        }
                    }
                    other => out.push(other as char),
                }
                continue;
            }
            let ch = self.src[self.pos..].chars().next()?;
            out.push(ch);
            self.pos += ch.len_utf8();
        }
        None
    }

    fn parse_number(&mut self) -> Option<JsonValue> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        while self.pos < self.bytes.len()
            && matches!(self.bytes[self.pos], b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-')
        {
            self.pos += 1;
        }
        let s = &self.src[start..self.pos];
        let val = s.parse::<f64>().ok()?;
        Some(JsonValue::Number(val))
    }

    fn parse_array(&mut self, depth: usize) -> Option<JsonValue> {
        self.pos += 1; // '['
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Some(JsonValue::Array(items));
        }
        loop {
            let v = self.parse_value(depth)?;
            items.push(v);
            self.skip_ws();
            match self.peek()? {
                b',' => {
                    self.pos += 1;
                }
                b']' => {
                    self.pos += 1;
                    return Some(JsonValue::Array(items));
                }
                _ => return None,
            }
        }
    }

    fn parse_object(&mut self, depth: usize) -> Option<JsonValue> {
        self.pos += 1; // '{'
        let mut entries = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Some(JsonValue::Object(entries));
        }
        loop {
            self.skip_ws();
            let k = self.parse_string()?;
            self.skip_ws();
            if self.peek()? != b':' {
                return None;
            }
            self.pos += 1;
            let v = self.parse_value(depth)?;
            entries.push((k, v));
            self.skip_ws();
            match self.peek()? {
                b',' => {
                    self.pos += 1;
                }
                b'}' => {
                    self.pos += 1;
                    return Some(JsonValue::Object(entries));
                }
                _ => return None,
            }
        }
    }
}

fn parse_json(src: &str) -> Option<JsonValue> {
    let mut p = JsonParser::new(src);
    p.parse_value(0)
}

/// Unescapes a JSON string literal (including UTF-16 surrogate pairs like `\uD83D\uDE00`).
#[allow(dead_code)]
pub fn unescape_json_string(quoted_or_raw: &str) -> Option<String> {
    let trimmed = quoted_or_raw.trim();
    if trimmed.starts_with('"') {
        let mut p = JsonParser::new(trimmed);
        p.parse_string()
    } else {
        let wrapped = format!("\"{}\"", trimmed);
        let mut p = JsonParser::new(&wrapped);
        p.parse_string()
    }
}

/// Extracts `choices[0].message.content` via structured JSON parsing, strictly skipping
/// `reasoning_content` emitted by DeepSeek R1 / reasoner models.
pub fn extract_openai_message_content(json: &str) -> Option<String> {
    let root = parse_json(json)?;
    if let Some(choices) = root.get("choices").and_then(JsonValue::as_array) {
        let first = choices.first()?;
        let msg = first.get("message")?;
        // Strictly read exact key "content" (never "reasoning_content")
        return msg.get("content").and_then(JsonValue::as_str).map(String::from);
    }
    // Fallback for native Ollama `/api/chat` responses (`{"message":{"role":"assistant","content":"..."}}`)
    root.get("message")
        .and_then(|m| m.get("content"))
        .and_then(JsonValue::as_str)
        .map(String::from)
}

/// Validates HTTP status codes (`200..=299`) and produces clear, actionable diagnostics on 401/429/5xx.
pub fn format_http_status_error(status_code: u32, body: &str) -> Result<(), String> {
    if (200..=299).contains(&status_code) {
        return Ok(());
    }
    let detail = parse_json(body)
        .and_then(|root| {
            root.get("error")
                .and_then(|e| e.get("message").and_then(JsonValue::as_str).or_else(|| e.as_str()))
                .or_else(|| root.get("message").and_then(JsonValue::as_str))
                .map(|s| s.trim().chars().take(120).collect::<String>())
        })
        .filter(|s| !s.is_empty());
    let suffix = detail
        .map(|d| format!("（{}）", d))
        .unwrap_or_default();

    match status_code {
        401 => Err(format!(
            "API 认证失败 (HTTP 401)：请检查 API Key 是否有效或已过期{}",
            suffix
        )),
        403 => Err(format!(
            "API 拒绝访问 (HTTP 403)：请检查账户权限或模型访问资格{}",
            suffix
        )),
        404 => Err(format!(
            "API 接口或模型不存在 (HTTP 404)：请检查 BaseUrl 与 Model 配置{}",
            suffix
        )),
        429 => Err(format!(
            "API 请求限流或额度不足 (HTTP 429)：请稍后重试或检查余额{}",
            suffix
        )),
        500..=599 => Err(format!(
            "翻译服务暂时不可用 (HTTP {})：服务端异常，请稍后重试{}",
            status_code, suffix
        )),
        _ => Err(format!("翻译请求失败 (HTTP {}){}", status_code, suffix)),
    }
}

fn call_winhttp_chat_completion(
    ai: &AiConfig,
    model_tier: &str,
    sys_prompt: &str,
    user_prompt: &str,
) -> Result<String, String> {
    let base_url = if ai.base_url.trim().is_empty() {
        "https://api.deepseek.com/v1"
    } else {
        ai.base_url.trim()
    };
    let (https, host, port, path, api_key) = resolve_endpoint_and_api_key(ai)?;

    let is_advanced = model_tier.eq_ignore_ascii_case("advanced");
    let model = if base_url.to_ascii_lowercase().contains("deepseek.com") {
        if is_advanced {
            "deepseek-reasoner"
        } else {
            "deepseek-chat"
        }
    } else if !ai.model.trim().is_empty() {
        ai.model.trim()
    } else if is_advanced {
        "deepseek-reasoner"
    } else {
        "deepseek-chat"
    };

    let body = if model == "deepseek-reasoner" {
        format!(
            "{{\"model\":\"{}\",\"messages\":[{{\"role\":\"system\",\"content\":\"{}\"}},{{\"role\":\"user\",\"content\":\"{}\"}}]}}",
            escape_json_str(model),
            escape_json_str(sys_prompt),
            escape_json_str(user_prompt),
        )
    } else {
        format!(
            "{{\"model\":\"{}\",\"temperature\":0.2,\"messages\":[{{\"role\":\"system\",\"content\":\"{}\"}},{{\"role\":\"user\",\"content\":\"{}\"}}]}}",
            escape_json_str(model),
            escape_json_str(sys_prompt),
            escape_json_str(user_prompt),
        )
    };

    unsafe {
        let ua = to_wide_z("DeskPilot-RustTranslate/2.0");
        let h_sess = WinHttpOpen(
            ua.as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            null(),
            null(),
            0,
        );
        if h_sess.is_null() {
            return Err("WinHTTP 会话初始化失败".to_string());
        }
        let recv_ms = if is_advanced { 60_000 } else { 25_000 };
        WinHttpSetTimeouts(h_sess, 8000, 10000, 15000, recv_ms);

        let host_w = to_wide_z(&host);
        let h_conn = WinHttpConnect(h_sess, host_w.as_ptr(), port, 0);
        if h_conn.is_null() {
            WinHttpCloseHandle(h_sess);
            return Err("无法连接到翻译服务器".to_string());
        }

        let verb_w = to_wide_z("POST");
        let path_w = to_wide_z(&path);
        let req_flags = if https { WINHTTP_FLAG_SECURE } else { 0 };
        let h_req = WinHttpOpenRequest(
            h_conn,
            verb_w.as_ptr(),
            path_w.as_ptr(),
            null(),
            null(),
            null(),
            req_flags,
        );
        if h_req.is_null() {
            WinHttpCloseHandle(h_conn);
            WinHttpCloseHandle(h_sess);
            return Err("创建 HTTP 请求失败".to_string());
        }

        let headers = if api_key.trim().is_empty() {
            "Content-Type: application/json\r\n".to_string()
        } else {
            format!(
                "Content-Type: application/json\r\nAuthorization: Bearer {}\r\n",
                api_key.trim()
            )
        };
        let hdr_w = to_wide_z(&headers);
        WinHttpAddRequestHeaders(h_req, hdr_w.as_ptr(), (hdr_w.len() - 1) as u32, 0x2000_0000);

        let body_bytes = body.as_bytes();
        let sent = WinHttpSendRequest(
            h_req,
            null(),
            0,
            body_bytes.as_ptr() as *const c_void,
            body_bytes.len() as u32,
            body_bytes.len() as u32,
            0,
        );
        if sent == 0 || WinHttpReceiveResponse(h_req, null_mut()) == 0 {
            WinHttpCloseHandle(h_req);
            WinHttpCloseHandle(h_conn);
            WinHttpCloseHandle(h_sess);
            return Err("翻译网络请求超时或失败".to_string());
        }

        let mut status_code: u32 = 0;
        let mut status_len: u32 = core::mem::size_of::<u32>() as u32;
        let got_status = WinHttpQueryHeaders(
            h_req,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            null(),
            &mut status_code as *mut u32 as *mut c_void,
            &mut status_len,
            null_mut(),
        ) != 0;

        let mut resp_bytes = Vec::new();
        loop {
            let mut avail = 0u32;
            if WinHttpQueryDataAvailable(h_req, &mut avail) == 0 || avail == 0 {
                break;
            }
            let mut chunk = vec![0u8; avail as usize];
            let mut read = 0u32;
            if WinHttpReadData(h_req, chunk.as_mut_ptr() as *mut c_void, avail, &mut read) == 0
                || read == 0
            {
                break;
            }
            resp_bytes.extend_from_slice(&chunk[..read as usize]);
            if resp_bytes.len() > 2 * 1024 * 1024 {
                break;
            }
        }

        WinHttpCloseHandle(h_req);
        WinHttpCloseHandle(h_conn);
        WinHttpCloseHandle(h_sess);

        let resp_str = String::from_utf8_lossy(&resp_bytes);
        if got_status {
            format_http_status_error(status_code, &resp_str)?;
        }
        extract_openai_message_content(&resp_str)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "翻译返回格式异常（请检查 API Key、模型名称或额度）".to_string())
    }
}

/// Parses `[0] 译文0\n[1] 译文1` or JSON `{"items":[{"id":0,"t":"..."}]}` line-aligned output.
pub fn parse_indexed_translations(raw: &str, block_count: usize) -> Vec<Option<String>> {
    let mut out = vec![None; block_count];
    if block_count == 0 {
        return out;
    }
    let clean = raw
        .trim()
        .trim_start_matches("```json")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim();

    // 0. Try structured JSON `{"items":[{"id":0,"t":"..."}]}` if model returned JSON
    if clean.starts_with('{') {
        if let Some(root) = parse_json(clean) {
            if let Some(items) = root.get("items").and_then(JsonValue::as_array) {
                let mut json_hits = 0usize;
                for it in items {
                    if let (Some(id), Some(txt)) = (
                        it.get("id").and_then(JsonValue::as_usize),
                        it.get("t")
                            .or_else(|| it.get("text"))
                            .and_then(JsonValue::as_str),
                    ) {
                        let v = txt.trim();
                        if id < block_count && !v.is_empty() {
                            out[id] = Some(v.to_string());
                            json_hits += 1;
                        }
                    }
                }
                if json_hits > 0 {
                    return out;
                }
            }
        }
    }

    // 1. Try line-indexed format `[0] text`
    let mut hits = 0usize;
    for line in clean.lines() {
        let l = line.trim();
        if let Some(rest) = l.strip_prefix('[') {
            if let Some((num_s, val)) = rest.split_once(']') {
                if let Ok(id) = num_s.trim().parse::<usize>() {
                    if id < block_count {
                        let v = val.trim().trim_start_matches(':').trim();
                        if !v.is_empty() {
                            out[id] = Some(v.to_string());
                            hits += 1;
                        }
                    }
                }
            }
        }
    }
    if hits > 0 {
        return out;
    }

    // 2. Fallback: raw lines 1:1
    let lines: Vec<&str> = clean.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    if lines.len() == block_count {
        for (i, l) in lines.into_iter().enumerate() {
            out[i] = Some(l.to_string());
        }
        return out;
    }

    // 3. Single block fallback
    if block_count == 1 && !clean.is_empty() {
        out[0] = Some(clean.to_string());
    }
    out
}

pub fn translate_ocr_blocks(
    ai: &AiConfig,
    tr: &TranslateHotkeyConfig,
    source_lang: &str,
    target_lang: &str,
    model_tier_override: Option<&str>,
    mut blocks: Vec<OcrTextBlock>,
) -> Result<BlockTranslateOutcome, String> {
    let original_text = blocks
        .iter()
        .map(|b| b.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let detected_lang = if source_lang.is_empty() || source_lang.eq_ignore_ascii_case("auto") {
        guess_detected_lang(&original_text)
    } else {
        source_lang.to_string()
    };
    let effective_target = resolve_effective_target_lang(source_lang, target_lang, &original_text);
    let target_label = get_compact_language_label(&effective_target, true);

    let mut user_lines = String::new();
    for b in &blocks {
        user_lines.push_str(&format!("[{}] {}\n", b.id, b.text));
    }

    let sys_prompt = format!(
        "你是专业截屏原位翻译引擎。请先静默修正 OCR 轻微错字，再将每一条 [编号] 后的内容准确、自然、精炼地翻译为{}。\
         严格保持原有编号与行数一一对应，每行只输出 `[编号] 译文`，不要合并行、不要附加解释或 Markdown。",
        target_label
    );
    let tier = model_tier_override.unwrap_or(&tr.model_tier);
    let resp = call_winhttp_chat_completion(ai, tier, &sys_prompt, &user_lines)?;
    let parsed = parse_indexed_translations(&resp, blocks.len());

    let total_blocks = blocks.len();
    let mut full_lines = Vec::with_capacity(total_blocks);
    for (i, blk) in blocks.iter_mut().enumerate() {
        if let Some(t) = parsed.get(i).and_then(|o| o.clone()) {
            blk.translated_text = t.clone();
            full_lines.push(t);
        } else if total_blocks == 1 {
            blk.translated_text = resp.clone();
            full_lines.push(resp.clone());
        } else {
            blk.translated_text = blk.text.clone();
            full_lines.push(blk.text.clone());
        }
    }

    let translated_text = if full_lines.is_empty() {
        resp
    } else {
        full_lines.join("\n")
    };

    Ok(BlockTranslateOutcome {
        detected_lang,
        effective_target,
        blocks,
        original_text,
        translated_text,
    })
}

pub fn run_deepseek_ai_drawer_action(
    ai: &AiConfig,
    action: &str,
    source_text: &str,
    translated_text: &str,
    target_lang: &str,
) -> Result<String, String> {
    let target_label = get_compact_language_label(target_lang, true);
    let (sys, user) = match action {
        "summarize" => (
            format!("你是高效信息提炼助手。请用{}简洁列出以下截屏内容的核心要点（3-5 条），不要废话。", target_label),
            if translated_text.trim().is_empty() {
                source_text.to_string()
            } else {
                translated_text.to_string()
            },
        ),
        "polish" => (
            format!("你是资深专业译审。请将以下{}译文润色得更地道、流畅、专业，直接输出润色后的结果，不要附加解释。", target_label),
            if translated_text.trim().is_empty() {
                source_text.to_string()
            } else {
                translated_text.to_string()
            },
        ),
        _ => return Err("未知 AI 动作".to_string()),
    };
    call_winhttp_chat_completion(ai, "standard", &sys, &user)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_cjk_spaces_while_keeping_latin_spaces() {
        let words: Vec<String> = ["你", "好", "Rust", "world", "！"]
            .into_iter()
            .map(String::from)
            .collect();
        assert_eq!(normalize_line_text(&words), "你好 Rust world！");
    }

    #[test]
    fn upsamples_small_crop_with_24px_padding() {
        let mut src = vec![0u8; 100 * 40 * 4];
        for px in src.chunks_exact_mut(4) {
            px.copy_from_slice(&[20, 30, 40, 255]);
        }
        let (ow, oh, scale, pad, out) = prepare_upsampled_ocr_bgra(&src, 100, 40, false);
        assert_eq!(pad, 24);
        assert!((scale - 3.0).abs() < 0.01);
        assert_eq!(ow, 300 + 48);
        assert_eq!(oh, 120 + 48);
        assert_eq!(out.len(), (ow * oh * 4) as usize);
    }

    #[test]
    fn parses_indexed_block_translations_accurately() {
        let raw = "[0] 第一行译文\n[1] 第二行译文\n[2] 第三行译文";
        let out = parse_indexed_translations(raw, 3);
        assert_eq!(out[0].as_deref(), Some("第一行译文"));
        assert_eq!(out[1].as_deref(), Some("第二行译文"));
        assert_eq!(out[2].as_deref(), Some("第三行译文"));
    }

    #[test]
    fn smart_auto_target_keeps_zh_for_mixed_text_and_flips_pure_zh() {
        assert_eq!(resolve_effective_target_lang("auto", "zh", "运行 Rust tests"), "zh");
        assert_eq!(resolve_effective_target_lang("auto", "zh", "今天天气很好"), "en");
        assert_eq!(resolve_effective_target_lang("auto", "auto", "Hello world"), "zh");
    }

    #[test]
    fn structured_json_extracts_message_content_and_skips_reasoning_content() {
        let r1_resp = r#"{
            "id": "chatcmpl-r1",
            "choices": [{
                "index": 0,
                "message": {
                    "role": "assistant",
                    "reasoning_content": "First think: \"content\": \"decoy\" should never be extracted!",
                    "content": "[0] 真正的最终译文"
                }
            }]
        }"#;
        assert_eq!(
            extract_openai_message_content(r1_resp).as_deref(),
            Some("[0] 真正的最终译文")
        );

        // If DeepSeek R1 returns content: null with only reasoning_content, must NOT leak reasoning_content
        let null_content_resp = r#"{
            "choices": [{
                "message": {
                    "role": "assistant",
                    "reasoning_content": "Internal chain of thought",
                    "content": null
                }
            }]
        }"#;
        assert_eq!(extract_openai_message_content(null_content_resp), None);
    }

    #[test]
    fn json_unescape_decodes_utf16_surrogate_pairs_for_emoji_and_cjk_ext_b() {
        // \uD83D\uDE00 = 😀 (U+1F600), \uD83D\uDE80 = 🚀 (U+1F680), \uD842\uDFB7 = 𠮷 (U+20BB7)
        let resp = r#"{"choices":[{"message":{"role":"assistant","content":"Hello \uD83D\uDE00 Rust \uD83D\uDE80 \uD842\uDFB7!"}}]}"#;
        assert_eq!(
            extract_openai_message_content(resp).as_deref(),
            Some("Hello 😀 Rust 🚀 𠮷!")
        );
        assert_eq!(
            unescape_json_string(r#""\uD83D\uDE00\n\t\"ok\"""#).as_deref(),
            Some("😀\n\t\"ok\"")
        );
        // Unpaired high surrogate recovers gracefully with U+FFFD
        assert_eq!(
            unescape_json_string(r#""bad\uD83Dok""#).as_deref(),
            Some("bad\u{FFFD}ok")
        );
    }

    #[test]
    fn local_ollama_endpoints_allowed_without_api_key_while_remote_requires_key() {
        let local1 = validate_endpoint_credentials("http://localhost:11434/v1", "").unwrap();
        assert_eq!(
            local1,
            (false, "localhost".to_string(), 11434, "/v1/chat/completions".to_string())
        );
        let local2 = validate_endpoint_credentials("http://127.0.0.1:11434/v1", "   ").unwrap();
        assert_eq!(
            local2,
            (false, "127.0.0.1".to_string(), 11434, "/v1/chat/completions".to_string())
        );
        let local_v6 = validate_endpoint_credentials("http://[::1]:11434/v1", "").unwrap();
        assert_eq!(
            local_v6,
            (false, "::1".to_string(), 11434, "/v1/chat/completions".to_string())
        );
        // Remote endpoint with empty API key must be rejected
        assert!(validate_endpoint_credentials("https://api.deepseek.com/v1", "").is_err());
        // Remote endpoint with non-empty API key passes
        assert!(validate_endpoint_credentials("https://api.deepseek.com/v1", "sk-test").is_ok());
    }

    #[test]
    fn http_status_validation_handles_2xx_401_429_and_5xx() {
        assert!(format_http_status_error(200, "{}").is_ok());
        assert!(format_http_status_error(204, "").is_ok());
        let e401 = format_http_status_error(401, r#"{"error":{"message":"invalid key"}}"#).unwrap_err();
        assert!(e401.contains("401") && e401.contains("invalid key"));
        let e429 = format_http_status_error(429, r#"{"error":{"message":"rate limit"}}"#).unwrap_err();
        assert!(e429.contains("429") && e429.contains("rate limit"));
        let e503 = format_http_status_error(503, "").unwrap_err();
        assert!(e503.contains("503"));
    }

    #[test]
    fn dpapi_decrypt_failure_reports_clear_diagnostic_while_empty_key_keeps_missing_message() {
        let mut empty_ai = AiConfig::default();
        empty_ai.api_key.clear();
        let err_empty = resolve_endpoint_and_api_key(&empty_ai).unwrap_err();
        assert_eq!(err_empty, "未配置 DeepSeek API Key，请在控制台「AI 翻译」页配置。");

        let mut bad_dpapi = AiConfig::default();
        bad_dpapi.api_key = "dpapi:NOT_VALID_DPAPI_PAYLOAD!!!".to_string();
        let err_dpapi = resolve_endpoint_and_api_key(&bad_dpapi).unwrap_err();
        assert!(err_dpapi.contains("DPAPI"));
        assert!(err_dpapi.contains("重新保存"));

        // Local Ollama endpoint remains allowed even if a stale dpapi string fails to decrypt
        let mut local_bad_dpapi = AiConfig::default();
        local_bad_dpapi.base_url = "http://localhost:11434/v1".to_string();
        local_bad_dpapi.api_key = "dpapi:NOT_VALID_DPAPI_PAYLOAD!!!".to_string();
        assert!(resolve_endpoint_and_api_key(&local_bad_dpapi).is_ok());
    }
}
