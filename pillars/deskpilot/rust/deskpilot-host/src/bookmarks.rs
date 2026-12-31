//! Module 3: Right-Edge Global Bookmark Drawer (`Alt+B` + Smart Right-Edge Dwell).
//!
//! Architecture & Invariants:
//! - Zero-lock read-only Chromium (`Chrome` + `Edge`, `Default` & `Profile 1..3`) `Bookmarks`
//!   JSON parser with `FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE` and `mtime`/size cache.
//! - Multi-monitor Per-Monitor V2 DPI aware placement via `MonitorFromPoint` + `GetMonitorInfoW`
//!   + `GetDpiForMonitor` (NEVER primary-only `probe_desktop_metrics()`), clamping top below any
//!   active WinRust `topbar` overlapping that monitor.
//! - Anti-accidental-trigger edge dwell: rightmost 4px of the monitor's middle 60% vertical band,
//!   configurable dwell delay (`edge_reveal_delay_ms`), mouse/modifier suppression, and strict
//!   fullscreen game/video suppression (`SHQueryUserNotificationState` `QUNS_RUNNING_D3D_FULL_SCREEN`
//!   / `QUNS_BUSY` + foreground fullscreen monitor coverage check).
//! - Pure-Rust DirectComposition Liquid Glass + `OverlayPrismaticRim` + live foreground backdrop
//!   refraction + 60/120Hz `SpringTransition` horizontal slide animation (`begin_smooth_interaction`).
//! - 0% idle CPU/GPU on hide: stops slide/toast timers, releases `live_backdrop` & scratch buffers,
//!   and calls `dcomp_release_surface`.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashSet};
use std::ffi::c_void;
use std::fs;
use std::io::Read;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use deskpilot_glass::{
    OverlayBitmapLayer, OverlayLine, OverlayPrimitive, OverlayPrismaticRim, OverlayRichText,
    OverlayRoundedRect, OverlayTextAlign, PrismaticRimParams, SpringTransition, measure_text_size,
};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint, ValidateRect,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_CONTROL, VK_DOWN, VK_ESCAPE,
    VK_LBUTTON, VK_LWIN, VK_MBUTTON, VK_MENU, VK_RBUTTON, VK_RWIN, VK_SHIFT, VK_UP,
};
use windows_sys::Win32::UI::Shell::{
    QUNS_BUSY, QUNS_RUNNING_D3D_FULL_SCREEN, SHQueryUserNotificationState, ShellExecuteW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, FindWindowW, GetClassNameW, GetClientRect,
    GetCursorPos, GetForegroundWindow, GetWindowRect, HWND_TOPMOST, IsWindowVisible, KillTimer,
    RegisterClassExW, SW_HIDE, SW_SHOW, SW_SHOWNORMAL, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER,
    SetForegroundWindow, SetTimer, SetWindowPos, ShowWindow, WM_ACTIVATE, WM_CHAR, WM_ERASEBKGND,
    WM_KEYDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_RBUTTONUP, WM_TIMER,
    WNDCLASSEXW, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::clipboard::{read_system_clipboard_text, write_system_clipboard_text};
use crate::config::{
    BookmarkDrawerConfig, HostConfig, hash_debug_sig, save_bookmark_drawer_pinned_urls_to_config,
};
use crate::desktop::{self, to_wide_z};
use crate::glass::{
    GlassSkin, LivePopupBackdrop, NativeGlassLib, begin_smooth_interaction, capture_popup_backdrop,
    encode_zone_skin_code, end_smooth_interaction, estimate_backdrop_luma_norm,
    render_popup_glass_plate_with_live,
};
use crate::ime_edit::{
    TextEditAction, TextEditState, WM_IME_COMPOSITION, WM_IME_ENDCOMPOSITION, WM_IME_SETCONTEXT,
    WM_IME_STARTCOMPOSITION, enable_ime_for_window, is_ctrl_down, is_shift_down,
    strip_ime_composition_window_flag,
};

const FILE_SHARE_ALL: u32 = 0x0000_0001 | 0x0000_0002 | 0x0000_0004;
const WA_INACTIVE: usize = 0;
const WM_MOUSELEAVE: u32 = 0x02A3;

const TIMER_DRAWER_SLIDE: usize = 0x6701;
const TIMER_DRAWER_EDGE_DWELL: usize = 0x6702;
const TIMER_DRAWER_TOAST: usize = 0x6703;

const SLIDE_TICK_MS: u32 = 8; // ~120Hz smooth spring slide
const EDGE_POLL_CALM_MS: u32 = 120;
const EDGE_POLL_NEAR_MS: u32 = 36;
const TOAST_DURATION_MS: u32 = 1_600;
const LIVE_REFRACT_PAD: i32 = 22;

const EDGE_TRIGGER_WIDTH_PX: i32 = 4;
const EDGE_NEAR_BAND_PX: i32 = 64;
const EDGE_REARM_DISTANCE_PX: i32 = 36;

const LIST_TOP_DIP: f32 = 138.0;
const FOOTER_H_DIP: f32 = 32.0;
const FOLDER_ROW_H_DIP: f32 = 30.0;
const ITEM_ROW_H_DIP: f32 = 52.0;

const MAX_JSON_DEPTH: usize = 64;
const MAX_BOOKMARKS_TOTAL: usize = 6000;

const FILTER_PILLS: &[(&str, &str)] = &[
    ("all", "全部"),
    ("pinned", "置顶"),
    ("chrome", "Chrome"),
    ("edge", "Edge"),
];

// ---------------------------------------------------------------------------
// Data Model & Deterministic Domain Monogram Palette
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BookmarkSource {
    Chrome,
    Edge,
}

impl BookmarkSource {
    pub fn label(self) -> &'static str {
        match self {
            Self::Chrome => "Chrome",
            Self::Edge => "Edge",
        }
    }

    pub fn badge_argb(self) -> u32 {
        match self {
            Self::Chrome => 0x3838_BDF8,
            Self::Edge => 0x3834_D399,
        }
    }

    pub fn badge_text_argb(self) -> u32 {
        match self {
            Self::Chrome => 0xFFBA_E6FD,
            Self::Edge => 0xFFA7_F3D0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BookmarkEntry {
    pub title: String,
    pub url: String,
    pub domain: String,
    pub folder_path: String,
    pub source: BookmarkSource,
    pub pinned: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DrawerRow {
    FolderHeader {
        key: String,
        title: String,
        count: usize,
        collapsed: bool,
        is_pinned_group: bool,
    },
    Bookmark {
        entry_idx: usize,
    },
}

/// Extracts a clean lowercase host/domain from a bookmark URL (stripping scheme, `www.`,
/// credentials, port, and path).
pub fn extract_domain_from_url(url: &str) -> String {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let after_scheme = if let Some(idx) = trimmed.find("://") {
        &trimmed[idx + 3..]
    } else {
        trimmed
    };
    let authority = after_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .trim();
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    let host = if host_port.starts_with('[') {
        host_port
            .trim_start_matches('[')
            .split(']')
            .next()
            .unwrap_or(host_port)
    } else {
        host_port.split(':').next().unwrap_or(host_port)
    };
    let lower = host.trim().to_ascii_lowercase();
    let stripped = lower.strip_prefix("www.").unwrap_or(&lower);
    if stripped.is_empty() {
        if let Some(idx) = trimmed.find(':') {
            trimmed[..idx].to_ascii_lowercase()
        } else {
            "link".to_string()
        }
    } else {
        stripped.to_string()
    }
}

/// Computes a deterministic 64-bit FNV-1a hash for domain hue mapping.
fn fnv1a_hash(s: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in s.as_bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// Converts HSL `(h: 0..360, s: 0..1, l: 0..1)` with `alpha: 0..255` into `0xAARRGGBB`.
fn hsl_to_argb(h_deg: f32, s: f32, l: f32, alpha: u8) -> u32 {
    let h = h_deg.rem_euclid(360.0);
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = l - c * 0.5;
    let (r1, g1, b1) = match h as u32 {
        0..=59 => (c, x, 0.0),
        60..=119 => (x, c, 0.0),
        120..=179 => (0.0, c, x),
        180..=239 => (0.0, x, c),
        240..=299 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let r = ((r1 + m) * 255.0).round().clamp(0.0, 255.0) as u32;
    let g = ((g1 + m) * 255.0).round().clamp(0.0, 255.0) as u32;
    let b = ((b1 + m) * 255.0).round().clamp(0.0, 255.0) as u32;
    ((alpha as u32) << 24) | (r << 16) | (g << 8) | b
}

/// Returns deterministic `(fill_argb, border_argb, text_argb, monogram)` for a bookmark's domain/title.
pub fn domain_monogram_pill(domain: &str, title: &str) -> (u32, u32, u32, String) {
    let key = if !domain.trim().is_empty() {
        domain.trim()
    } else {
        title.trim()
    };
    let hue = (fnv1a_hash(key) % 360) as f32;
    let fill = hsl_to_argb(hue, 0.68, 0.44, 0xD8);
    let border = hsl_to_argb(hue, 0.80, 0.72, 0xAA);
    let text = 0xFFFF_FFFF;

    let ch = domain
        .chars()
        .find(|c| c.is_alphanumeric())
        .or_else(|| title.chars().find(|c| !c.is_whitespace()))
        .unwrap_or('★');
    let monogram = ch.to_uppercase().collect::<String>();
    (fill, border, text, monogram)
}

// ---------------------------------------------------------------------------
// Zero-Dependency Resilient Chromium Bookmarks JSON Parser
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
enum BmJson {
    Null,
    Bool,
    Num,
    Str(String),
    Arr(Vec<BmJson>),
    Obj(Vec<(String, BmJson)>),
}

impl BmJson {
    fn get(&self, key: &str) -> Option<&BmJson> {
        let Self::Obj(pairs) = self else {
            return None;
        };
        pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }

    fn as_arr(&self) -> Option<&[BmJson]> {
        match self {
            Self::Arr(a) => Some(a.as_slice()),
            _ => None,
        }
    }
}

struct JsonCursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonCursor<'a> {
    fn new(input: &'a str) -> Self {
        let stripped = input.strip_prefix('\u{FEFF}').unwrap_or(input);
        Self {
            bytes: stripped.as_bytes(),
            pos: 0,
        }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() {
            match self.bytes[self.pos] {
                b' ' | b'\t' | b'\r' | b'\n' => self.pos += 1,
                _ => break,
            }
        }
    }

    fn read_hex4(&mut self) -> Option<u16> {
        if self.pos + 4 > self.bytes.len() {
            return None;
        }
        let s = core::str::from_utf8(&self.bytes[self.pos..self.pos + 4]).ok()?;
        let val = u16::from_str_radix(s, 16).ok()?;
        self.pos += 4;
        Some(val)
    }

    fn parse_string(&mut self) -> Option<String> {
        self.skip_ws();
        if self.pos >= self.bytes.len() || self.bytes[self.pos] != b'"' {
            return None;
        }
        self.pos += 1;
        let mut out = String::new();
        let mut slice_start = self.pos;
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'"' {
                if let Ok(seg) = core::str::from_utf8(&self.bytes[slice_start..self.pos]) {
                    out.push_str(seg);
                }
                self.pos += 1;
                return Some(out);
            }
            if b == b'\\' {
                if let Ok(seg) = core::str::from_utf8(&self.bytes[slice_start..self.pos]) {
                    out.push_str(seg);
                }
                self.pos += 1;
                if self.pos >= self.bytes.len() {
                    return None;
                }
                let esc = self.bytes[self.pos];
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
                        if let Some(code) = self.read_hex4() {
                            if (0xD800..=0xDBFF).contains(&code)
                                && self.pos + 2 <= self.bytes.len()
                                && self.bytes[self.pos] == b'\\'
                                && self.bytes[self.pos + 1] == b'u'
                            {
                                let save = self.pos;
                                self.pos += 2;
                                if let Some(low) = self.read_hex4() {
                                    if (0xDC00..=0xDFFF).contains(&low) {
                                        let cp = 0x10000u32
                                            + (((code - 0xD800) as u32) << 10)
                                            + ((low - 0xDC00) as u32);
                                        if let Some(c) = char::from_u32(cp) {
                                            out.push(c);
                                        }
                                        slice_start = self.pos;
                                        continue;
                                    }
                                }
                                self.pos = save;
                            }
                            if let Some(c) = char::from_u32(code as u32) {
                                out.push(c);
                            }
                        }
                    }
                    other => out.push(other as char),
                }
                slice_start = self.pos;
            } else {
                self.pos += 1;
            }
        }
        None
    }

    fn parse_value(&mut self, depth: usize) -> Option<BmJson> {
        if depth > MAX_JSON_DEPTH {
            return None;
        }
        self.skip_ws();
        if self.pos >= self.bytes.len() {
            return None;
        }
        match self.bytes[self.pos] {
            b'"' => self.parse_string().map(BmJson::Str),
            b'{' => {
                self.pos += 1;
                let mut pairs = Vec::new();
                loop {
                    self.skip_ws();
                    if self.pos >= self.bytes.len() {
                        return None;
                    }
                    if self.bytes[self.pos] == b'}' {
                        self.pos += 1;
                        return Some(BmJson::Obj(pairs));
                    }
                    let k = self.parse_string()?;
                    self.skip_ws();
                    if self.pos >= self.bytes.len() || self.bytes[self.pos] != b':' {
                        return None;
                    }
                    self.pos += 1;
                    let v = self.parse_value(depth + 1)?;
                    pairs.push((k, v));
                    self.skip_ws();
                    if self.pos < self.bytes.len() && self.bytes[self.pos] == b',' {
                        self.pos += 1;
                    } else if self.pos < self.bytes.len() && self.bytes[self.pos] == b'}' {
                        continue;
                    } else {
                        return None;
                    }
                }
            }
            b'[' => {
                self.pos += 1;
                let mut arr = Vec::new();
                loop {
                    self.skip_ws();
                    if self.pos >= self.bytes.len() {
                        return None;
                    }
                    if self.bytes[self.pos] == b']' {
                        self.pos += 1;
                        return Some(BmJson::Arr(arr));
                    }
                    let v = self.parse_value(depth + 1)?;
                    arr.push(v);
                    self.skip_ws();
                    if self.pos < self.bytes.len() && self.bytes[self.pos] == b',' {
                        self.pos += 1;
                    } else if self.pos < self.bytes.len() && self.bytes[self.pos] == b']' {
                        continue;
                    } else {
                        return None;
                    }
                }
            }
            b't' if self.bytes[self.pos..].starts_with(b"true") => {
                self.pos += 4;
                Some(BmJson::Bool)
            }
            b'f' if self.bytes[self.pos..].starts_with(b"false") => {
                self.pos += 5;
                Some(BmJson::Bool)
            }
            b'n' if self.bytes[self.pos..].starts_with(b"null") => {
                self.pos += 4;
                Some(BmJson::Null)
            }
            b'-' | b'0'..=b'9' => {
                let start = self.pos;
                while self.pos < self.bytes.len() {
                    let c = self.bytes[self.pos];
                    if c.is_ascii_digit() || matches!(c, b'-' | b'+' | b'.' | b'e' | b'E') {
                        self.pos += 1;
                    } else {
                        break;
                    }
                }
                if self.pos > start {
                    Some(BmJson::Num)
                } else {
                    None
                }
            }
            _ => None,
        }
    }
}

fn is_url_pinned(url: &str, pinned_urls: &[String]) -> bool {
    let needle = url.trim();
    !needle.is_empty()
        && pinned_urls
            .iter()
            .any(|p| p.trim().eq_ignore_ascii_case(needle))
}

fn walk_chromium_node(
    node: &BmJson,
    folder_path: &str,
    source: BookmarkSource,
    pinned_urls: &[String],
    out: &mut Vec<BookmarkEntry>,
    depth: usize,
) {
    if depth > MAX_JSON_DEPTH || out.len() >= MAX_BOOKMARKS_TOTAL {
        return;
    }
    let node_type = node.get("type").and_then(BmJson::as_str).unwrap_or("");
    let raw_name = node
        .get("name")
        .and_then(BmJson::as_str)
        .unwrap_or("")
        .trim();

    if node_type.eq_ignore_ascii_case("url") {
        let raw_url = node
            .get("url")
            .and_then(BmJson::as_str)
            .unwrap_or("")
            .trim();
        if raw_url.is_empty() {
            return;
        }
        let domain = extract_domain_from_url(raw_url);
        let title = if raw_name.is_empty() {
            if !domain.is_empty() {
                domain.clone()
            } else {
                raw_url.to_string()
            }
        } else {
            raw_name.to_string()
        };
        let pinned = is_url_pinned(raw_url, pinned_urls);
        out.push(BookmarkEntry {
            title,
            url: raw_url.to_string(),
            domain,
            folder_path: folder_path.to_string(),
            source,
            pinned,
        });
        return;
    }

    if let Some(children) = node.get("children").and_then(BmJson::as_arr) {
        let next_folder = if folder_path.is_empty() {
            if raw_name.is_empty() {
                "书签".to_string()
            } else {
                raw_name.to_string()
            }
        } else if raw_name.is_empty() {
            folder_path.to_string()
        } else {
            format!("{folder_path} / {raw_name}")
        };
        for child in children {
            if out.len() >= MAX_BOOKMARKS_TOTAL {
                break;
            }
            walk_chromium_node(child, &next_folder, source, pinned_urls, out, depth + 1);
        }
    }
}

/// Parses a Chromium `Bookmarks` JSON document (`roots.bookmark_bar`, `roots.other`, `roots.synced`)
/// into flat `BookmarkEntry` items with hierarchical `folder_path`. Resilient to malformed input.
pub fn parse_chromium_bookmarks_json(
    json: &str,
    source: BookmarkSource,
    pinned_urls: &[String],
) -> Vec<BookmarkEntry> {
    let mut cursor = JsonCursor::new(json);
    let Some(root) = cursor.parse_value(0) else {
        return Vec::new();
    };
    let Some(roots) = root.get("roots") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (root_key, fallback_label) in [
        ("bookmark_bar", "书签栏"),
        ("other", "其他书签"),
        ("synced", "同步书签"),
    ] {
        let Some(root_node) = roots.get(root_key) else {
            continue;
        };
        let label = root_node
            .get("name")
            .and_then(BmJson::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(fallback_label);
        if let Some(children) = root_node.get("children").and_then(BmJson::as_arr) {
            for child in children {
                if out.len() >= MAX_BOOKMARKS_TOTAL {
                    break;
                }
                walk_chromium_node(child, label, source, pinned_urls, &mut out, 1);
            }
        }
    }
    out
}

/// Discovers standard Chrome & Edge `Bookmarks` JSON files under `%LOCALAPPDATA%`
/// (`Default`, `Profile 1`, `Profile 2`, `Profile 3`).
pub fn discover_chromium_bookmark_files(
    source_chrome: bool,
    source_edge: bool,
) -> Vec<(BookmarkSource, PathBuf)> {
    let Ok(local_app_data) = std::env::var("LOCALAPPDATA") else {
        return Vec::new();
    };
    if local_app_data.trim().is_empty() {
        return Vec::new();
    }
    discover_chromium_bookmark_files_in(Path::new(&local_app_data), source_chrome, source_edge)
}

pub fn discover_chromium_bookmark_files_in(
    local_app_data: &Path,
    source_chrome: bool,
    source_edge: bool,
) -> Vec<(BookmarkSource, PathBuf)> {
    let mut found = Vec::new();
    let profiles = ["Default", "Profile 1", "Profile 2", "Profile 3"];
    let browsers: &[(bool, BookmarkSource, &[&str])] = &[
        (source_chrome, BookmarkSource::Chrome, &["Google", "Chrome", "User Data"]),
        (source_edge, BookmarkSource::Edge, &["Microsoft", "Edge", "User Data"]),
    ];
    for &(enabled, source, rel) in browsers {
        if !enabled {
            continue;
        }
        let mut base = local_app_data.to_path_buf();
        for seg in rel {
            base.push(seg);
        }
        for prof in profiles {
            let candidate = base.join(prof).join("Bookmarks");
            if candidate.is_file() {
                found.push((source, candidate));
            }
        }
    }
    found
}

/// Non-exclusively reads a file's UTF-8 contents using full Windows share mode so Chrome/Edge
/// are never blocked or locked.
fn read_file_non_exclusive(path: &Path) -> Option<String> {
    let mut file = fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_ALL)
        .open(path)
        .ok()?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FileStamp {
    source: BookmarkSource,
    path: PathBuf,
    mtime: Option<SystemTime>,
    len: u64,
}

#[derive(Default)]
struct BookmarkCache {
    stamps: Vec<FileStamp>,
    entries: Vec<BookmarkEntry>,
    loaded_once: bool,
}

impl BookmarkCache {
    fn refresh_if_changed(
        &mut self,
        source_chrome: bool,
        source_edge: bool,
        pinned_urls: &[String],
        force: bool,
    ) -> bool {
        let files = discover_chromium_bookmark_files(source_chrome, source_edge);
        let mut next_stamps = Vec::with_capacity(files.len());
        for (source, path) in files {
            let meta = fs::metadata(&path).ok();
            next_stamps.push(FileStamp {
                source,
                path,
                mtime: meta.as_ref().and_then(|m| m.modified().ok()),
                len: meta.as_ref().map(|m| m.len()).unwrap_or(0),
            });
        }
        if !force && self.loaded_once && self.stamps == next_stamps {
            // Still reconcile pinned flags in case config changed without browser file change.
            let mut changed = false;
            for entry in &mut self.entries {
                let want = is_url_pinned(&entry.url, pinned_urls);
                if entry.pinned != want {
                    entry.pinned = want;
                    changed = true;
                }
            }
            return changed;
        }

        let mut parsed_all = Vec::new();
        let mut seen: HashSet<(BookmarkSource, String)> = HashSet::new();
        for stamp in &next_stamps {
            let Some(raw) = read_file_non_exclusive(&stamp.path) else {
                continue;
            };
            let list = parse_chromium_bookmarks_json(&raw, stamp.source, pinned_urls);
            for item in list {
                let key = (item.source, item.url.to_ascii_lowercase());
                if seen.insert(key) {
                    parsed_all.push(item);
                }
            }
        }
        self.stamps = next_stamps;
        self.entries = parsed_all;
        self.loaded_once = true;
        true
    }
}

// ---------------------------------------------------------------------------
// Filtering, Folder Grouping & Pin/Unpin State Helpers
// ---------------------------------------------------------------------------

/// Filters `entries` by source filter (`"all" | "pinned" | "chrome" | "edge"`) and
/// case-insensitive whitespace-tokenized query matching title, domain, URL, or folder_path,
/// returning structured collapsible folder rows (`DrawerRow`).
pub fn build_drawer_rows(
    entries: &[BookmarkEntry],
    active_filter: &str,
    query: &str,
    collapsed_folders: &HashSet<String>,
) -> Vec<DrawerRow> {
    let tokens: Vec<String> = query
        .split_whitespace()
        .map(|t| t.to_ascii_lowercase())
        .filter(|t| !t.is_empty())
        .collect();
    let searching = !tokens.is_empty();

    let mut pinned_indices: Vec<usize> = Vec::new();
    let mut folder_groups: BTreeMap<String, Vec<usize>> = BTreeMap::new();

    for (idx, e) in entries.iter().enumerate() {
        let filter_ok = match active_filter {
            "pinned" => e.pinned,
            "chrome" => e.source == BookmarkSource::Chrome,
            "edge" => e.source == BookmarkSource::Edge,
            _ => true,
        };
        if !filter_ok {
            continue;
        }
        if searching {
            let title_l = e.title.to_ascii_lowercase();
            let domain_l = e.domain.to_ascii_lowercase();
            let url_l = e.url.to_ascii_lowercase();
            let folder_l = e.folder_path.to_ascii_lowercase();
            let matched = tokens.iter().all(|tok| {
                title_l.contains(tok)
                    || domain_l.contains(tok)
                    || url_l.contains(tok)
                    || folder_l.contains(tok)
            });
            if !matched {
                continue;
            }
        }
        if e.pinned {
            pinned_indices.push(idx);
        }
        if active_filter != "pinned" {
            let grp = if e.folder_path.trim().is_empty() {
                "未分类".to_string()
            } else {
                e.folder_path.clone()
            };
            folder_groups.entry(grp).or_default().push(idx);
        }
    }

    let mut rows = Vec::new();
    if !pinned_indices.is_empty() {
        let key = "__pinned__".to_string();
        let collapsed = !searching && collapsed_folders.contains(&key);
        rows.push(DrawerRow::FolderHeader {
            key,
            title: "★ 置顶书签".to_string(),
            count: pinned_indices.len(),
            collapsed,
            is_pinned_group: true,
        });
        if !collapsed {
            for idx in pinned_indices {
                rows.push(DrawerRow::Bookmark { entry_idx: idx });
            }
        }
    }

    for (folder, indices) in folder_groups {
        let collapsed = !searching && collapsed_folders.contains(&folder);
        rows.push(DrawerRow::FolderHeader {
            key: folder.clone(),
            title: folder,
            count: indices.len(),
            collapsed,
            is_pinned_group: false,
        });
        if !collapsed {
            for idx in indices {
                rows.push(DrawerRow::Bookmark { entry_idx: idx });
            }
        }
    }
    rows
}

/// Toggles pin status for `url` in `pinned_urls` and updates matching `entries`.
/// Returns `true` if now pinned, `false` if unpinned.
pub fn toggle_pin_url_state(
    pinned_urls: &mut Vec<String>,
    entries: &mut [BookmarkEntry],
    url: &str,
) -> bool {
    let clean = url.trim();
    if clean.is_empty() {
        return false;
    }
    let now_pinned = if let Some(pos) = pinned_urls
        .iter()
        .position(|u| u.trim().eq_ignore_ascii_case(clean))
    {
        pinned_urls.remove(pos);
        false
    } else {
        pinned_urls.push(clean.to_string());
        true
    };
    for e in entries.iter_mut() {
        if e.url.trim().eq_ignore_ascii_case(clean) {
            e.pinned = now_pinned;
        }
    }
    now_pinned
}

// ---------------------------------------------------------------------------
// Multi-Monitor Right-Edge Geometry + Topbar Clearance (Per-Monitor V2 DPI)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DrawerGeometry {
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
    pub monitor_right: i32,
    pub dpi_milli: u32,
}

impl DrawerGeometry {
    pub fn dpi_scale(self) -> f32 {
        (self.dpi_milli as f32 / 1000.0).clamp(1.0, 3.0)
    }

    pub fn slide_distance(self) -> f32 {
        (self.monitor_right - self.left).max(self.width) as f32 + 12.0
    }
}

/// Pure multi-monitor right-edge drawer geometry calculation.
/// Anchors the drawer cleanly to `work_rect.right`, clamps `top` below any `top_bar_bottom`,
/// and scales `drawer_width_dip` by the active monitor's Per-Monitor DPI.
pub fn compute_drawer_geometry(
    work_rect: RECT,
    monitor_rect: RECT,
    top_bar_bottom: i32,
    drawer_width_dip: i32,
    dpi_scale: f32,
) -> DrawerGeometry {
    let dpi = if dpi_scale.is_finite() {
        dpi_scale.clamp(1.0, 3.0)
    } else {
        1.0
    };
    let margin_y = (10.0 * dpi).round() as i32;
    let margin_r = (8.0 * dpi).round() as i32;
    let work_w = (work_rect.right - work_rect.left).max(280);
    let min_w = (240.0 * dpi).round() as i32;
    let max_w = (work_w - margin_r * 2).max(240);
    let desired_w = ((drawer_width_dip.clamp(260, 560) as f32) * dpi).round() as i32;
    let width = desired_w.clamp(min_w.min(max_w), max_w);

    let eff_top = work_rect.top.max(top_bar_bottom) + margin_y;
    let max_bot = work_rect.bottom - margin_y;
    let height = (max_bot - eff_top).max(260);
    let top = if eff_top + height > work_rect.bottom {
        (work_rect.bottom - height).max(work_rect.top)
    } else {
        eff_top
    };
    let left = (work_rect.right - width - margin_r).max(work_rect.left + margin_r);

    DrawerGeometry {
        left,
        top,
        width,
        height,
        monitor_right: monitor_rect.right.max(work_rect.right),
        dpi_milli: (dpi * 1000.0).round() as u32,
    }
}

/// Queries the active monitor under `cursor_pt` via `MonitorFromPoint` + `GetMonitorInfoW`
/// + `GetDpiForMonitor` (Per-Monitor V2 DPI aware) and checks WinRust `topbar` overlap on that monitor.
fn query_active_monitor_info(cursor_pt: POINT) -> (RECT, RECT, i32, f32) {
    let mut work = RECT {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1040,
    };
    let mut mon = RECT {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1080,
    };
    let mut dpi = 1.0f32;
    unsafe {
        let hmon = MonitorFromPoint(cursor_pt, MONITOR_DEFAULTTONEAREST);
        if !hmon.is_null() {
            let mut mi: MONITORINFO = core::mem::zeroed();
            mi.cbSize = core::mem::size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(hmon, &mut mi) != 0 {
                work = mi.rcWork;
                mon = mi.rcMonitor;
            }
            let mut dx = 96u32;
            let mut dy = 96u32;
            if GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) == 0 && dx >= 72 {
                dpi = (dx.max(dy) as f32 / 96.0).clamp(1.0, 3.0);
            }
        }
    }

    // Check WinRust `topbar` clearance only if it overlaps THIS monitor's top edge.
    let mut top_bar_bottom = work.top;
    unsafe {
        let tb = FindWindowW(to_wide_z("topbar").as_ptr(), null());
        if !tb.is_null() && IsWindowVisible(tb) != 0 {
            let mut trc: RECT = core::mem::zeroed();
            if GetWindowRect(tb, &mut trc) != 0 {
                let h = trc.bottom - trc.top;
                let w = trc.right - trc.left;
                let mon_h = (mon.bottom - mon.top).max(200);
                let overlaps_x = trc.right > mon.left && trc.left < mon.right;
                let at_mon_top = trc.top >= mon.top - 8 && trc.top <= mon.top + 32;
                if overlaps_x && at_mon_top && w > h && h > 4 && h <= (mon_h / 4).max(160) {
                    top_bar_bottom = top_bar_bottom.max(trc.bottom);
                }
            }
        }
    }

    (work, mon, top_bar_bottom, dpi)
}

// ---------------------------------------------------------------------------
// Smart Right-Edge Dwell Anti-Accidental-Trigger State Machine
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EdgeDwellDecision {
    Idle,
    NearEdge,
    Dwelling,
    Trigger,
}

#[derive(Debug, Default)]
pub struct EdgeDwellTracker {
    hover_start: Option<Instant>,
    armed: bool,
    initialized: bool,
}

impl EdgeDwellTracker {
    pub fn new() -> Self {
        Self {
            hover_start: None,
            armed: true,
            initialized: true,
        }
    }

    pub fn disarm_until_leave(&mut self) {
        self.hover_start = None;
        self.armed = false;
        self.initialized = true;
    }

    pub fn reset(&mut self) {
        self.hover_start = None;
        self.armed = true;
        self.initialized = true;
    }

    /// Evaluates whether `cursor` is within the rightmost `4px` of `mon`'s **middle 60% vertical band**.
    /// Excludes top 20% (window `×` close button) and bottom 20% (system tray / clock).
    pub fn is_in_right_middle_60_band(cursor: POINT, mon: RECT) -> bool {
        let mon_h = (mon.bottom - mon.top).max(1);
        let band_top = mon.top + ((mon_h as f64) * 0.20).round() as i32;
        let band_bot = mon.top + ((mon_h as f64) * 0.80).round() as i32;
        let at_right_edge = cursor.x >= mon.right - EDGE_TRIGGER_WIDTH_PX && cursor.x <= mon.right + 1;
        let in_vertical_band = cursor.y >= band_top && cursor.y <= band_bot;
        at_right_edge && in_vertical_band
    }

    /// Advances the anti-accidental-trigger edge dwell state machine.
    pub fn step(
        &mut self,
        cursor: POINT,
        mon: RECT,
        delay_ms: u32,
        input_held: bool,
        fullscreen_suppressed: bool,
        drawer_open: bool,
        now: Instant,
    ) -> EdgeDwellDecision {
        if !self.initialized {
            self.armed = true;
            self.initialized = true;
        }
        if drawer_open {
            self.hover_start = None;
            self.armed = false;
            return EdgeDwellDecision::Idle;
        }
        if cursor.x < mon.right - EDGE_REARM_DISTANCE_PX {
            self.armed = true;
        }
        let near_edge = cursor.x >= mon.right - EDGE_NEAR_BAND_PX && cursor.x <= mon.right + 1;
        if input_held || fullscreen_suppressed {
            self.hover_start = None;
            return if near_edge {
                EdgeDwellDecision::NearEdge
            } else {
                EdgeDwellDecision::Idle
            };
        }
        if !self.armed {
            self.hover_start = None;
            return if near_edge {
                EdgeDwellDecision::NearEdge
            } else {
                EdgeDwellDecision::Idle
            };
        }
        if !Self::is_in_right_middle_60_band(cursor, mon) {
            self.hover_start = None;
            return if near_edge {
                EdgeDwellDecision::NearEdge
            } else {
                EdgeDwellDecision::Idle
            };
        }
        let start = *self.hover_start.get_or_insert(now);
        let required = Duration::from_millis(delay_ms.clamp(0, 2000) as u64);
        if now.saturating_duration_since(start) >= required {
            self.hover_start = None;
            self.armed = false;
            EdgeDwellDecision::Trigger
        } else {
            EdgeDwellDecision::Dwelling
        }
    }
}

fn is_any_mouse_or_modifier_held() -> bool {
    unsafe {
        (GetAsyncKeyState(VK_LBUTTON as i32) as u16 & 0x8000) != 0
            || (GetAsyncKeyState(VK_RBUTTON as i32) as u16 & 0x8000) != 0
            || (GetAsyncKeyState(VK_MBUTTON as i32) as u16 & 0x8000) != 0
            || (GetAsyncKeyState(VK_SHIFT as i32) as u16 & 0x8000) != 0
            || (GetAsyncKeyState(VK_CONTROL as i32) as u16 & 0x8000) != 0
            || (GetAsyncKeyState(VK_MENU as i32) as u16 & 0x8000) != 0
            || (GetAsyncKeyState(VK_LWIN as i32) as u16 & 0x8000) != 0
            || (GetAsyncKeyState(VK_RWIN as i32) as u16 & 0x8000) != 0
    }
}

fn is_desktop_shell_class(hwnd: HWND) -> bool {
    if hwnd.is_null() {
        return false;
    }
    let mut buf = [0u16; 64];
    let n = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    if n <= 0 {
        return false;
    }
    let cls = String::from_utf16_lossy(&buf[..n as usize]);
    matches!(
        cls.as_str(),
        "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
    )
}

/// Strictly checks whether a fullscreen D3D game, busy presentation, or borderless fullscreen video/app
/// currently occupies `mon`, so edge dwell never interrupts games or fullscreen playback.
fn is_fullscreen_suppressing(mon: RECT, drawer_hwnd: HWND) -> bool {
    unsafe {
        let mut quns: i32 = 0;
        if SHQueryUserNotificationState(&mut quns) == 0
            && (quns == QUNS_RUNNING_D3D_FULL_SCREEN || quns == QUNS_BUSY)
        {
            return true;
        }
        let fg = GetForegroundWindow();
        if fg.is_null() || fg == drawer_hwnd || is_desktop_shell_class(fg) {
            return false;
        }
        let mut r: RECT = core::mem::zeroed();
        if GetWindowRect(fg, &mut r) == 0 {
            return false;
        }
        r.left <= mon.left + 2
            && r.top <= mon.top + 2
            && r.right >= mon.right - 2
            && r.bottom >= mon.bottom - 2
    }
}

// ---------------------------------------------------------------------------
// Slide Spring State (`SpringTransition` 60/120Hz horizontal slide)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlideMode {
    Hidden,
    Opening,
    Open,
    Closing,
}

#[derive(Debug)]
pub struct DrawerSlideController {
    spring: SpringTransition,
    pub mode: SlideMode,
}

impl DrawerSlideController {
    pub fn new() -> Self {
        Self {
            spring: SpringTransition::with_tuning(0.0, 19.5, 0.86),
            mode: SlideMode::Hidden,
        }
    }

    pub fn start_open(&mut self, now: Instant) {
        if self.mode == SlideMode::Hidden {
            self.spring = SpringTransition::with_tuning(0.0, 19.5, 0.86);
        }
        self.spring.set_target(1.0, now);
        self.mode = SlideMode::Opening;
    }

    pub fn start_close(&mut self, now: Instant) {
        if self.mode == SlideMode::Hidden {
            return;
        }
        self.spring.set_target(0.0, now);
        self.mode = SlideMode::Closing;
    }

    pub fn force_hidden(&mut self) {
        self.spring = SpringTransition::with_tuning(0.0, 19.5, 0.86);
        self.mode = SlideMode::Hidden;
    }

    /// Samples progress `p` in `[0.0, 1.02]` and returns `(progress, still_animating, just_finished_closing)`.
    pub fn step(&mut self, now: Instant) -> (f32, bool, bool) {
        match self.mode {
            SlideMode::Hidden => (0.0, false, false),
            SlideMode::Open => (1.0, false, false),
            SlideMode::Opening => {
                let p = self.spring.value_at(now).clamp(0.0, 1.03);
                if !self.spring.is_running(now) {
                    self.mode = SlideMode::Open;
                    (1.0, false, false)
                } else {
                    (p, true, false)
                }
            }
            SlideMode::Closing => {
                let p = self.spring.value_at(now).clamp(0.0, 1.0);
                if !self.spring.is_running(now) || p <= 0.015 {
                    self.mode = SlideMode::Hidden;
                    (0.0, false, true)
                } else {
                    (p, true, false)
                }
            }
        }
    }

    pub fn x_for_progress(target_left: i32, slide_distance: f32, progress: f32) -> i32 {
        let offset = ((1.0 - progress.clamp(0.0, 1.02)) * slide_distance).round() as i32;
        target_left + offset
    }
}

// ---------------------------------------------------------------------------
// Liquid-Glass Readability Veil + Drawer Renderer State
// ---------------------------------------------------------------------------

fn drawer_readability_veil_alpha(skin: GlassSkin, live_luma: Option<u8>) -> f32 {
    let base = match live_luma {
        Some(luma) if luma > 155 => {
            let t = ((luma as f32) - 155.0) / 100.0;
            0.30 + 0.24 * t.clamp(0.0, 1.0)
        }
        Some(luma) => {
            let t = (luma as f32) / 155.0;
            0.18 + 0.12 * t.clamp(0.0, 1.0)
        }
        None => 0.24,
    };
    match skin {
        GlassSkin::Obsidian => (base - 0.06).max(0.12),
        _ => base,
    }
}

fn apply_drawer_readability_veil(pbgra: &mut [u8], veil_alpha: f32) {
    let va = veil_alpha.clamp(0.0, 0.72);
    if va <= 0.001 {
        return;
    }
    let keep = 1.0 - va;
    const VEIL_B: f32 = 24.0;
    const VEIL_G: f32 = 14.0;
    const VEIL_R: f32 = 10.0;
    for px in pbgra.chunks_exact_mut(4) {
        let a = px[3];
        if a == 0 {
            continue;
        }
        let af = a as f32;
        let add_s = va * (af * (1.0 / 255.0));
        px[0] = (px[0] as f32 * keep + VEIL_B * add_s).round().clamp(0.0, af) as u8;
        px[1] = (px[1] as f32 * keep + VEIL_G * add_s).round().clamp(0.0, af) as u8;
        px[2] = (px[2] as f32 * keep + VEIL_R * add_s).round().clamp(0.0, af) as u8;
    }
}

fn resolve_drawer_skin_code(cfg: &HostConfig) -> i32 {
    if !cfg.global_skin.trim().is_empty() {
        encode_zone_skin_code(&cfg.global_skin)
    } else if !cfg.zone_frame_style.trim().is_empty() {
        encode_zone_skin_code(&cfg.zone_frame_style)
    } else {
        GlassSkin::Aurora as i32
    }
}

#[derive(Debug, Clone)]
struct HitRowRect {
    row_idx: usize,
    top: f32,
    bottom: f32,
    pin_rect: Option<(f32, f32, f32, f32)>,
}

struct BookmarkDrawerState {
    hwnd: HWND,
    dcomp_host: *mut c_void,
    glass: Option<Arc<NativeGlassLib>>,
    cfg: BookmarkDrawerConfig,
    skin_code: i32,
    rim_intensity: f32,
    geometry: DrawerGeometry,
    cache: BookmarkCache,
    collapsed_folders: HashSet<String>,
    search_edit: TextEditState,
    active_filter: &'static str,
    rows: Vec<DrawerRow>,
    selected_row: Option<usize>,
    hover_row: Option<usize>,
    mouse_tracking: bool,
    scroll_px: f32,
    max_scroll_px: f32,
    slide: DrawerSlideController,
    slide_timer_active: bool,
    smooth_boost_active: bool,
    dwell: EdgeDwellTracker,
    dwell_timer_ms: u32,
    backdrop_buf: Vec<u8>,
    live_backdrop: Option<LivePopupBackdrop>,
    live_backdrop_gen: u64,
    glass_cache_key: Option<(i32, i32, i32, i32, i32, u64)>,
    has_cached_plate: bool,
    filter_rects: Vec<(&'static str, f32, f32, f32, f32)>,
    refresh_rect: (f32, f32, f32, f32),
    close_rect: (f32, f32, f32, f32),
    row_hit_rects: Vec<HitRowRect>,
    toast_text: Option<String>,
    toast_timer_active: bool,
}

impl BookmarkDrawerState {
    fn dpi(&self) -> f32 {
        self.geometry.dpi_scale()
    }

    fn list_top_px(&self) -> f32 {
        LIST_TOP_DIP * self.dpi()
    }

    fn footer_h_px(&self) -> f32 {
        FOOTER_H_DIP * self.dpi()
    }

    fn row_height_px(&self, row: &DrawerRow) -> f32 {
        let d = self.dpi();
        match row {
            DrawerRow::FolderHeader { .. } => FOLDER_ROW_H_DIP * d,
            DrawerRow::Bookmark { .. } => ITEM_ROW_H_DIP * d,
        }
    }

    fn set_smooth_boost(&mut self, active: bool) {
        if self.smooth_boost_active == active {
            return;
        }
        self.smooth_boost_active = active;
        if active {
            begin_smooth_interaction();
        } else {
            end_smooth_interaction();
        }
    }

    fn set_dwell_timer(&mut self, interval_ms: u32) {
        if self.hwnd.is_null() {
            return;
        }
        if interval_ms == 0 {
            if self.dwell_timer_ms != 0 {
                unsafe {
                    KillTimer(self.hwnd, TIMER_DRAWER_EDGE_DWELL);
                }
                self.dwell_timer_ms = 0;
            }
            return;
        }
        if self.dwell_timer_ms != interval_ms {
            unsafe {
                SetTimer(self.hwnd, TIMER_DRAWER_EDGE_DWELL, interval_ms, None);
            }
            self.dwell_timer_ms = interval_ms;
        }
    }

    fn stop_slide_timer(&mut self) {
        if self.slide_timer_active && !self.hwnd.is_null() {
            unsafe {
                KillTimer(self.hwnd, TIMER_DRAWER_SLIDE);
            }
        }
        self.slide_timer_active = false;
        self.set_smooth_boost(false);
    }

    fn clear_toast(&mut self) {
        self.toast_text = None;
        if self.toast_timer_active && !self.hwnd.is_null() {
            unsafe {
                KillTimer(self.hwnd, TIMER_DRAWER_TOAST);
            }
        }
        self.toast_timer_active = false;
    }

    fn show_toast(&mut self, msg: impl Into<String>) {
        self.toast_text = Some(msg.into());
        if !self.hwnd.is_null() {
            unsafe {
                SetTimer(self.hwnd, TIMER_DRAWER_TOAST, TOAST_DURATION_MS, None);
            }
            self.toast_timer_active = true;
        }
    }

    fn clear_transient_gpu_buffers(&mut self) {
        self.live_backdrop = None;
        self.backdrop_buf.clear();
        self.backdrop_buf.shrink_to_fit();
        self.glass_cache_key = None;
        self.has_cached_plate = false;
        if let Some(g) = self.glass.as_ref() {
            g.dcomp_release_surface(self.dcomp_host);
        }
    }

    fn finish_hide_immediate(&mut self) {
        self.stop_slide_timer();
        self.clear_toast();
        self.slide.force_hidden();
        self.hover_row = None;
        self.mouse_tracking = false;
        self.search_edit.handle_ime_end_composition();
        self.clear_transient_gpu_buffers();
        if !self.hwnd.is_null() {
            unsafe {
                ShowWindow(self.hwnd, SW_HIDE);
            }
        }
        self.dwell.disarm_until_leave();
        if self.cfg.enabled && self.cfg.edge_reveal_enabled {
            self.set_dwell_timer(EDGE_POLL_CALM_MS);
        } else {
            self.set_dwell_timer(0);
        }
    }

    fn begin_slide_close(&mut self) {
        if self.slide.mode == SlideMode::Hidden || self.slide.mode == SlideMode::Closing {
            return;
        }
        self.clear_toast();
        self.hover_row = None;
        self.search_edit.handle_ime_end_composition();
        let now = Instant::now();
        self.slide.start_close(now);
        self.set_smooth_boost(true);
        if !self.hwnd.is_null() && !self.slide_timer_active {
            unsafe {
                SetTimer(self.hwnd, TIMER_DRAWER_SLIDE, SLIDE_TICK_MS, None);
            }
            self.slide_timer_active = true;
        }
    }

    fn rebuild_rows(&mut self) {
        self.rows = build_drawer_rows(
            &self.cache.entries,
            self.active_filter,
            &self.search_edit.text,
            &self.collapsed_folders,
        );
        // Select first bookmark row if current selection is out of range or not a bookmark
        let keep_valid = self.selected_row.is_some_and(|i| {
            matches!(self.rows.get(i), Some(DrawerRow::Bookmark { .. }))
        });
        if !keep_valid {
            self.selected_row = self
                .rows
                .iter()
                .position(|r| matches!(r, DrawerRow::Bookmark { .. }));
        }
        if let Some(h) = self.hover_row {
            if h >= self.rows.len() {
                self.hover_row = None;
            }
        }
        self.recompute_scroll_bounds();
    }

    fn recompute_scroll_bounds(&mut self) {
        let total_h: f32 = self.rows.iter().map(|r| self.row_height_px(r)).sum();
        let list_h = (self.geometry.height as f32 - self.list_top_px() - self.footer_h_px() - 8.0 * self.dpi())
            .max(40.0);
        self.max_scroll_px = (total_h - list_h).max(0.0);
        self.scroll_px = self.scroll_px.clamp(0.0, self.max_scroll_px);
    }

    fn ensure_row_visible(&mut self, target_idx: usize) {
        let mut y = 0.0f32;
        let mut target_h = 0.0f32;
        for (i, r) in self.rows.iter().enumerate() {
            let h = self.row_height_px(r);
            if i == target_idx {
                target_h = h;
                break;
            }
            y += h;
        }
        let list_h = (self.geometry.height as f32 - self.list_top_px() - self.footer_h_px() - 8.0 * self.dpi())
            .max(40.0);
        if y < self.scroll_px {
            self.scroll_px = y;
        } else if y + target_h > self.scroll_px + list_h {
            self.scroll_px = (y + target_h - list_h).clamp(0.0, self.max_scroll_px);
        }
    }

    fn move_selection(&mut self, delta: isize) {
        let bookmark_positions: Vec<usize> = self
            .rows
            .iter()
            .enumerate()
            .filter_map(|(i, r)| matches!(r, DrawerRow::Bookmark { .. }).then_some(i))
            .collect();
        if bookmark_positions.is_empty() {
            self.selected_row = None;
            return;
        }
        let cur_pos = self
            .selected_row
            .and_then(|sel| bookmark_positions.iter().position(|&i| i == sel))
            .unwrap_or(0);
        let next_pos = if delta < 0 {
            cur_pos.saturating_sub((-delta) as usize)
        } else {
            (cur_pos + delta as usize).min(bookmark_positions.len() - 1)
        };
        let next_row = bookmark_positions[next_pos];
        self.selected_row = Some(next_row);
        self.ensure_row_visible(next_row);
    }

    fn selected_bookmark_url(&self) -> Option<String> {
        let row_idx = self.selected_row?;
        let DrawerRow::Bookmark { entry_idx } = self.rows.get(row_idx)? else {
            return None;
        };
        self.cache.entries.get(*entry_idx).map(|e| e.url.clone())
    }

    fn ime_caret_client_pos(&self) -> (i32, i32, i32) {
        let d = self.dpi();
        let input_l = 44.0 * d;
        let input_r = self.geometry.width as f32 - 22.0 * d;
        let (display, _, _) = self.search_edit.display_text_with_composition();
        let caret_byte = self.search_edit.caret_byte_in_display();
        let tw = if caret_byte == 0 {
            0.0
        } else {
            measure_text_size(&display[..caret_byte], 13.0 * d, true, 1200.0 * d, false).0
        };
        let cx = (input_l + tw + 1.0 * d).min(input_r);
        (cx.round() as i32, (56.0 * d).round() as i32, (22.0 * d).round() as i32)
    }

    fn present_glass(&mut self) {
        let Some(glass) = self.glass.clone() else {
            return;
        };
        if self.hwnd.is_null() || self.dcomp_host.is_null() {
            return;
        }
        let mut rc: RECT = unsafe { core::mem::zeroed() };
        let (cw, ch) = if unsafe { GetClientRect(self.hwnd, &mut rc) } != 0 {
            ((rc.right - rc.left).max(1), (rc.bottom - rc.top).max(1))
        } else {
            (self.geometry.width.max(1), self.geometry.height.max(1))
        };
        let d = self.dpi();
        let corner_r = 20.0 * d;
        let backdrop_sig = if self.live_backdrop.is_some() {
            self.live_backdrop_gen | (1u64 << 63)
        } else {
            glass.wallpaper_signature()
        };
        let cache_key = (
            self.geometry.left,
            self.geometry.top,
            cw,
            ch,
            self.skin_code,
            backdrop_sig,
        );
        if self.glass_cache_key != Some(cache_key) {
            let skin = GlassSkin::from_code(self.skin_code);
            if let Some(mut plate) = render_popup_glass_plate_with_live(
                skin,
                self.geometry.left,
                self.geometry.top,
                cw as u32,
                ch as u32,
                corner_r,
                0,
                self.live_backdrop.as_ref(),
            ) {
                let veil = drawer_readability_veil_alpha(
                    skin,
                    self.live_backdrop.as_ref().map(|b| b.luma),
                );
                apply_drawer_readability_veil(&mut plate, veil);
                self.backdrop_buf = plate;
                self.has_cached_plate = true;
            } else {
                self.has_cached_plate = false;
            }
            self.glass_cache_key = Some(cache_key);
        }

        let has_plate =
            self.has_cached_plate && self.backdrop_buf.len() == (cw as usize) * (ch as usize) * 4;
        self.recompute_scroll_bounds();
        let fw = cw as f32;
        let fh = ch as f32;
        let mut prims: Vec<OverlayPrimitive<'_>> = Vec::with_capacity(140);
        if has_plate {
            prims.push(OverlayPrimitive::Bitmap(OverlayBitmapLayer {
                pbgra: &self.backdrop_buf,
                src_w: cw as u32,
                src_h: ch as u32,
                src_rect: None,
                dst_left: 0.0,
                dst_top: 0.0,
                dst_right: fw,
                dst_bottom: fh,
                opacity: 1.0,
            }));
        }

        // Header
        let total_bm = self.cache.entries.len();
        prims.push(OverlayPrimitive::Text(OverlayRichText {
            text: format!("🔖 全局书签 ({})", total_bm),
            left: 16.0 * d,
            top: 12.0 * d,
            right: fw - 84.0 * d,
            bottom: 40.0 * d,
            font_size: 14.5 * d,
            bold: true,
            color_argb: 0xFFFF_FFFF,
            align: OverlayTextAlign::Leading,
            valign_top: false,
            wrap: false,
            ellipsis: true,
        }));
        self.refresh_rect = (fw - 76.0 * d, 14.0 * d, fw - 48.0 * d, 38.0 * d);
        self.close_rect = (fw - 42.0 * d, 14.0 * d, fw - 14.0 * d, 38.0 * d);
        for &(rect, glyph) in &[(self.refresh_rect, "↻"), (self.close_rect, "✕")] {
            prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left: rect.0,
                top: rect.1,
                right: rect.2,
                bottom: rect.3,
                radius: 10.0 * d,
                fill_argb: 0x22FF_FFFF,
                border_argb: 0x3CFF_FFFF,
                border_width: 1.0 * d,
            }));
            prims.push(OverlayPrimitive::Text(OverlayRichText {
                text: glyph.to_string(),
                left: rect.0,
                top: rect.1,
                right: rect.2,
                bottom: rect.3,
                font_size: 12.0 * d,
                bold: false,
                color_argb: 0xFFF1_F5F9,
                align: OverlayTextAlign::Center,
                valign_top: false,
                wrap: false,
                ellipsis: false,
            }));
        }

        // Live Search Bar with Chinese IME pre-edit underline & caret
        let search_t = 48.0 * d;
        let search_b = 84.0 * d;
        let input_l = 44.0 * d;
        let input_r = fw - 22.0 * d;
        let input_font = 12.8 * d;
        prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
            left: 14.0 * d,
            top: search_t,
            right: fw - 14.0 * d,
            bottom: search_b,
            radius: 13.0 * d,
            fill_argb: 0x22FF_FFFF,
            border_argb: 0x56FF_FFFF,
            border_width: 1.0 * d,
        }));
        prims.push(OverlayPrimitive::Text(OverlayRichText {
            text: "🔍".to_string(),
            left: 20.0 * d,
            top: search_t,
            right: 42.0 * d,
            bottom: search_b,
            font_size: 12.0 * d,
            bold: false,
            color_argb: 0xD2FF_FFFF,
            align: OverlayTextAlign::Center,
            valign_top: false,
            wrap: false,
            ellipsis: false,
        }));
        let (display_query, comp_start, comp_end) = self.search_edit.display_text_with_composition();
        if display_query.is_empty() {
            prims.push(OverlayPrimitive::Text(OverlayRichText {
                text: "搜索标题、域名、网址或文件夹...".to_string(),
                left: input_l,
                top: search_t,
                right: input_r,
                bottom: search_b,
                font_size: 12.2 * d,
                bold: false,
                color_argb: 0x9EE2_E8F0,
                align: OverlayTextAlign::Leading,
                valign_top: false,
                wrap: false,
                ellipsis: true,
            }));
        } else {
            if self.search_edit.composition.is_empty() {
                if let Some((sel_s, sel_e)) = self.search_edit.selection_range() {
                    let x0 = if sel_s == 0 {
                        0.0
                    } else {
                        measure_text_size(&display_query[..sel_s], input_font, true, 1200.0 * d, false).0
                    };
                    let x1 = measure_text_size(&display_query[..sel_e], input_font, true, 1200.0 * d, false).0;
                    let sl = (input_l + x0).min(input_r);
                    let sr = (input_l + x1).min(input_r);
                    if sr > sl + 1.0 {
                        prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                            left: sl,
                            top: search_t + 6.0 * d,
                            right: sr,
                            bottom: search_b - 6.0 * d,
                            radius: 4.0 * d,
                            fill_argb: 0x6638_BDF8,
                            border_argb: 0,
                            border_width: 0.0,
                        }));
                    }
                }
            }
            if comp_start < comp_end {
                let u0 = if comp_start == 0 {
                    0.0
                } else {
                    measure_text_size(&display_query[..comp_start], input_font, true, 1200.0 * d, false).0
                };
                let u1 = measure_text_size(&display_query[..comp_end], input_font, true, 1200.0 * d, false).0;
                let ul = (input_l + u0).min(input_r);
                let ur = (input_l + u1).min(input_r);
                if ur > ul + 1.0 {
                    prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                        left: ul,
                        top: search_t + 6.0 * d,
                        right: ur,
                        bottom: search_b - 6.0 * d,
                        radius: 4.0 * d,
                        fill_argb: 0x2E7D_D3FC,
                        border_argb: 0,
                        border_width: 0.0,
                    }));
                    prims.push(OverlayPrimitive::Line(OverlayLine {
                        x1: ul,
                        y1: search_b - 6.5 * d,
                        x2: ur,
                        y2: search_b - 6.5 * d,
                        color_argb: 0xFF7D_D3FC,
                        stroke_width: 1.6 * d,
                    }));
                }
            }
            prims.push(OverlayPrimitive::Text(OverlayRichText {
                text: display_query.clone(),
                left: input_l,
                top: search_t,
                right: input_r,
                bottom: search_b,
                font_size: input_font,
                bold: true,
                color_argb: 0xFFFF_FFFF,
                align: OverlayTextAlign::Leading,
                valign_top: false,
                wrap: false,
                ellipsis: true,
            }));
            let caret_byte = self.search_edit.caret_byte_in_display();
            let tw = if caret_byte == 0 {
                0.0
            } else {
                measure_text_size(&display_query[..caret_byte], input_font, true, 1200.0 * d, false).0
            };
            let cx = (input_l + tw + 1.0 * d).min(input_r - 2.0 * d);
            prims.push(OverlayPrimitive::Line(OverlayLine {
                x1: cx,
                y1: search_t + 8.0 * d,
                x2: cx,
                y2: search_b - 8.0 * d,
                color_argb: 0xEEFF_FFFF,
                stroke_width: 1.4 * d,
            }));
        }

        // Source Filter Pills (全部 / 置顶 / Chrome / Edge)
        self.filter_rects.clear();
        let pill_gap = 6.0 * d;
        let avail_w = (fw - 28.0 * d).max(160.0);
        let pill_w = ((avail_w - pill_gap * 3.0) / 4.0).max(48.0 * d);
        let pt = 94.0 * d;
        let pb = 120.0 * d;
        let mut px = 14.0 * d;
        for &(code, label) in FILTER_PILLS {
            let active = self.active_filter == code;
            self.filter_rects.push((code, px, pt, px + pill_w, pb));
            prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left: px,
                top: pt,
                right: px + pill_w,
                bottom: pb,
                radius: 12.0 * d,
                fill_argb: if active { 0x48FF_FFFF } else { 0x16FF_FFFF },
                border_argb: if active { 0xACFF_FFFF } else { 0x28FF_FFFF },
                border_width: 1.0 * d,
            }));
            prims.push(OverlayPrimitive::Text(OverlayRichText {
                text: label.to_string(),
                left: px,
                top: pt,
                right: px + pill_w,
                bottom: pb,
                font_size: 11.4 * d,
                bold: active,
                color_argb: if active { 0xFFFF_FFFF } else { 0xDCE2_E8F0 },
                align: OverlayTextAlign::Center,
                valign_top: false,
                wrap: false,
                ellipsis: false,
            }));
            px += pill_w + pill_gap;
        }
        prims.push(OverlayPrimitive::Line(OverlayLine {
            x1: 14.0 * d,
            y1: 129.0 * d,
            x2: fw - 14.0 * d,
            y2: 129.0 * d,
            color_argb: 0x26FF_FFFF,
            stroke_width: 1.0 * d,
        }));

        // Scrollable Collapsible Folder Groups + Bookmark Entries
        let list_top = self.list_top_px();
        let footer_h = self.footer_h_px();
        let list_bot = (fh - footer_h - 6.0 * d).max(list_top + 40.0);
        self.row_hit_rects.clear();

        prims.push(OverlayPrimitive::PushClip {
            left: 10.0 * d,
            top: list_top,
            right: fw - 10.0 * d,
            bottom: list_bot,
        });

        if self.rows.is_empty() {
            let empty_msg = if self.cache.entries.is_empty() {
                "未发现 Chrome / Edge 书签（点击 ↻ 重新扫描）"
            } else {
                "没有匹配的书签"
            };
            prims.push(OverlayPrimitive::Text(OverlayRichText {
                text: empty_msg.to_string(),
                left: 18.0 * d,
                top: list_top + 24.0 * d,
                right: fw - 18.0 * d,
                bottom: list_top + 60.0 * d,
                font_size: 12.5 * d,
                bold: false,
                color_argb: 0xCCE2_E8F0,
                align: OverlayTextAlign::Center,
                valign_top: false,
                wrap: false,
                ellipsis: true,
            }));
        } else {
            let mut cur_y = list_top - self.scroll_px;
            for (row_idx, row) in self.rows.iter().enumerate() {
                let rh = self.row_height_px(row);
                let top = cur_y;
                let bot = cur_y + rh;
                cur_y = bot;
                if bot < list_top || top > list_bot {
                    continue;
                }
                let is_hover = self.hover_row == Some(row_idx);
                let is_sel = self.selected_row == Some(row_idx);

                match row {
                    DrawerRow::FolderHeader {
                        title,
                        count,
                        collapsed,
                        is_pinned_group,
                        ..
                    } => {
                        self.row_hit_rects.push(HitRowRect {
                            row_idx,
                            top,
                            bottom: bot,
                            pin_rect: None,
                        });
                        if is_hover {
                            prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                                left: 12.0 * d,
                                top: top + 2.0 * d,
                                right: fw - 14.0 * d,
                                bottom: bot - 2.0 * d,
                                radius: 8.0 * d,
                                fill_argb: 0x1EFF_FFFF,
                                border_argb: 0,
                                border_width: 0.0,
                            }));
                        }
                        let arrow = if *collapsed { "▸" } else { "▾" };
                        let header_color = if *is_pinned_group {
                            0xFFFDE68A
                        } else {
                            0xD8CBD5E1
                        };
                        prims.push(OverlayPrimitive::Text(OverlayRichText {
                            text: format!("{arrow}  {title}"),
                            left: 16.0 * d,
                            top,
                            right: fw - 48.0 * d,
                            bottom: bot,
                            font_size: 11.4 * d,
                            bold: true,
                            color_argb: header_color,
                            align: OverlayTextAlign::Leading,
                            valign_top: false,
                            wrap: false,
                            ellipsis: true,
                        }));
                        prims.push(OverlayPrimitive::Text(OverlayRichText {
                            text: format!("{}", count),
                            left: fw - 46.0 * d,
                            top,
                            right: fw - 18.0 * d,
                            bottom: bot,
                            font_size: 10.6 * d,
                            bold: false,
                            color_argb: 0xA894_A3B8,
                            align: OverlayTextAlign::Trailing,
                            valign_top: false,
                            wrap: false,
                            ellipsis: false,
                        }));
                    }
                    DrawerRow::Bookmark { entry_idx } => {
                        let Some(entry) = self.cache.entries.get(*entry_idx) else {
                            continue;
                        };
                        let card_l = 12.0 * d;
                        let card_r = fw - 14.0 * d;
                        let card_t = top + 2.0 * d;
                        let card_b = bot - 4.0 * d;
                        let pin_l = card_r - 30.0 * d;
                        let pin_r = card_r - 6.0 * d;
                        let pin_t = card_t + 8.0 * d;
                        let pin_b = card_b - 8.0 * d;

                        self.row_hit_rects.push(HitRowRect {
                            row_idx,
                            top: card_t,
                            bottom: card_b,
                            pin_rect: Some((pin_l, pin_t, pin_r, pin_b)),
                        });

                        let fill_argb = if is_sel {
                            0x36FF_FFFF
                        } else if is_hover {
                            0x26FF_FFFF
                        } else {
                            0x12FF_FFFF
                        };
                        let border_argb = if is_sel {
                            0x887D_D3FC
                        } else if is_hover {
                            0x40FF_FFFF
                        } else {
                            0x18FF_FFFF
                        };
                        prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                            left: card_l,
                            top: card_t,
                            right: card_r,
                            bottom: card_b,
                            radius: 12.0 * d,
                            fill_argb,
                            border_argb,
                            border_width: 1.0 * d,
                        }));

                        // Crisp Direct2D deterministic-hue domain monogram pill
                        let (pill_fill, pill_border, pill_text, mono) =
                            domain_monogram_pill(&entry.domain, &entry.title);
                        let ico_sz = 30.0 * d;
                        let ico_l = card_l + 9.0 * d;
                        let ico_t = card_t + ((card_b - card_t) - ico_sz) * 0.5;
                        prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                            left: ico_l,
                            top: ico_t,
                            right: ico_l + ico_sz,
                            bottom: ico_t + ico_sz,
                            radius: 9.0 * d,
                            fill_argb: pill_fill,
                            border_argb: pill_border,
                            border_width: 1.0 * d,
                        }));
                        prims.push(OverlayPrimitive::Text(OverlayRichText {
                            text: mono,
                            left: ico_l,
                            top: ico_t,
                            right: ico_l + ico_sz,
                            bottom: ico_t + ico_sz,
                            font_size: 13.0 * d,
                            bold: true,
                            color_argb: pill_text,
                            align: OverlayTextAlign::Center,
                            valign_top: false,
                            wrap: false,
                            ellipsis: false,
                        }));

                        // Title + Domain + Source badge
                        let text_l = ico_l + ico_sz + 9.0 * d;
                        let text_r = pin_l - 4.0 * d;
                        prims.push(OverlayPrimitive::Text(OverlayRichText {
                            text: entry.title.clone(),
                            left: text_l,
                            top: card_t + 5.0 * d,
                            right: text_r,
                            bottom: card_t + 24.0 * d,
                            font_size: 12.4 * d,
                            bold: true,
                            color_argb: 0xFFFF_FFFF,
                            align: OverlayTextAlign::Leading,
                            valign_top: false,
                            wrap: false,
                            ellipsis: true,
                        }));

                        let badge_w = 42.0 * d;
                        let badge_l = (text_r - badge_w).max(text_l + 40.0 * d);
                        prims.push(OverlayPrimitive::Text(OverlayRichText {
                            text: entry.domain.clone(),
                            left: text_l,
                            top: card_t + 24.0 * d,
                            right: (badge_l - 6.0 * d).max(text_l + 20.0 * d),
                            bottom: card_b - 4.0 * d,
                            font_size: 10.6 * d,
                            bold: false,
                            color_argb: 0xBCCB_D5E1,
                            align: OverlayTextAlign::Leading,
                            valign_top: false,
                            wrap: false,
                            ellipsis: true,
                        }));
                        prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                            left: badge_l,
                            top: card_t + 26.0 * d,
                            right: text_r,
                            bottom: card_b - 6.0 * d,
                            radius: 5.0 * d,
                            fill_argb: entry.source.badge_argb(),
                            border_argb: 0,
                            border_width: 0.0,
                        }));
                        prims.push(OverlayPrimitive::Text(OverlayRichText {
                            text: entry.source.label().to_string(),
                            left: badge_l,
                            top: card_t + 25.0 * d,
                            right: text_r,
                            bottom: card_b - 5.0 * d,
                            font_size: 9.2 * d,
                            bold: true,
                            color_argb: entry.source.badge_text_argb(),
                            align: OverlayTextAlign::Center,
                            valign_top: false,
                            wrap: false,
                            ellipsis: false,
                        }));

                        // Star (★/☆) pin button
                        prims.push(OverlayPrimitive::Text(OverlayRichText {
                            text: if entry.pinned { "★".to_string() } else { "☆".to_string() },
                            left: pin_l,
                            top: pin_t,
                            right: pin_r,
                            bottom: pin_b,
                            font_size: 13.5 * d,
                            bold: entry.pinned,
                            color_argb: if entry.pinned { 0xFFFB_BF24 } else { 0x88E2_E8F0 },
                            align: OverlayTextAlign::Center,
                            valign_top: false,
                            wrap: false,
                            ellipsis: false,
                        }));
                    }
                }
            }

            // Subtle scroll thumb indicator when content overflows
            if self.max_scroll_px > 1.0 {
                let list_h = (list_bot - list_top).max(20.0);
                let total_h = list_h + self.max_scroll_px;
                let thumb_h = ((list_h / total_h) * list_h).clamp(24.0 * d, list_h * 0.8);
                let ratio = (self.scroll_px / self.max_scroll_px).clamp(0.0, 1.0);
                let thumb_t = list_top + ratio * (list_h - thumb_h);
                prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                    left: fw - 7.5 * d,
                    top: thumb_t,
                    right: fw - 4.0 * d,
                    bottom: thumb_t + thumb_h,
                    radius: 2.0 * d,
                    fill_argb: 0x66FF_FFFF,
                    border_argb: 0,
                    border_width: 0.0,
                }));
            }
        }

        prims.push(OverlayPrimitive::PopClip);

        // Footer divider + hint / transient toast
        prims.push(OverlayPrimitive::Line(OverlayLine {
            x1: 14.0 * d,
            y1: fh - footer_h,
            x2: fw - 14.0 * d,
            y2: fh - footer_h,
            color_argb: 0x22FF_FFFF,
            stroke_width: 1.0 * d,
        }));
        let (footer_str, footer_color) = if let Some(toast) = self.toast_text.as_deref() {
            (toast, 0xFF6E_E7B7)
        } else {
            ("左键打开 · 右键复制 · ★ 置顶 · Esc 关闭", 0xB8CB_D5E1)
        };
        prims.push(OverlayPrimitive::Text(OverlayRichText {
            text: footer_str.to_string(),
            left: 14.0 * d,
            top: fh - footer_h,
            right: fw - 14.0 * d,
            bottom: fh,
            font_size: 10.6 * d,
            bold: self.toast_text.is_some(),
            color_argb: footer_color,
            align: OverlayTextAlign::Center,
            valign_top: false,
            wrap: false,
            ellipsis: true,
        }));

        // Optical PrismaticRim border
        if self.rim_intensity > 0.01 {
            let bg_luma = estimate_backdrop_luma_norm(&self.backdrop_buf, cw, ch);
            let rim = PrismaticRimParams {
                intensity: self.rim_intensity,
                hover_boost: 0.16,
                yaw_deg: -6.0,
                pitch_deg: 0.0,
                norm_x: 0.85,
                norm_y: 0.0,
                vector_rim_mode: true,
            };
            prims.push(OverlayPrimitive::PrismaticRim(OverlayPrismaticRim {
                x: 0.0,
                y: 0.0,
                w: fw,
                h: fh,
                radius: corner_r,
                stroke_width: (1.5 * d).max(1.3),
                halo_width: (3.2 * d).max(2.4),
                bg_luma,
                rim,
            }));
        }

        let _ = glass.dcomp_present_primitives(self.dcomp_host, cw, ch, corner_r, &prims);
    }
}

thread_local! {
    static DRAWER_STATE: RefCell<Option<BookmarkDrawerState>> = const { RefCell::new(None) };
    static LAST_DRAWER_SYNC_SIG: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

fn open_url_in_default_browser(url: &str) {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return;
    }
    let verb = to_wide_z("open");
    let target = to_wide_z(trimmed);
    unsafe {
        ShellExecuteW(
            null_mut(),
            verb.as_ptr(),
            target.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        );
    }
}

fn open_drawer_at_point(cursor_pt: POINT) {
    let Some((hwnd, cfg, skin_code)) = DRAWER_STATE.with(|cell| {
        let guard = cell.try_borrow().ok()?;
        let st = guard.as_ref()?;
        if st.hwnd.is_null() {
            return None;
        }
        Some((st.hwnd, st.cfg.clone(), st.skin_code))
    }) else {
        return;
    };
    if !cfg.enabled {
        return;
    }

    let (work, mon, top_bar_bottom, dpi) = query_active_monitor_info(cursor_pt);
    let geom = compute_drawer_geometry(work, mon, top_bar_bottom, cfg.drawer_width_dip, dpi);

    // Capture live foreground pixels at resting drawer rect BEFORE showing so glass refracts
    // the real application window behind the drawer and never captures itself.
    let live_bg = capture_popup_backdrop(
        geom.left - LIVE_REFRACT_PAD,
        geom.top - LIVE_REFRACT_PAD,
        (geom.width + LIVE_REFRACT_PAD * 2) as u32,
        (geom.height + LIVE_REFRACT_PAD * 2) as u32,
    );

    let start_x = DrawerSlideController::x_for_progress(geom.left, geom.slide_distance(), 0.0);
    unsafe {
        SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            start_x,
            geom.top,
            geom.width,
            geom.height,
            SWP_NOACTIVATE,
        );
    }

    DRAWER_STATE.with(|cell| {
        if let Ok(mut guard) = cell.try_borrow_mut() {
            if let Some(st) = guard.as_mut() {
                st.set_dwell_timer(0);
                st.clear_toast();
                st.geometry = geom;
                st.skin_code = skin_code;
                st.live_backdrop = live_bg;
                st.live_backdrop_gen = st.live_backdrop_gen.wrapping_add(1);
                st.glass_cache_key = None;
                st.has_cached_plate = false;
                st.cache.refresh_if_changed(
                    st.cfg.source_chrome,
                    st.cfg.source_edge,
                    &st.cfg.pinned_urls,
                    false,
                );
                st.search_edit.clear();
                st.hover_row = None;
                st.mouse_tracking = false;
                st.scroll_px = 0.0;
                st.rebuild_rows();
                st.present_glass();

                let now = Instant::now();
                st.slide.start_open(now);
                st.set_smooth_boost(true);
                unsafe {
                    SetTimer(st.hwnd, TIMER_DRAWER_SLIDE, SLIDE_TICK_MS, None);
                }
                st.slide_timer_active = true;
            }
        }
    });

    unsafe {
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
    }
    enable_ime_for_window(hwnd);
}

fn apply_search_action(action: TextEditAction) {
    let mut url_to_open: Option<String> = None;
    DRAWER_STATE.with(|cell| {
        if let Ok(mut guard) = cell.try_borrow_mut() {
            if let Some(st) = guard.as_mut() {
                match action {
                    TextEditAction::Cancel => {
                        if !st.search_edit.text.is_empty() || !st.search_edit.composition.is_empty() {
                            st.search_edit.clear();
                            st.scroll_px = 0.0;
                            st.rebuild_rows();
                            st.present_glass();
                        } else {
                            st.begin_slide_close();
                        }
                    }
                    TextEditAction::Submit => {
                        url_to_open = st.selected_bookmark_url();
                        if url_to_open.is_some() {
                            st.begin_slide_close();
                        }
                    }
                    TextEditAction::TextChanged => {
                        st.scroll_px = 0.0;
                        st.rebuild_rows();
                        st.present_glass();
                    }
                    TextEditAction::CaretOrSelectionChanged => {
                        st.present_glass();
                    }
                    TextEditAction::Copied | TextEditAction::Ignored => {}
                }
            }
        }
    });
    if let Some(url) = url_to_open {
        open_url_in_default_browser(&url);
    }
}

fn step_edge_dwell_poll() {
    if desktop::is_host_suspended() {
        return;
    }
    let mut cursor = POINT { x: 0, y: 0 };
    if unsafe { GetCursorPos(&mut cursor) } == 0 {
        return;
    }
    let (_, mon, _, _) = query_active_monitor_info(cursor);
    let input_held = is_any_mouse_or_modifier_held();

    let decision = DRAWER_STATE.with(|cell| {
        let Ok(mut guard) = cell.try_borrow_mut() else {
            return EdgeDwellDecision::Idle;
        };
        let Some(st) = guard.as_mut() else {
            return EdgeDwellDecision::Idle;
        };
        if !st.cfg.enabled || !st.cfg.edge_reveal_enabled {
            st.set_dwell_timer(0);
            return EdgeDwellDecision::Idle;
        }
        let open = st.slide.mode != SlideMode::Hidden;
        let fullscreen =
            st.cfg.suppress_in_fullscreen && is_fullscreen_suppressing(mon, st.hwnd);
        let d = st.dwell.step(
            cursor,
            mon,
            st.cfg.edge_reveal_delay_ms,
            input_held,
            fullscreen,
            open,
            Instant::now(),
        );
        match d {
            EdgeDwellDecision::Idle => st.set_dwell_timer(EDGE_POLL_CALM_MS),
            EdgeDwellDecision::NearEdge | EdgeDwellDecision::Dwelling => {
                st.set_dwell_timer(EDGE_POLL_NEAR_MS);
            }
            EdgeDwellDecision::Trigger => st.set_dwell_timer(0),
        }
        d
    });

    if decision == EdgeDwellDecision::Trigger {
        open_drawer_at_point(cursor);
    }
}

unsafe extern "system" fn bookmark_drawer_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ACTIVATE => {
            if (wparam & 0xFFFF) == WA_INACTIVE {
                DRAWER_STATE.with(|cell| {
                    if let Ok(mut guard) = cell.try_borrow_mut() {
                        if let Some(st) = guard.as_mut() {
                            if matches!(st.slide.mode, SlideMode::Opening | SlideMode::Open) {
                                st.begin_slide_close();
                            }
                        }
                    }
                });
            }
            0
        }
        WM_TIMER => {
            match wparam {
                TIMER_DRAWER_SLIDE => {
                    let mut move_pos: Option<(i32, i32)> = None;
                    DRAWER_STATE.with(|cell| {
                        if let Ok(mut guard) = cell.try_borrow_mut() {
                            if let Some(st) = guard.as_mut() {
                                let (p, running, finished_close) = st.slide.step(Instant::now());
                                if finished_close {
                                    st.finish_hide_immediate();
                                } else {
                                    let x = DrawerSlideController::x_for_progress(
                                        st.geometry.left,
                                        st.geometry.slide_distance(),
                                        p,
                                    );
                                    move_pos = Some((x, st.geometry.top));
                                    if !running {
                                        st.stop_slide_timer();
                                    }
                                }
                            }
                        }
                    });
                    if let Some((x, y)) = move_pos {
                        unsafe {
                            SetWindowPos(
                                hwnd,
                                HWND_TOPMOST,
                                x,
                                y,
                                0,
                                0,
                                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                            );
                        }
                    }
                }
                TIMER_DRAWER_EDGE_DWELL => {
                    step_edge_dwell_poll();
                }
                TIMER_DRAWER_TOAST => {
                    DRAWER_STATE.with(|cell| {
                        if let Ok(mut guard) = cell.try_borrow_mut() {
                            if let Some(st) = guard.as_mut() {
                                st.clear_toast();
                                if st.slide.mode != SlideMode::Hidden {
                                    st.present_glass();
                                }
                            }
                        }
                    });
                }
                _ => {}
            }
            0
        }
        WM_IME_SETCONTEXT => {
            let cleaned = strip_ime_composition_window_flag(lparam);
            unsafe { DefWindowProcW(hwnd, msg, wparam, cleaned) }
        }
        WM_IME_STARTCOMPOSITION => {
            let pos = DRAWER_STATE.with(|cell| {
                cell.try_borrow()
                    .ok()
                    .and_then(|g| g.as_ref().map(|st| st.ime_caret_client_pos()))
                    .unwrap_or((44, 56, 22))
            });
            TextEditState::handle_ime_start_composition(hwnd, pos.0, pos.1, pos.2);
            0
        }
        WM_IME_COMPOSITION => {
            let outcome = DRAWER_STATE.with(|cell| {
                let Ok(mut guard) = cell.try_borrow_mut() else {
                    return None;
                };
                let st = guard.as_mut()?;
                let (cx, cy, lh) = st.ime_caret_client_pos();
                let res = st.search_edit.handle_ime_composition(hwnd, lparam, cx, cy, lh);
                if res.changed {
                    if res.committed.is_some() {
                        st.scroll_px = 0.0;
                        st.rebuild_rows();
                    }
                    st.present_glass();
                }
                Some(res)
            });
            if outcome.is_some_and(|o| o.handled_result) {
                0
            } else {
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
        }
        WM_IME_ENDCOMPOSITION => {
            DRAWER_STATE.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(st) = guard.as_mut() {
                        st.search_edit.handle_ime_end_composition();
                        st.present_glass();
                    }
                }
            });
            0
        }
        WM_CHAR => {
            let action = DRAWER_STATE.with(|cell| {
                cell.try_borrow_mut()
                    .ok()
                    .and_then(|mut g| g.as_mut().map(|st| st.search_edit.handle_char(wparam)))
                    .unwrap_or(TextEditAction::Ignored)
            });
            apply_search_action(action);
            0
        }
        WM_KEYDOWN => {
            let vk = (wparam & 0xFFFF) as u16;
            if vk == VK_UP || vk == VK_DOWN {
                DRAWER_STATE.with(|cell| {
                    if let Ok(mut guard) = cell.try_borrow_mut() {
                        if let Some(st) = guard.as_mut() {
                            if !st.search_edit.composition.is_empty() {
                                return;
                            }
                            st.move_selection(if vk == VK_UP { -1 } else { 1 });
                            st.present_glass();
                        }
                    }
                });
                return 0;
            }
            if vk == VK_ESCAPE {
                apply_search_action(TextEditAction::Cancel);
                return 0;
            }
            let ctrl = is_ctrl_down();
            let shift = is_shift_down();
            let mut copied_text: Option<String> = None;
            let action = DRAWER_STATE.with(|cell| {
                let Ok(mut guard) = cell.try_borrow_mut() else {
                    return TextEditAction::Ignored;
                };
                let Some(st) = guard.as_mut() else {
                    return TextEditAction::Ignored;
                };
                st.search_edit.handle_keydown(
                    vk as u32,
                    ctrl,
                    shift,
                    read_system_clipboard_text,
                    |s| {
                        copied_text = Some(s.to_string());
                    },
                )
            });
            if let Some(s) = copied_text {
                let _ = write_system_clipboard_text(&s);
            }
            apply_search_action(action);
            0
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam >> 16) as i16) as f32;
            DRAWER_STATE.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(st) = guard.as_mut() {
                        let step = -(delta / 120.0) * ITEM_ROW_H_DIP * st.dpi() * 1.65;
                        st.scroll_px = (st.scroll_px + step).clamp(0.0, st.max_scroll_px);
                        st.present_glass();
                    }
                }
            });
            0
        }
        WM_MOUSEMOVE => {
            let y = ((lparam >> 16) & 0xFFFF) as i16 as f32;
            DRAWER_STATE.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(st) = guard.as_mut() {
                        if !st.mouse_tracking {
                            let mut tme = TRACKMOUSEEVENT {
                                cbSize: core::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                                dwFlags: TME_LEAVE,
                                hwndTrack: hwnd,
                                dwHoverTime: 0,
                            };
                            if unsafe { TrackMouseEvent(&mut tme) } != 0 {
                                st.mouse_tracking = true;
                            }
                        }
                        let new_hover = st
                            .row_hit_rects
                            .iter()
                            .find(|hr| y >= hr.top && y <= hr.bottom)
                            .map(|hr| hr.row_idx);
                        if new_hover != st.hover_row {
                            st.hover_row = new_hover;
                            st.present_glass();
                        }
                    }
                }
            });
            0
        }
        WM_MOUSELEAVE => {
            DRAWER_STATE.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(st) = guard.as_mut() {
                        st.mouse_tracking = false;
                        if st.hover_row.is_some() {
                            st.hover_row = None;
                            st.present_glass();
                        }
                    }
                }
            });
            0
        }
        WM_LBUTTONUP => {
            let x = (lparam & 0xFFFF) as i16 as f32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as f32;
            let mut url_to_open: Option<String> = None;
            let mut pinned_to_save: Option<Vec<String>> = None;

            DRAWER_STATE.with(|cell| {
                let Ok(mut guard) = cell.try_borrow_mut() else {
                    return;
                };
                let Some(st) = guard.as_mut() else {
                    return;
                };
                let (cl, ct, cr, cb) = st.close_rect;
                if x >= cl && x <= cr && y >= ct && y <= cb {
                    st.begin_slide_close();
                    return;
                }
                let (rl, rt, rr, rb) = st.refresh_rect;
                if x >= rl && x <= rr && y >= rt && y <= rb {
                    st.cache.refresh_if_changed(
                        st.cfg.source_chrome,
                        st.cfg.source_edge,
                        &st.cfg.pinned_urls,
                        true,
                    );
                    st.rebuild_rows();
                    st.show_toast(format!("已刷新 {} 条书签", st.cache.entries.len()));
                    st.present_glass();
                    return;
                }
                for &(code, l, t, r, b) in &st.filter_rects {
                    if x >= l && x <= r && y >= t && y <= b {
                        if st.active_filter != code {
                            st.active_filter = code;
                            st.scroll_px = 0.0;
                            st.rebuild_rows();
                            st.present_glass();
                        }
                        return;
                    }
                }
                if let Some(hit) = st
                    .row_hit_rects
                    .iter()
                    .find(|hr| y >= hr.top && y <= hr.bottom)
                    .cloned()
                {
                    match st.rows.get(hit.row_idx).cloned() {
                        Some(DrawerRow::FolderHeader { key, .. }) => {
                            if !st.collapsed_folders.remove(&key) {
                                st.collapsed_folders.insert(key);
                            }
                            st.rebuild_rows();
                            st.present_glass();
                        }
                        Some(DrawerRow::Bookmark { entry_idx }) => {
                            if let Some((pl, pt, pr, pb)) = hit.pin_rect {
                                if x >= pl && x <= pr && y >= pt && y <= pb {
                                    if let Some(url) =
                                        st.cache.entries.get(entry_idx).map(|e| e.url.clone())
                                    {
                                        let now_pinned = toggle_pin_url_state(
                                            &mut st.cfg.pinned_urls,
                                            &mut st.cache.entries,
                                            &url,
                                        );
                                        pinned_to_save = Some(st.cfg.pinned_urls.clone());
                                        st.rebuild_rows();
                                        st.show_toast(if now_pinned {
                                            "★ 已置顶书签"
                                        } else {
                                            "已取消置顶"
                                        });
                                        st.present_glass();
                                    }
                                    return;
                                }
                            }
                            if let Some(entry) = st.cache.entries.get(entry_idx) {
                                url_to_open = Some(entry.url.clone());
                                st.selected_row = Some(hit.row_idx);
                                st.begin_slide_close();
                            }
                        }
                        None => {}
                    }
                }
            });

            if let Some(pinned) = pinned_to_save {
                let _ = save_bookmark_drawer_pinned_urls_to_config(None, &pinned);
            }
            if let Some(url) = url_to_open {
                open_url_in_default_browser(&url);
            }
            0
        }
        WM_RBUTTONUP => {
            let y = ((lparam >> 16) & 0xFFFF) as i16 as f32;
            let mut copied_url: Option<String> = None;
            DRAWER_STATE.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(st) = guard.as_mut() {
                        if let Some(hit) = st
                            .row_hit_rects
                            .iter()
                            .find(|hr| y >= hr.top && y <= hr.bottom)
                        {
                            if let Some(DrawerRow::Bookmark { entry_idx }) = st.rows.get(hit.row_idx)
                            {
                                if let Some(entry) = st.cache.entries.get(*entry_idx) {
                                    copied_url = Some(entry.url.clone());
                                    st.show_toast("✓ 已复制书签链接到剪贴板");
                                    st.present_glass();
                                }
                            }
                        }
                    }
                }
            });
            if let Some(url) = copied_url {
                let _ = write_system_clipboard_text(&url);
            }
            0
        }
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            unsafe { ValidateRect(hwnd, null()) };
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

// ---------------------------------------------------------------------------
// Public Resident Manager API
// ---------------------------------------------------------------------------

pub struct BookmarkDrawerManager;

impl BookmarkDrawerManager {
    pub fn sync(cfg: &HostConfig, glass: Option<&Arc<NativeGlassLib>>) {
        if !cfg.bookmark_drawer.enabled {
            Self::destroy();
            return;
        }
        let skin_code = resolve_drawer_skin_code(cfg);
        let rim_intensity = if cfg.prismatic_rim_intensity.is_finite() {
            (cfg.prismatic_rim_intensity as f32).clamp(0.0, 1.0)
        } else {
            0.78
        };
        let sync_sig = hash_debug_sig(&(
            &cfg.bookmark_drawer,
            skin_code,
            (rim_intensity * 100.0).round() as i32,
        ));
        let already_synced = LAST_DRAWER_SYNC_SIG.with(|s| s.get() == sync_sig)
            && DRAWER_STATE.with(|cell| cell.try_borrow().ok().is_some_and(|g| g.is_some()));
        if already_synced {
            return;
        }

        let updated_in_place = DRAWER_STATE.with(|cell| {
            let Ok(mut guard) = cell.try_borrow_mut() else {
                return false;
            };
            let Some(st) = guard.as_mut() else {
                return false;
            };
            if st.hwnd.is_null() {
                return false;
            }
            let skin_changed = st.skin_code != skin_code
                || (st.rim_intensity - rim_intensity).abs() > 0.01;
            st.cfg = cfg.bookmark_drawer.clone();
            st.glass = glass.cloned();
            st.skin_code = skin_code;
            st.rim_intensity = rim_intensity;
            if st.slide.mode == SlideMode::Hidden {
                if st.cfg.edge_reveal_enabled {
                    st.set_dwell_timer(EDGE_POLL_CALM_MS);
                } else {
                    st.set_dwell_timer(0);
                    st.dwell.reset();
                }
            } else {
                st.cache.refresh_if_changed(
                    st.cfg.source_chrome,
                    st.cfg.source_edge,
                    &st.cfg.pinned_urls,
                    false,
                );
                st.rebuild_rows();
                if skin_changed {
                    st.glass_cache_key = None;
                    st.has_cached_plate = false;
                }
                st.present_glass();
            }
            true
        });
        if updated_in_place {
            LAST_DRAWER_SYNC_SIG.with(|s| s.set(sync_sig));
            return;
        }

        Self::destroy();
        unsafe {
            let hinst = GetModuleHandleW(null());
            let cls = to_wide_z("DeskPilot.RustHost.BookmarkDrawer");
            let wc = WNDCLASSEXW {
                cbSize: core::mem::size_of::<WNDCLASSEXW>() as u32,
                style: 0,
                lpfnWndProc: Some(bookmark_drawer_wnd_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinst,
                hIcon: null_mut(),
                hCursor: null_mut(),
                hbrBackground: null_mut(),
                lpszMenuName: null(),
                lpszClassName: cls.as_ptr(),
                hIconSm: null_mut(),
            };
            RegisterClassExW(&wc);

            let hwnd = CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                cls.as_ptr(),
                cls.as_ptr(),
                WS_POPUP,
                0,
                0,
                cfg.bookmark_drawer.drawer_width_dip.clamp(260, 560),
                640,
                null_mut(),
                null_mut(),
                hinst,
                null(),
            );
            if hwnd.is_null() {
                return;
            }
            enable_ime_for_window(hwnd);
            let dcomp_host = glass
                .map(|g| g.create_dcomp_host(hwnd))
                .unwrap_or(null_mut());
            let default_geom = DrawerGeometry {
                left: 0,
                top: 0,
                width: cfg.bookmark_drawer.drawer_width_dip.clamp(260, 560),
                height: 640,
                monitor_right: 1920,
                dpi_milli: 1000,
            };

            DRAWER_STATE.with(|cell| {
                let mut st = BookmarkDrawerState {
                    hwnd,
                    dcomp_host,
                    glass: glass.cloned(),
                    cfg: cfg.bookmark_drawer.clone(),
                    skin_code,
                    rim_intensity,
                    geometry: default_geom,
                    cache: BookmarkCache::default(),
                    collapsed_folders: HashSet::new(),
                    search_edit: TextEditState::new().with_max_chars(80),
                    active_filter: "all",
                    rows: Vec::new(),
                    selected_row: None,
                    hover_row: None,
                    mouse_tracking: false,
                    scroll_px: 0.0,
                    max_scroll_px: 0.0,
                    slide: DrawerSlideController::new(),
                    slide_timer_active: false,
                    smooth_boost_active: false,
                    dwell: EdgeDwellTracker::new(),
                    dwell_timer_ms: 0,
                    backdrop_buf: Vec::new(),
                    live_backdrop: None,
                    live_backdrop_gen: 0,
                    glass_cache_key: None,
                    has_cached_plate: false,
                    filter_rects: Vec::with_capacity(4),
                    refresh_rect: (0.0, 0.0, 0.0, 0.0),
                    close_rect: (0.0, 0.0, 0.0, 0.0),
                    row_hit_rects: Vec::with_capacity(48),
                    toast_text: None,
                    toast_timer_active: false,
                };
                if st.cfg.edge_reveal_enabled {
                    st.set_dwell_timer(EDGE_POLL_CALM_MS);
                }
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    *guard = Some(st);
                }
            });
            LAST_DRAWER_SYNC_SIG.with(|s| s.set(sync_sig));
        }
    }

    pub fn toggle_at_cursor() {
        let should_close = DRAWER_STATE.with(|cell| {
            let Ok(mut guard) = cell.try_borrow_mut() else {
                return false;
            };
            let Some(st) = guard.as_mut() else {
                return false;
            };
            if matches!(st.slide.mode, SlideMode::Opening | SlideMode::Open) {
                st.begin_slide_close();
                true
            } else {
                false
            }
        });
        if should_close {
            return;
        }
        let mut pt = POINT { x: 0, y: 0 };
        unsafe {
            let _ = GetCursorPos(&mut pt);
        }
        open_drawer_at_point(pt);
    }

    pub fn trim_idle_scratch() {
        DRAWER_STATE.with(|cell| {
            if let Ok(mut guard) = cell.try_borrow_mut() {
                if let Some(st) = guard.as_mut() {
                    if st.slide.mode == SlideMode::Hidden {
                        st.clear_transient_gpu_buffers();
                    }
                }
            }
        });
    }

    pub fn destroy() {
        LAST_DRAWER_SYNC_SIG.with(|s| s.set(0));
        let old = DRAWER_STATE.with(|cell| {
            cell.try_borrow_mut().ok().and_then(|mut g| g.take())
        });
        if let Some(mut st) = old {
            st.stop_slide_timer();
            st.set_dwell_timer(0);
            st.clear_toast();
            st.clear_transient_gpu_buffers();
            if !st.dcomp_host.is_null() {
                if let Some(g) = st.glass.as_ref() {
                    g.destroy_dcomp_host(st.dcomp_host);
                }
                st.dcomp_host = null_mut();
            }
            if !st.hwnd.is_null() {
                unsafe {
                    DestroyWindow(st.hwnd);
                }
                st.hwnd = null_mut();
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Comprehensive Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{
        parse_host_config_json, save_bookmark_drawer_pinned_urls_to_config,
        update_bookmark_drawer_pinned_urls_in_config_json,
    };

    const SAMPLE_CHROMIUM_BOOKMARKS: &str = "\u{FEFF}{
      \"checksum\": \"abc123\",
      \"roots\": {
        \"bookmark_bar\": {
          \"name\": \"书签栏\",
          \"type\": \"folder\",
          \"children\": [
            {
              \"name\": \"Rust 官方文档 \\uD83E\\uDD80\",
              \"type\": \"url\",
              \"url\": \"https://doc.rust-lang.org/book/\"
            },
            {
              \"name\": \"开发工具\",
              \"type\": \"folder\",
              \"children\": [
                {
                  \"name\": \"GitHub\",
                  \"type\": \"url\",
                  \"url\": \"https://www.github.com/rust-lang/rust\"
                },
                {
                  \"name\": \"内嵌分组\",
                  \"type\": \"folder\",
                  \"children\": [
                    {
                      \"name\": \"知乎 - 有问题，就会有答案\",
                      \"type\": \"url\",
                      \"url\": \"https://www.zhihu.com/explore\"
                    }
                  ]
                }
              ]
            }
          ]
        },
        \"other\": {
          \"name\": \"其他书签\",
          \"type\": \"folder\",
          \"children\": [
            {
              \"name\": \"\",
              \"type\": \"url\",
              \"url\": \"https://news.ycombinator.com/\"
            }
          ]
        },
        \"synced\": {
          \"name\": \"移动书签\",
          \"type\": \"folder\",
          \"children\": [
            {
              \"name\": \"MDN Web Docs\",
              \"type\": \"url\",
              \"url\": \"https://developer.mozilla.org/zh-CN/\"
            }
          ]
        }
      },
      \"version\": 1
    }";

    #[test]
    fn parses_chromium_bookmarks_with_nested_folders_cjk_surrogates_and_malformed_resilience() {
        let pinned = vec!["https://www.github.com/rust-lang/rust".to_string()];
        let entries = parse_chromium_bookmarks_json(
            SAMPLE_CHROMIUM_BOOKMARKS,
            BookmarkSource::Chrome,
            &pinned,
        );
        assert_eq!(entries.len(), 5);

        assert_eq!(entries[0].title, "Rust 官方文档 🦀");
        assert_eq!(entries[0].domain, "doc.rust-lang.org");
        assert_eq!(entries[0].folder_path, "书签栏");
        assert!(!entries[0].pinned);

        assert_eq!(entries[1].title, "GitHub");
        assert_eq!(entries[1].domain, "github.com");
        assert_eq!(entries[1].folder_path, "书签栏 / 开发工具");
        assert!(entries[1].pinned);

        assert_eq!(entries[2].title, "知乎 - 有问题，就会有答案");
        assert_eq!(entries[2].domain, "zhihu.com");
        assert_eq!(entries[2].folder_path, "书签栏 / 开发工具 / 内嵌分组");

        // Empty title falls back cleanly to extracted domain
        assert_eq!(entries[3].title, "news.ycombinator.com");
        assert_eq!(entries[3].folder_path, "其他书签");

        // Synced root parsed
        assert_eq!(entries[4].title, "MDN Web Docs");
        assert_eq!(entries[4].folder_path, "移动书签");

        // Malformed / truncated / garbage JSON never panics
        for bad in [
            "",
            "{",
            "not json",
            r#"{"roots":{"bookmark_bar":{"children":[{"type":"url","url":"https://a.com""#,
            r#"{"roots": null}"#,
        ] {
            let res = parse_chromium_bookmarks_json(bad, BookmarkSource::Edge, &[]);
            assert!(res.is_empty());
        }
    }

    #[test]
    fn filters_by_source_query_and_respects_folder_collapse() {
        let mut entries = parse_chromium_bookmarks_json(
            SAMPLE_CHROMIUM_BOOKMARKS,
            BookmarkSource::Chrome,
            &["https://www.github.com/rust-lang/rust".to_string()],
        );
        entries.push(BookmarkEntry {
            title: "Microsoft Learn".to_string(),
            url: "https://learn.microsoft.com/en-us/windows/".to_string(),
            domain: "learn.microsoft.com".to_string(),
            folder_path: "收藏夹栏".to_string(),
            source: BookmarkSource::Edge,
            pinned: false,
        });

        // 1. Source filter: Edge only
        let edge_rows = build_drawer_rows(&entries, "edge", "", &HashSet::new());
        let edge_bms: Vec<_> = edge_rows
            .iter()
            .filter_map(|r| match r {
                DrawerRow::Bookmark { entry_idx } => Some(&entries[*entry_idx]),
                _ => None,
            })
            .collect();
        assert_eq!(edge_bms.len(), 1);
        assert_eq!(edge_bms[0].source, BookmarkSource::Edge);

        // 2. Source filter: Pinned only
        let pin_rows = build_drawer_rows(&entries, "pinned", "", &HashSet::new());
        let pin_bms: Vec<_> = pin_rows
            .iter()
            .filter_map(|r| match r {
                DrawerRow::Bookmark { entry_idx } => Some(&entries[*entry_idx]),
                _ => None,
            })
            .collect();
        assert_eq!(pin_bms.len(), 1);
        assert_eq!(pin_bms[0].title, "GitHub");

        // 3. Collapsed folder hides children when query is empty, auto-expands on search
        let mut collapsed = HashSet::new();
        collapsed.insert("书签栏 / 开发工具 / 内嵌分组".to_string());
        let collapsed_rows = build_drawer_rows(&entries, "all", "", &collapsed);
        let has_zhihu = collapsed_rows.iter().any(|r| {
            matches!(r, DrawerRow::Bookmark { entry_idx } if entries[*entry_idx].domain == "zhihu.com")
        });
        assert!(!has_zhihu, "collapsed folder should hide children when not searching");

        let search_rows = build_drawer_rows(&entries, "all", "内嵌 知乎", &collapsed);
        let found_zhihu = search_rows.iter().any(|r| {
            matches!(r, DrawerRow::Bookmark { entry_idx } if entries[*entry_idx].domain == "zhihu.com")
        });
        assert!(found_zhihu, "multi-token folder+title search must auto-expand and match");
    }

    #[test]
    fn pin_unpin_state_and_config_writer_roundtrip_backward_compatibly() {
        // Legacy config without BookmarkDrawer deserializes cleanly to defaults
        let legacy = r#"{ "ShowDesktopZoneFrames": true, "GlobalSkin": "aurora" }"#;
        let def_cfg = parse_host_config_json(legacy);
        assert!(def_cfg.bookmark_drawer.enabled);
        assert!(def_cfg.bookmark_drawer.edge_reveal_enabled);
        assert_eq!(def_cfg.bookmark_drawer.edge_reveal_delay_ms, 200);
        assert_eq!(def_cfg.bookmark_drawer.hotkey, "Alt+B");
        assert_eq!(def_cfg.bookmark_drawer.drawer_width_dip, 340);
        assert!(def_cfg.bookmark_drawer.pinned_urls.is_empty());
        assert!(def_cfg.bookmark_drawer.source_chrome);
        assert!(def_cfg.bookmark_drawer.source_edge);
        assert!(def_cfg.bookmark_drawer.suppress_in_fullscreen);

        // Toggle pin/unpin in memory
        let mut pinned = Vec::new();
        let mut entries = parse_chromium_bookmarks_json(
            SAMPLE_CHROMIUM_BOOKMARKS,
            BookmarkSource::Chrome,
            &pinned,
        );
        assert!(toggle_pin_url_state(
            &mut pinned,
            &mut entries,
            "https://doc.rust-lang.org/book/"
        ));
        assert!(entries[0].pinned);
        assert_eq!(pinned.len(), 1);

        // Surgical JSON update preserves unrelated keys
        let updated = update_bookmark_drawer_pinned_urls_in_config_json(legacy, &pinned)
            .expect("insert BookmarkDrawer.PinnedUrls");
        let parsed = parse_host_config_json(&updated);
        assert!(parsed.show_zone_frames);
        assert_eq!(parsed.global_skin, "aurora");
        assert_eq!(
            parsed.bookmark_drawer.pinned_urls,
            vec!["https://doc.rust-lang.org/book/".to_string()]
        );

        // Unpin + disk atomic roundtrip
        assert!(!toggle_pin_url_state(
            &mut pinned,
            &mut entries,
            "https://doc.rust-lang.org/book/"
        ));
        assert!(!entries[0].pinned);
        assert!(pinned.is_empty());

        let unique = format!(
            "deskpilot_bm_cfg_test_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let dir = std::env::temp_dir().join(unique);
        fs::create_dir_all(&dir).expect("mkdir");
        let cfg_path = dir.join("config.json");
        fs::write(&cfg_path, &updated).expect("seed");
        save_bookmark_drawer_pinned_urls_to_config(Some(&cfg_path), &pinned).expect("save");
        let reloaded = parse_host_config_json(&fs::read_to_string(&cfg_path).expect("read"));
        assert!(reloaded.bookmark_drawer.pinned_urls.is_empty());
        assert_eq!(reloaded.global_skin, "aurora");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn multi_monitor_right_edge_geometry_respects_topbar_and_mixed_dpi() {
        // Primary 1080p @ 100% with 42px WinRust topbar
        let work1 = RECT { left: 0, top: 0, right: 1920, bottom: 1040 };
        let mon1 = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
        let g1 = compute_drawer_geometry(work1, mon1, 42, 340, 1.0);
        assert_eq!(g1.width, 340);
        assert_eq!(g1.left, 1920 - 340 - 8);
        assert_eq!(g1.top, 42 + 10);
        assert_eq!(g1.height, (1040 - 10) - (42 + 10));

        // Secondary monitor positioned to the LEFT (negative coordinates) @ 150% DPI, no topbar
        let work2 = RECT { left: -2560, top: 0, right: 0, bottom: 1380 };
        let mon2 = RECT { left: -2560, top: 0, right: 0, bottom: 1440 };
        let g2 = compute_drawer_geometry(work2, mon2, 0, 340, 1.5);
        assert_eq!(g2.width, 510); // 340 * 1.5
        assert_eq!(g2.left, 0 - 510 - 12); // anchored cleanly to secondary monitor's right edge!
        assert_eq!(g2.top, 15); // 10 * 1.5
        assert_eq!(g2.monitor_right, 0);
        assert_eq!(g2.dpi_milli, 1500);
    }

    #[test]
    fn edge_dwell_enforces_middle_60_band_delay_fullscreen_and_rearm_hysteresis() {
        let mon = RECT { left: 0, top: 0, right: 1920, bottom: 1000 };
        // Top 20% (y=0..199, e.g. window X close button) and bottom 20% (y=801..1000, tray) excluded!
        assert!(!EdgeDwellTracker::is_in_right_middle_60_band(POINT { x: 1919, y: 12 }, mon));
        assert!(!EdgeDwellTracker::is_in_right_middle_60_band(POINT { x: 1919, y: 199 }, mon));
        assert!(!EdgeDwellTracker::is_in_right_middle_60_band(POINT { x: 1919, y: 801 }, mon));
        assert!(!EdgeDwellTracker::is_in_right_middle_60_band(POINT { x: 1919, y: 985 }, mon));
        // More than 4px away from right edge excluded!
        assert!(!EdgeDwellTracker::is_in_right_middle_60_band(POINT { x: 1915, y: 500 }, mon));
        // Within rightmost 4px and inside middle 60% vertical band [200..=800] accepted!
        assert!(EdgeDwellTracker::is_in_right_middle_60_band(POINT { x: 1916, y: 200 }, mon));
        assert!(EdgeDwellTracker::is_in_right_middle_60_band(POINT { x: 1919, y: 500 }, mon));
        assert!(EdgeDwellTracker::is_in_right_middle_60_band(POINT { x: 1920, y: 800 }, mon));

        let mut tracker = EdgeDwellTracker::new();
        let t0 = Instant::now();
        let edge_pt = POINT { x: 1919, y: 500 };

        // Fullscreen game/video suppresses trigger even after delay
        assert_eq!(
            tracker.step(edge_pt, mon, 200, false, true, false, t0),
            EdgeDwellDecision::NearEdge
        );
        assert_eq!(
            tracker.step(edge_pt, mon, 200, false, true, false, t0 + Duration::from_millis(300)),
            EdgeDwellDecision::NearEdge
        );

        // Mouse/modifier held suppresses trigger
        assert_eq!(
            tracker.step(edge_pt, mon, 200, true, false, false, t0 + Duration::from_millis(400)),
            EdgeDwellDecision::NearEdge
        );

        // Normal dwell requires full 200ms
        let t1 = t0 + Duration::from_millis(500);
        assert_eq!(
            tracker.step(edge_pt, mon, 200, false, false, false, t1),
            EdgeDwellDecision::Dwelling
        );
        assert_eq!(
            tracker.step(edge_pt, mon, 200, false, false, false, t1 + Duration::from_millis(150)),
            EdgeDwellDecision::Dwelling
        );
        assert_eq!(
            tracker.step(edge_pt, mon, 200, false, false, false, t1 + Duration::from_millis(205)),
            EdgeDwellDecision::Trigger
        );

        // Hysteresis: staying at edge does NOT re-trigger until cursor leaves > 36px
        assert_eq!(
            tracker.step(edge_pt, mon, 200, false, false, false, t1 + Duration::from_millis(600)),
            EdgeDwellDecision::NearEdge
        );
        assert_eq!(
            tracker.step(POINT { x: 1850, y: 500 }, mon, 200, false, false, false, t1 + Duration::from_millis(650)),
            EdgeDwellDecision::Idle
        );
        let t2 = t1 + Duration::from_millis(700);
        assert_eq!(
            tracker.step(edge_pt, mon, 200, false, false, false, t2),
            EdgeDwellDecision::Dwelling
        );
        assert_eq!(
            tracker.step(edge_pt, mon, 200, false, false, false, t2 + Duration::from_millis(210)),
            EdgeDwellDecision::Trigger
        );
    }

    #[test]
    fn slide_spring_converges_cleanly_for_open_and_close() {
        let mut ctrl = DrawerSlideController::new();
        let t0 = Instant::now();
        ctrl.start_open(t0);
        assert_eq!(ctrl.mode, SlideMode::Opening);

        let (p0, run0, done_close0) = ctrl.step(t0);
        assert!(run0);
        assert!(!done_close0);
        assert!(p0 < 0.1);

        let (p_mid, run_mid, _) = ctrl.step(t0 + Duration::from_millis(90));
        assert!(run_mid);
        assert!(p_mid > 0.35);

        let (p_end, run_end, _) = ctrl.step(t0 + Duration::from_millis(500));
        assert!(!run_end);
        assert_eq!(p_end, 1.0);
        assert_eq!(ctrl.mode, SlideMode::Open);
        assert_eq!(DrawerSlideController::x_for_progress(1572, 360.0, p_end), 1572);

        let t1 = t0 + Duration::from_millis(600);
        ctrl.start_close(t1);
        assert_eq!(ctrl.mode, SlideMode::Closing);
        let (pc, run_c, done_c) = ctrl.step(t1 + Duration::from_millis(500));
        assert!(!run_c);
        assert!(done_c);
        assert_eq!(pc, 0.0);
        assert_eq!(ctrl.mode, SlideMode::Hidden);
    }

    #[test]
    fn domain_monogram_pill_is_deterministic_and_handles_cjk() {
        let a = domain_monogram_pill("github.com", "GitHub");
        let b = domain_monogram_pill("github.com", "Other Title");
        assert_eq!(a, b);
        assert_eq!(a.3, "G");

        let cjk = domain_monogram_pill("", "知乎专栏");
        assert_eq!(cjk.3, "知");
    }
}
