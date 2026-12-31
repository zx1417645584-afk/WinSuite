//! Pure-Rust Flagship Liquid Glass Clipboard History Engine & Overlay (`Alt+V`):
//! - ClipboardX Sovereignty Guard: yields listener & Alt+V hotkey whenever ClipboardX is running
//! - Zero-polling `AddClipboardFormatListener` / `WM_CLIPBOARDUPDATE`
//! - Captures Text (`CF_UNICODETEXT`), File-Drop lists (`CF_HDROP`), and Bitmap Images (`CF_DIB` with D2D thumbnails)
//! - 1:1 Sensitive credential filter (PEM private keys, API tokens, Bearer, JWT, password=...)
//! - Windows DPAPI (`CryptProtectData` / `CryptUnprotectData`, CurrentUser) persistence — ZERO plaintext on disk!
//! - Full DComp Liquid Glass overlay with live search bar, category filter pills (`全部/文本/图片/文件/置顶`),
//!   Pin / Delete / Clear-Unpinned buttons, mouse-wheel scrolling, and instant `Ctrl+V` paste-back.

use std::cell::RefCell;
use std::ffi::c_void;
use std::fs;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use deskpilot_glass::{
    OverlayBitmapLayer, OverlayLine, OverlayPrimitive, OverlayRichText, OverlayRoundedRect,
    OverlayTextAlign, measure_text_size,
};
use windows_sys::Win32::Foundation::{GlobalFree, HWND, LPARAM, LRESULT, LocalFree, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::ValidateRect;
use windows_sys::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};
use windows_sys::Win32::System::DataExchange::{
    AddClipboardFormatListener, CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard,
    RemoveClipboardFormatListener, SetClipboardData,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput, TME_LEAVE,
    TRACKMOUSEEVENT, TrackMouseEvent, VK_CONTROL, VK_DOWN, VK_UP,
};
use windows_sys::Win32::UI::Shell::{DragQueryFileW, HDROP};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetForegroundWindow,
    GetWindowRect, HWND_TOPMOST, IsWindow, IsWindowVisible, KillTimer, RegisterClassExW, SW_HIDE,
    SW_SHOW, SWP_NOACTIVATE, SetForegroundWindow, SetTimer, SetWindowPos, ShowWindow, WM_ACTIVATE,
    WM_CHAR, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT,
    WM_RBUTTONUP, WM_TIMER, WNDCLASSEXW, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};

use crate::config::{ClipboardHistoryConfig, DesktopGridMetrics, default_config_path, load_host_config};
use crate::desktop::{self, to_wide_z};
use crate::glass::{
    GlassSkin, LivePopupBackdrop, NativeGlassLib, PopupEntranceAnim, begin_smooth_interaction,
    capture_popup_backdrop, encode_zone_skin_code, end_smooth_interaction,
    render_popup_glass_plate_with_live,
};
use crate::ime_edit::{
    TextEditAction, TextEditState, WM_IME_COMPOSITION, WM_IME_ENDCOMPOSITION, WM_IME_SETCONTEXT,
    WM_IME_STARTCOMPOSITION, enable_ime_for_window, is_ctrl_down, is_shift_down,
    strip_ime_composition_window_flag,
};

const CF_DIB: u32 = 8;
const CF_UNICODETEXT: u32 = 13;
const CF_HDROP: u32 = 15;
const CF_DIBV5: u32 = 17;
const BI_RGB: u32 = 0;
const BI_BITFIELDS: u32 = 3;
const WM_MOUSELEAVE: u32 = 0x02A3;
const VK_V: u16 = 0x56;
const WA_INACTIVE: usize = 0;
const TIMER_CLIP_ENTRANCE_ID: usize = 0x6101;
const ENTRANCE_TICK_MS: u32 = 8;
const LIVE_REFRACT_PAD: i32 = 22;

fn monotonic_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

const DPAPI_ENTROPY: &[u8] = b"DeskPilot.ClipboardHistory.v1";
const DEFAULT_MAX_IMAGE_MEMORY_MB: usize = 16;

const WIN_W: i32 = 468;
const WIN_H: i32 = 548;
const LIST_TOP: f32 = 136.0;
const FOOTER_H: f32 = 30.0;
const ROW_H: f32 = 58.0;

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

fn extract_json_usize_field(block: &str, key: &str) -> Option<usize> {
    let needle = format!("\"{}\"", key);
    let pos = block.find(&needle)?;
    let rest = block[pos + needle.len()..].trim_start();
    let rest = rest.strip_prefix(':')?.trim_start();
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse::<usize>().ok()
}

/// Resolves configured `(skin_code, max_image_memory_bytes)` from `config.json`, honoring
/// `ClipboardHistory.MaterialStyle` -> `ZoneFrameStyle` -> `Widgets.MaterialStyle` -> `"liquid"`.
fn resolve_clipboard_prefs() -> (i32, usize) {
    let mut style: Option<String> = None;
    let mut max_img_mb = DEFAULT_MAX_IMAGE_MEMORY_MB;
    if let Some(path) = default_config_path() {
        if let Ok(json) = fs::read_to_string(&path) {
            if let Some(cb) = extract_json_section(&json, "ClipboardHistory") {
                if let Some(s) = extract_json_str_field(cb, "MaterialStyle")
                    .or_else(|| extract_json_str_field(cb, "Skin"))
                {
                    if !s.trim().is_empty() {
                        style = Some(s);
                    }
                }
                if let Some(mb) = extract_json_usize_field(cb, "MaxImageMemoryMb") {
                    max_img_mb = mb.clamp(2, 64);
                }
            }
        }
    }
    let resolved_style = style.unwrap_or_else(|| {
        let host = load_host_config(None);
        if !host.zone_frame_style.trim().is_empty() {
            host.zone_frame_style
        } else if !host.widgets.material_style.trim().is_empty() {
            host.widgets.material_style
        } else {
            "liquid".to_string()
        }
    });
    (
        encode_zone_skin_code(&resolved_style),
        max_img_mb * 1024 * 1024,
    )
}

const FILTERS: &[(&str, &str)] = &[
    ("all", "全部"),
    ("text", "文本"),
    ("image", "图片"),
    ("files", "文件"),
    ("pinned", "置顶"),
];

mod render;
mod store;
mod win32_io;

#[allow(unused_imports)]
pub use store::*;
#[allow(unused_imports)]
pub use win32_io::{build_cf_hdrop_bytes, decode_dib_to_thumb, read_system_clipboard_text, write_system_clipboard_files, write_system_clipboard_text};
use win32_io::{read_system_clipboard_dib, read_system_clipboard_files, send_ctrl_v, write_system_clipboard_dib};

struct ClipboardOverlayState {
    hwnd: HWND,
    dcomp_host: *mut c_void,
    glass: Option<Arc<NativeGlassLib>>,
    store: ClipboardStore,
    paste_back: bool,
    skin_code: i32,
    dpi_x: f32,
    dpi_y: f32,
    search_edit: TextEditState,
    active_filter: &'static str,
    visible_indices: Vec<usize>,
    selected: usize,
    hover_idx: Option<usize>,
    mouse_tracking: bool,
    scroll_px: f32,
    prev_foreground: HWND,
    suppress_next_capture: bool,
    listener_attached_hwnd: HWND,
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
    filter_rects: Vec<(&'static str, f32, f32, f32, f32)>,
    clear_rect: (f32, f32, f32, f32),
    close_rect: (f32, f32, f32, f32),
    row_action_rects: Vec<(usize, f32, f32, f32, f32, bool)>, // (store_idx, l, t, r, b, is_pin)
}

impl ClipboardOverlayState {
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
            WIN_H as f32 * self.sy()
        }
    }

    fn ime_caret_client_pos(&self) -> (i32, i32, i32) {
        let sx = self.sx();
        let sy = self.sy();
        let input_l = 48.0 * sx;
        let fw = {
            let mut rc: RECT = unsafe { core::mem::zeroed() };
            if !self.hwnd.is_null() && unsafe { GetClientRect(self.hwnd, &mut rc) } != 0 {
                (rc.right - rc.left).max(1) as f32
            } else {
                WIN_W as f32 * sx
            }
        };
        let input_r = fw - 26.0 * sx;
        let (display, _, _) = self.search_edit.display_text_with_composition();
        let caret_byte = self.search_edit.caret_byte_in_display();
        let tw = if caret_byte == 0 {
            0.0
        } else {
            measure_text_size(&display[..caret_byte], 13.0 * sy, true, 1200.0 * sx, false).0
        };
        let cx = (input_l + tw + 1.0 * sx).min(input_r);
        (cx.round() as i32, (56.0 * sy).round() as i32, (22.0 * sy).round() as i32)
    }

    fn rebuild_visible(&mut self) {
        let q = self.search_edit.text.trim().to_ascii_lowercase();
        let mut pinned_ids = Vec::new();
        let mut normal_ids = Vec::new();
        for (i, e) in self.store.entries.iter().enumerate() {
            let kind_ok = match self.active_filter {
                "text" => e.kind == ClipboardKind::Text,
                "image" => e.kind == ClipboardKind::Image,
                "files" => e.kind == ClipboardKind::Files,
                "pinned" => e.pinned,
                _ => true,
            };
            if !kind_ok {
                continue;
            }
            if !q.is_empty()
                && !e.preview.to_ascii_lowercase().contains(&q)
                && !e.text.to_ascii_lowercase().contains(&q)
            {
                continue;
            }
            if e.pinned {
                pinned_ids.push(i);
            } else {
                normal_ids.push(i);
            }
        }
        pinned_ids.extend(normal_ids);
        self.visible_indices = pinned_ids;
        if self.visible_indices.is_empty() {
            self.selected = 0;
            self.hover_idx = None;
            self.scroll_px = 0.0;
        } else {
            self.selected = self.selected.min(self.visible_indices.len() - 1);
            if let Some(h) = self.hover_idx {
                if h >= self.visible_indices.len() {
                    self.hover_idx = None;
                }
            }
            self.ensure_selected_visible();
        }
    }

    fn ensure_selected_visible(&mut self) {
        let row_h = self.row_h_px();
        let list_h = (self.client_height_px() - self.list_top_px() - self.footer_h_px() - 8.0 * self.sy()).max(row_h);
        let top = self.selected as f32 * row_h;
        let bot = top + row_h;
        if top < self.scroll_px {
            self.scroll_px = top;
        } else if bot > self.scroll_px + list_h {
            self.scroll_px = bot - list_h;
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

    fn entrance_pivot(&self) -> (f32, f32) {
        let w = if self.surface_w > 0 {
            self.surface_w as f32
        } else {
            WIN_W as f32 * self.sx()
        };
        let h = if self.surface_h > 0 {
            self.surface_h as f32
        } else {
            WIN_H as f32 * self.sy()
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
        self.entrance_anim = PopupEntranceAnim::popup_default();
        self.entrance_anim.begin(monotonic_ms());
        self.entrance_anim.apply_start_raw(self.dcomp_host, px, py);
        self.set_smooth_boost(true);
        unsafe {
            SetTimer(self.hwnd, TIMER_CLIP_ENTRANCE_ID, ENTRANCE_TICK_MS, None);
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
                    KillTimer(self.hwnd, TIMER_CLIP_ENTRANCE_ID);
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

}
thread_local! {
    static CLIP_STATE: RefCell<Option<ClipboardOverlayState>> = const { RefCell::new(None) };
    static LAST_CLIP_SYNC_SIG: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

fn hide_clipboard(hwnd: HWND) {
    CLIP_STATE.with(|cell| {
        if let Ok(mut guard) = cell.try_borrow_mut() {
            if let Some(st) = guard.as_mut() {
                st.hover_idx = None;
                st.mouse_tracking = false;
                st.search_edit.handle_ime_end_composition();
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
            KillTimer(hwnd, TIMER_CLIP_ENTRANCE_ID);
            ShowWindow(hwnd, SW_HIDE);
        }
    }
}

fn commit_selected_entry(hwnd: HWND) {
    let picked = CLIP_STATE.with(|cell| {
        let mut borrow = cell.try_borrow_mut().ok()?;
        let st = borrow.as_mut()?;
        let store_idx = *st.visible_indices.get(st.selected)?;
        let entry = st.store.entries.get(store_idx)?.clone();
        st.suppress_next_capture = true;
        Some((entry, st.paste_back, st.prev_foreground))
    });
    hide_clipboard(hwnd);
    if let Some((entry, paste_back, prev_fg)) = picked {
        let wrote = match entry.kind {
            ClipboardKind::Image => write_system_clipboard_dib(&entry.raw_dib),
            ClipboardKind::Files => {
                let paths: Vec<String> = entry
                    .text
                    .lines()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect();
                write_system_clipboard_files(&paths)
            }
            ClipboardKind::Text => write_system_clipboard_text(&entry.text),
        };
        if wrote && paste_back && !prev_fg.is_null() {
            unsafe {
                if IsWindow(prev_fg) != 0 {
                    SetForegroundWindow(prev_fg);
                    std::thread::sleep(std::time::Duration::from_millis(35));
                    send_ctrl_v();
                }
            }
        }
    }
}

fn apply_search_edit_action(hwnd: HWND, action: TextEditAction) {
    match action {
        TextEditAction::Cancel => {
            hide_clipboard(hwnd);
        }
        TextEditAction::Submit => {
            commit_selected_entry(hwnd);
        }
        TextEditAction::TextChanged => {
            CLIP_STATE.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(st) = guard.as_mut() {
                        st.selected = 0;
                        st.scroll_px = 0.0;
                        st.rebuild_visible();
                        st.present_glass();
                    }
                }
            });
        }
        TextEditAction::CaretOrSelectionChanged => {
            CLIP_STATE.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(st) = guard.as_mut() {
                        st.present_glass();
                    }
                }
            });
        }
        TextEditAction::Copied | TextEditAction::Ignored => {}
    }
}

unsafe extern "system" fn clipboard_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ACTIVATE => {
            if (wparam & 0xFFFF) == WA_INACTIVE {
                hide_clipboard(hwnd);
            }
            0
        }
        WM_TIMER => {
            if wparam == TIMER_CLIP_ENTRANCE_ID {
                CLIP_STATE.with(|cell| {
                    if let Ok(mut guard) = cell.try_borrow_mut() {
                        if let Some(st) = guard.as_mut() {
                            st.step_entrance_anim();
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
            let pos = CLIP_STATE.with(|cell| {
                cell.try_borrow()
                    .ok()
                    .and_then(|g| g.as_ref().map(|st| st.ime_caret_client_pos()))
                    .unwrap_or((48, 56, 22))
            });
            TextEditState::handle_ime_start_composition(hwnd, pos.0, pos.1, pos.2);
            0
        }
        WM_IME_COMPOSITION => {
            let outcome = CLIP_STATE.with(|cell| {
                let Ok(mut guard) = cell.try_borrow_mut() else {
                    return None;
                };
                let st = guard.as_mut()?;
                let (cx, cy, lh) = st.ime_caret_client_pos();
                let res = st.search_edit.handle_ime_composition(hwnd, lparam, cx, cy, lh);
                if res.changed {
                    if res.committed.is_some() {
                        st.selected = 0;
                        st.scroll_px = 0.0;
                        st.rebuild_visible();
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
            CLIP_STATE.with(|cell| {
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
            let action = CLIP_STATE.with(|cell| {
                cell.try_borrow_mut()
                    .ok()
                    .and_then(|mut g| g.as_mut().map(|st| st.search_edit.handle_char(wparam)))
                    .unwrap_or(TextEditAction::Ignored)
            });
            apply_search_edit_action(hwnd, action);
            0
        }
        WM_KEYDOWN => {
            let vk = (wparam & 0xFFFF) as u16;
            if vk == VK_UP || vk == VK_DOWN {
                CLIP_STATE.with(|cell| {
                    if let Ok(mut guard) = cell.try_borrow_mut() {
                        if let Some(st) = guard.as_mut() {
                            if !st.search_edit.composition.is_empty() {
                                return;
                            }
                            let count = st.visible_indices.len();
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
            let ctrl = is_ctrl_down();
            let shift = is_shift_down();
            let mut copied_text: Option<String> = None;
            let action = CLIP_STATE.with(|cell| {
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
                        st.suppress_next_capture = true;
                    },
                )
            });
            if let Some(s) = copied_text {
                let _ = write_system_clipboard_text(&s);
            }
            apply_search_edit_action(hwnd, action);
            0
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam >> 16) as i16) as f32;
            CLIP_STATE.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(st) = guard.as_mut() {
                        let step = -(delta / 120.0) * st.row_h_px() * 1.6;
                        st.scroll_px = (st.scroll_px + step).max(0.0);
                        st.present_glass();
                    }
                }
            });
            0
        }
        WM_MOUSEMOVE => {
            let y = ((lparam >> 16) & 0xFFFF) as i16 as f32;
            CLIP_STATE.with(|cell| {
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
                            if idx < st.visible_indices.len() {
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
            CLIP_STATE.with(|cell| {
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
            let mut commit = false;
            let mut hide = false;
            CLIP_STATE.with(|cell| {
                let Ok(mut guard) = cell.try_borrow_mut() else {
                    return;
                };
                if let Some(st) = guard.as_mut() {
                    let (cl, ct, cr, cb) = st.close_rect;
                    if x >= cl && x <= cr && y >= ct && y <= cb {
                        hide = true;
                        return;
                    }
                    let (el, et, er, eb) = st.clear_rect;
                    if x >= el && x <= er && y >= et && y <= eb {
                        st.store.clear_unpinned();
                        st.rebuild_visible();
                        st.present_glass();
                        return;
                    }
                    for &(code, l, t, r, b) in &st.filter_rects {
                        if x >= l && x <= r && y >= t && y <= b {
                            if st.active_filter != code {
                                st.active_filter = code;
                                st.selected = 0;
                                st.scroll_px = 0.0;
                                st.rebuild_visible();
                                st.present_glass();
                            }
                            return;
                        }
                    }
                    for &(store_idx, l, t, r, b, is_pin) in &st.row_action_rects {
                        if x >= l && x <= r && y >= t && y <= b {
                            if is_pin {
                                st.store.toggle_pin(store_idx);
                            } else {
                                st.store.remove_at(store_idx);
                            }
                            st.rebuild_visible();
                            st.present_glass();
                            return;
                        }
                    }
                    let list_top = st.list_top_px();
                    let list_bot = st.client_height_px() - st.footer_h_px();
                    if y >= list_top && y < list_bot {
                        let idx = ((y - list_top + st.scroll_px) / st.row_h_px()).floor() as usize;
                        if idx < st.visible_indices.len() {
                            st.selected = idx;
                            commit = true;
                        }
                    }
                }
            });
            if hide {
                hide_clipboard(hwnd);
            } else if commit {
                commit_selected_entry(hwnd);
            }
            0
        }
        WM_RBUTTONUP => {
            hide_clipboard(hwnd);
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

pub struct ClipboardManager;

impl ClipboardManager {
    pub fn sync(
        host_hwnd: HWND,
        cfg: &ClipboardHistoryConfig,
        glass: Option<&Arc<NativeGlassLib>>,
    ) {
        if !cfg.enabled || desktop::is_clipboardx_running() {
            Self::destroy();
            return;
        }
        let sync_sig = crate::config::hash_debug_sig(&(host_hwnd as usize, cfg));
        let already_synced = LAST_CLIP_SYNC_SIG.with(|s| s.get() == sync_sig)
            && CLIP_STATE.with(|cell| cell.try_borrow().ok().is_some_and(|g| g.is_some()));
        if already_synced {
            return;
        }
        let (fresh_skin, fresh_img_budget) = resolve_clipboard_prefs();
        let updated_in_place = CLIP_STATE.with(|cell| {
            let Ok(mut guard) = cell.try_borrow_mut() else {
                return false;
            };
            let Some(st) = guard.as_mut() else {
                return false;
            };
            if st.hwnd.is_null() || st.listener_attached_hwnd != host_hwnd {
                return false;
            }
            st.paste_back = cfg.paste_back_automatically;
            st.glass = glass.cloned();
            let skin_changed = st.skin_code != fresh_skin;
            st.skin_code = fresh_skin;
            st.store.max_items = cfg.max_items.clamp(10, 300);
            st.store.filter_sensitive = cfg.filter_sensitive;
            st.store.persist_history = cfg.persist_history;
            st.store.max_image_memory_bytes = fresh_img_budget.max(64 * 1024);
            st.store.enforce_image_memory_cap();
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
            LAST_CLIP_SYNC_SIG.with(|s| s.set(sync_sig));
            return;
        }
        Self::destroy();
        unsafe {
            let hinst = GetModuleHandleW(null());
            let cls = to_wide_z("DeskPilot.RustHost.ClipboardOverlay");
            let wc = WNDCLASSEXW {
                cbSize: core::mem::size_of::<WNDCLASSEXW>() as u32,
                style: 0,
                lpfnWndProc: Some(clipboard_wnd_proc),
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
                WIN_W,
                WIN_H,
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
            let attached = if !host_hwnd.is_null() && AddClipboardFormatListener(host_hwnd) != 0 {
                host_hwnd
            } else {
                null_mut()
            };
            let (skin_code, max_img_bytes) = resolve_clipboard_prefs();
            let store = ClipboardStore::new_with_image_budget(cfg, None, max_img_bytes);
            CLIP_STATE.with(|cell| {
                let mut st = ClipboardOverlayState {
                    hwnd,
                    dcomp_host,
                    glass: glass.cloned(),
                    store,
                    paste_back: cfg.paste_back_automatically,
                    skin_code,
                    dpi_x: 1.0,
                    dpi_y: 1.0,
                    search_edit: TextEditState::new().with_max_chars(80),
                    active_filter: "all",
                    visible_indices: Vec::new(),
                    selected: 0,
                    hover_idx: None,
                    mouse_tracking: false,
                    scroll_px: 0.0,
                    prev_foreground: null_mut(),
                    suppress_next_capture: false,
                    listener_attached_hwnd: attached,
                    backdrop_buf: Vec::new(),
                    live_backdrop: None,
                    live_backdrop_gen: 0,
                    glass_cache_key: None,
                    has_cached_plate: false,
                    entrance_anim: PopupEntranceAnim::popup_default(),
                    entrance_timer_active: false,
                    smooth_boost_active: false,
                    surface_w: WIN_W,
                    surface_h: WIN_H,
                    filter_rects: Vec::with_capacity(6),
                    clear_rect: (0.0, 0.0, 0.0, 0.0),
                    close_rect: (0.0, 0.0, 0.0, 0.0),
                    row_action_rects: Vec::with_capacity(24),
                };
                st.rebuild_visible();
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    *guard = Some(st);
                }
            });
            LAST_CLIP_SYNC_SIG.with(|s| s.set(sync_sig));
        }
    }

    pub fn on_clipboard_update() {
        if desktop::is_clipboardx_running() {
            return;
        }
        let skip = CLIP_STATE.with(|cell| {
            if let Ok(mut guard) = cell.try_borrow_mut() {
                if let Some(st) = guard.as_mut() {
                    if st.suppress_next_capture {
                        st.suppress_next_capture = false;
                        return true;
                    }
                }
            }
            false
        });
        if skip {
            return;
        }

        if let Some(files) = read_system_clipboard_files() {
            CLIP_STATE.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(st) = guard.as_mut() {
                        if st.store.push_files(&files) {
                            st.rebuild_visible();
                            if unsafe { IsWindowVisible(st.hwnd) } != 0 {
                                st.present_glass();
                            }
                        }
                    }
                }
            });
            return;
        }
        if let Some(text) = read_system_clipboard_text() {
            CLIP_STATE.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(st) = guard.as_mut() {
                        if st.store.push_text(&text) {
                            st.rebuild_visible();
                            if unsafe { IsWindowVisible(st.hwnd) } != 0 {
                                st.present_glass();
                            }
                        }
                    }
                }
            });
            return;
        }
        let max_img_bytes = CLIP_STATE.with(|cell| {
            cell.try_borrow()
                .ok()
                .and_then(|g| g.as_ref().map(|st| st.store.max_image_memory_bytes))
                .unwrap_or(DEFAULT_MAX_IMAGE_MEMORY_MB * 1024 * 1024)
        });
        if let Some((w, h, tw, th, thumb, dib)) = read_system_clipboard_dib(max_img_bytes) {
            CLIP_STATE.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(st) = guard.as_mut() {
                        if st.store.push_image(w, h, tw, th, thumb, dib) {
                            st.rebuild_visible();
                            if unsafe { IsWindowVisible(st.hwnd) } != 0 {
                                st.present_glass();
                            }
                        }
                    }
                }
            });
        }
    }

    pub fn toggle_overlay(metrics: &DesktopGridMetrics) {
        if desktop::is_clipboardx_running() {
            return;
        }
        let hwnd = CLIP_STATE.with(|cell| {
            cell.try_borrow()
                .ok()
                .and_then(|g| g.as_ref().map(|st| st.hwnd))
                .unwrap_or(null_mut())
        });
        if hwnd.is_null() {
            return;
        }
        if unsafe { IsWindowVisible(hwnd) } != 0 {
            hide_clipboard(hwnd);
            return;
        }
        let prev_fg = unsafe { GetForegroundWindow() };
        let dpi_x = if metrics.dpi_scale_x > 0.1 { metrics.dpi_scale_x } else { 1.0 };
        let dpi_y = if metrics.dpi_scale_y > 0.1 { metrics.dpi_scale_y } else { 1.0 };
        let win_w = ((WIN_W as f32) * dpi_x).round().clamp(320.0, (metrics.work_w - 16).max(320) as f32) as i32;
        let win_h = ((WIN_H as f32) * dpi_y).round().clamp(360.0, (metrics.work_h - 16).max(360) as f32) as i32;
        let x = metrics.work_left + (metrics.work_w - win_w) / 2;
        let y = metrics.work_top + (metrics.work_h - win_h) / 2;
        let (fresh_skin, fresh_img_budget) = resolve_clipboard_prefs();

        // Capture live foreground pixels BEFORE moving/showing the popup so it never captures itself.
        let live_bg = capture_popup_backdrop(
            x - LIVE_REFRACT_PAD,
            y - LIVE_REFRACT_PAD,
            (win_w + LIVE_REFRACT_PAD * 2) as u32,
            (win_h + LIVE_REFRACT_PAD * 2) as u32,
        );

        // Move & resize BEFORE rendering glass so background refraction is 1:1 aligned on first frame.
        unsafe {
            SetWindowPos(hwnd, HWND_TOPMOST, x, y, win_w, win_h, SWP_NOACTIVATE);
        }
        CLIP_STATE.with(|cell| {
            if let Ok(mut guard) = cell.try_borrow_mut() {
                if let Some(st) = guard.as_mut() {
                    st.stop_entrance_anim();
                    st.prev_foreground = prev_fg;
                    st.dpi_x = dpi_x;
                    st.dpi_y = dpi_y;
                    st.skin_code = fresh_skin;
                    st.store.max_image_memory_bytes = fresh_img_budget.max(64 * 1024);
                    st.store.enforce_image_memory_cap();
                    st.live_backdrop = live_bg;
                    st.live_backdrop_gen = st.live_backdrop_gen.wrapping_add(1);
                    st.glass_cache_key = None;
                    st.has_cached_plate = false;
                    st.search_edit.clear();
                    st.active_filter = "all";
                    st.selected = 0;
                    st.hover_idx = None;
                    st.mouse_tracking = false;
                    st.scroll_px = 0.0;
                    st.rebuild_visible();
                    st.present_glass();
                    st.start_entrance_anim(win_w, win_h);
                }
            }
        });
        unsafe {
            ShowWindow(hwnd, SW_SHOW);
            SetForegroundWindow(hwnd);
        }
        enable_ime_for_window(hwnd);
    }

    pub fn destroy() {
        LAST_CLIP_SYNC_SIG.with(|s| s.set(0));
        let old = CLIP_STATE.with(|cell| {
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
                if !st.listener_attached_hwnd.is_null() {
                    let _ = RemoveClipboardFormatListener(st.listener_attached_hwnd);
                }
                if !st.hwnd.is_null() {
                    KillTimer(st.hwnd, TIMER_CLIP_ENTRANCE_ID);
                    DestroyWindow(st.hwnd);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cf_hdrop_dropfiles_binary_layout_is_valid() {
        let paths = vec![
            r"D:\文档\测试报告 2026.pdf".to_string(),
            r"C:\Temp\hello.txt".to_string(),
        ];
        let bytes = build_cf_hdrop_bytes(&paths).expect("CF_HDROP bytes built");

        // Verify 20-byte DROPFILES header: pFiles=20, pt=(0,0), fNC=0, fWide=1
        assert!(bytes.len() > 24);
        assert_eq!(u32::from_le_bytes(bytes[0..4].try_into().unwrap()), 20);
        assert_eq!(i32::from_le_bytes(bytes[4..8].try_into().unwrap()), 0);
        assert_eq!(i32::from_le_bytes(bytes[8..12].try_into().unwrap()), 0);
        assert_eq!(u32::from_le_bytes(bytes[12..16].try_into().unwrap()), 0);
        assert_eq!(u32::from_le_bytes(bytes[16..20].try_into().unwrap()), 1);

        // Decode UTF-16LE payload after offset 20 and verify double-NUL termination
        let payload = &bytes[20..];
        assert_eq!(payload.len() % 2, 0);
        let units: Vec<u16> = payload
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        assert!(units.len() >= 2);
        assert_eq!(units[units.len() - 1], 0);
        assert_eq!(units[units.len() - 2], 0);

        let decoded: Vec<String> = units[..units.len() - 1]
            .split(|&u| u == 0)
            .filter(|s| !s.is_empty())
            .map(String::from_utf16_lossy)
            .collect();
        assert_eq!(decoded, paths);

        // Empty list returns None
        assert!(build_cf_hdrop_bytes(&[]).is_none());
        assert!(build_cf_hdrop_bytes(&["   ".to_string()]).is_none());
    }

    #[test]
    fn dib_bi_bitfields_32bpp_header40_and_v5_decode_cleanly() {
        // Case 1: BITMAPINFOHEADER (40 bytes) + 12-byte RGBA custom bitmasks (BI_BITFIELDS = 3), 2x2 top-down
        let mut dib40 = vec![0u8; 40 + 12 + 2 * 2 * 4];
        dib40[0..4].copy_from_slice(&40u32.to_le_bytes()); // biSize
        dib40[4..8].copy_from_slice(&2i32.to_le_bytes()); // biWidth
        dib40[8..12].copy_from_slice(&(-2i32).to_le_bytes()); // biHeight (top-down)
        dib40[12..14].copy_from_slice(&1u16.to_le_bytes()); // biPlanes
        dib40[14..16].copy_from_slice(&32u16.to_le_bytes()); // biBitCount
        dib40[16..20].copy_from_slice(&BI_BITFIELDS.to_le_bytes()); // biCompression = 3
        // Masks at bytes 40..52: R=0x000000FF, G=0x0000FF00, B=0x00FF0000 (RGBA order)
        dib40[40..44].copy_from_slice(&0x0000_00FFu32.to_le_bytes());
        dib40[44..48].copy_from_slice(&0x0000_FF00u32.to_le_bytes());
        dib40[48..52].copy_from_slice(&0x00FF_0000u32.to_le_bytes());
        // Pixel value: R=0x11, G=0x22, B=0x33 -> 0xFF332211
        let px_rgba = 0xFF33_2211u32.to_le_bytes();
        for i in 0..4 {
            dib40[52 + i * 4..52 + (i + 1) * 4].copy_from_slice(&px_rgba);
        }

        let (w, h, tw, th, thumb, raw) = decode_dib_to_thumb(&dib40).expect("BI_BITFIELDS hdr40 decoded");
        assert_eq!((w, h, tw, th), (2, 2, 48, 36));
        assert_eq!(raw.len(), dib40.len());
        // Output thumbnail is BGRA: B=0x33, G=0x22, R=0x11, A=0xFF
        assert_eq!(&thumb[0..4], &[0x33, 0x22, 0x11, 0xFF]);

        // Case 2: BITMAPV5HEADER (124 bytes, Win+Shift+S Snipping Tool) with inline masks, 2x2 bottom-up
        let mut dibv5 = vec![0u8; 124 + 2 * 2 * 4];
        dibv5[0..4].copy_from_slice(&124u32.to_le_bytes()); // bV5Size
        dibv5[4..8].copy_from_slice(&2i32.to_le_bytes()); // bV5Width
        dibv5[8..12].copy_from_slice(&2i32.to_le_bytes()); // bV5Height (bottom-up)
        dibv5[12..14].copy_from_slice(&1u16.to_le_bytes()); // bV5Planes
        dibv5[14..16].copy_from_slice(&32u16.to_le_bytes()); // bV5BitCount
        dibv5[16..20].copy_from_slice(&BI_BITFIELDS.to_le_bytes()); // bV5Compression = 3
        // Standard BGRA masks inside V5 header at bytes 40..52: R=0x00FF0000, G=0x0000FF00, B=0x000000FF
        dibv5[40..44].copy_from_slice(&0x00FF_0000u32.to_le_bytes());
        dibv5[44..48].copy_from_slice(&0x0000_FF00u32.to_le_bytes());
        dibv5[48..52].copy_from_slice(&0x0000_00FFu32.to_le_bytes());
        // Bottom row (y=1 in image -> row 0 in bottom-up buffer): B=0x10, G=0x20, R=0x30
        let bot_px = 0xFF30_2010u32.to_le_bytes();
        // Top row (y=0 in image -> row 1 in bottom-up buffer): B=0xAA, G=0xBB, R=0xCC
        let top_px = 0xFFCC_BBAAu32.to_le_bytes();
        dibv5[124..128].copy_from_slice(&bot_px);
        dibv5[128..132].copy_from_slice(&bot_px);
        dibv5[132..136].copy_from_slice(&top_px);
        dibv5[136..140].copy_from_slice(&top_px);

        let (w2, h2, _, _, thumb2, _) = decode_dib_to_thumb(&dibv5).expect("BI_BITFIELDS V5 decoded");
        assert_eq!((w2, h2), (2, 2));
        // First pixel of top-down thumbnail must come from top row (0xAA, 0xBB, 0xCC, 0xFF)
        assert_eq!(&thumb2[0..4], &[0xAA, 0xBB, 0xCC, 0xFF]);
        // Last row of top-down thumbnail must come from bottom row (0x10, 0x20, 0x30, 0xFF)
        let last_off = (35 * 48) * 4;
        assert_eq!(&thumb2[last_off..last_off + 4], &[0x10, 0x20, 0x30, 0xFF]);
    }

    #[test]
    fn dpapi_persistence_roundtrips_text_files_and_bounded_images() {
        let tmp = std::env::temp_dir().join(format!("deskpilot_cb_v2_{}.dpapi", std::process::id()));
        let _ = fs::remove_file(&tmp);
        let cfg = ClipboardHistoryConfig {
            enabled: true,
            hotkey: "Alt+V".into(),
            max_items: 20,
            filter_sensitive: true,
            persist_history: true,
            paste_back_automatically: true,
            material_style: "liquid".into(),
        };
        let mut store = ClipboardStore::new_with_image_budget(&cfg, Some(tmp.clone()), 128 * 1024);
        assert!(store.push_text("普通文本记录"));
        assert!(store.push_files(&[r"D:\Work\demo.rs".into(), r"D:\Work\readme.md".into()]));
        let thumb = vec![0x7Fu8; 48 * 36 * 4];
        let raw_dib = vec![0x42u8; 4096];
        assert!(store.push_image(128, 96, 48, 36, thumb.clone(), raw_dib.clone()));
        store.toggle_pin(1); // pin files entry

        let reloaded = ClipboardStore::new_with_image_budget(&cfg, Some(tmp.clone()), 128 * 1024);
        assert_eq!(reloaded.entries.len(), 3);
        assert_eq!(reloaded.entries[0].kind, ClipboardKind::Image);
        assert_eq!(reloaded.entries[0].thumb_pbgra, thumb);
        assert_eq!(reloaded.entries[0].raw_dib, raw_dib);
        assert_eq!(reloaded.entries[1].kind, ClipboardKind::Files);
        assert!(reloaded.entries[1].pinned);
        assert_eq!(reloaded.entries[1].text, "D:\\Work\\demo.rs\nD:\\Work\\readme.md");
        assert_eq!(reloaded.entries[2].kind, ClipboardKind::Text);
        assert_eq!(reloaded.entries[2].text, "普通文本记录");

        // Legacy V1 TSV compatibility check
        let legacy = store::deserialize_entries_tsv("1\t旧版置顶\\n第二行\n0\t普通记录\n", 10, true, 1024 * 1024);
        assert_eq!(legacy.len(), 2);
        assert!(legacy[0].pinned);
        assert_eq!(legacy[0].text, "旧版置顶\n第二行");

        let _ = fs::remove_file(&tmp);
    }

    #[test]
    fn clipboard_live_veil_scales_with_luma_and_preserves_premultiplied_invariants() {
        let dark_v = render::popup_readability_veil_alpha(GlassSkin::Liquid, Some(40));
        let mid_v = render::popup_readability_veil_alpha(GlassSkin::Liquid, Some(155));
        let bright_v = render::popup_readability_veil_alpha(GlassSkin::Liquid, Some(240));
        assert!(bright_v > mid_v && mid_v > dark_v);
        assert!(bright_v >= 0.44);

        let mut px = [
            0u8, 0, 0, 0,          // transparent corner
            120, 120, 120, 128,    // AA edge pixel
            250, 250, 250, 255,    // bright interior pixel
        ];
        render::apply_popup_readability_veil(&mut px, bright_v);
        assert_eq!(&px[0..4], &[0, 0, 0, 0]);
        assert_eq!(px[7], 128);
        assert!(px[4] <= px[7] && px[5] <= px[7] && px[6] <= px[7]);
        assert_eq!(px[11], 255);
        assert!(px[8] < 165 && px[9] < 165 && px[10] < 165);
    }
}
