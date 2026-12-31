//! Secure local custom-protocol asset server for WebView2 (`https://frame.localhost/...`),
//! avoiding `file://` CORS restrictions while blocking path traversal outside the wallpaper root.

use std::borrow::Cow;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};

use wry::http::{Request, Response, StatusCode, header};

/// Custom URI scheme registered with WebView2 (`https://frame.localhost/...`).
pub const WALLPAPER_PROTOCOL_SCHEME: &str = "frame";

/// Maximum chunk size served per HTTP `206 Partial Content` range request (4 MiB).
/// Prevents 200+ MB `.webm`/`.flac` media assets in rich web wallpapers from being read
/// monolithically into RAM while enabling instant Chromium seeking & smooth streaming.
const MAX_RANGE_CHUNK_BYTES: u64 = 4 * 1024 * 1024;

/// Builds the full entry URL for `relative_entry` (e.g. `"index.html"` -> `"https://frame.localhost/index.html"`).
#[must_use]
pub fn build_entry_url(relative_entry: &str) -> String {
    let clean = relative_entry
        .replace('\\', "/")
        .trim_start_matches("./")
        .trim_start_matches('/')
        .to_string();
    format!("https://{WALLPAPER_PROTOCOL_SCHEME}.localhost/{clean}")
}

/// Resolves an incoming HTTP request path safely under `root_dir` and returns an HTTP response.
#[must_use]
pub fn serve_local_asset(
    root_dir: &Path,
    request: &Request<Vec<u8>>,
) -> Response<Cow<'static, [u8]>> {
    let raw_path = request.uri().path();
    let decoded = percent_decode(raw_path);
    let trimmed = decoded.trim_start_matches('/');
    let rel = if trimmed.is_empty() {
        "index.html"
    } else {
        trimmed
    };

    let Some(safe_path) = resolve_safe_path(root_dir, rel) else {
        return text_response(StatusCode::FORBIDDEN, "Forbidden path");
    };

    let Ok(mut file) = File::open(&safe_path) else {
        return text_response(StatusCode::NOT_FOUND, "Not found");
    };
    let Ok(meta) = file.metadata() else {
        return text_response(StatusCode::NOT_FOUND, "Not found");
    };
    if !meta.is_file() {
        return text_response(StatusCode::NOT_FOUND, "Not found");
    }

    let file_len = meta.len();
    let mime = guess_mime_type(&safe_path);

    if let Some(range_val) = request.headers().get(header::RANGE).and_then(|v| v.to_str().ok()) {
        if file_len == 0 {
            return Response::builder()
                .status(StatusCode::RANGE_NOT_SATISFIABLE)
                .header(header::CONTENT_RANGE, "bytes */0")
                .header(header::ACCEPT_RANGES, "bytes")
                .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
                .body(Cow::Borrowed(&[][..]))
                .unwrap_or_else(|_| text_response(StatusCode::RANGE_NOT_SATISFIABLE, "Invalid range"));
        }
        let Some((start, requested_end)) = parse_byte_range(range_val, file_len) else {
            return Response::builder()
                .status(StatusCode::RANGE_NOT_SATISFIABLE)
                .header(header::CONTENT_RANGE, format!("bytes */{file_len}"))
                .header(header::ACCEPT_RANGES, "bytes")
                .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
                .body(Cow::Borrowed(&[][..]))
                .unwrap_or_else(|_| text_response(StatusCode::RANGE_NOT_SATISFIABLE, "Invalid range"));
        };
        let end = requested_end
            .min(start.saturating_add(MAX_RANGE_CHUNK_BYTES - 1))
            .min(file_len - 1);
        let chunk_len = (end - start + 1) as usize;
        if file.seek(SeekFrom::Start(start)).is_err() {
            return text_response(StatusCode::INTERNAL_SERVER_ERROR, "Seek error");
        }
        let mut buf = vec![0u8; chunk_len];
        let mut read_total = 0usize;
        while read_total < chunk_len {
            match file.read(&mut buf[read_total..]) {
                Ok(0) => break,
                Ok(n) => read_total += n,
                Err(_) => return text_response(StatusCode::INTERNAL_SERVER_ERROR, "Read error"),
            }
        }
        buf.truncate(read_total);
        let actual_end = start + buf.len().saturating_sub(1) as u64;
        return Response::builder()
            .status(StatusCode::PARTIAL_CONTENT)
            .header(header::CONTENT_TYPE, mime)
            .header(header::ACCEPT_RANGES, "bytes")
            .header(header::CONTENT_LENGTH, buf.len().to_string())
            .header(
                header::CONTENT_RANGE,
                format!("bytes {start}-{actual_end}/{file_len}"),
            )
            .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
            .header(header::CACHE_CONTROL, "public, max-age=3600")
            .body(Cow::Owned(buf))
            .unwrap_or_else(|_| text_response(StatusCode::INTERNAL_SERVER_ERROR, "Response error"));
    }

    match fs::read(&safe_path) {
        Ok(bytes) => Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, mime)
            .header(header::ACCEPT_RANGES, "bytes")
            .header(header::CONTENT_LENGTH, bytes.len().to_string())
            .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
            .header(header::CACHE_CONTROL, "public, max-age=3600")
            .body(Cow::Owned(bytes))
            .unwrap_or_else(|_| text_response(StatusCode::INTERNAL_SERVER_ERROR, "Response error")),
        Err(_) => text_response(StatusCode::NOT_FOUND, "Not found"),
    }
}

/// Parses a single HTTP `Range: bytes=...` header value against `file_len`.
/// Returns inclusive `(start, end)` byte offsets if satisfiable.
#[must_use]
pub fn parse_byte_range(header_val: &str, file_len: u64) -> Option<(u64, u64)> {
    if file_len == 0 {
        return None;
    }
    let spec = header_val.trim().strip_prefix("bytes=")?.trim();
    let first = spec.split(',').next()?.trim();
    let (start_s, end_s) = first.split_once('-')?;
    let start_s = start_s.trim();
    let end_s = end_s.trim();
    if start_s.is_empty() {
        // Suffix byte range: `bytes=-N`
        let suffix: u64 = end_s.parse().ok()?;
        if suffix == 0 {
            return None;
        }
        let start = file_len.saturating_sub(suffix);
        return Some((start, file_len - 1));
    }
    let start: u64 = start_s.parse().ok()?;
    if start >= file_len {
        return None;
    }
    let end = if end_s.is_empty() {
        file_len - 1
    } else {
        let parsed_end: u64 = end_s.parse().ok()?;
        if parsed_end < start {
            return None;
        }
        parsed_end.min(file_len - 1)
    };
    Some((start, end))
}

fn text_response(status: StatusCode, body: &'static str) -> Response<Cow<'static, [u8]>> {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .body(Cow::Borrowed(body.as_bytes()))
        .expect("static HTTP response is valid")
}

/// Resolves `relative` under `root_dir`, rejecting any `..`, drive prefix, or root component.
#[must_use]
pub fn resolve_safe_path(root_dir: &Path, relative: &str) -> Option<PathBuf> {
    let mut clean = PathBuf::new();
    for comp in Path::new(relative).components() {
        match comp {
            Component::Normal(seg) => clean.push(seg),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    if clean.as_os_str().is_empty() {
        return None;
    }
    Some(root_dir.join(clean))
}

/// Minimal percent-decoder for URL paths (handles `%20` spaces and UTF-8 sequences).
#[must_use]
pub fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Maps common web wallpaper file extensions to accurate MIME types.
#[must_use]
pub fn guess_mime_type(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "application/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("avif") => "image/avif",
        Some("bmp") => "image/bmp",
        Some("ico") => "image/x-icon",
        Some("woff") => "font/woff",
        Some("woff2") => "font/woff2",
        Some("ttf") => "font/ttf",
        Some("otf") => "font/otf",
        Some("mp3") => "audio/mpeg",
        Some("flac") => "audio/flac",
        Some("m4a") => "audio/mp4",
        Some("aac") => "audio/aac",
        Some("opus") => "audio/opus",
        Some("ogg") => "audio/ogg",
        Some("wav") => "audio/wav",
        Some("mp4") => "video/mp4",
        Some("webm") => "video/webm",
        Some("wasm") => "application/wasm",
        Some("vtt") => "text/vtt; charset=utf-8",
        Some("glsl" | "vert" | "frag" | "txt" | "srt" | "lrc" | "ass") => {
            "text/plain; charset=utf-8"
        }
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_path_traversal_and_decodes_spaces() {
        let root = Path::new("C:/wallpapers/web1");
        assert_eq!(
            resolve_safe_path(root, "assets/bg image.png"),
            Some(PathBuf::from("C:/wallpapers/web1/assets/bg image.png"))
        );
        assert_eq!(resolve_safe_path(root, "../../Windows/win.ini"), None);
        assert_eq!(percent_decode("/my%20file%20name.js"), "/my file name.js");
        assert_eq!(
            build_entry_url(r".\sub\index.html"),
            "https://frame.localhost/sub/index.html"
        );
    }

    #[test]
    fn maps_common_web_mime_types() {
        assert_eq!(
            guess_mime_type(Path::new("index.html")),
            "text/html; charset=utf-8"
        );
        assert_eq!(
            guess_mime_type(Path::new("app.mjs")),
            "application/javascript; charset=utf-8"
        );
        assert_eq!(
            guess_mime_type(Path::new("shader.wasm")),
            "application/wasm"
        );
        assert_eq!(guess_mime_type(Path::new("song.flac")), "audio/flac");
        assert_eq!(
            guess_mime_type(Path::new("subs.vtt")),
            "text/vtt; charset=utf-8"
        );
    }

    #[test]
    fn serves_http_206_range_slices_for_large_media() {
        let dir = std::env::temp_dir().join(format!("dp_web_proto_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let data: Vec<u8> = (0u8..=255).cycle().take(1000).collect();
        fs::write(dir.join("mv.webm"), &data).unwrap();

        let req = Request::builder()
            .uri("https://frame.localhost/mv.webm")
            .header(header::RANGE, "bytes=100-199")
            .body(Vec::new())
            .unwrap();
        let resp = serve_local_asset(&dir, &req);
        assert_eq!(resp.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            resp.headers().get(header::CONTENT_RANGE).unwrap(),
            "bytes 100-199/1000"
        );
        assert_eq!(resp.headers().get(header::ACCEPT_RANGES).unwrap(), "bytes");
        assert_eq!(resp.body().as_ref(), &data[100..200]);

        let bad_req = Request::builder()
            .uri("https://frame.localhost/mv.webm")
            .header(header::RANGE, "bytes=2000-2010")
            .body(Vec::new())
            .unwrap();
        let bad_resp = serve_local_asset(&dir, &bad_req);
        assert_eq!(bad_resp.status(), StatusCode::RANGE_NOT_SATISFIABLE);

        let _ = fs::remove_dir_all(&dir);
    }
}
