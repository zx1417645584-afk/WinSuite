//! Pure-Rust Flagship Spotlight Liquid Glass QuickSearch Overlay (`Alt+D`).
//!
//! 100% hardware DirectComposition + Direct2D1 + DirectWrite (`WS_EX_NOREDIRECTIONBITMAP`):
//! - Eliminates ugly Win32 white `EDIT` child box & GDI `WM_PAINT`
//! - True `deskpilot-glass` optical Liquid Glass card with anti-aliased 22px rounded corners
//! - Self-drawn transparent search input with blinking caret, `Ctrl+V` paste, IME/Unicode input
//! - Live `⚡ Everything` / `📂 本地检索` pill badge + interactive Category Filter Pills (`全部/文件夹/应用/文档/媒体`)
//! - Smooth mouse-wheel scrolling across all results + translucent scrollbar
//! - Full shortcuts: `Enter` open, `Ctrl+Enter` open containing folder, `Ctrl+C` copy full path, `↑↓`, `Esc`.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ffi::{CStr, c_void};
use std::fs;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use deskpilot_glass::{
    OverlayBitmapLayer, OverlayLine, OverlayPrimitive, OverlayRichText, OverlayRoundedRect,
    OverlayTextAlign, measure_text_size,
};
use windows_sys::Win32::Foundation::{GlobalFree, HMODULE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::ValidateRect;
use windows_sys::Win32::System::DataExchange::{
    COPYDATASTRUCT, CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_DOWN, VK_RETURN, VK_UP,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, FindWindowW, GetClientRect,
    GetWindowRect, HWND_MESSAGE, HWND_TOPMOST, IsWindowVisible, KillTimer, MSG, PM_REMOVE,
    PeekMessageW, PostMessageW, RegisterClassExW, SMTO_ABORTIFHUNG, SMTO_BLOCK, SW_HIDE, SW_SHOW,
    SWP_NOACTIVATE, SendMessageTimeoutW, SetForegroundWindow, SetTimer, SetWindowPos, ShowWindow,
    TranslateMessage, WM_ACTIVATE, WM_CHAR, WM_COPYDATA, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_RBUTTONUP, WM_TIMER, WNDCLASSEXW,
    WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::clipboard::read_system_clipboard_text;
use crate::config::{DesktopGridMetrics, QuickSearchConfig, default_config_path, load_host_config};
use crate::desktop::to_wide_z;
use crate::glass::{
    GlassSkin, LivePopupBackdrop, NativeGlassLib, PopupEntranceAnim, begin_smooth_interaction,
    capture_popup_backdrop, encode_zone_skin_code, end_smooth_interaction,
    render_popup_glass_plate_with_live,
};
use crate::icons::{self, SpritePbgra};
use crate::ime_edit::{
    TextEditAction, TextEditState, WM_IME_COMPOSITION, WM_IME_ENDCOMPOSITION, WM_IME_SETCONTEXT,
    WM_IME_STARTCOMPOSITION, enable_ime_for_window, is_ctrl_down, is_shift_down,
    strip_ime_composition_window_flag,
};
use crate::launcher;

pub const EVERYTHING_IPC_COPYDATAQUERYW: usize = 2;
pub const EVERYTHING_IPC_FOLDER: u32 = 0x0000_0001;
pub const EVERYTHING_IPC_DRIVE: u32 = 0x0000_0002;
const EVERYTHING_REPLY_TAG: u32 = 0x4450_5153; // 'DPQS'

const CF_UNICODETEXT: u32 = 13;
const WA_INACTIVE: usize = 0;
const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_APP_SEARCH_DONE: u32 = 0x8000 + 0x41;
const TIMER_CARET_ID: usize = 0x6201;
const TIMER_ENTRANCE_ID: usize = 0x6202;
const ENTRANCE_TICK_MS: u32 = 8;
const LIVE_REFRACT_PAD: i32 = 22;
const ICON_CACHE_CAP: usize = 128;

fn monotonic_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

fn spotlight_entrance_anim() -> PopupEntranceAnim {
    PopupEntranceAnim::new(0.96, -8.0, 140)
}

fn popup_readability_veil_alpha(skin: GlassSkin, live_luma: Option<u8>) -> f32 {
    let base = match live_luma {
        Some(luma) if luma > 155 => {
            let t = ((luma as f32) - 155.0) / 100.0;
            0.28 + 0.22 * t.clamp(0.0, 1.0)
        }
        Some(luma) => {
            let t = (luma as f32) / 155.0;
            0.16 + 0.12 * t.clamp(0.0, 1.0)
        }
        None => 0.22,
    };
    match skin {
        GlassSkin::Obsidian => (base - 0.06).max(0.10),
        _ => base,
    }
}

fn apply_popup_readability_veil(pbgra: &mut [u8], veil_alpha: f32) {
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

const CARD_W: i32 = 620;
const CARD_H: i32 = 468;
const LIST_TOP: f32 = 104.0;
const FOOTER_H: f32 = 34.0;
const ROW_H: f32 = 44.0;

const CATEGORIES: &[(&str, &str)] = &[
    ("all", "全部"),
    ("folder", "文件夹"),
    ("app", "应用"),
    ("doc", "文档"),
    ("media", "媒体"),
];

fn extract_json_section<'a>(json: &'a str, key: &str) -> Option<&'a str> {
    let needle = format!("\"{}\"", key);
    let pos = json.find(&needle)?;
    let rest = &json[pos + needle.len()..];
    let brace = rest.find('{')?;
    let bytes = rest.as_bytes();
    let mut depth = 0i32;
    let mut in_str = false;
    let mut esc = false;
    for i in brace..bytes.len() {
        let b = bytes[i];
        if in_str {
            if esc {
                esc = false;
            } else if b == b'\\' {
                esc = true;
            } else if b == b'"' {
                in_str = false;
            }
            continue;
        }
        match b {
            b'"' => in_str = true,
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&rest[brace..=i]);
                }
            }
            _ => {}
        }
    }
    None
}

fn extract_json_str_field(block: &str, key: &str) -> Option<String> {
    let needle = format!("\"{}\"", key);
    let pos = block.find(&needle)?;
    let rest = block[pos + needle.len()..].trim_start();
    let rest = rest.strip_prefix(':')?.trim_start();
    let rest = rest.strip_prefix('"')?;
    let mut out = String::new();
    let mut chars = rest.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(n) = chars.next() {
                out.push(n);
            }
        } else if c == '"' {
            return Some(out);
        } else {
            out.push(c);
        }
    }
    None
}

/// Resolves configured `QuickSearch.MaterialStyle` -> `ZoneFrameStyle` -> `Widgets.MaterialStyle` -> `"liquid"`.
fn resolve_quick_search_skin_code() -> i32 {
    if let Some(path) = default_config_path() {
        if let Ok(json) = fs::read_to_string(&path) {
            if let Some(qs) = extract_json_section(&json, "QuickSearch") {
                if let Some(s) = extract_json_str_field(qs, "MaterialStyle")
                    .or_else(|| extract_json_str_field(qs, "Skin"))
                {
                    if !s.trim().is_empty() {
                        return encode_zone_skin_code(&s);
                    }
                }
            }
        }
    }
    let host = load_host_config(None);
    let style = if !host.zone_frame_style.trim().is_empty() {
        host.zone_frame_style.as_str()
    } else if !host.widgets.material_style.trim().is_empty() {
        host.widgets.material_style.as_str()
    } else {
        "liquid"
    };
    encode_zone_skin_code(style)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchResultItem {
    pub name: String,
    pub dir_path: String,
    pub full_path: String,
    pub is_folder: bool,
    pub source: &'static str,
}

impl SearchResultItem {
    pub fn matches_category(&self, cat: &str) -> bool {
        match cat {
            "folder" | "folders" => self.is_folder,
            "file" | "files" => !self.is_folder,
            "app" | "apps" => {
                !self.is_folder && has_ext(&self.name, &["exe", "lnk", "msi", "bat", "cmd", "appref-ms"])
            }
            "doc" | "docs" => {
                !self.is_folder
                    && has_ext(
                        &self.name,
                        &["pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "txt", "md", "csv", "json", "rs", "cs"],
                    )
            }
            "media" => {
                !self.is_folder
                    && has_ext(
                        &self.name,
                        &["png", "jpg", "jpeg", "webp", "gif", "mp4", "mkv", "mov", "mp3", "flac", "wav"],
                    )
            }
            _ => true,
        }
    }
}

/// Applies category filtering BEFORE truncating to `max_results` so non-matching items
/// never crowd out valid matches in the selected category.
pub fn filter_and_truncate_results(
    items: Vec<SearchResultItem>,
    category: &str,
    max_results: usize,
) -> Vec<SearchResultItem> {
    let cap = max_results.max(1);
    items
        .into_iter()
        .filter(|item| item.matches_category(category))
        .take(cap)
        .collect()
}

/// Monotonic generation gate used by the async background search worker to discard stale results.
#[derive(Debug, Default)]
pub struct SearchGenerationGate {
    current: AtomicU64,
}

impl SearchGenerationGate {
    pub fn new() -> Self {
        Self {
            current: AtomicU64::new(0),
        }
    }

    pub fn next_gen(&self) -> u64 {
        self.current.fetch_add(1, Ordering::AcqRel) + 1
    }

    #[allow(dead_code)]
    pub fn current(&self) -> u64 {
        self.current.load(Ordering::Acquire)
    }

    pub fn is_current(&self, search_gen: u64) -> bool {
        search_gen != 0 && self.current.load(Ordering::Acquire) == search_gen
    }
}

fn has_ext(name: &str, exts: &[&str]) -> bool {
    Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| exts.iter().any(|c| ext.eq_ignore_ascii_case(c)))
}

/// Builds raw binary payload for `EVERYTHING_IPC_QUERYW` (exact 1:1 match with `EverythingIpcClient.cs`).
pub fn build_everything_query_w(
    reply_hwnd: usize,
    reply_tag: u32,
    query: &str,
    search_flags: u32,
    offset: u32,
    max_results: u32,
) -> Vec<u8> {
    let wide = to_wide_z(query);
    let mut buf = Vec::with_capacity(20 + wide.len() * 2);
    buf.extend_from_slice(&(reply_hwnd as u32).to_le_bytes());
    buf.extend_from_slice(&reply_tag.to_le_bytes());
    buf.extend_from_slice(&search_flags.to_le_bytes());
    buf.extend_from_slice(&offset.to_le_bytes());
    buf.extend_from_slice(&max_results.to_le_bytes());
    for u in wide {
        buf.extend_from_slice(&u.to_le_bytes());
    }
    buf
}

fn read_utf16_at(raw: &[u8], byte_off: usize) -> String {
    if byte_off >= raw.len() {
        return String::new();
    }
    let mut units = Vec::new();
    let mut i = byte_off;
    while i + 1 < raw.len() {
        let ch = u16::from_le_bytes([raw[i], raw[i + 1]]);
        if ch == 0 {
            break;
        }
        units.push(ch);
        i += 2;
    }
    String::from_utf16_lossy(&units)
}

#[inline]
fn read_u32_le(raw: &[u8], offset: usize) -> u32 {
    let mut b = [0u8; 4];
    b.copy_from_slice(&raw[offset..offset + 4]);
    u32::from_le_bytes(b)
}

/// Parses raw `EVERYTHING_IPC_LISTW` response buffer safely with full bounds validation.
pub fn parse_everything_list_w(raw: &[u8], max_items: usize) -> (usize, Vec<SearchResultItem>) {
    if raw.len() < 28 {
        return (0, Vec::new());
    }
    let total_matched = read_u32_le(raw, 8) as usize;
    let num_items = read_u32_le(raw, 20) as usize;
    let cap = num_items.min(max_items).min(500);
    let mut results = Vec::with_capacity(cap);

    for i in 0..cap {
        let off = 28 + i * 12;
        if off + 12 > raw.len() {
            break;
        }
        let flags = read_u32_le(raw, off);
        let name_off = read_u32_le(raw, off + 4) as usize;
        let path_off = read_u32_le(raw, off + 8) as usize;
        let name = read_utf16_at(raw, name_off);
        let dir = read_utf16_at(raw, path_off);
        if name.is_empty() && dir.is_empty() {
            continue;
        }
        let is_folder = (flags & (EVERYTHING_IPC_FOLDER | EVERYTHING_IPC_DRIVE)) != 0;
        let full_path = if dir.is_empty() {
            name.clone()
        } else {
            Path::new(&dir).join(&name).to_string_lossy().into_owned()
        };
        results.push(SearchResultItem {
            name,
            dir_path: dir,
            full_path,
            is_folder,
            source: "Everything",
        });
    }
    (total_matched, results)
}

pub fn find_everything_window() -> HWND {
    for cls in [
        "EVERYTHING_TASKBAR_NOTIFICATION",
        "EVERYTHING_TASKBAR_NOTIFICATION_(1.5a)",
    ] {
        let w = to_wide_z(cls);
        let h = unsafe { FindWindowW(w.as_ptr(), null()) };
        if !h.is_null() {
            return h;
        }
    }
    null_mut()
}

thread_local! {
    static EV_REPLY_BUF: RefCell<Option<Vec<u8>>> = const { RefCell::new(None) };
}

unsafe extern "system" fn ev_reply_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_COPYDATA && lparam != 0 {
        let cds = unsafe { &*(lparam as *const COPYDATASTRUCT) };
        if cds.dwData == EVERYTHING_REPLY_TAG as usize && !cds.lpData.is_null() && cds.cbData > 0 {
            let slice = unsafe {
                core::slice::from_raw_parts(cds.lpData as *const u8, cds.cbData as usize)
            };
            EV_REPLY_BUF.with(|cell| {
                *cell.borrow_mut() = Some(slice.to_vec());
            });
            return 1;
        }
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

pub fn query_everything_ipc(
    query: &str,
    max_results: usize,
    timeout_ms: u32,
) -> Option<(usize, Vec<SearchResultItem>)> {
    let ev_hwnd = find_everything_window();
    if ev_hwnd.is_null() || query.trim().is_empty() {
        return None;
    }
    unsafe {
        let hinst = GetModuleHandleW(null());
        let cls = to_wide_z("DeskPilot.RustHost.EvReply");
        let wc = WNDCLASSEXW {
            cbSize: core::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(ev_reply_wnd_proc),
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

        let reply_hwnd = CreateWindowExW(
            0,
            cls.as_ptr(),
            cls.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            null_mut(),
            hinst,
            null(),
        );
        if reply_hwnd.is_null() {
            return None;
        }

        EV_REPLY_BUF.with(|c| *c.borrow_mut() = None);
        let payload = build_everything_query_w(
            reply_hwnd as usize,
            EVERYTHING_REPLY_TAG,
            query.trim(),
            0,
            0,
            max_results.clamp(10, 400) as u32,
        );
        let cds = COPYDATASTRUCT {
            dwData: EVERYTHING_IPC_COPYDATAQUERYW,
            cbData: payload.len() as u32,
            lpData: payload.as_ptr() as *mut _,
        };
        let mut res: usize = 0;
        let sent = SendMessageTimeoutW(
            ev_hwnd,
            WM_COPYDATA,
            reply_hwnd as WPARAM,
            &cds as *const COPYDATASTRUCT as LPARAM,
            SMTO_BLOCK | SMTO_ABORTIFHUNG,
            timeout_ms,
            &mut res,
        );

        let deadline = Instant::now() + Duration::from_millis(timeout_ms as u64);
        if sent != 0 {
            let mut msg: MSG = core::mem::zeroed();
            while Instant::now() < deadline {
                if EV_REPLY_BUF.with(|c| c.borrow().is_some()) {
                    break;
                }
                while PeekMessageW(&mut msg, reply_hwnd, 0, 0, PM_REMOVE) != 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        DestroyWindow(reply_hwnd);
    }

    EV_REPLY_BUF
        .with(|c| c.borrow_mut().take())
        .map(|raw| parse_everything_list_w(&raw, max_results))
}

// --- NativeScan.dll Local Fallback (OnceLock-cached, zero LoadLibraryW refcount leak) ---

type FnScanSearchLocal = unsafe extern "system" fn(
    *const u16,
    *const u16,
    *const u8,
    i32,
    i32,
    u32,
    *mut u8,
    i32,
    *mut i32,
) -> i32;

struct CachedNativeScan {
    _hmod: usize,
    func: FnScanSearchLocal,
}

static NATIVE_SCAN_CACHE: OnceLock<Option<CachedNativeScan>> = OnceLock::new();

fn candidate_scan_dll_paths() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            out.push(dir.join("DeskPilot.NativeScan.dll"));
            if let Some(root) = dir.parent().and_then(|p| p.parent()).and_then(|p| p.parent()) {
                out.push(root.join("native").join("bin").join("x64").join("DeskPilot.NativeScan.dll"));
            }
        }
    }
    out.push(PathBuf::from("DeskPilot.NativeScan.dll"));
    out
}

fn load_native_scan_fn() -> Option<FnScanSearchLocal> {
    NATIVE_SCAN_CACHE
        .get_or_init(|| {
            let mut hmod: HMODULE = null_mut();
            for path in candidate_scan_dll_paths() {
                let w = to_wide_z(&path.to_string_lossy());
                let m = unsafe { LoadLibraryW(w.as_ptr()) };
                if !m.is_null() {
                    hmod = m;
                    break;
                }
            }
            if hmod.is_null() {
                return None;
            }
            let sym = CStr::from_bytes_with_nul(b"dp_scan_search_local\0").ok()?;
            let p = unsafe { GetProcAddress(hmod, sym.as_ptr() as *const u8) }?;
            let func = unsafe {
                core::mem::transmute::<unsafe extern "system" fn() -> isize, FnScanSearchLocal>(p)
            };
            Some(CachedNativeScan {
                _hmod: hmod as usize,
                func,
            })
        })
        .as_ref()
        .map(|c| c.func)
}

/// Collects deduplicated existing local search roots including User Desktop/Documents/Downloads,
/// Common Desktop (`%PUBLIC%\Desktop`), User Start Menu (`%APPDATA%`), AND Common Start Menu (`%ProgramData%`).
pub fn collect_local_search_roots_from_env(
    userprofile: Option<&str>,
    public_dir: Option<&str>,
    appdata: Option<&str>,
    programdata: Option<&str>,
) -> Vec<String> {
    let mut roots: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut add_if_dir = |p: PathBuf| {
        if p.is_dir() {
            let s = p.to_string_lossy().into_owned();
            let key = s.to_ascii_lowercase();
            if seen.insert(key) {
                roots.push(s);
            }
        }
    };

    if let Some(prof) = userprofile.filter(|s| !s.trim().is_empty()) {
        for sub in ["Desktop", "Documents", "Downloads"] {
            add_if_dir(PathBuf::from(prof).join(sub));
        }
    }
    if let Some(pub_dir) = public_dir.filter(|s| !s.trim().is_empty()) {
        add_if_dir(PathBuf::from(pub_dir).join("Desktop"));
    }
    if let Some(ad) = appdata.filter(|s| !s.trim().is_empty()) {
        add_if_dir(PathBuf::from(ad).join(r"Microsoft\Windows\Start Menu\Programs"));
    }
    if let Some(pd) = programdata.filter(|s| !s.trim().is_empty()) {
        add_if_dir(PathBuf::from(pd).join(r"Microsoft\Windows\Start Menu\Programs"));
    }
    roots
}

fn collect_local_search_roots() -> Vec<String> {
    let mut roots: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut push_dir = |p: PathBuf| {
        if p.is_dir() {
            let s = p.to_string_lossy().into_owned();
            let key = s.trim().replace('/', "\\").to_lowercase();
            if !key.is_empty() && seen.insert(key) {
                roots.push(s);
            }
        }
    };

    let (user_desktop, public_desktop) = crate::watcher::resolve_desktop_dirs();
    if let Some(d) = user_desktop {
        push_dir(d);
    }
    if let Some(d) = public_desktop {
        push_dir(d);
    }
    if let Some(d) = crate::watcher::resolve_documents_dir() {
        push_dir(d);
    }
    if let Some(d) = crate::watcher::resolve_downloads_dir() {
        push_dir(d);
    }

    for env_root in collect_local_search_roots_from_env(
        std::env::var("USERPROFILE").ok().as_deref(),
        std::env::var("PUBLIC").ok().as_deref(),
        std::env::var("APPDATA").ok().as_deref(),
        std::env::var("ProgramData").ok().as_deref(),
    ) {
        push_dir(PathBuf::from(env_root));
    }
    roots
}

fn score_local_match(name: &str, full_path: &str, tokens: &[String]) -> i32 {
    if tokens.is_empty() {
        return 0;
    }
    let name_l = name.to_ascii_lowercase();
    let path_l = full_path.to_ascii_lowercase();
    let mut total = 0i32;
    for tok in tokens {
        if let Some(pos) = name_l.find(tok.as_str()) {
            total += if pos == 0 { 120 } else { 80 };
        } else if path_l.contains(tok.as_str()) {
            total += 35;
        } else {
            return 0;
        }
    }
    if let Some(stem) = Path::new(name).file_stem().and_then(|s| s.to_str()) {
        if stem.eq_ignore_ascii_case(&tokens[0]) {
            total += 60;
        }
    }
    total
}

fn walk_local_dir_bounded(
    dir: &Path,
    depth: usize,
    max_depth: usize,
    tokens: &[String],
    category: &str,
    seen: &mut HashSet<String>,
    out: &mut Vec<(i32, SearchResultItem)>,
    visited: &mut usize,
    deadline: Instant,
) {
    if *visited >= 2500 || Instant::now() >= deadline {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    let dir_str = dir.to_string_lossy().into_owned();
    let mut subdirs = Vec::new();
    for entry in rd.flatten() {
        if *visited >= 2500 || Instant::now() >= deadline {
            break;
        }
        *visited += 1;
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.is_empty() || name.starts_with('.') || name.eq_ignore_ascii_case("desktop.ini") {
            continue;
        }
        let full = path.to_string_lossy().into_owned();
        if !seen.insert(full.to_ascii_lowercase()) {
            continue;
        }
        let is_folder = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        let item = SearchResultItem {
            name: name.clone(),
            dir_path: dir_str.clone(),
            full_path: full.clone(),
            is_folder,
            source: "Local",
        };
        if item.matches_category(category) {
            let score = score_local_match(&name, &full, tokens);
            if score > 0 {
                let bonus = if item.matches_category("app") { 25 } else { 0 };
                out.push((score + bonus, item));
            }
        }
        if is_folder && depth < max_depth {
            subdirs.push(path);
        }
    }
    for sub in subdirs {
        if *visited >= 2500 || Instant::now() >= deadline {
            break;
        }
        walk_local_dir_bounded(&sub, depth + 1, max_depth, tokens, category, seen, out, visited, deadline);
    }
}

pub fn search_local_fallback_for_category(
    query: &str,
    category: &str,
    max_results: usize,
) -> Vec<SearchResultItem> {
    let q = query.trim();
    if q.is_empty() {
        return Vec::new();
    }
    let roots = collect_local_search_roots();
    if roots.is_empty() {
        return Vec::new();
    }
    let cap = max_results.clamp(1, 200);

    if let Some(func) = load_native_scan_fn() {
        let mut multi: Vec<u16> = Vec::new();
        for r in &roots {
            multi.extend(r.encode_utf16());
            multi.push(0);
        }
        multi.push(0);

        let q_w = to_wide_z(q);
        let cat_c: &[u8] = match category {
            "folder" | "folders" => b"folder\0",
            "app" | "apps" => b"app\0",
            "doc" | "docs" => b"doc\0",
            "media" => b"media\0",
            _ => b"all\0",
        };
        let fetch_cap = if category == "all" { cap } else { (cap * 3).min(200) };
        let mut out_buf = vec![0u8; 65536];
        let mut written: i32 = 0;
        let ok = unsafe {
            func(
                multi.as_ptr(),
                q_w.as_ptr(),
                cat_c.as_ptr(),
                3,
                fetch_cap.clamp(10, 200) as i32,
                350,
                out_buf.as_mut_ptr(),
                out_buf.len() as i32,
                &mut written,
            )
        };
        if ok != 0 && written > 0 {
            let text = String::from_utf8_lossy(&out_buf[..written as usize]);
            let mut items = Vec::new();
            for line in text.lines() {
                let cols: Vec<&str> = line.split('\t').collect();
                if cols.len() >= 4 {
                    let full = cols[3].to_string();
                    let p = Path::new(&full);
                    let name = p
                        .file_name()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_else(|| full.clone());
                    let dir = p
                        .parent()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    items.push(SearchResultItem {
                        name,
                        dir_path: dir,
                        full_path: full,
                        is_folder: cols[2] == "1",
                        source: "Local",
                    });
                }
            }
            return filter_and_truncate_results(items, category, cap);
        }
    }

    // Pure-Rust bounded fallback when NativeScan.dll is absent or unavailable
    let tokens: Vec<String> = q
        .split_whitespace()
        .map(|s| s.to_ascii_lowercase())
        .collect();
    let mut seen = HashSet::new();
    let mut scored: Vec<(i32, SearchResultItem)> = Vec::new();
    let mut visited = 0usize;
    let deadline = Instant::now() + Duration::from_millis(180);
    for r in &roots {
        walk_local_dir_bounded(
            Path::new(r),
            0,
            2,
            &tokens,
            category,
            &mut seen,
            &mut scored,
            &mut visited,
            deadline,
        );
        if visited >= 2500 || Instant::now() >= deadline {
            break;
        }
    }
    scored.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| a.1.name.len().cmp(&b.1.name.len()))
            .then_with(|| a.1.name.to_ascii_lowercase().cmp(&b.1.name.to_ascii_lowercase()))
    });
    let ordered: Vec<SearchResultItem> = scored.into_iter().map(|(_, item)| item).collect();
    filter_and_truncate_results(ordered, category, cap)
}

#[allow(dead_code)]
pub fn search_local_fallback(query: &str, max_results: usize) -> Vec<SearchResultItem> {
    search_local_fallback_for_category(query, "all", max_results)
}

/// Executes search (Everything IPC -> Local fallback) with category filtering applied BEFORE truncation.
pub fn execute_search_for_category(
    query: &str,
    category: &str,
    cfg: &QuickSearchConfig,
) -> (Vec<SearchResultItem>, bool) {
    let q = query.trim();
    if q.is_empty() {
        return (Vec::new(), false);
    }
    let cap = cfg.max_results.clamp(10, 200);
    if cfg.use_everything_ipc {
        let fetch_limit = if category == "all" {
            cap
        } else {
            (cap * 4).clamp(60, 400)
        };
        if let Some((_, items)) = query_everything_ipc(q, fetch_limit, 300) {
            return (filter_and_truncate_results(items, category, cap), true);
        }
    }
    if cfg.fallback_local_search {
        return (search_local_fallback_for_category(q, category, cap), false);
    }
    (Vec::new(), false)
}

#[allow(dead_code)]
pub fn execute_search(query: &str, cfg: &QuickSearchConfig) -> Vec<SearchResultItem> {
    execute_search_for_category(query, "all", cfg).0
}

fn copy_path_to_clipboard(text: &str) -> bool {
    if text.is_empty() {
        return false;
    }
    let wide = to_wide_z(text);
    let bytes = wide.len() * 2;
    unsafe {
        if OpenClipboard(null_mut()) == 0 {
            return false;
        }
        EmptyClipboard();
        let hmem = GlobalAlloc(GMEM_MOVEABLE, bytes);
        if hmem.is_null() {
            CloseClipboard();
            return false;
        }
        let ptr = GlobalLock(hmem) as *mut u16;
        let ok = if !ptr.is_null() {
            core::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
            GlobalUnlock(hmem);
            if SetClipboardData(CF_UNICODETEXT, hmem).is_null() {
                GlobalFree(hmem);
                false
            } else {
                true
            }
        } else {
            GlobalFree(hmem);
            false
        };
        CloseClipboard();
        ok
    }
}

// --- Async Background Search Worker (Zero UI-thread blocking, monotonic generation gate) ---

struct SearchJob {
    search_gen: u64,
    query: String,
    category: &'static str,
    cfg: QuickSearchConfig,
    icon_px: i32,
    hwnd_raw: usize,
}

struct AsyncSearchResult {
    search_gen: u64,
    items: Vec<SearchResultItem>,
    used_everything: bool,
    preloaded_icons: Vec<(String, Option<SpritePbgra>)>,
}

struct AsyncSearchWorker {
    gate: Arc<SearchGenerationGate>,
    job_slot: Arc<(Mutex<Option<SearchJob>>, Condvar)>,
    result_slot: Arc<Mutex<Option<AsyncSearchResult>>>,
    shutdown: Arc<AtomicBool>,
}

impl AsyncSearchWorker {
    fn spawn() -> Self {
        let gate = Arc::new(SearchGenerationGate::new());
        let job_slot: Arc<(Mutex<Option<SearchJob>>, Condvar)> =
            Arc::new((Mutex::new(None), Condvar::new()));
        let result_slot: Arc<Mutex<Option<AsyncSearchResult>>> = Arc::new(Mutex::new(None));
        let shutdown = Arc::new(AtomicBool::new(false));

        let w_gate = Arc::clone(&gate);
        let w_job = Arc::clone(&job_slot);
        let w_res = Arc::clone(&result_slot);
        let w_stop = Arc::clone(&shutdown);

        let _ = std::thread::Builder::new()
            .name("deskpilot-quicksearch".to_string())
            .spawn(move || {
                let (lock, cvar) = &*w_job;
                loop {
                    let job = {
                        let Ok(mut guard) = lock.lock() else {
                            break;
                        };
                        while guard.is_none() && !w_stop.load(Ordering::Acquire) {
                            let Ok(g) = cvar.wait(guard) else {
                                return;
                            };
                            guard = g;
                        }
                        if w_stop.load(Ordering::Acquire) {
                            break;
                        }
                        guard.take()
                    };
                    let Some(job) = job else {
                        continue;
                    };
                    if !w_gate.is_current(job.search_gen) {
                        continue;
                    }
                    let (items, used_everything) =
                        execute_search_for_category(&job.query, job.category, &job.cfg);
                    if !w_gate.is_current(job.search_gen) {
                        continue;
                    }
                    // Pre-extract real Windows Shell icons for top visible results off the UI thread.
                    let mut preloaded_icons = Vec::new();
                    for item in items.iter().take(16) {
                        if !w_gate.is_current(job.search_gen) {
                            break;
                        }
                        let sp = icons::extract_file_icon_sprite_sized(&item.full_path, job.icon_px);
                        preloaded_icons.push((item.full_path.to_ascii_lowercase(), sp));
                    }
                    if !w_gate.is_current(job.search_gen) {
                        continue;
                    }
                    if let Ok(mut out) = w_res.lock() {
                        *out = Some(AsyncSearchResult {
                            search_gen: job.search_gen,
                            items,
                            used_everything,
                            preloaded_icons,
                        });
                    }
                    if job.hwnd_raw != 0 {
                        unsafe {
                            PostMessageW(job.hwnd_raw as HWND, WM_APP_SEARCH_DONE, job.search_gen as WPARAM, 0);
                        }
                    }
                }
            });

        Self {
            gate,
            job_slot,
            result_slot,
            shutdown,
        }
    }

    fn cancel_inflight(&self) -> u64 {
        let search_gen = self.gate.next_gen();
        if let Ok(mut g) = self.job_slot.0.lock() {
            *g = None;
        }
        if let Ok(mut r) = self.result_slot.lock() {
            *r = None;
        }
        search_gen
    }

    fn submit(&self, query: String, category: &'static str, cfg: QuickSearchConfig, icon_px: i32, hwnd: HWND) -> u64 {
        let search_gen = self.gate.next_gen();
        let (lock, cvar) = &*self.job_slot;
        if let Ok(mut g) = lock.lock() {
            *g = Some(SearchJob {
                search_gen,
                query,
                category,
                cfg,
                icon_px,
                hwnd_raw: hwnd as usize,
            });
            cvar.notify_one();
        }
        search_gen
    }

    fn take_if_current(&self) -> Option<AsyncSearchResult> {
        let res = self.result_slot.lock().ok()?.take()?;
        if self.gate.is_current(res.search_gen) {
            Some(res)
        } else {
            None
        }
    }
}

impl Drop for AsyncSearchWorker {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        let _ = self.gate.next_gen();
        if let Ok(mut g) = self.job_slot.0.lock() {
            *g = None;
        }
        self.job_slot.1.notify_all();
    }
}

// --- Pure-Rust DComp Liquid Glass Spotlight Overlay ---

struct SearchOverlayState {
    hwnd: HWND,
    dcomp_host: *mut c_void,
    glass: Option<Arc<NativeGlassLib>>,
    cfg: QuickSearchConfig,
    skin_code: i32,
    dpi_x: f32,
    dpi_y: f32,
    query_edit: TextEditState,
    active_category: &'static str,
    raw_results: Vec<SearchResultItem>,
    filtered_indices: Vec<usize>,
    selected: usize,
    hover_idx: Option<usize>,
    mouse_tracking: bool,
    scroll_px: f32,
    caret_on: bool,
    searching: bool,
    ev_running_cached: bool,
    status_hint: String,
    backdrop_buf: Vec<u8>,
    live_backdrop: Option<LivePopupBackdrop>,
    live_backdrop_gen: u64,
    glass_cache_key: Option<(i32, i32, i32, i32, i32, u64)>,
    has_cached_plate: bool,
    entrance_anim: PopupEntranceAnim,
    entrance_timer_active: bool,
    smooth_boost_active: bool,
    surface_w: i32,
    surface_h: i32,
    icon_cache: HashMap<String, Option<SpritePbgra>>,
    worker: AsyncSearchWorker,
    cat_hit_rects: Vec<(&'static str, f32, f32, f32, f32)>,
}

impl SearchOverlayState {
    fn sx(&self) -> f32 {
        if self.dpi_x > 0.1 { self.dpi_x } else { 1.0 }
    }

    fn sy(&self) -> f32 {
        if self.dpi_y > 0.1 { self.dpi_y } else { 1.0 }
    }

    fn list_top_px(&self) -> f32 {
        LIST_TOP * self.sy()
    }

    fn footer_h_px(&self) -> f32 {
        FOOTER_H * self.sy()
    }

    fn row_h_px(&self) -> f32 {
        ROW_H * self.sy()
    }

    fn client_height_px(&self) -> f32 {
        let mut rc: RECT = unsafe { core::mem::zeroed() };
        if !self.hwnd.is_null() && unsafe { GetClientRect(self.hwnd, &mut rc) } != 0 {
            (rc.bottom - rc.top).max(1) as f32
        } else {
            CARD_H as f32 * self.sy()
        }
    }

    fn ime_caret_client_pos(&self) -> (i32, i32, i32) {
        let sx = self.sx();
        let sy = self.sy();
        let fw = {
            let mut rc: RECT = unsafe { core::mem::zeroed() };
            if !self.hwnd.is_null() && unsafe { GetClientRect(self.hwnd, &mut rc) } != 0 {
                (rc.right - rc.left).max(1) as f32
            } else {
                CARD_W as f32 * sx
            }
        };
        let input_l = 54.0 * sx;
        let input_r = fw - 24.0 * sx - 104.0 * sx - 10.0 * sx;
        let (display, _, _) = self.query_edit.display_text_with_composition();
        let caret_byte = self.query_edit.caret_byte_in_display();
        let tw = if caret_byte == 0 {
            0.0
        } else {
            measure_text_size(&display[..caret_byte], 15.0 * sy, true, 1200.0 * sx, false).0
        };
        let cx = (input_l + tw + 1.0 * sx).min(input_r - 2.0 * sx);
        (cx.round() as i32, (23.0 * sy).round() as i32, (22.0 * sy).round() as i32)
    }

    fn rebuild_filter(&mut self) {
        self.filtered_indices.clear();
        let cap = self.cfg.max_results.clamp(10, 200);
        for (i, item) in self.raw_results.iter().enumerate() {
            if item.matches_category(self.active_category) {
                self.filtered_indices.push(i);
                if self.filtered_indices.len() >= cap {
                    break;
                }
            }
        }
        if self.filtered_indices.is_empty() {
            self.selected = 0;
            self.hover_idx = None;
            self.scroll_px = 0.0;
        } else {
            self.selected = self.selected.min(self.filtered_indices.len() - 1);
            if let Some(h) = self.hover_idx {
                if h >= self.filtered_indices.len() {
                    self.hover_idx = None;
                }
            }
            self.ensure_selected_visible();
        }
    }

    fn dispatch_async_search(&mut self) {
        self.status_hint.clear();
        let q = self.query_edit.text.trim().to_string();
        if q.is_empty() {
            let _ = self.worker.cancel_inflight();
            self.searching = false;
            self.raw_results.clear();
            self.filtered_indices.clear();
            self.selected = 0;
            self.hover_idx = None;
            self.scroll_px = 0.0;
            return;
        }
        self.searching = true;
        let icon_px = (32.0 * self.sy()).round().clamp(32.0, 64.0) as i32;
        let _ = self.worker.submit(q, self.active_category, self.cfg.clone(), icon_px, self.hwnd);
    }

    fn apply_async_search_result(&mut self) -> bool {
        let Some(res) = self.worker.take_if_current() else {
            return false;
        };
        self.searching = false;
        self.ev_running_cached = res.used_everything || (self.cfg.use_everything_ipc && !find_everything_window().is_null());
        self.raw_results = res.items;
        if self.icon_cache.len() + res.preloaded_icons.len() > ICON_CACHE_CAP {
            self.icon_cache.clear();
        }
        for (key, sp) in res.preloaded_icons {
            self.icon_cache.insert(key, sp);
        }
        self.selected = 0;
        self.hover_idx = None;
        self.scroll_px = 0.0;
        self.rebuild_filter();
        true
    }

    fn ensure_selected_visible(&mut self) {
        let row_h = self.row_h_px();
        let list_h = (self.client_height_px() - self.list_top_px() - self.footer_h_px() - 8.0 * self.sy()).max(row_h);
        let item_top = self.selected as f32 * row_h;
        let item_bot = item_top + row_h;
        if item_top < self.scroll_px {
            self.scroll_px = item_top;
        } else if item_bot > self.scroll_px + list_h {
            self.scroll_px = item_bot - list_h;
        }
    }

    fn selected_item(&self) -> Option<&SearchResultItem> {
        let idx = *self.filtered_indices.get(self.selected)?;
        self.raw_results.get(idx)
    }

    fn ensure_icon_cached(&mut self, full_path: &str, icon_px: i32) {
        let key = full_path.to_ascii_lowercase();
        if self.icon_cache.contains_key(&key) {
            return;
        }
        if self.icon_cache.len() >= ICON_CACHE_CAP {
            self.icon_cache.clear();
        }
        let sp = icons::extract_file_icon_sprite_sized(full_path, icon_px);
        self.icon_cache.insert(key, sp);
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

    fn entrance_pivot(&self) -> (f32, f32) {
        let w = if self.surface_w > 0 {
            self.surface_w as f32
        } else {
            CARD_W as f32 * self.sx()
        };
        let h = if self.surface_h > 0 {
            self.surface_h as f32
        } else {
            CARD_H as f32 * self.sy()
        };
        (w * 0.5, h * 0.5)
    }

    fn start_entrance_anim(&mut self, surf_w: i32, surf_h: i32) {
        self.surface_w = surf_w.max(1);
        self.surface_h = surf_h.max(1);
        if self.hwnd.is_null() || self.dcomp_host.is_null() {
            return;
        }
        let (px, py) = self.entrance_pivot();
        self.entrance_anim = spotlight_entrance_anim();
        self.entrance_anim.begin(monotonic_ms());
        self.entrance_anim.apply_start_raw(self.dcomp_host, px, py);
        self.set_smooth_boost(true);
        unsafe {
            SetTimer(self.hwnd, TIMER_ENTRANCE_ID, ENTRANCE_TICK_MS, None);
        }
        self.entrance_timer_active = true;
    }

    fn step_entrance_anim(&mut self) {
        if !self.entrance_anim.is_active() {
            self.stop_entrance_anim();
            return;
        }
        let (px, py) = self.entrance_pivot();
        if !self
            .entrance_anim
            .step_host_raw(self.dcomp_host, monotonic_ms(), px, py)
        {
            self.stop_entrance_anim();
        }
    }

    fn stop_entrance_anim(&mut self) {
        if self.entrance_timer_active {
            self.entrance_timer_active = false;
            if !self.hwnd.is_null() {
                unsafe {
                    KillTimer(self.hwnd, TIMER_ENTRANCE_ID);
                }
            }
        }
        self.entrance_anim.cancel_raw(self.dcomp_host);
        self.set_smooth_boost(false);
    }

    fn clear_live_backdrop(&mut self) {
        self.live_backdrop = None;
        self.backdrop_buf.clear();
        self.backdrop_buf.shrink_to_fit();
        self.glass_cache_key = None;
        self.has_cached_plate = false;
    }

    fn present_glass(&mut self) {
        let Some(glass) = self.glass.as_ref().cloned() else {
            return;
        };
        if self.hwnd.is_null() || self.dcomp_host.is_null() {
            return;
        }
        let mut rc: RECT = unsafe { core::mem::zeroed() };
        if unsafe { GetClientRect(self.hwnd, &mut rc) } == 0 {
            return;
        }
        let cw = (rc.right - rc.left).max(1);
        let ch = (rc.bottom - rc.top).max(1);
        self.surface_w = cw;
        self.surface_h = ch;
        let mut wrc: RECT = unsafe { core::mem::zeroed() };
        let (win_l, win_t) = if unsafe { GetWindowRect(self.hwnd, &mut wrc) } != 0 {
            (wrc.left, wrc.top)
        } else {
            (0, 0)
        };
        let sx = self.sx();
        let sy = self.sy();
        let corner_r = 22.0 * sx.min(sy);
        // Cache rendered glass plate across 520ms caret blinks, hovers, typing, and scroll!
        let backdrop_sig = if self.live_backdrop.is_some() {
            self.live_backdrop_gen | (1u64 << 63)
        } else {
            glass.wallpaper_signature()
        };
        let cache_key = (win_l, win_t, cw, ch, self.skin_code, backdrop_sig);
        if self.glass_cache_key != Some(cache_key) {
            let skin = GlassSkin::from_code(self.skin_code);
            if let Some(mut plate) = render_popup_glass_plate_with_live(
                skin,
                win_l,
                win_t,
                cw as u32,
                ch as u32,
                corner_r,
                0,
                self.live_backdrop.as_ref(),
            ) {
                let veil_alpha = popup_readability_veil_alpha(
                    skin,
                    self.live_backdrop.as_ref().map(|b| b.luma),
                );
                apply_popup_readability_veil(&mut plate, veil_alpha);
                self.backdrop_buf = plate;
                self.has_cached_plate = true;
            } else {
                self.has_cached_plate = false;
            }
            self.glass_cache_key = Some(cache_key);
        }
        let has_plate = self.has_cached_plate
            && self.backdrop_buf.len() == (cw as usize) * (ch as usize) * 4;

        let fw = cw as f32;
        let fh = ch as f32;
        let list_top = self.list_top_px();
        let footer_h = self.footer_h_px();
        let row_h = self.row_h_px();
        let list_bot = fh - footer_h - 6.0 * sy;
        let list_h = (list_bot - list_top).max(row_h);
        let total_h = self.filtered_indices.len() as f32 * row_h;
        self.scroll_px = self.scroll_px.clamp(0.0, (total_h - list_h).max(0.0));

        // Lazily populate icons for currently visible scrolled rows (bounded cache).
        let icon_px = (32.0 * sy).round().clamp(32.0, 64.0) as i32;
        let mut missing_paths = Vec::new();
        for (vis_idx, &raw_idx) in self.filtered_indices.iter().enumerate() {
            let top = list_top + vis_idx as f32 * row_h - self.scroll_px;
            let bot = top + row_h - 4.0 * sy;
            if bot < list_top || top > list_bot {
                continue;
            }
            let p = &self.raw_results[raw_idx].full_path;
            if !self.icon_cache.contains_key(&p.to_ascii_lowercase()) {
                missing_paths.push(p.clone());
            }
        }
        for p in missing_paths {
            self.ensure_icon_cached(&p, icon_px);
        }

        let mut prims: Vec<OverlayPrimitive<'_>> = Vec::with_capacity(96);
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

        // Top Search Input Bar Pill
        let bar_t = 14.0 * sy;
        let bar_b = 54.0 * sy;
        prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
            left: 16.0 * sx,
            top: bar_t,
            right: fw - 16.0 * sx,
            bottom: bar_b,
            radius: 14.0 * sy,
            fill_argb: 0x26FF_FFFF,
            border_argb: 0x54FF_FFFF,
            border_width: 1.0 * sy,
        }));
        prims.push(OverlayPrimitive::Text(OverlayRichText {
            text: "🔍".to_string(),
            left: 26.0 * sx,
            top: bar_t,
            right: 52.0 * sx,
            bottom: bar_b,
            font_size: 15.5 * sy,
            bold: false,
            color_argb: 0xE2FF_FFFF,
            align: OverlayTextAlign::Center,
            valign_top: false,
            wrap: false,
            ellipsis: false,
        }));

        // Everything / Local Engine Badge
        let ev_running = self.ev_running_cached;
        let badge_w = 104.0 * sx;
        let badge_l = fw - 24.0 * sx - badge_w;
        prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
            left: badge_l,
            top: 22.0 * sy,
            right: badge_l + badge_w,
            bottom: 46.0 * sy,
            radius: 11.0 * sy,
            fill_argb: if ev_running { 0x9810_B981 } else { 0x8264_748B },
            border_argb: 0x42FF_FFFF,
            border_width: 1.0 * sy,
        }));
        prims.push(OverlayPrimitive::Text(OverlayRichText {
            text: if ev_running { "⚡ Everything" } else { "📂 本地检索" }.to_string(),
            left: badge_l,
            top: 22.0 * sy,
            right: badge_l + badge_w,
            bottom: 46.0 * sy,
            font_size: 11.0 * sy,
            bold: true,
            color_argb: 0xFFFF_FFFF,
            align: OverlayTextAlign::Center,
            valign_top: false,
            wrap: false,
            ellipsis: false,
        }));

        // Search input text + IME pre-edit underline + selection highlight + blinking caret
        let input_l = 54.0 * sx;
        let input_r = badge_l - 10.0 * sx;
        let input_font = 15.0 * sy;
        let (display_query, comp_start, comp_end) = self.query_edit.display_text_with_composition();
        if display_query.is_empty() {
            prims.push(OverlayPrimitive::Text(OverlayRichText {
                text: if ev_running {
                    "秒搜全盘文件、文件夹与应用 (Everything IPC)..."
                } else {
                    "输入文件名、文件夹或应用关键词检索..."
                }
                .to_string(),
                left: input_l,
                top: bar_t,
                right: input_r,
                bottom: bar_b,
                font_size: 14.5 * sy,
                bold: false,
                color_argb: 0x9CE2_E8F0,
                align: OverlayTextAlign::Leading,
                valign_top: false,
                wrap: false,
                ellipsis: true,
            }));
        } else {
            if self.query_edit.composition.is_empty() {
                if let Some((sel_s, sel_e)) = self.query_edit.selection_range() {
                    let x0 = if sel_s == 0 {
                        0.0
                    } else {
                        measure_text_size(&display_query[..sel_s], input_font, true, 1200.0 * sx, false).0
                    };
                    let x1 = measure_text_size(&display_query[..sel_e], input_font, true, 1200.0 * sx, false).0;
                    let sl = (input_l + x0).min(input_r);
                    let sr = (input_l + x1).min(input_r);
                    if sr > sl + 1.0 {
                        prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                            left: sl,
                            top: bar_t + 7.0 * sy,
                            right: sr,
                            bottom: bar_b - 7.0 * sy,
                            radius: 4.0 * sy,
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
                    measure_text_size(&display_query[..comp_start], input_font, true, 1200.0 * sx, false).0
                };
                let u1 = measure_text_size(&display_query[..comp_end], input_font, true, 1200.0 * sx, false).0;
                let ul = (input_l + u0).min(input_r);
                let ur = (input_l + u1).min(input_r);
                if ur > ul + 1.0 {
                    prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                        left: ul,
                        top: bar_t + 7.0 * sy,
                        right: ur,
                        bottom: bar_b - 7.0 * sy,
                        radius: 4.0 * sy,
                        fill_argb: 0x2E7D_D3FC,
                        border_argb: 0,
                        border_width: 0.0,
                    }));
                    prims.push(OverlayPrimitive::Line(OverlayLine {
                        x1: ul,
                        y1: bar_b - 7.5 * sy,
                        x2: ur,
                        y2: bar_b - 7.5 * sy,
                        color_argb: 0xFF7D_D3FC,
                        stroke_width: 1.8 * sy,
                    }));
                }
            }
            prims.push(OverlayPrimitive::Text(OverlayRichText {
                text: display_query.clone(),
                left: input_l,
                top: bar_t,
                right: input_r,
                bottom: bar_b,
                font_size: input_font,
                bold: true,
                color_argb: 0xFFFF_FFFF,
                align: OverlayTextAlign::Leading,
                valign_top: false,
                wrap: false,
                ellipsis: true,
            }));
        }
        if self.caret_on {
            let caret_byte = self.query_edit.caret_byte_in_display();
            let tw = if caret_byte == 0 {
                0.0
            } else {
                measure_text_size(&display_query[..caret_byte], input_font, true, 1200.0 * sx, false).0
            };
            let cx = (input_l + tw + 1.0 * sx).min(input_r - 2.0 * sx);
            prims.push(OverlayPrimitive::Line(OverlayLine {
                x1: cx,
                y1: 23.0 * sy,
                x2: cx,
                y2: 45.0 * sy,
                color_argb: 0xF0FF_FFFF,
                stroke_width: 1.6 * sx,
            }));
        }

        // Category Filter Pills
        self.cat_hit_rects.clear();
        let mut px = 18.0 * sx;
        for &(code, label) in CATEGORIES {
            let pw = 62.0 * sx;
            let active = self.active_category == code;
            let pt = 64.0 * sy;
            let pb = 90.0 * sy;
            self.cat_hit_rects.push((code, px, pt, px + pw, pb));
            prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left: px,
                top: pt,
                right: px + pw,
                bottom: pb,
                radius: 13.0 * sy,
                fill_argb: if active { 0x4238_BDF8 } else { 0x16FF_FFFF },
                border_argb: if active { 0xB87D_D3FC } else { 0x26FF_FFFF },
                border_width: 1.0 * sy,
            }));
            prims.push(OverlayPrimitive::Text(OverlayRichText {
                text: label.to_string(),
                left: px,
                top: pt,
                right: px + pw,
                bottom: pb,
                font_size: 12.0 * sy,
                bold: active,
                color_argb: if active { 0xFFFF_FFFF } else { 0xD8E2_E8F0 },
                align: OverlayTextAlign::Center,
                valign_top: false,
                wrap: false,
                ellipsis: false,
            }));
            px += pw + 8.0 * sx;
        }

        prims.push(OverlayPrimitive::Line(OverlayLine {
            x1: 18.0 * sx,
            y1: 98.0 * sy,
            x2: fw - 18.0 * sx,
            y2: 98.0 * sy,
            color_argb: 0x28FF_FFFF,
            stroke_width: 1.0 * sy,
        }));

        // Scrollable Results Area
        prims.push(OverlayPrimitive::PushClip {
            left: 12.0 * sx,
            top: list_top,
            right: fw - 12.0 * sx,
            bottom: list_bot,
        });

        if self.filtered_indices.is_empty() {
            let empty_msg = if self.query_edit.text.trim().is_empty() {
                "✦ 直接打字即刻秒搜文件与应用 · 支持拼音/路径片段与分类筛选"
            } else if self.searching {
                "正在后台高速检索匹配项..."
            } else {
                "未找到匹配项（可切换上方分类或调整关键词）"
            };
            prims.push(OverlayPrimitive::Text(OverlayRichText {
                text: empty_msg.to_string(),
                left: 24.0 * sx,
                top: list_top + 22.0 * sy,
                right: fw - 24.0 * sx,
                bottom: list_top + 62.0 * sy,
                font_size: 13.5 * sy,
                bold: false,
                color_argb: 0xB8E2_E8F0,
                align: OverlayTextAlign::Leading,
                valign_top: false,
                wrap: false,
                ellipsis: true,
            }));
        } else {
            let icon_draw_sz = 24.0 * sx.min(sy);
            for (vis_idx, &raw_idx) in self.filtered_indices.iter().enumerate() {
                let top = list_top + vis_idx as f32 * row_h - self.scroll_px;
                let bot = top + row_h - 4.0 * sy;
                if bot < list_top || top > list_bot {
                    continue;
                }
                let item = &self.raw_results[raw_idx];
                let is_sel = vis_idx == self.selected;
                let is_hov = self.hover_idx == Some(vis_idx);
                let fill_argb = if is_sel {
                    0x3A38_BDF8
                } else if is_hov {
                    0x24FF_FFFF
                } else {
                    0x100F_172A
                };
                let border_argb = if is_sel {
                    0x987D_D3FC
                } else if is_hov {
                    0x55BA_E6FD
                } else {
                    0x16FF_FFFF
                };
                prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                    left: 14.0 * sx,
                    top,
                    right: fw - 20.0 * sx,
                    bottom: bot,
                    radius: 10.0 * sy,
                    fill_argb,
                    border_argb,
                    border_width: 1.0 * sy,
                }));

                // Real Windows Shell icon (cached PBGRA sprite) with crisp glyph fallback
                let icon_key = item.full_path.to_ascii_lowercase();
                if let Some(Some(sp)) = self.icon_cache.get(&icon_key) {
                    let row_mid = (top + bot) * 0.5;
                    let il = 22.0 * sx;
                    let it = row_mid - icon_draw_sz * 0.5;
                    prims.push(OverlayPrimitive::Bitmap(OverlayBitmapLayer {
                        pbgra: &sp.pbgra,
                        src_w: sp.w as u32,
                        src_h: sp.h as u32,
                        src_rect: None,
                        dst_left: il,
                        dst_top: it,
                        dst_right: il + icon_draw_sz,
                        dst_bottom: it + icon_draw_sz,
                        opacity: 1.0,
                    }));
                } else {
                    let glyph = if item.is_folder { "📁" } else { "📄" };
                    prims.push(OverlayPrimitive::Text(OverlayRichText {
                        text: glyph.to_string(),
                        left: 22.0 * sx,
                        top,
                        right: 48.0 * sx,
                        bottom: bot,
                        font_size: 16.0 * sy,
                        bold: false,
                        color_argb: 0xFFFF_FFFF,
                        align: OverlayTextAlign::Center,
                        valign_top: false,
                        wrap: false,
                        ellipsis: false,
                    }));
                }

                let text_l = 52.0 * sx;
                prims.push(OverlayPrimitive::Text(OverlayRichText {
                    text: item.name.clone(),
                    left: text_l,
                    top: top + 3.0 * sy,
                    right: fw - 30.0 * sx,
                    bottom: top + 22.0 * sy,
                    font_size: 13.5 * sy,
                    bold: is_sel,
                    color_argb: 0xFFFF_FFFF,
                    align: OverlayTextAlign::Leading,
                    valign_top: false,
                    wrap: false,
                    ellipsis: true,
                }));
                prims.push(OverlayPrimitive::Text(OverlayRichText {
                    text: item.dir_path.clone(),
                    left: text_l,
                    top: top + 21.0 * sy,
                    right: fw - 30.0 * sx,
                    bottom: bot - 2.0 * sy,
                    font_size: 10.8 * sy,
                    bold: false,
                    color_argb: 0xB8CB_D5E1,
                    align: OverlayTextAlign::Leading,
                    valign_top: false,
                    wrap: false,
                    ellipsis: true,
                }));
            }
        }
        prims.push(OverlayPrimitive::PopClip);

        // Sleek 4px translucent scrollbar thumb
        if total_h > list_h + 1.0 {
            let ratio = (list_h / total_h).clamp(0.12, 1.0);
            let thumb_h = (list_h * ratio).max(26.0 * sy);
            let max_sc = (total_h - list_h).max(1.0);
            let thumb_t = list_top + (self.scroll_px / max_sc) * (list_h - thumb_h);
            prims.push(OverlayPrimitive::RoundedRect(OverlayRoundedRect {
                left: fw - 12.0 * sx,
                top: thumb_t,
                right: fw - 8.0 * sx,
                bottom: thumb_t + thumb_h,
                radius: 2.0 * sx,
                fill_argb: 0x66FF_FFFF,
                border_argb: 0,
                border_width: 0.0,
            }));
        }

        // Footer shortcuts bar
        let footer = if !self.status_hint.is_empty() {
            self.status_hint.clone()
        } else if self.searching {
            "正在后台检索…  ·  Enter 打开 · Esc 关闭".to_string()
        } else {
            format!(
                "Enter 打开 · Ctrl+Enter 打开目录 · Ctrl+C 复制路径 · ↑↓ 切换 · Esc 关闭  ({} 项)",
                self.filtered_indices.len()
            )
        };
        prims.push(OverlayPrimitive::Text(OverlayRichText {
            text: footer,
            left: 20.0 * sx,
            top: fh - footer_h,
            right: fw - 20.0 * sx,
            bottom: fh - 6.0 * sy,
            font_size: 11.0 * sy,
            bold: !self.status_hint.is_empty(),
            color_argb: if self.status_hint.is_empty() { 0xBCE2_E8F0 } else { 0xFF7D_D3FC },
            align: OverlayTextAlign::Leading,
            valign_top: false,
            wrap: false,
            ellipsis: true,
        }));

        let _ = glass.dcomp_present_primitives(self.dcomp_host, cw, ch, corner_r, &prims);
    }
}

thread_local! {
    static SEARCH_STATE: RefCell<Option<SearchOverlayState>> = const { RefCell::new(None) };
    static LAST_SEARCH_SYNC_SIG: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

fn hide_search(hwnd: HWND) {
    SEARCH_STATE.with(|cell| {
        if let Ok(mut guard) = cell.try_borrow_mut() {
            if let Some(st) = guard.as_mut() {
                let _ = st.worker.cancel_inflight();
                st.searching = false;
                st.hover_idx = None;
                st.mouse_tracking = false;
                st.query_edit.handle_ime_end_composition();
                st.stop_entrance_anim();
                st.clear_live_backdrop();
                if let Some(g) = st.glass.as_ref() {
                    g.dcomp_release_surface(st.dcomp_host);
                }
            }
        }
    });
    if !hwnd.is_null() {
        unsafe {
            KillTimer(hwnd, TIMER_ENTRANCE_ID);
            KillTimer(hwnd, TIMER_CARET_ID);
            ShowWindow(hwnd, SW_HIDE);
        }
    }
}

fn launch_selected_result(hwnd: HWND, reveal_in_folder: bool) {
    let path_opt = SEARCH_STATE.with(|cell| {
        let borrow = cell.try_borrow().ok()?;
        let st = borrow.as_ref()?;
        st.selected_item().map(|r| r.full_path.clone())
    });
    hide_search(hwnd);
    if let Some(full_path) = path_opt {
        if reveal_in_folder {
            let arg = format!("/select,\"{}\"", full_path);
            let _ = launcher::launch_detached("explorer.exe", Some(&arg), None);
        } else {
            let _ = launcher::launch_detached(&full_path, None, None);
        }
    }
}

fn apply_query_edit_action(hwnd: HWND, action: TextEditAction, ctrl: bool) {
    match action {
        TextEditAction::Cancel => hide_search(hwnd),
        TextEditAction::Submit => launch_selected_result(hwnd, ctrl),
        TextEditAction::TextChanged => {
            SEARCH_STATE.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(st) = guard.as_mut() {
                        st.caret_on = true;
                        st.dispatch_async_search();
                        st.present_glass();
                    }
                }
            });
        }
        TextEditAction::CaretOrSelectionChanged => {
            SEARCH_STATE.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(st) = guard.as_mut() {
                        st.caret_on = true;
                        st.present_glass();
                    }
                }
            });
        }
        TextEditAction::Copied | TextEditAction::Ignored => {}
    }
}

unsafe extern "system" fn search_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ACTIVATE => {
            if (wparam & 0xFFFF) == WA_INACTIVE {
                hide_search(hwnd);
            }
            0
        }
        WM_APP_SEARCH_DONE => {
            SEARCH_STATE.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(st) = guard.as_mut() {
                        if st.apply_async_search_result() {
                            st.present_glass();
                        }
                    }
                }
            });
            0
        }
        WM_TIMER => {
            if wparam == TIMER_ENTRANCE_ID {
                SEARCH_STATE.with(|cell| {
                    if let Ok(mut guard) = cell.try_borrow_mut() {
                        if let Some(st) = guard.as_mut() {
                            st.step_entrance_anim();
                        }
                    }
                });
            } else if wparam == TIMER_CARET_ID {
                SEARCH_STATE.with(|cell| {
                    if let Ok(mut guard) = cell.try_borrow_mut() {
                        if let Some(st) = guard.as_mut() {
                            st.caret_on = !st.caret_on;
                            st.present_glass();
                        }
                    }
                });
            }
            0
        }
        WM_IME_SETCONTEXT => {
            let cleaned = strip_ime_composition_window_flag(lparam);
            unsafe { DefWindowProcW(hwnd, msg, wparam, cleaned) }
        }
        WM_IME_STARTCOMPOSITION => {
            let pos = SEARCH_STATE.with(|cell| {
                cell.try_borrow()
                    .ok()
                    .and_then(|g| g.as_ref().map(|st| st.ime_caret_client_pos()))
                    .unwrap_or((54, 23, 22))
            });
            TextEditState::handle_ime_start_composition(hwnd, pos.0, pos.1, pos.2);
            0
        }
        WM_IME_COMPOSITION => {
            let outcome = SEARCH_STATE.with(|cell| {
                let Ok(mut guard) = cell.try_borrow_mut() else {
                    return None;
                };
                let st = guard.as_mut()?;
                let (cx, cy, lh) = st.ime_caret_client_pos();
                let res = st.query_edit.handle_ime_composition(hwnd, lparam, cx, cy, lh);
                if res.changed {
                    st.caret_on = true;
                    if res.committed.is_some() {
                        st.dispatch_async_search();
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
            SEARCH_STATE.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(st) = guard.as_mut() {
                        st.query_edit.handle_ime_end_composition();
                        st.present_glass();
                    }
                }
            });
            0
        }
        WM_CHAR => {
            let action = SEARCH_STATE.with(|cell| {
                cell.try_borrow_mut()
                    .ok()
                    .and_then(|mut g| g.as_mut().map(|st| st.query_edit.handle_char(wparam)))
                    .unwrap_or(TextEditAction::Ignored)
            });
            apply_query_edit_action(hwnd, action, is_ctrl_down());
            0
        }
        WM_KEYDOWN => {
            let vk = (wparam & 0xFFFF) as u16;
            let ctrl = is_ctrl_down();
            let shift = is_shift_down();

            if vk == VK_RETURN {
                launch_selected_result(hwnd, ctrl);
                return 0;
            }
            if vk == VK_UP || vk == VK_DOWN {
                SEARCH_STATE.with(|cell| {
                    if let Ok(mut guard) = cell.try_borrow_mut() {
                        if let Some(st) = guard.as_mut() {
                            if !st.query_edit.composition.is_empty() {
                                return;
                            }
                            let count = st.filtered_indices.len();
                            if count > 0 {
                                if vk == VK_UP {
                                    st.selected = st.selected.saturating_sub(1);
                                } else {
                                    st.selected = (st.selected + 1).min(count - 1);
                                }
                                st.ensure_selected_visible();
                                st.present_glass();
                            }
                        }
                    }
                });
                return 0;
            }
            if ctrl && vk == 0x43 {
                // Ctrl+C: if user selected text in the query box, copy selection; otherwise copy selected result's full path!
                let handled_path = SEARCH_STATE.with(|cell| {
                    let Ok(mut guard) = cell.try_borrow_mut() else {
                        return false;
                    };
                    let Some(st) = guard.as_mut() else {
                        return false;
                    };
                    if st.query_edit.has_selection() {
                        return false;
                    }
                    if let Some(p) = st.selected_item().map(|i| i.full_path.clone()) {
                        if copy_path_to_clipboard(&p) {
                            st.status_hint = format!("✓ 已复制路径：{}", p);
                            st.present_glass();
                        }
                        return true;
                    }
                    false
                });
                if handled_path {
                    return 0;
                }
            }

            let action = SEARCH_STATE.with(|cell| {
                cell.try_borrow_mut()
                    .ok()
                    .and_then(|mut g| {
                        g.as_mut().map(|st| {
                            st.query_edit.handle_keydown(
                                vk as u32,
                                ctrl,
                                shift,
                                read_system_clipboard_text,
                                |s| {
                                    let _ = copy_path_to_clipboard(s);
                                },
                            )
                        })
                    })
                    .unwrap_or(TextEditAction::Ignored)
            });
            apply_query_edit_action(hwnd, action, ctrl);
            0
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam >> 16) as i16) as f32;
            SEARCH_STATE.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(st) = guard.as_mut() {
                        let step = -(delta / 120.0) * st.row_h_px() * 2.0;
                        let next = (st.scroll_px + step).max(0.0);
                        if (next - st.scroll_px).abs() > 0.25 {
                            st.scroll_px = next;
                            st.present_glass();
                        }
                    }
                }
            });
            0
        }
        WM_MOUSEMOVE => {
            let y = ((lparam >> 16) & 0xFFFF) as i16 as f32;
            SEARCH_STATE.with(|cell| {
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
                        let list_top = st.list_top_px();
                        let list_bot = st.client_height_px() - st.footer_h_px();
                        let new_hover = if y >= list_top && y < list_bot {
                            let idx = ((y - list_top + st.scroll_px) / st.row_h_px()).floor() as usize;
                            if idx < st.filtered_indices.len() {
                                Some(idx)
                            } else {
                                None
                            }
                        } else {
                            None
                        };
                        if new_hover != st.hover_idx {
                            st.hover_idx = new_hover;
                            st.present_glass();
                        }
                    }
                }
            });
            0
        }
        WM_MOUSELEAVE => {
            SEARCH_STATE.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(st) = guard.as_mut() {
                        st.mouse_tracking = false;
                        if st.hover_idx.is_some() {
                            st.hover_idx = None;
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
            let mut should_launch = false;
            SEARCH_STATE.with(|cell| {
                let Ok(mut guard) = cell.try_borrow_mut() else {
                    return;
                };
                if let Some(st) = guard.as_mut() {
                    for &(cat, l, t, r, b) in &st.cat_hit_rects {
                        if x >= l && x <= r && y >= t && y <= b {
                            if st.active_category != cat {
                                st.active_category = cat;
                                st.selected = 0;
                                st.hover_idx = None;
                                st.scroll_px = 0.0;
                                st.rebuild_filter();
                                if !st.query_edit.text.trim().is_empty() {
                                    st.dispatch_async_search();
                                }
                                st.present_glass();
                            }
                            return;
                        }
                    }
                    let list_top = st.list_top_px();
                    let list_bot = st.client_height_px() - st.footer_h_px();
                    if y >= list_top && y < list_bot {
                        let idx = ((y - list_top + st.scroll_px) / st.row_h_px()).floor() as usize;
                        if idx < st.filtered_indices.len() {
                            st.selected = idx;
                            should_launch = true;
                        }
                    }
                }
            });
            if should_launch {
                launch_selected_result(hwnd, is_ctrl_down());
            }
            0
        }
        WM_RBUTTONUP => {
            hide_search(hwnd);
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

pub struct QuickSearchManager;

impl QuickSearchManager {
    pub fn sync(cfg: &QuickSearchConfig, glass: Option<&Arc<NativeGlassLib>>) {
        if !cfg.enabled {
            Self::destroy();
            return;
        }
        let sync_sig = crate::config::hash_debug_sig(cfg);
        let already_synced = LAST_SEARCH_SYNC_SIG.with(|s| s.get() == sync_sig)
            && SEARCH_STATE.with(|cell| cell.try_borrow().ok().is_some_and(|g| g.is_some()));
        if already_synced {
            return;
        }
        let fresh_skin = resolve_quick_search_skin_code();
        let updated_in_place = SEARCH_STATE.with(|cell| {
            let Ok(mut guard) = cell.try_borrow_mut() else {
                return false;
            };
            let Some(st) = guard.as_mut() else {
                return false;
            };
            if st.hwnd.is_null() {
                return false;
            }
            st.cfg = cfg.clone();
            st.glass = glass.cloned();
            let skin_changed = st.skin_code != fresh_skin;
            st.skin_code = fresh_skin;
            if skin_changed {
                st.glass_cache_key = None;
                st.has_cached_plate = false;
                if unsafe { IsWindowVisible(st.hwnd) } != 0 {
                    st.present_glass();
                }
            }
            true
        });
        if updated_in_place {
            LAST_SEARCH_SYNC_SIG.with(|s| s.set(sync_sig));
            return;
        }
        Self::destroy();
        unsafe {
            let hinst = GetModuleHandleW(null());
            let cls = to_wide_z("DeskPilot.RustHost.QuickSearch");
            let wc = WNDCLASSEXW {
                cbSize: core::mem::size_of::<WNDCLASSEXW>() as u32,
                style: 0,
                lpfnWndProc: Some(search_wnd_proc),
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
                100,
                100,
                CARD_W,
                CARD_H,
                null_mut(),
                null_mut(),
                hinst,
                null(),
            );
            if hwnd.is_null() {
                return;
            }
            enable_ime_for_window(hwnd);
            let dcomp_host = glass.map(|g| g.create_dcomp_host(hwnd)).unwrap_or(null_mut());
            let skin_code = resolve_quick_search_skin_code();
            let ev_running = cfg.use_everything_ipc && !find_everything_window().is_null();

            SEARCH_STATE.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    *guard = Some(SearchOverlayState {
                        hwnd,
                        dcomp_host,
                        glass: glass.cloned(),
                        cfg: cfg.clone(),
                        skin_code,
                        dpi_x: 1.0,
                        dpi_y: 1.0,
                        query_edit: TextEditState::new().with_max_chars(120),
                        active_category: "all",
                        raw_results: Vec::new(),
                        filtered_indices: Vec::new(),
                        selected: 0,
                        hover_idx: None,
                        mouse_tracking: false,
                        scroll_px: 0.0,
                        caret_on: true,
                        searching: false,
                        ev_running_cached: ev_running,
                        status_hint: String::new(),
                        backdrop_buf: Vec::new(),
                        live_backdrop: None,
                        live_backdrop_gen: 0,
                        glass_cache_key: None,
                        has_cached_plate: false,
                        entrance_anim: spotlight_entrance_anim(),
                        entrance_timer_active: false,
                        smooth_boost_active: false,
                        surface_w: CARD_W,
                        surface_h: CARD_H,
                        icon_cache: HashMap::with_capacity(32),
                        worker: AsyncSearchWorker::spawn(),
                        cat_hit_rects: Vec::with_capacity(6),
                    });
                }
            });
            LAST_SEARCH_SYNC_SIG.with(|s| s.set(sync_sig));
        }
    }

    pub fn toggle_overlay(metrics: &DesktopGridMetrics) {
        let hwnd = SEARCH_STATE.with(|cell| {
            cell.try_borrow()
                .ok()
                .and_then(|g| g.as_ref().map(|st| st.hwnd))
                .unwrap_or(null_mut())
        });
        if hwnd.is_null() {
            return;
        }
        if unsafe { IsWindowVisible(hwnd) } != 0 {
            hide_search(hwnd);
            return;
        }
        let dpi_x = if metrics.dpi_scale_x > 0.1 { metrics.dpi_scale_x } else { 1.0 };
        let dpi_y = if metrics.dpi_scale_y > 0.1 { metrics.dpi_scale_y } else { 1.0 };
        let card_w = ((CARD_W as f32) * dpi_x).round().clamp(420.0, (metrics.work_w - 16).max(420) as f32) as i32;
        let card_h = ((CARD_H as f32) * dpi_y).round().clamp(340.0, (metrics.work_h - 16).max(340) as f32) as i32;
        let x = metrics.work_left + (metrics.work_w - card_w) / 2;
        let y = metrics.work_top + (metrics.work_h / 6).max((44.0 * dpi_y).round() as i32);
        let fresh_skin = resolve_quick_search_skin_code();

        // Capture live foreground pixels BEFORE moving/showing the Spotlight popup so it never captures itself.
        let live_bg = capture_popup_backdrop(
            x - LIVE_REFRACT_PAD,
            y - LIVE_REFRACT_PAD,
            (card_w + LIVE_REFRACT_PAD * 2) as u32,
            (card_h + LIVE_REFRACT_PAD * 2) as u32,
        );

        // Position & size BEFORE rendering glass so first frame background refraction is 1:1 aligned.
        unsafe {
            SetWindowPos(hwnd, HWND_TOPMOST, x, y, card_w, card_h, SWP_NOACTIVATE);
        }
        SEARCH_STATE.with(|cell| {
            if let Ok(mut guard) = cell.try_borrow_mut() {
                if let Some(st) = guard.as_mut() {
                    st.stop_entrance_anim();
                    let _ = st.worker.cancel_inflight();
                    st.dpi_x = dpi_x;
                    st.dpi_y = dpi_y;
                    st.skin_code = fresh_skin;
                    st.live_backdrop = live_bg;
                    st.live_backdrop_gen = st.live_backdrop_gen.wrapping_add(1);
                    st.glass_cache_key = None;
                    st.has_cached_plate = false;
                    st.ev_running_cached = st.cfg.use_everything_ipc && !find_everything_window().is_null();
                    st.query_edit.clear();
                    st.active_category = "all";
                    st.raw_results.clear();
                    st.filtered_indices.clear();
                    st.selected = 0;
                    st.hover_idx = None;
                    st.mouse_tracking = false;
                    st.scroll_px = 0.0;
                    st.caret_on = true;
                    st.searching = false;
                    st.status_hint.clear();
                    st.present_glass();
                    st.start_entrance_anim(card_w, card_h);
                }
            }
        });
        unsafe {
            ShowWindow(hwnd, SW_SHOW);
            SetForegroundWindow(hwnd);
            SetTimer(hwnd, TIMER_CARET_ID, 520, None);
        }
        enable_ime_for_window(hwnd);
    }

    pub fn destroy() {
        LAST_SEARCH_SYNC_SIG.with(|s| s.set(0));
        let old = SEARCH_STATE.with(|cell| {
            cell.try_borrow_mut().ok().and_then(|mut g| g.take())
        });
        if let Some(mut st) = old {
            st.stop_entrance_anim();
            st.clear_live_backdrop();
            if !st.dcomp_host.is_null() {
                if let Some(g) = st.glass.as_ref() {
                    g.destroy_dcomp_host(st.dcomp_host);
                }
            }
            unsafe {
                if !st.hwnd.is_null() {
                    KillTimer(st.hwnd, TIMER_ENTRANCE_ID);
                    KillTimer(st.hwnd, TIMER_CARET_ID);
                    DestroyWindow(st.hwnd);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_item(name: &str, is_folder: bool) -> SearchResultItem {
        SearchResultItem {
            name: name.to_string(),
            dir_path: r"D:\Test".to_string(),
            full_path: format!(r"D:\Test\{}", name),
            is_folder,
            source: "Everything",
        }
    }

    #[test]
    fn category_filter_runs_before_truncating_to_max_results() {
        // Construct 60 items where the first 50 are docs/folders and only items 51..55 are apps.
        // A naive truncate-then-filter with max_results=3 would yield 0 apps!
        let mut raw = Vec::new();
        for i in 0..25 {
            raw.push(mk_item(&format!("Folder_{}", i), true));
            raw.push(mk_item(&format!("Report_{}.pdf", i), false));
        }
        raw.push(mk_item("WeChat.lnk", false));
        raw.push(mk_item("Code.exe", false));
        raw.push(mk_item("Setup.msi", false));
        raw.push(mk_item("Extra.exe", false));

        let apps = filter_and_truncate_results(raw.clone(), "app", 3);
        assert_eq!(apps.len(), 3);
        assert_eq!(apps[0].name, "WeChat.lnk");
        assert_eq!(apps[1].name, "Code.exe");
        assert_eq!(apps[2].name, "Setup.msi");

        let folders = filter_and_truncate_results(raw.clone(), "folder", 5);
        assert_eq!(folders.len(), 5);
        assert!(folders.iter().all(|i| i.is_folder));

        let files = filter_and_truncate_results(raw.clone(), "files", 4);
        assert_eq!(files.len(), 4);
        assert!(files.iter().all(|i| !i.is_folder));

        let all = filter_and_truncate_results(raw, "all", 10);
        assert_eq!(all.len(), 10);
    }

    #[test]
    fn async_search_generation_discards_stale_results() {
        let gate = SearchGenerationGate::new();
        assert_eq!(gate.current(), 0);
        assert!(!gate.is_current(0));

        let g1 = gate.next_gen();
        assert_eq!(g1, 1);
        assert!(gate.is_current(g1));

        // User types another character before g1 finishes -> g2 supersedes g1
        let g2 = gate.next_gen();
        assert_eq!(g2, 2);
        assert!(!gate.is_current(g1), "stale generation 1 must be discarded");
        assert!(gate.is_current(g2));

        // User clears/cancels -> g3 supersedes g2
        let g3 = gate.next_gen();
        assert_eq!(g3, 3);
        assert!(!gate.is_current(g1));
        assert!(!gate.is_current(g2));
        assert!(gate.is_current(g3));
    }

    #[test]
    fn local_search_roots_include_user_and_common_start_menu() {
        let base = std::env::temp_dir().join(format!("deskpilot_qs_roots_{}", std::process::id()));
        let user_appdata = base.join("UserAppData");
        let prog_data = base.join("ProgramData");
        let user_sm = user_appdata.join(r"Microsoft\Windows\Start Menu\Programs");
        let common_sm = prog_data.join(r"Microsoft\Windows\Start Menu\Programs");
        let _ = fs::create_dir_all(&user_sm);
        let _ = fs::create_dir_all(&common_sm);

        let roots = collect_local_search_roots_from_env(
            None,
            None,
            Some(&user_appdata.to_string_lossy()),
            Some(&prog_data.to_string_lossy()),
        );
        assert!(
            roots.iter().any(|r| r.eq_ignore_ascii_case(&user_sm.to_string_lossy())),
            "must include User Start Menu Programs"
        );
        assert!(
            roots.iter().any(|r| r.eq_ignore_ascii_case(&common_sm.to_string_lossy())),
            "must include Common Start Menu Programs (ProgramData)"
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn spotlight_entrance_anim_descends_from_above_and_veil_guards_bright_luma() {
        let mut anim = spotlight_entrance_anim();
        anim.begin(500);
        let (s0, y0, o0, r0) = anim.sample(500);
        assert!(r0);
        assert!((s0 - 0.96).abs() < 1e-6);
        assert!((y0 - (-8.0)).abs() < 1e-6);
        assert!(o0.abs() < 1e-6);

        let (sm, ym, om, rm) = anim.sample(570);
        assert!(rm);
        assert!(sm > 0.96 && sm < 1.0);
        assert!(ym > -8.0 && ym < 0.0);
        assert!(om > 0.8 && om < 1.0);

        let (sf, yf, of, rf) = anim.sample(640);
        assert!(!rf);
        assert_eq!((sf, yf, of), (1.0, 0.0, 1.0));

        let dark_v = popup_readability_veil_alpha(GlassSkin::Liquid, Some(30));
        let bright_v = popup_readability_veil_alpha(GlassSkin::Liquid, Some(245));
        assert!(bright_v > dark_v + 0.25);
        let mut px = [245u8, 245, 245, 255];
        apply_popup_readability_veil(&mut px, bright_v);
        assert_eq!(px[3], 255);
        assert!(px[0] < 160 && px[1] < 160 && px[2] < 160);
    }
}
