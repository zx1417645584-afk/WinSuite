//! WinHTTP networking (with RAII handle guards, automatic proxy, decompression, cancellation,
//! and strict size caps) plus remote thumbnail and animated GIF / static preview media decoding.

use std::ffi::c_void;
use std::io::Cursor;
use std::sync::atomic::{AtomicBool, Ordering};

use image::codecs::gif::GifDecoder;
use image::imageops::{FilterType, resize};
use image::{AnimationDecoder, ImageDecoder, RgbaImage};
use windows::Win32::Networking::WinHttp::{
    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
    WINHTTP_DECOMPRESSION_FLAG_DEFLATE, WINHTTP_DECOMPRESSION_FLAG_GZIP, WINHTTP_FLAG_SECURE,
    WINHTTP_OPEN_REQUEST_FLAGS, WINHTTP_OPTION_DECOMPRESSION, WINHTTP_QUERY_CONTENT_LENGTH,
    WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE, WinHttpCloseHandle, WinHttpConnect,
    WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable, WinHttpQueryHeaders,
    WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetOption,
    WinHttpSetTimeouts,
};
use windows::core::{PCWSTR, w};

use super::{
    DecodedPreviewFrame, DecodedPreviewMedia, WORKSHOP_PREVIEW_MAX_BYTES,
    WORKSHOP_PREVIEW_MAX_EDGE, WORKSHOP_PREVIEW_MAX_FRAMES, WORKSHOP_PREVIEW_STATIC_MAX_WIDTH,
    WorkshopBrowseQuery, WorkshopBrowseResult, build_browse_url, parse_browse_html,
};
use crate::wallpaper_store::DecodedImage;

/// Default WinHTTP timeout in milliseconds (matching C# 22-second timeout).
pub const DEFAULT_HTTP_TIMEOUT_MS: u32 = 22_000;

/// Maximum response payload for Steam Workshop HTML pages (16 MiB).
pub const WORKSHOP_HTML_MAX_BYTES: usize = 16 * 1024 * 1024;

/// Maximum response payload for Workshop card thumbnails (8 MiB).
pub const WORKSHOP_THUMB_MAX_BYTES: usize = 8 * 1024 * 1024;

const MAX_GIF_CANVAS_PIXELS: u64 = 16_000_000;
const MAX_STATIC_CANVAS_PIXELS: u64 = 64_000_000;
const READ_CHUNK_CAP: usize = 64 * 1024;

const USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0.0.0 Safari/537.36";
const ACCEPT_LANGUAGE_HEADER: &str = "Accept-Language: zh-CN,zh;q=0.9,en;q=0.8\r\n";

/// Deterministic RAII guard for WinHTTP `HINTERNET` handles (`*mut c_void`).
struct HInternetGuard(*mut c_void);

impl HInternetGuard {
    fn new(handle: *mut c_void) -> Option<Self> {
        if handle.is_null() {
            None
        } else {
            Some(Self(handle))
        }
    }

    fn raw(&self) -> *mut c_void {
        self.0
    }
}

impl Drop for HInternetGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
            self.0 = std::ptr::null_mut();
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedUrl {
    secure: bool,
    host: String,
    port: u16,
    path_and_query: String,
}

fn is_cancelled(cancel: Option<&AtomicBool>) -> bool {
    cancel.is_some_and(|flag| flag.load(Ordering::Relaxed))
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn parse_http_url(url: &str) -> Result<ParsedUrl, String> {
    let trimmed = url.trim();
    let (secure, default_port, rest) = if let Some(r) = trimmed.strip_prefix("https://") {
        (true, 443u16, r)
    } else if let Some(r) = trimmed.strip_prefix("http://") {
        (false, 80u16, r)
    } else if trimmed.len() >= 8 && trimmed[..8].eq_ignore_ascii_case("https://") {
        (true, 443u16, &trimmed[8..])
    } else if trimmed.len() >= 7 && trimmed[..7].eq_ignore_ascii_case("http://") {
        (false, 80u16, &trimmed[7..])
    } else {
        return Err("仅支持 http:// 或 https:// 链接。".to_string());
    };

    // Strip #fragment if present
    let without_frag = rest.split('#').next().unwrap_or(rest);

    // Split authority vs path/query
    let auth_end = without_frag
        .find(['/', '?'])
        .unwrap_or(without_frag.len());
    let authority = &without_frag[..auth_end];
    if authority.is_empty() {
        return Err("URL 缺少主机名。".to_string());
    }

    let path_and_query = if auth_end >= without_frag.len() {
        "/".to_string()
    } else if without_frag.as_bytes()[auth_end] == b'?' {
        format!("/{}", &without_frag[auth_end..])
    } else {
        without_frag[auth_end..].to_string()
    };

    // Parse host and optional :port (supporting IPv6 literals like [::1]:8080)
    let (host, port) = if let Some(after_bracket) = authority.strip_prefix('[') {
        let close = after_bracket
            .find(']')
            .ok_or_else(|| "URL IPv6 主机格式无效。".to_string())?;
        let ipv6_host = &after_bracket[..close];
        let tail = &after_bracket[close + 1..];
        let port = if let Some(port_str) = tail.strip_prefix(':') {
            port_str
                .parse::<u16>()
                .map_err(|_| "URL 端口号无效。".to_string())?
        } else if tail.is_empty() {
            default_port
        } else {
            return Err("URL 主机端口格式无效。".to_string());
        };
        (ipv6_host.to_string(), port)
    } else if let Some(colon) = authority.rfind(':') {
        let h = &authority[..colon];
        let port_str = &authority[colon + 1..];
        let port = port_str
            .parse::<u16>()
            .map_err(|_| "URL 端口号无效。".to_string())?;
        (h.to_string(), port)
    } else {
        (authority.to_string(), default_port)
    };

    if host.trim().is_empty() {
        return Err("URL 主机名为空。".to_string());
    }

    Ok(ParsedUrl {
        secure,
        host,
        port,
        path_and_query,
    })
}

/// Performs a synchronous HTTP/HTTPS `GET` via WinHTTP with system/automatic proxy, transparent
/// gzip/deflate decompression, bounded response size, and cooperative cancellation.
pub fn http_get_bytes(
    url: &str,
    max_bytes: usize,
    timeout_ms: u32,
    cancel: Option<&AtomicBool>,
) -> Result<Vec<u8>, String> {
    if is_cancelled(cancel) {
        return Err("已取消网络请求。".to_string());
    }
    if max_bytes == 0 {
        return Err("max_bytes 必须大于 0。".to_string());
    }

    let parsed = parse_http_url(url)?;
    let eff_timeout = if timeout_ms == 0 {
        DEFAULT_HTTP_TIMEOUT_MS
    } else {
        timeout_ms
    };
    let timeout_i32 = i32::try_from(eff_timeout).unwrap_or(i32::MAX);

    let ua_w = to_wide_null(USER_AGENT);
    let session = unsafe {
        let h = WinHttpOpen(
            PCWSTR(ua_w.as_ptr()),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        );
        if !h.is_null() {
            HInternetGuard::new(h)
        } else {
            let fallback = WinHttpOpen(
                PCWSTR(ua_w.as_ptr()),
                WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            );
            HInternetGuard::new(fallback)
        }
    }
    .ok_or_else(|| "初始化 WinHTTP 会话失败。".to_string())?;

    unsafe {
        let _ = WinHttpSetTimeouts(
            session.raw(),
            timeout_i32,
            timeout_i32,
            timeout_i32,
            timeout_i32,
        );
        let decomp_flags: u32 = WINHTTP_DECOMPRESSION_FLAG_GZIP | WINHTTP_DECOMPRESSION_FLAG_DEFLATE;
        let decomp_bytes = decomp_flags.to_ne_bytes();
        let _ = WinHttpSetOption(
            Some(session.raw().cast_const()),
            WINHTTP_OPTION_DECOMPRESSION,
            Some(&decomp_bytes),
        );
    }

    if is_cancelled(cancel) {
        return Err("已取消网络请求。".to_string());
    }

    let host_w = to_wide_null(&parsed.host);
    let conn = unsafe {
        HInternetGuard::new(WinHttpConnect(
            session.raw(),
            PCWSTR(host_w.as_ptr()),
            parsed.port,
            0,
        ))
    }
    .ok_or_else(|| format!("连接主机 {} 失败。", parsed.host))?;

    let path_w = to_wide_null(&parsed.path_and_query);
    let flags = if parsed.secure {
        WINHTTP_FLAG_SECURE
    } else {
        WINHTTP_OPEN_REQUEST_FLAGS(0)
    };
    let req = unsafe {
        HInternetGuard::new(WinHttpOpenRequest(
            conn.raw(),
            w!("GET"),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            flags,
        ))
    }
    .ok_or_else(|| "创建 HTTP 请求失败。".to_string())?;

    unsafe {
        let decomp_flags: u32 = WINHTTP_DECOMPRESSION_FLAG_GZIP | WINHTTP_DECOMPRESSION_FLAG_DEFLATE;
        let decomp_bytes = decomp_flags.to_ne_bytes();
        let _ = WinHttpSetOption(
            Some(req.raw().cast_const()),
            WINHTTP_OPTION_DECOMPRESSION,
            Some(&decomp_bytes),
        );
    }

    let headers_w: Vec<u16> = ACCEPT_LANGUAGE_HEADER.encode_utf16().collect();
    unsafe {
        WinHttpSendRequest(req.raw(), Some(&headers_w), None, 0, 0, 0)
            .map_err(|e| format!("发送网络请求失败：{e}"))?;
        if is_cancelled(cancel) {
            return Err("已取消网络请求。".to_string());
        }
        WinHttpReceiveResponse(req.raw(), std::ptr::null_mut())
            .map_err(|e| format!("接收网络响应失败：{e}"))?;
    }

    if is_cancelled(cancel) {
        return Err("已取消网络请求。".to_string());
    }

    let mut status_code: u32 = 0;
    let mut status_len = std::mem::size_of::<u32>() as u32;
    unsafe {
        WinHttpQueryHeaders(
            req.raw(),
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some((&mut status_code as *mut u32).cast()),
            &mut status_len,
            std::ptr::null_mut(),
        )
        .map_err(|e| format!("读取 HTTP 状态码失败：{e}"))?;
    }
    if !(200..=299).contains(&status_code) {
        return Err(format!("服务器返回 HTTP {status_code}，请检查网络连接或系统代理。"));
    }

    // Optional Content-Length pre-check (if header is present)
    let mut cl_buf = [0u16; 32];
    let mut cl_bytes = (cl_buf.len() * std::mem::size_of::<u16>()) as u32;
    let cl_ok = unsafe {
        WinHttpQueryHeaders(
            req.raw(),
            WINHTTP_QUERY_CONTENT_LENGTH,
            PCWSTR::null(),
            Some(cl_buf.as_mut_ptr().cast()),
            &mut cl_bytes,
            std::ptr::null_mut(),
        )
        .is_ok()
    };
    let mut initial_cap = 16 * 1024usize;
    if cl_ok && cl_bytes > 0 {
        let len_u16 = (cl_bytes as usize) / std::mem::size_of::<u16>();
        let cl_str = String::from_utf16_lossy(&cl_buf[..len_u16.min(cl_buf.len())]);
        if let Ok(content_len) = cl_str.trim_matches('\0').trim().parse::<u64>() {
            if content_len > max_bytes as u64 {
                return Err(format!(
                    "响应体过大（{content_len} B 超过上限 {max_bytes} B）。"
                ));
            }
            initial_cap = (content_len as usize).min(2 * 1024 * 1024);
        }
    }

    let mut out = Vec::with_capacity(initial_cap);
    let mut chunk = vec![0u8; READ_CHUNK_CAP];
    loop {
        if is_cancelled(cancel) {
            return Err("已取消网络请求。".to_string());
        }
        let mut avail: u32 = 0;
        unsafe {
            WinHttpQueryDataAvailable(req.raw(), &mut avail)
                .map_err(|e| format!("查询可读数据失败：{e}"))?;
        }
        if avail == 0 {
            break;
        }
        let to_read = (avail as usize).min(chunk.len());
        let mut read_bytes: u32 = 0;
        unsafe {
            WinHttpReadData(
                req.raw(),
                chunk.as_mut_ptr().cast(),
                to_read as u32,
                &mut read_bytes,
            )
            .map_err(|e| format!("读取响应数据失败：{e}"))?;
        }
        if read_bytes == 0 {
            break;
        }
        let n = read_bytes as usize;
        if out.len().saturating_add(n) > max_bytes {
            return Err(format!("响应体超过最大允许大小（{max_bytes} B）。"));
        }
        out.extend_from_slice(&chunk[..n]);
    }

    Ok(out)
}

/// Fetches and parses a Steam Workshop browse page for `query`.
pub fn fetch_browse_page(
    query: &WorkshopBrowseQuery,
    cancel: Option<&AtomicBool>,
) -> Result<WorkshopBrowseResult, String> {
    let url = build_browse_url(query);
    let bytes = http_get_bytes(&url, WORKSHOP_HTML_MAX_BYTES, DEFAULT_HTTP_TIMEOUT_MS, cancel)
        .map_err(|e| format!("连接 Steam 创意工坊失败：{e}（国内网络通常需先开启代理/加速工具）"))?;
    let html = String::from_utf8_lossy(&bytes);
    parse_browse_html(&html, query.page.max(1))
}

/// Downloads a remote Workshop card thumbnail (up to 8 MiB) and decodes it to premultiplied BGRA8.
pub fn fetch_remote_thumbnail(
    url: &str,
    max_width: u32,
    cancel: Option<&AtomicBool>,
) -> Result<DecodedImage, String> {
    let bytes = http_get_bytes(url, WORKSHOP_THUMB_MAX_BYTES, DEFAULT_HTTP_TIMEOUT_MS, cancel)?;
    if is_cancelled(cancel) {
        return Err("已取消缩略图解码。".to_string());
    }
    decode_thumbnail_bytes(&bytes, max_width)
}

/// Decodes in-memory thumbnail image bytes (PNG/JPEG/WebP/BMP/GIF) to premultiplied BGRA8,
/// scaling proportionally down to `max_width` if wider.
pub fn decode_thumbnail_bytes(bytes: &[u8], max_width: u32) -> Result<DecodedImage, String> {
    if bytes.len() < 8 {
        return Err("缩略图数据不完整。".to_string());
    }
    let img = image::load_from_memory(bytes).map_err(|e| format!("解码缩略图失败：{e}"))?;
    let (orig_w, orig_h) = (img.width(), img.height());
    if orig_w == 0 || orig_h == 0 {
        return Err("缩略图尺寸无效。".to_string());
    }
    if (orig_w as u64) * (orig_h as u64) > MAX_STATIC_CANVAS_PIXELS {
        return Err("缩略图分辨率过大。".to_string());
    }

    let rgba = if max_width > 0 && orig_w > max_width {
        let new_h = ((orig_h as u64 * max_width as u64) / (orig_w as u64)).max(1) as u32;
        img.resize_exact(max_width, new_h, FilterType::Triangle)
            .to_rgba8()
    } else {
        img.to_rgba8()
    };

    let (width, height) = rgba.dimensions();
    Ok(DecodedImage {
        width,
        height,
        premul_bgra: rgba_to_premul_bgra(&rgba),
    })
}

/// Downloads a remote Workshop preview asset (up to 18 MiB) and decodes it as either an animated
/// GIF frame sequence (`<= 640px` long edge, `<= 72` frames) or a static image (`<= 860px` width).
pub fn load_preview_media(
    url: &str,
    cancel: Option<&AtomicBool>,
) -> Result<DecodedPreviewMedia, String> {
    let bytes = http_get_bytes(url, WORKSHOP_PREVIEW_MAX_BYTES, DEFAULT_HTTP_TIMEOUT_MS, cancel)?;
    decode_preview_media_bytes(&bytes, cancel)
}

/// Decodes raw Workshop preview bytes into [`DecodedPreviewMedia`] with zero temporary disk files.
pub fn decode_preview_media_bytes(
    bytes: &[u8],
    cancel: Option<&AtomicBool>,
) -> Result<DecodedPreviewMedia, String> {
    if is_cancelled(cancel) {
        return Err("已取消预览解码。".to_string());
    }
    if bytes.len() < 16 {
        return Err("预览图数据不完整。".to_string());
    }

    if bytes.starts_with(b"GIF8") {
        if let Some(animated) = try_decode_animated_gif(bytes, cancel)? {
            return Ok(animated);
        }
    }

    if is_cancelled(cancel) {
        return Err("已取消预览解码。".to_string());
    }

    let static_img = decode_thumbnail_bytes(bytes, WORKSHOP_PREVIEW_STATIC_MAX_WIDTH)?;
    let (width, height) = (static_img.width, static_img.height);
    Ok(DecodedPreviewMedia {
        frames: vec![DecodedPreviewFrame {
            rgba_bgra_premul: static_img.premul_bgra,
            width,
            height,
            delay_ms: 1000,
        }],
        is_animated: false,
        width,
        height,
    })
}

fn try_decode_animated_gif(
    bytes: &[u8],
    cancel: Option<&AtomicBool>,
) -> Result<Option<DecodedPreviewMedia>, String> {
    let decoder = match GifDecoder::new(Cursor::new(bytes)) {
        Ok(d) => d,
        Err(_) => return Ok(None),
    };
    let (canvas_w, canvas_h) = decoder.dimensions();
    if canvas_w == 0 || canvas_h == 0 || (canvas_w as u64) * (canvas_h as u64) > MAX_GIF_CANVAS_PIXELS
    {
        return Ok(None);
    }

    let estimated_total = count_gif_frames_fast(bytes);
    if estimated_total <= 1 {
        return Ok(None);
    }

    let stride = estimated_total.div_ceil(WORKSHOP_PREVIEW_MAX_FRAMES).max(1);
    let (out_w, out_h) = compute_max_edge_dimensions(canvas_w, canvas_h, WORKSHOP_PREVIEW_MAX_EDGE);

    let mut out_frames = Vec::with_capacity(estimated_total.min(WORKSHOP_PREVIEW_MAX_FRAMES));
    let mut accumulated_delay: u32 = 0;

    for (idx, frame_res) in decoder.into_frames().enumerate() {
        if is_cancelled(cancel) {
            return Err("已取消预览解码。".to_string());
        }
        let frame = match frame_res {
            Ok(f) => f,
            Err(_) => {
                // If we already decoded multiple valid frames, keep them; otherwise fallback to static
                if out_frames.len() > 1 {
                    break;
                }
                return Ok(None);
            }
        };

        let (numer, denom) = frame.delay().numer_denom_ms();
        let raw_delay = if denom == 0 { 80 } else { numer / denom };
        let clamped_delay = if raw_delay < 33 {
            66
        } else if raw_delay > 2000 {
            2000
        } else {
            raw_delay
        };
        accumulated_delay = accumulated_delay.saturating_add(clamped_delay);

        let is_last_estimated = idx + 1 == estimated_total;
        let should_keep = (idx % stride == 0 || is_last_estimated)
            && out_frames.len() < WORKSHOP_PREVIEW_MAX_FRAMES;

        if should_keep {
            let rgba = frame.into_buffer();
            let resized = if rgba.width() != out_w || rgba.height() != out_h {
                resize(&rgba, out_w, out_h, FilterType::Triangle)
            } else {
                rgba
            };
            let (fw, fh) = resized.dimensions();
            out_frames.push(DecodedPreviewFrame {
                rgba_bgra_premul: rgba_to_premul_bgra(&resized),
                width: fw,
                height: fh,
                delay_ms: accumulated_delay.clamp(33, 2000),
            });
            accumulated_delay = 0;
        }
    }

    if out_frames.len() > 1 {
        Ok(Some(DecodedPreviewMedia {
            frames: out_frames,
            is_animated: true,
            width: out_w,
            height: out_h,
        }))
    } else {
        Ok(None)
    }
}

fn compute_max_edge_dimensions(w: u32, h: u32, max_edge: u32) -> (u32, u32) {
    let longest = w.max(h);
    if longest <= max_edge || longest == 0 {
        return (w.max(1), h.max(1));
    }
    let scale = max_edge as f64 / longest as f64;
    let out_w = ((w as f64 * scale).round() as u32).max(1);
    let out_h = ((h as f64 * scale).round() as u32).max(1);
    (out_w, out_h)
}

/// Fast zero-allocation GIF87a/89a frame counter walking block headers so we can determine
/// downsampling `stride` without buffering all full-resolution frames in RAM.
fn count_gif_frames_fast(bytes: &[u8]) -> usize {
    if bytes.len() < 13 || (!bytes.starts_with(b"GIF89a") && !bytes.starts_with(b"GIF87a")) {
        return 0;
    }
    let packed = bytes[10];
    let mut pos = 13usize;
    if (packed & 0x80) != 0 {
        let gct_entries = 1usize << ((packed & 0x07) + 1);
        pos = pos.saturating_add(gct_entries * 3);
    }

    let mut frames = 0usize;
    while pos < bytes.len() {
        match bytes[pos] {
            0x3B => break, // Trailer
            0x2C => {
                // Image Descriptor: 10 bytes + optional local color table + 1-byte LZW min code size + sub-blocks
                if pos + 10 > bytes.len() {
                    break;
                }
                frames += 1;
                let img_packed = bytes[pos + 9];
                pos += 10;
                if (img_packed & 0x80) != 0 {
                    let lct_entries = 1usize << ((img_packed & 0x07) + 1);
                    pos = pos.saturating_add(lct_entries * 3);
                }
                if pos >= bytes.len() {
                    break;
                }
                pos += 1; // LZW minimum code size
                pos = skip_gif_sub_blocks(bytes, pos);
            }
            0x21 => {
                // Extension: 0x21, label, then sub-blocks
                if pos + 2 > bytes.len() {
                    break;
                }
                pos += 2;
                pos = skip_gif_sub_blocks(bytes, pos);
            }
            _ => {
                // Malformed padding/byte; advance defensively to avoid infinite loops
                pos += 1;
            }
        }
    }
    frames
}

fn skip_gif_sub_blocks(bytes: &[u8], mut pos: usize) -> usize {
    while pos < bytes.len() {
        let block_len = bytes[pos] as usize;
        pos += 1;
        if block_len == 0 {
            break;
        }
        pos = pos.saturating_add(block_len);
    }
    pos
}

fn rgba_to_premul_bgra(rgba: &RgbaImage) -> Vec<u8> {
    let raw = rgba.as_raw();
    let mut premul_bgra = Vec::with_capacity(raw.len());
    for px in raw.chunks_exact(4) {
        let r = px[0] as u16;
        let g = px[1] as u16;
        let b = px[2] as u16;
        let a = px[3] as u16;
        match a {
            0 => premul_bgra.extend_from_slice(&[0, 0, 0, 0]),
            255 => premul_bgra.extend_from_slice(&[b as u8, g as u8, r as u8, 255]),
            _ => {
                let pb = ((b * a + 127) / 255) as u8;
                let pg = ((g * a + 127) / 255) as u8;
                let pr = ((r * a + 127) / 255) as u8;
                premul_bgra.extend_from_slice(&[pb, pg, pr, a as u8]);
            }
        }
    }
    premul_bgra
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use image::codecs::gif::GifEncoder;
    use image::codecs::png::PngEncoder;
    use image::{Delay, Frame, ImageEncoder, Rgba};

    #[test]
    fn parse_http_url_handles_https_http_ports_queries_and_rejects_bad_schemes() {
        let u1 = parse_http_url("https://steamcommunity.com/workshop/browse/?appid=431960#top")
            .expect("https url");
        assert!(u1.secure);
        assert_eq!(u1.host, "steamcommunity.com");
        assert_eq!(u1.port, 443);
        assert_eq!(u1.path_and_query, "/workshop/browse/?appid=431960");

        let u2 = parse_http_url("http://127.0.0.1:8080").expect("http with port");
        assert!(!u2.secure);
        assert_eq!(u2.host, "127.0.0.1");
        assert_eq!(u2.port, 8080);
        assert_eq!(u2.path_and_query, "/");

        let u3 = parse_http_url("https://example.com?x=1").expect("query without slash");
        assert_eq!(u3.path_and_query, "/?x=1");

        assert!(parse_http_url("ftp://example.com/a").is_err());
        assert!(parse_http_url("https:///nohost").is_err());
    }

    #[test]
    fn decode_preview_media_decodes_animated_gif_with_stride_delay_clamp_and_resize() {
        // Synthesize an 80-frame animated GIF (exceeding WORKSHOP_PREVIEW_MAX_FRAMES = 72)
        // with a 720x360 canvas (exceeding WORKSHOP_PREVIEW_MAX_EDGE = 640) and 20ms frame delay.
        let mut gif_bytes = Vec::new();
        {
            let mut encoder = GifEncoder::new(&mut gif_bytes);
            for i in 0..80u32 {
                let mut img = RgbaImage::new(720, 360);
                let px = Rgba([(i * 3) as u8, 128, 220, 255]);
                for p in img.pixels_mut() {
                    *p = px;
                }
                // 20ms delay (< 33ms -> should clamp to 66ms per frame, accumulated across stride=2 -> 132ms)
                let frame = Frame::from_parts(img, 0, 0, Delay::from_numer_denom_ms(20, 1));
                encoder.encode_frame(frame).expect("encode gif frame");
            }
        }

        assert_eq!(count_gif_frames_fast(&gif_bytes), 80);

        let media = decode_preview_media_bytes(&gif_bytes, None).expect("decode animated gif");
        assert!(media.is_animated);
        assert_eq!(media.width, 640);
        assert_eq!(media.height, 320);
        assert!(media.frames.len() > 1);
        assert!(media.frames.len() <= WORKSHOP_PREVIEW_MAX_FRAMES);
        for f in &media.frames {
            assert_eq!(f.width, 640);
            assert_eq!(f.height, 320);
            assert_eq!(f.rgba_bgra_premul.len(), (640 * 320 * 4) as usize);
            assert!((33..=2000).contains(&f.delay_ms));
        }

        // Cancelled decode aborts cleanly
        let cancel = AtomicBool::new(true);
        assert!(decode_preview_media_bytes(&gif_bytes, Some(&cancel)).is_err());
    }

    #[test]
    fn decode_preview_media_falls_back_to_static_for_png_and_single_frame_gif() {
        // Static PNG wider than 860px -> resized to 860px width
        let mut png_bytes = Vec::new();
        {
            let img = RgbaImage::from_pixel(1000, 500, Rgba([200, 100, 50, 128]));
            let encoder = PngEncoder::new(&mut png_bytes);
            encoder
                .write_image(img.as_raw(), 1000, 500, image::ExtendedColorType::Rgba8)
                .expect("encode png");
        }

        let media = decode_preview_media_bytes(&png_bytes, None).expect("decode static png");
        assert!(!media.is_animated);
        assert_eq!(media.frames.len(), 1);
        assert_eq!(media.width, WORKSHOP_PREVIEW_STATIC_MAX_WIDTH);
        assert_eq!(media.height, 430);
        assert_eq!(media.frames[0].delay_ms, 1000);

        // Verify premultiplied BGRA pixel order on alpha=128 (b=50, g=100, r=200)
        let first_px = &media.frames[0].rgba_bgra_premul[0..4];
        assert_eq!(first_px[3], 128);
        assert_eq!(first_px[0], ((50u16 * 128 + 127) / 255) as u8);
        assert_eq!(first_px[1], ((100u16 * 128 + 127) / 255) as u8);
        assert_eq!(first_px[2], ((200u16 * 128 + 127) / 255) as u8);

        // Single-frame GIF falls back to static 1-frame media
        let mut single_gif = Vec::new();
        {
            let mut encoder = GifEncoder::new(&mut single_gif);
            let img = RgbaImage::from_pixel(64, 32, Rgba([10, 20, 30, 255]));
            let frame = Frame::from_parts(img, 0, 0, Delay::from_numer_denom_ms(100, 1));
            encoder.encode_frame(frame).expect("encode 1-frame gif");
        }
        let single_media =
            decode_preview_media_bytes(&single_gif, None).expect("decode 1-frame gif");
        assert!(!single_media.is_animated);
        assert_eq!(single_media.frames.len(), 1);
        assert_eq!(single_media.width, 64);
        assert_eq!(single_media.height, 32);
    }

    #[test]
    fn decode_thumbnail_bytes_resizes_and_rejects_tiny_input() {
        assert!(decode_thumbnail_bytes(&[1, 2, 3], 320).is_err());

        let mut png_bytes = Vec::new();
        let img = RgbaImage::from_pixel(640, 360, Rgba([10, 20, 30, 255]));
        PngEncoder::new(&mut png_bytes)
            .write_image(img.as_raw(), 640, 360, image::ExtendedColorType::Rgba8)
            .expect("encode png");

        let thumb = decode_thumbnail_bytes(&png_bytes, 320).expect("decode thumb");
        assert_eq!(thumb.width, 320);
        assert_eq!(thumb.height, 180);
        assert_eq!(thumb.premul_bgra.len(), (320 * 180 * 4) as usize);
        assert_eq!(&thumb.premul_bgra[0..4], &[30, 20, 10, 255]);
    }
}
