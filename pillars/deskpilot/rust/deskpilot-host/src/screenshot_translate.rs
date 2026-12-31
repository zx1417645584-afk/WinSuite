//! Pure-Rust Flagship Youdao-Style Frameless Screenshot OCR & In-Place Translation (`Alt+Q`).
//!
//! 100% hardware DirectComposition + Direct2D1 + DirectWrite (`WS_EX_NOREDIRECTIONBITMAP`):
//! - Frozen full-virtual-screen capture with coral-red (`#F04E3E`) selection frame & 8 circular resize handles
//! - Adaptive 1.8x-3.0x super-sampled WinRT block OCR + dark-UI contrast inversion
//! - Seamless in-place translated overlay directly over original text (perimeter-sampled opaque fill + DirectWrite auto-fit)
//! - Sleek `#2B2D30` single-row floating toolbar:
//!   `[检测到XX ⌄ ⇄ 简体中文 ⌄ | 对照 ○ 译/原 复制 | 面板 贴图 重译 ✕ | 提取文本 总结 润色 AI翻译]`
//! - Side-by-side Compare Panel & AI Drawer (Extract / Summarize / Polish) with mouse-wheel scrolling
//! - One-click Pin Mode (`贴图`) releases the fullscreen backdrop into a freely draggable floating widget.

use std::cell::RefCell;
use std::ffi::c_void;
use std::fs;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Once};
use std::thread;
use std::time::{Duration, Instant};

use deskpilot_glass::{
    BlurScratch, GlassSkin, OverlayBitmapLayer, OverlayEllipse, OverlayLine, OverlayPrimitive,
    OverlayRichText, OverlayRoundedRect, OverlayTextAlign, measure_text_size,
};
use windows_sys::Win32::Foundation::{GlobalFree, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleDC, CreateDIBSection,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST,
    MONITORINFO, MonitorFromPoint, ReleaseDC, SRCCOPY, SelectObject, ValidateRect,
};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
    VK_CONTROL, VK_ESCAPE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetCursorPos, GetSystemMetrics, HTCLIENT,
    HTTRANSPARENT, HWND_NOTOPMOST, HWND_TOPMOST, KillTimer, LoadCursorW, PostMessageW,
    RegisterClassExW, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
    SM_YVIRTUALSCREEN, SW_SHOW, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW,
    SetCursor, SetForegroundWindow, SetTimer, SetWindowPos, ShowWindow, WM_APP, WM_ERASEBKGND,
    WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCHITTEST, WM_PAINT,
    WM_RBUTTONUP, WM_SETCURSOR, WM_TIMER, WNDCLASSEXW, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};

use crate::config::{AiConfig, DesktopGridMetrics, TranslateHotkeyConfig, default_config_path};
use crate::desktop::to_wide_z;
use crate::glass::{DpGlassRenderParams, NativeGlassLib};
use crate::ipc;
use crate::translate_ocr::{
    BlockTranslateOutcome, OcrTextBlock, SOURCE_LANGUAGES, TARGET_LANGUAGES,
    get_compact_language_label, layout_translated_blocks, recognize_blocks_winrt_ocr,
    run_deepseek_ai_drawer_action, translate_ocr_blocks,
};

const IDC_ARROW: *const u16 = 32512 as *const u16;
const IDC_CROSS: *const u16 = 32515 as *const u16;
const IDC_SIZENWSE: *const u16 = 32642 as *const u16;
const IDC_SIZENESW: *const u16 = 32643 as *const u16;
const IDC_SIZEWE: *const u16 = 32644 as *const u16;
const IDC_SIZENS: *const u16 = 32645 as *const u16;
const IDC_SIZEALL: *const u16 = 32646 as *const u16;
const IDC_HAND: *const u16 = 32649 as *const u16;

const CF_UNICODETEXT: u32 = 13;
const VK_C: u16 = 0x43;
const WM_MOUSELEAVE: u32 = 0x02A3;
const DRAG_GLASS_THROTTLE_MS: u64 = 16;

const WM_TR_JOB_DONE: u32 = WM_APP + 0x321;
const WM_TR_AI_DONE: u32 = WM_APP + 0x322;

const TIMER_LOADING_ID: usize = 0x7101;
const TIMER_TOAST_ID: usize = 0x7102;

const TOOLBAR_H: f32 = 44.0;
const TOOLBAR_GAP: f32 = 10.0;
const MIN_SEL: i32 = 28;
const PIN_PAD: i32 = 14;

// Youdao-parity palette (translucent liquid glass ink & coral accents)
const COL_CORAL: u32 = 0xFFF0_4E3E;
const COL_CORAL_HOVER: u32 = 0xFFFF_5E4E;
const COL_TOOLBAR_BORDER: u32 = 0x42FF_FFFF;
const COL_DIVIDER: u32 = 0x2EFF_FFFF;
const COL_BTN_HOVER: u32 = 0x28FF_FFFF;
const COL_TEXT_PRIMARY: u32 = 0xFFF1_F5F9;
const COL_TEXT_MUTED: u32 = 0xFFC2_C8D4;

static ACTIVE_REQ_GEN: AtomicU64 = AtomicU64::new(0);
static ACTIVE_AI_GEN: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DragMode {
    None,
    NewSelection,
    MoveSelection,
    MovePinnedWindow,
    ResizeNW,
    ResizeN,
    ResizeNE,
    ResizeE,
    ResizeSE,
    ResizeS,
    ResizeSW,
    ResizeW,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OpenMenu {
    None,
    SourceLang,
    TargetLang,
    ExtractMode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DrawerMode {
    None,
    Extract,
    Summarize,
    Polish,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BtnId {
    SrcLang,
    SwapLang,
    DstLang,
    CompareToggle,
    OverlayToggle,
    CopyTrans,
    OpenConsole,
    PinToggle,
    Retranslate,
    Close,
    ExtractPrefix,
    ExtractMain,
    Summarize,
    Polish,
    AiPrecision,
    CompareCopy,
    DrawerCopy,
    DrawerClose,
}

#[derive(Debug, Clone, Copy)]
struct HitRect {
    id: BtnId,
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
}

impl HitRect {
    fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.left && x <= self.right && y >= self.top && y <= self.bottom
    }
}

#[derive(Debug, Clone)]
struct PendingOcrTranslateResult {
    req_gen: u64,
    ocr_blocks: Vec<OcrTextBlock>,
    outcome: Result<BlockTranslateOutcome, String>,
}

#[derive(Debug, Clone)]
struct PendingAiDrawerResult {
    req_gen: u64,
    title: String,
    result: Result<String, String>,
}

#[derive(Default)]
struct GlassPlateSlot {
    key: (bool, i32, i32, i32, i32, i32, i32, i32),
    w: i32,
    h: i32,
    pbgra: Vec<u8>,
    valid: bool,
}

#[derive(Default)]
struct GlassPlateBank {
    crisp_scratch: Vec<u8>,
    blur_scratch_buf: Vec<u8>,
    blur_scratch: BlurScratch,
    hint: GlassPlateSlot,
    badge: GlassPlateSlot,
    compare: GlassPlateSlot,
    toolbar: GlassPlateSlot,
    drawer: GlassPlateSlot,
    menu: GlassPlateSlot,
    toast: GlassPlateSlot,
}

fn ensure_optical_glass_slot<'a>(
    slot: &'a mut GlassPlateSlot,
    crisp_scratch: &mut Vec<u8>,
    blur_scratch_buf: &mut Vec<u8>,
    blur_scratch: &mut BlurScratch,
    glass: &NativeGlassLib,
    pinned: bool,
    win_x: i32,
    win_y: i32,
    raw_bgra: &[u8],
    raw_w: i32,
    raw_h: i32,
    rect_x: f32,
    rect_y: f32,
    rect_w: f32,
    rect_h: f32,
    radius: f32,
) -> &'a [u8] {
    let rx = rect_x.round() as i32;
    let ry = rect_y.round() as i32;
    let rw = (rect_w.round() as i32).max(16);
    let rh = (rect_h.round() as i32).max(16);
    let r_key = (radius * 10.0).round() as i32;
    let key = (pinned, win_x, win_y, rx, ry, rw, rh, r_key);
    let needed = (rw as usize) * (rh as usize) * 4;
    if slot.valid && slot.key == key && slot.pbgra.len() >= needed {
        return &slot.pbgra[..needed];
    }

    if slot.pbgra.len() < needed {
        slot.pbgra.resize(needed, 0);
    }

    let mut rendered = false;
    let skin_code = GlassSkin::Obsidian as i32;
    if !pinned && raw_w > 0 && raw_h > 0 && raw_bgra.len() >= (raw_w as usize * raw_h as usize * 4) {
        let pad = 20i32;
        let src_w = rw + pad * 2;
        let src_h = rh + pad * 2;
        let src_bytes = (src_w as usize) * (src_h as usize) * 4;
        if crisp_scratch.len() < src_bytes {
            crisp_scratch.resize(src_bytes, 0);
        }
        if blur_scratch_buf.len() < src_bytes {
            blur_scratch_buf.resize(src_bytes, 0);
        }
        let max_sx = raw_w - 1;
        let max_sy = raw_h - 1;
        let src_stride = (raw_w as usize) * 4;
        let dst_stride = (src_w as usize) * 4;
        for py in 0..src_h {
            let sy = (ry - pad + py).clamp(0, max_sy) as usize;
            let src_row = &raw_bgra[sy * src_stride..sy * src_stride + src_stride];
            let dst_row = &mut crisp_scratch[py as usize * dst_stride..][..dst_stride];
            for px in 0..src_w {
                let sx = (rx - pad + px).clamp(0, max_sx) as usize;
                let sp = &src_row[sx * 4..sx * 4 + 4];
                let dp = &mut dst_row[px as usize * 4..px as usize * 4 + 4];
                dp.copy_from_slice(sp);
            }
        }
        let body_ref = if glass.blur_bgra_3pass_reusable(
            &crisp_scratch[..src_bytes],
            &mut blur_scratch_buf[..src_bytes],
            src_w,
            src_h,
            6,
            blur_scratch,
        ) {
            &blur_scratch_buf[..src_bytes]
        } else {
            &crisp_scratch[..src_bytes]
        };
        let params = DpGlassRenderParams {
            src_w,
            src_h,
            pad,
            card_w: rw,
            card_h: rh,
            s_l: 0,
            s_t: 0,
            out_w: rw,
            out_h: rh,
            corner_radius: radius,
            is_popup_surface: 1,
            skin_code,
        };
        rendered = glass.render_refraction(
            &params,
            body_ref,
            &crisp_scratch[..src_bytes],
            &mut slot.pbgra[..needed],
        );
    }

    if !rendered {
        let _ = glass.render_overlay_glass_plate(
            win_x + rx,
            win_y + ry,
            rw,
            rh,
            radius,
            skin_code,
            true,
            &mut slot.pbgra[..needed],
        );
    }

    slot.key = key;
    slot.w = rw;
    slot.h = rh;
    slot.valid = true;
    &slot.pbgra[..needed]
}

struct TranslateSession {
    hwnd: HWND,
    dcomp_host: *mut c_void,
    glass: Arc<NativeGlassLib>,

    // Virtual desktop or pinned window origin/size
    win_x: i32,
    win_y: i32,
    win_w: i32,
    win_h: i32,

    // Full virtual desktop capture (freed when pinned)
    raw_bgra: Vec<u8>,
    dim_bgra: Vec<u8>,
    raw_w: i32,
    raw_h: i32,

    // Cropped selection pixels (kept in both Overlay and Pinned modes)
    crop_bgra: Vec<u8>,
    crop_w: i32,
    crop_h: i32,

    // Selection rect in current window client coordinates
    has_selection: bool,
    sel_x: i32,
    sel_y: i32,
    sel_w: i32,
    sel_h: i32,

    // Drag/resize state
    drag_mode: DragMode,
    drag_start: POINT,
    drag_orig_sel: (i32, i32, i32, i32),
    drag_orig_win: (i32, i32),
    drag_moved: bool,

    // Mode & translation state
    pinned: bool,
    pinned_topmost: bool,
    source_lang: String,
    target_lang: String,
    detected_lang: String,
    show_overlay_image: bool,
    compare_enabled: bool,
    extract_trans_mode: bool, // false = orig, true = trans
    drawer_mode: DrawerMode,
    drawer_title: String,
    drawer_text: String,
    open_menu: OpenMenu,

    // OCR & translation data
    cached_ocr_blocks: Vec<OcrTextBlock>,
    blocks: Vec<OcrTextBlock>,
    original_text: String,
    translated_text: String,
    error_text: String,
    is_busy: bool,
    loading_phase: f32,

    // Scroll offsets & interactive UI state
    compare_scroll: f32,
    drawer_scroll: f32,
    toast_text: String,
    hovered_btn: Option<BtnId>,
    hovered_menu_idx: Option<usize>,
    tracking_mouse_leave: bool,
    last_drag_glass_render: Option<Instant>,

    // Computed layout hitboxes for current frame
    hit_rects: Vec<HitRect>,
    toolbar_rect: (f32, f32, f32, f32),
    compare_rect: Option<(f32, f32, f32, f32)>,
    drawer_rect: Option<(f32, f32, f32, f32)>,
    menu_rect: Option<(f32, f32, f32, f32)>,
    menu_items: Vec<(String, String)>,

    // Cross-thread result delivery slots
    pending_tr: Arc<Mutex<Option<PendingOcrTranslateResult>>>,
    pending_ai: Arc<Mutex<Option<PendingAiDrawerResult>>>,

    // Cached optical Liquid Glass plates for zero-cost button hovering
    glass_plates: GlassPlateBank,
}

thread_local! {
    static SESSION: RefCell<Option<TranslateSession>> = const { RefCell::new(None) };
    static GLASS_CACHE: RefCell<Option<Arc<NativeGlassLib>>> = const { RefCell::new(None) };
    static TR_CFG_CACHE: RefCell<(AiConfig, TranslateHotkeyConfig)> =
        RefCell::new((AiConfig::default(), TranslateHotkeyConfig::default()));
}

pub(super) fn resolve_fresh_translate_config(
    cached: (AiConfig, TranslateHotkeyConfig),
    disk_path: Option<&std::path::Path>,
) -> (AiConfig, TranslateHotkeyConfig) {
    if let Some(fresh) = crate::config::try_load_host_config(disk_path) {
        (fresh.ai, fresh.translate)
    } else {
        cached
    }
}

pub(super) fn load_fresh_translate_config() -> (AiConfig, TranslateHotkeyConfig) {
    let cached = TR_CFG_CACHE.with(|c| c.borrow().clone());
    let resolved = resolve_fresh_translate_config(cached, None);
    TR_CFG_CACHE.with(|c| {
        if let Ok(mut g) = c.try_borrow_mut() {
            *g = resolved.clone();
        }
    });
    resolved
}

static CLASS_ONCE: Once = Once::new();

fn ensure_window_class() {
    CLASS_ONCE.call_once(|| unsafe {
        let hinst = GetModuleHandleW(null());
        let cls = to_wide_z("DeskPilot.RustYoudaoTranslate");
        let wc = WNDCLASSEXW {
            cbSize: core::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(translate_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: null_mut(),
            hCursor: LoadCursorW(null_mut(), IDC_CROSS),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: cls.as_ptr(),
            hIconSm: null_mut(),
        };
        RegisterClassExW(&wc);
    });
}

mod helpers;
mod session_render;

#[allow(unused_imports)]
pub use helpers::{
    clamp_rect_to_work_area, crop_bgra, format_bilingual_text, pinned_hit_test,
    update_translate_target_lang_in_config_json,
};
use helpers::{
    capture_virtual_screen_bgra, copy_text_to_clipboard, get_monitor_work_area_for_point,
    make_dimmed_copy, persist_translate_target_lang,
};

fn close_session() {
    ACTIVE_REQ_GEN.fetch_add(1, Ordering::AcqRel);
    ACTIVE_AI_GEN.fetch_add(1, Ordering::AcqRel);
    let old = SESSION.with(|cell| {
        cell.try_borrow_mut().ok().and_then(|mut g| g.take())
    });
    if let Some(sess) = old {
        if !sess.dcomp_host.is_null() {
            sess.glass.destroy_dcomp_host(sess.dcomp_host);
        }
        if !sess.hwnd.is_null() {
            unsafe {
                KillTimer(sess.hwnd, TIMER_LOADING_ID);
                KillTimer(sess.hwnd, TIMER_TOAST_ID);
                DestroyWindow(sess.hwnd);
            }
        }
    }
}

fn handle_button_click(sess: &mut TranslateSession, id: BtnId) -> (bool, bool) {
    // returns (should_close, should_restart_capture)
    match id {
        BtnId::SrcLang => {
            sess.open_menu = if sess.open_menu == OpenMenu::SourceLang {
                OpenMenu::None
            } else {
                OpenMenu::SourceLang
            };
            sess.resize_pinned_window_if_needed();
        }
        BtnId::DstLang => {
            sess.open_menu = if sess.open_menu == OpenMenu::TargetLang {
                OpenMenu::None
            } else {
                OpenMenu::TargetLang
            };
            sess.resize_pinned_window_if_needed();
        }
        BtnId::ExtractPrefix => {
            sess.open_menu = if sess.open_menu == OpenMenu::ExtractMode {
                OpenMenu::None
            } else {
                OpenMenu::ExtractMode
            };
            sess.resize_pinned_window_if_needed();
        }
        BtnId::SwapLang => {
            sess.open_menu = OpenMenu::None;
            let prev_src = sess.source_lang.clone();
            if sess.source_lang.eq_ignore_ascii_case("auto") {
                if !sess.detected_lang.is_empty()
                    && !sess.detected_lang.eq_ignore_ascii_case(&sess.target_lang)
                {
                    sess.target_lang = sess.detected_lang.clone();
                } else {
                    sess.target_lang = if sess.target_lang.eq_ignore_ascii_case("zh") {
                        "en".to_string()
                    } else {
                        "zh".to_string()
                    };
                }
            } else if sess.target_lang.eq_ignore_ascii_case("auto") {
                sess.target_lang = if sess.source_lang.eq_ignore_ascii_case("zh") {
                    "en".to_string()
                } else {
                    "zh".to_string()
                };
                sess.source_lang = "auto".to_string();
            } else {
                std::mem::swap(&mut sess.source_lang, &mut sess.target_lang);
            }
            persist_translate_target_lang(&sess.target_lang);
            let same_src = prev_src.eq_ignore_ascii_case(&sess.source_lang);
            if !same_src {
                sess.cached_ocr_blocks.clear();
            }
            sess.start_ocr_and_translate(Some("standard"), same_src);
        }
        BtnId::CompareToggle => {
            sess.open_menu = OpenMenu::None;
            sess.compare_enabled = !sess.compare_enabled;
            if !sess.compare_enabled {
                sess.show_overlay_image = true;
            }
            sess.resize_pinned_window_if_needed();
        }
        BtnId::OverlayToggle => {
            sess.open_menu = OpenMenu::None;
            if sess.compare_enabled {
                sess.compare_enabled = false;
                sess.show_overlay_image = true;
            } else {
                sess.show_overlay_image = !sess.show_overlay_image;
            }
            sess.resize_pinned_window_if_needed();
            sess.set_toast(if sess.show_overlay_image {
                "当前：译图原位覆盖"
            } else {
                "当前：原图预览"
            });
        }
        BtnId::CopyTrans => {
            sess.open_menu = OpenMenu::None;
            let (txt, toast) = if sess.compare_enabled
                && !sess.original_text.trim().is_empty()
                && !sess.translated_text.trim().is_empty()
            {
                (
                    format_bilingual_text(&sess.original_text, &sess.translated_text),
                    "✓ 已复制双语对照",
                )
            } else if !sess.show_overlay_image && !sess.original_text.trim().is_empty() {
                (sess.original_text.clone(), "✓ 已复制原文")
            } else if !sess.translated_text.trim().is_empty() {
                (sess.translated_text.clone(), "✓ 已复制译文")
            } else {
                (sess.original_text.clone(), "✓ 已复制原文")
            };
            if copy_text_to_clipboard(&txt) {
                sess.set_toast(toast);
            }
        }
        BtnId::CompareCopy => {
            sess.open_menu = OpenMenu::None;
            let txt = format_bilingual_text(&sess.original_text, &sess.translated_text);
            if copy_text_to_clipboard(&txt) {
                sess.set_toast("✓ 已复制双语对照");
            }
        }
        BtnId::OpenConsole => {
            ipc::open_console_tab_on_demand(8);
            return (true, false);
        }
        BtnId::PinToggle => {
            sess.open_menu = OpenMenu::None;
            if !sess.pinned {
                sess.enter_pinned_mode();
            } else {
                sess.pinned_topmost = !sess.pinned_topmost;
                unsafe {
                    let z = if sess.pinned_topmost { HWND_TOPMOST } else { HWND_NOTOPMOST };
                    SetWindowPos(sess.hwnd, z, sess.win_x, sess.win_y, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE);
                }
                sess.set_toast(if sess.pinned_topmost {
                    "已置顶钉在屏幕"
                } else {
                    "已取消置顶"
                });
            }
        }
        BtnId::Retranslate => {
            sess.open_menu = OpenMenu::None;
            sess.start_ocr_and_translate(Some("standard"), true);
        }
        BtnId::Close => return (true, false),
        BtnId::ExtractMain => {
            sess.open_menu = OpenMenu::None;
            if sess.drawer_mode == DrawerMode::Extract {
                sess.drawer_mode = DrawerMode::None;
                sess.resize_pinned_window_if_needed();
            } else {
                sess.open_extract_drawer();
            }
        }
        BtnId::Summarize => {
            sess.open_menu = OpenMenu::None;
            if sess.drawer_mode == DrawerMode::Summarize {
                sess.drawer_mode = DrawerMode::None;
                sess.resize_pinned_window_if_needed();
            } else {
                sess.start_ai_drawer_job(DrawerMode::Summarize, "summarize", "AI 要点总结");
            }
        }
        BtnId::Polish => {
            sess.open_menu = OpenMenu::None;
            if sess.drawer_mode == DrawerMode::Polish {
                sess.drawer_mode = DrawerMode::None;
                sess.resize_pinned_window_if_needed();
            } else {
                sess.start_ai_drawer_job(DrawerMode::Polish, "polish", "AI 译文润色");
            }
        }
        BtnId::AiPrecision => {
            sess.open_menu = OpenMenu::None;
            sess.set_toast("DeepSeek 高级推理精译中…");
            sess.start_ocr_and_translate(Some("advanced"), true);
        }
        BtnId::DrawerCopy => {
            let txt = sess.drawer_text.trim();
            if !txt.is_empty() && txt != "DeepSeek 正在生成中…" && copy_text_to_clipboard(txt) {
                sess.set_toast("✓ 已复制面板文本");
            }
        }
        BtnId::DrawerClose => {
            sess.drawer_mode = DrawerMode::None;
            sess.resize_pinned_window_if_needed();
        }
    }
    (false, false)
}

unsafe extern "system" fn translate_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            unsafe { ValidateRect(hwnd, null()) };
            0
        }
        WM_NCHITTEST => {
            let sx = (lparam & 0xFFFF) as i16 as i32;
            let sy = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            SESSION.with(|cell| {
                let Ok(guard) = cell.try_borrow() else {
                    return HTCLIENT as LRESULT;
                };
                let Some(sess) = guard.as_ref() else {
                    return HTCLIENT as LRESULT;
                };
                if !sess.pinned {
                    return HTCLIENT as LRESULT;
                }
                let lx = (sx - sess.win_x) as f32;
                let ly = (sy - sess.win_y) as f32;
                let sel_rect = (
                    sess.sel_x as f32,
                    sess.sel_y as f32,
                    (sess.sel_x + sess.sel_w) as f32,
                    (sess.sel_y + sess.sel_h) as f32,
                );
                pinned_hit_test(
                    lx,
                    ly,
                    sel_rect,
                    sess.toolbar_rect,
                    sess.compare_rect,
                    sess.drawer_rect,
                    sess.menu_rect,
                )
            })
        }
        WM_TIMER => {
            SESSION.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(sess) = guard.as_mut() {
                        if wparam == TIMER_LOADING_ID {
                            sess.loading_phase = (sess.loading_phase + 0.032) % 1.0;
                            sess.render();
                        } else if wparam == TIMER_TOAST_ID {
                            unsafe { KillTimer(hwnd, TIMER_TOAST_ID) };
                            sess.toast_text.clear();
                            sess.render();
                        }
                    }
                }
            });
            0
        }
        WM_TR_JOB_DONE => {
            SESSION.with(|cell| {
                let Ok(mut guard) = cell.try_borrow_mut() else {
                    return;
                };
                if let Some(sess) = guard.as_mut() {
                    let item = sess.pending_tr.lock().ok().and_then(|mut g| g.take());
                    if let Some(res) = item {
                        if res.req_gen != ACTIVE_REQ_GEN.load(Ordering::Acquire) {
                            return;
                        }
                        sess.set_busy(false);
                        if !res.ocr_blocks.is_empty() {
                            sess.cached_ocr_blocks = res.ocr_blocks;
                        }
                        match res.outcome {
                            Ok(mut out) => {
                                layout_translated_blocks(
                                    &sess.crop_bgra,
                                    sess.crop_w,
                                    sess.crop_h,
                                    &mut out.blocks,
                                );
                                sess.detected_lang = out.detected_lang;
                                sess.original_text = out.original_text;
                                sess.translated_text = out.translated_text;
                                sess.blocks = out.blocks;
                                sess.error_text.clear();
                                if sess.drawer_mode == DrawerMode::Extract {
                                    sess.open_extract_drawer();
                                }
                            }
                            Err(err) => {
                                sess.error_text = err.clone();
                                sess.drawer_mode = DrawerMode::Error;
                                sess.drawer_title = "翻译提示".to_string();
                                sess.drawer_text = err;
                                sess.drawer_scroll = 0.0;
                                sess.resize_pinned_window_if_needed();
                            }
                        }
                        sess.render();
                    }
                }
            });
            0
        }
        WM_TR_AI_DONE => {
            SESSION.with(|cell| {
                let Ok(mut guard) = cell.try_borrow_mut() else {
                    return;
                };
                if let Some(sess) = guard.as_mut() {
                    let item = sess.pending_ai.lock().ok().and_then(|mut g| g.take());
                    if let Some(res) = item {
                        if res.req_gen != ACTIVE_AI_GEN.load(Ordering::Acquire) {
                            return;
                        }
                        sess.drawer_title = res.title;
                        sess.drawer_text = match res.result {
                            Ok(txt) => txt,
                            Err(e) => e,
                        };
                        sess.render();
                    }
                }
            });
            0
        }
        WM_KEYDOWN => {
            let vk = (wparam & 0xFFFF) as u16;
            if vk == VK_ESCAPE {
                let mut should_close = false;
                SESSION.with(|cell| {
                    if let Ok(mut guard) = cell.try_borrow_mut() {
                        if let Some(sess) = guard.as_mut() {
                            if sess.open_menu != OpenMenu::None {
                                sess.open_menu = OpenMenu::None;
                                sess.resize_pinned_window_if_needed();
                                sess.render();
                            } else if sess.drawer_mode != DrawerMode::None {
                                sess.drawer_mode = DrawerMode::None;
                                sess.resize_pinned_window_if_needed();
                                sess.render();
                            } else {
                                should_close = true;
                            }
                        }
                    }
                });
                if should_close {
                    close_session();
                }
                return 0;
            }
            if vk == VK_C && (unsafe { GetKeyState(VK_CONTROL as i32) } < 0) {
                SESSION.with(|cell| {
                    if let Ok(mut guard) = cell.try_borrow_mut() {
                        if let Some(sess) = guard.as_mut() {
                            let drawer_ready = matches!(
                                sess.drawer_mode,
                                DrawerMode::Extract | DrawerMode::Summarize | DrawerMode::Polish
                            ) && !sess.drawer_text.trim().is_empty()
                                && sess.drawer_text.trim() != "DeepSeek 正在生成中…";
                            let (txt, toast) = if drawer_ready {
                                (sess.drawer_text.clone(), "✓ 已复制面板文本 (Ctrl+C)")
                            } else if sess.compare_enabled
                                && !sess.original_text.trim().is_empty()
                                && !sess.translated_text.trim().is_empty()
                            {
                                (
                                    format_bilingual_text(&sess.original_text, &sess.translated_text),
                                    "✓ 已复制双语对照 (Ctrl+C)",
                                )
                            } else if !sess.show_overlay_image && !sess.original_text.trim().is_empty() {
                                (sess.original_text.clone(), "✓ 已复制原文 (Ctrl+C)")
                            } else if !sess.translated_text.trim().is_empty() {
                                (sess.translated_text.clone(), "✓ 已复制译文 (Ctrl+C)")
                            } else {
                                (sess.original_text.clone(), "✓ 已复制原文 (Ctrl+C)")
                            };
                            if copy_text_to_clipboard(&txt) {
                                sess.set_toast(toast);
                                sess.render();
                            }
                        }
                    }
                });
                return 0;
            }
            0
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam >> 16) as i16) as f32;
            let step = -(delta / 120.0) * 34.0;
            let mut pt = POINT { x: 0, y: 0 };
            unsafe { GetCursorPos(&mut pt) };
            SESSION.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(sess) = guard.as_mut() {
                        let lx = (pt.x - sess.win_x) as f32;
                        let ly = (pt.y - sess.win_y) as f32;
                        let mut dirty = false;
                        if let Some((l, t, r, b)) = sess.compare_rect {
                            if lx >= l && lx <= r && ly >= t && ly <= b {
                                sess.compare_scroll = (sess.compare_scroll + step).max(0.0);
                                dirty = true;
                            }
                        }
                        if let Some((l, t, r, b)) = sess.drawer_rect {
                            if lx >= l && lx <= r && ly >= t && ly <= b {
                                sess.drawer_scroll = (sess.drawer_scroll + step).max(0.0);
                                dirty = true;
                            }
                        }
                        if dirty {
                            sess.render();
                        }
                    }
                }
            });
            0
        }
        WM_SETCURSOR => {
            let mut pt = POINT { x: 0, y: 0 };
            unsafe { GetCursorPos(&mut pt) };
            let cursor_id = SESSION.with(|cell| {
                let Ok(guard) = cell.try_borrow() else {
                    return IDC_ARROW;
                };
                let Some(sess) = guard.as_ref() else {
                    return IDC_ARROW;
                };
                let lx = (pt.x - sess.win_x) as f32;
                let ly = (pt.y - sess.win_y) as f32;
                if let Some((ml, mt, mr, mb)) = sess.menu_rect {
                    if lx >= ml && lx <= mr && ly >= mt && ly <= mb {
                        return IDC_HAND;
                    }
                }
                if sess.hit_rects.iter().any(|h| h.contains(lx, ly)) {
                    return IDC_HAND;
                }
                if let Some(hm) = sess.hit_test_handle(lx, ly) {
                    return match hm {
                        DragMode::ResizeNW | DragMode::ResizeSE => IDC_SIZENWSE,
                        DragMode::ResizeNE | DragMode::ResizeSW => IDC_SIZENESW,
                        DragMode::ResizeN | DragMode::ResizeS => IDC_SIZENS,
                        DragMode::ResizeE | DragMode::ResizeW => IDC_SIZEWE,
                        _ => IDC_ARROW,
                    };
                }
                if sess.has_selection
                    && lx >= sess.sel_x as f32
                    && lx <= (sess.sel_x + sess.sel_w) as f32
                    && ly >= sess.sel_y as f32
                    && ly <= (sess.sel_y + sess.sel_h) as f32
                {
                    return IDC_SIZEALL;
                }
                if sess.pinned {
                    let (tl, tt, tr, tb) = sess.toolbar_rect;
                    if lx >= tl && lx <= tr && ly >= tt && ly <= tb {
                        return IDC_SIZEALL;
                    }
                    return IDC_ARROW;
                }
                IDC_CROSS
            });
            unsafe { SetCursor(LoadCursorW(null_mut(), cursor_id)) };
            1
        }
        WM_LBUTTONDOWN => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let xf = x as f32;
            let yf = y as f32;
            let mut need_capture = false;

            SESSION.with(|cell| {
                let Ok(mut guard) = cell.try_borrow_mut() else {
                    return;
                };
                if let Some(sess) = guard.as_mut() {
                    // Check open dropdown menu click
                    if let Some((ml, mt, mr, mb)) = sess.menu_rect {
                        if xf >= ml && xf <= mr && yf >= mt && yf <= mb {
                            return; // handled on LBUTTONUP
                        }
                    }
                    if sess.hit_rects.iter().any(|h| h.contains(xf, yf)) {
                        return; // handled on LBUTTONUP
                    }
                    if sess.open_menu != OpenMenu::None {
                        sess.open_menu = OpenMenu::None;
                        sess.resize_pinned_window_if_needed();
                        sess.render();
                        return;
                    }

                    if sess.pinned {
                        let mut screen_pt = POINT { x: 0, y: 0 };
                        unsafe { GetCursorPos(&mut screen_pt) };
                        sess.drag_mode = DragMode::MovePinnedWindow;
                        sess.drag_start = screen_pt;
                        sess.drag_orig_win = (sess.win_x, sess.win_y);
                        sess.drag_moved = false;
                        need_capture = true;
                        return;
                    }

                    // Overlay mode: check 8 handles -> move inside -> draw new selection
                    if let Some(hm) = sess.hit_test_handle(xf, yf) {
                        sess.drag_mode = hm;
                        sess.drag_start = POINT { x, y };
                        sess.drag_orig_sel = (sess.sel_x, sess.sel_y, sess.sel_w, sess.sel_h);
                        sess.drag_moved = false;
                        need_capture = true;
                        return;
                    }
                    if sess.has_selection
                        && x >= sess.sel_x
                        && x <= sess.sel_x + sess.sel_w
                        && y >= sess.sel_y
                        && y <= sess.sel_y + sess.sel_h
                    {
                        sess.drag_mode = DragMode::MoveSelection;
                        sess.drag_start = POINT { x, y };
                        sess.drag_orig_sel = (sess.sel_x, sess.sel_y, sess.sel_w, sess.sel_h);
                        sess.drag_moved = false;
                        need_capture = true;
                        return;
                    }
                    // Clicking inside toolbar / compare / drawer doesn't start a new selection
                    let (tl, tt, tr, tb) = sess.toolbar_rect;
                    if sess.has_selection && xf >= tl && xf <= tr && yf >= tt && yf <= tb {
                        return;
                    }
                    if let Some((cl, ct, cr, cb)) = sess.compare_rect {
                        if xf >= cl && xf <= cr && yf >= ct && yf <= cb {
                            return;
                        }
                    }
                    if let Some((dl, dt, dr, db)) = sess.drawer_rect {
                        if xf >= dl && xf <= dr && yf >= dt && yf <= db {
                            return;
                        }
                    }

                    // Start fresh selection box
                    sess.drag_mode = DragMode::NewSelection;
                    sess.drag_start = POINT { x, y };
                    sess.has_selection = true;
                    sess.sel_x = x;
                    sess.sel_y = y;
                    sess.sel_w = 1;
                    sess.sel_h = 1;
                    sess.drag_moved = false;
                    need_capture = true;
                    sess.render();
                }
            });
            if need_capture {
                unsafe { SetCapture(hwnd) };
            }
            0
        }
        WM_MOUSEMOVE => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let xf = x as f32;
            let yf = y as f32;

            let need_track = SESSION.with(|cell| {
                let Ok(mut guard) = cell.try_borrow_mut() else {
                    return false;
                };
                if let Some(sess) = guard.as_mut() {
                    let track = !sess.tracking_mouse_leave;
                    if track {
                        sess.tracking_mouse_leave = true;
                    }
                    if sess.drag_mode == DragMode::MovePinnedWindow {
                        let mut pt = POINT { x: 0, y: 0 };
                        unsafe { GetCursorPos(&mut pt) };
                        let raw_x = sess.drag_orig_win.0 + (pt.x - sess.drag_start.x);
                        let raw_y = sess.drag_orig_win.1 + (pt.y - sess.drag_start.y);
                        let (wl, wt, wr, wb) = get_monitor_work_area_for_point(pt);
                        let (nx, ny) = clamp_rect_to_work_area(
                            raw_x,
                            raw_y,
                            sess.win_w,
                            sess.win_h,
                            wl,
                            wt,
                            wr,
                            wb,
                        );
                        if nx != sess.win_x || ny != sess.win_y {
                            sess.win_x = nx;
                            sess.win_y = ny;
                            sess.drag_moved = true;
                            unsafe {
                                SetWindowPos(
                                    hwnd,
                                    null_mut(),
                                    nx,
                                    ny,
                                    0,
                                    0,
                                    SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOZORDER,
                                );
                            }
                            let should_refresh = sess.last_drag_glass_render.is_none_or(|t| {
                                t.elapsed() >= Duration::from_millis(DRAG_GLASS_THROTTLE_MS)
                            });
                            if should_refresh {
                                sess.last_drag_glass_render = Some(Instant::now());
                                sess.render();
                            }
                        }
                        return track;
                    }

                    if sess.drag_mode != DragMode::None {
                        let dx = x - sess.drag_start.x;
                        let dy = y - sess.drag_start.y;
                        if dx.abs() > 2 || dy.abs() > 2 {
                            sess.drag_moved = true;
                        }
                        let (ox, oy, ow, oh) = sess.drag_orig_sel;
                        match sess.drag_mode {
                            DragMode::NewSelection => {
                                let lx = sess.drag_start.x.min(x).clamp(0, sess.win_w - 1);
                                let rx = sess.drag_start.x.max(x).clamp(0, sess.win_w);
                                let ty = sess.drag_start.y.min(y).clamp(0, sess.win_h - 1);
                                let by = sess.drag_start.y.max(y).clamp(0, sess.win_h);
                                sess.sel_x = lx;
                                sess.sel_y = ty;
                                sess.sel_w = (rx - lx).max(1);
                                sess.sel_h = (by - ty).max(1);
                            }
                            DragMode::MoveSelection => {
                                sess.sel_x = (ox + dx).clamp(0, (sess.win_w - ow).max(0));
                                sess.sel_y = (oy + dy).clamp(0, (sess.win_h - oh).max(0));
                            }
                            DragMode::ResizeNW | DragMode::ResizeN | DragMode::ResizeNE
                            | DragMode::ResizeE | DragMode::ResizeSE | DragMode::ResizeS
                            | DragMode::ResizeSW | DragMode::ResizeW => {
                                let mut l = ox;
                                let mut t = oy;
                                let mut r = ox + ow;
                                let mut b = oy + oh;
                                if matches!(sess.drag_mode, DragMode::ResizeNW | DragMode::ResizeW | DragMode::ResizeSW) {
                                    l = (ox + dx).clamp(0, r - MIN_SEL);
                                }
                                if matches!(sess.drag_mode, DragMode::ResizeNE | DragMode::ResizeE | DragMode::ResizeSE) {
                                    r = (ox + ow + dx).clamp(l + MIN_SEL, sess.win_w);
                                }
                                if matches!(sess.drag_mode, DragMode::ResizeNW | DragMode::ResizeN | DragMode::ResizeNE) {
                                    t = (oy + dy).clamp(0, b - MIN_SEL);
                                }
                                if matches!(sess.drag_mode, DragMode::ResizeSW | DragMode::ResizeS | DragMode::ResizeSE) {
                                    b = (oy + oh + dy).clamp(t + MIN_SEL, sess.win_h);
                                }
                                sess.sel_x = l;
                                sess.sel_y = t;
                                sess.sel_w = (r - l).max(MIN_SEL);
                                sess.sel_h = (b - t).max(MIN_SEL);
                            }
                            _ => {}
                        }
                        sess.render();
                        return track;
                    }

                    // Hover feedback for toolbar buttons & open menu
                    let mut dirty = false;
                    let next_menu_hov = sess.menu_rect.and_then(|(ml, mt, mr, mb)| {
                        if xf >= ml && xf <= mr && yf >= mt && yf <= mb {
                            let idx = ((yf - mt - 5.0) / 26.0).floor() as isize;
                            if idx >= 0 && (idx as usize) < sess.menu_items.len() {
                                return Some(idx as usize);
                            }
                        }
                        None
                    });
                    if next_menu_hov != sess.hovered_menu_idx {
                        sess.hovered_menu_idx = next_menu_hov;
                        dirty = true;
                    }
                    let next_btn = if next_menu_hov.is_some() {
                        None
                    } else {
                        sess.hit_rects.iter().find(|h| h.contains(xf, yf)).map(|h| h.id)
                    };
                    if next_btn != sess.hovered_btn {
                        sess.hovered_btn = next_btn;
                        dirty = true;
                    }
                    if dirty {
                        sess.render();
                    }
                    return track;
                }
                false
            });
            if need_track {
                unsafe {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: core::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&mut tme);
                }
            }
            0
        }
        WM_MOUSELEAVE => {
            SESSION.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(sess) = guard.as_mut() {
                        sess.tracking_mouse_leave = false;
                        if sess.hovered_btn.take().is_some() || sess.hovered_menu_idx.take().is_some() {
                            sess.render();
                        }
                    }
                }
            });
            0
        }
        WM_LBUTTONUP => {
            let x = (lparam & 0xFFFF) as i16 as f32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as f32;
            unsafe { ReleaseCapture() };

            let mut should_close = false;
            let mut should_restart = false;

            SESSION.with(|cell| {
                let Ok(mut guard) = cell.try_borrow_mut() else {
                    return;
                };
                if let Some(sess) = guard.as_mut() {
                    if sess.drag_mode != DragMode::None {
                        let mode = sess.drag_mode;
                        let moved = sess.drag_moved;
                        sess.drag_mode = DragMode::None;

                        if mode == DragMode::MovePinnedWindow {
                            if moved {
                                sess.last_drag_glass_render = Some(Instant::now());
                                sess.render();
                            }
                            return;
                        }
                        if mode == DragMode::NewSelection && (sess.sel_w < MIN_SEL || sess.sel_h < MIN_SEL) {
                            if sess.crop_bgra.is_empty() {
                                sess.has_selection = false;
                            }
                            sess.render();
                            return;
                        }
                        if moved || mode == DragMode::NewSelection {
                            if let Some((cw, ch, bgra)) = crop_bgra(
                                &sess.raw_bgra,
                                sess.raw_w,
                                sess.raw_h,
                                sess.sel_x,
                                sess.sel_y,
                                sess.sel_x + sess.sel_w,
                                sess.sel_y + sess.sel_h,
                            ) {
                                sess.crop_w = cw;
                                sess.crop_h = ch;
                                sess.crop_bgra = bgra;
                                sess.cached_ocr_blocks.clear();
                                sess.blocks.clear();
                                sess.translated_text.clear();
                                sess.original_text.clear();
                                sess.start_ocr_and_translate(None, false);
                            }
                        }
                        sess.render();
                        return;
                    }

                    // Menu item click
                    if let Some((ml, mt, mr, mb)) = sess.menu_rect {
                        if x >= ml && x <= mr && y >= mt && y <= mb {
                            let idx = ((y - mt - 5.0) / 26.0).floor() as isize;
                            if idx >= 0 && (idx as usize) < sess.menu_items.len() {
                                let chosen = sess.menu_items[idx as usize].0.clone();
                                let menu = sess.open_menu;
                                sess.open_menu = OpenMenu::None;
                                sess.hovered_menu_idx = None;
                                match menu {
                                    OpenMenu::SourceLang => {
                                        sess.source_lang = chosen;
                                        sess.cached_ocr_blocks.clear();
                                        sess.blocks.clear();
                                        sess.start_ocr_and_translate(None, false);
                                    }
                                    OpenMenu::TargetLang => {
                                        sess.target_lang = chosen.clone();
                                        persist_translate_target_lang(&chosen);
                                        // Reuse cached OCR blocks directly without re-running WinRT OCR!
                                        sess.start_ocr_and_translate(Some("standard"), true);
                                    }
                                    OpenMenu::ExtractMode => {
                                        sess.extract_trans_mode = chosen == "trans";
                                        sess.open_extract_drawer();
                                    }
                                    OpenMenu::None => {}
                                }
                                sess.resize_pinned_window_if_needed();
                                sess.render();
                                return;
                            }
                        }
                    }

                    // Toolbar / Panel button click
                    if let Some(btn) = sess.hit_rects.iter().find(|h| h.contains(x, y)).map(|h| h.id) {
                        let (cl, rs) = handle_button_click(sess, btn);
                        should_close = cl;
                        should_restart = rs;
                        if !should_close {
                            sess.render();
                        }
                    }
                }
            });

            if should_close {
                close_session();
            }
            if should_restart {
                let m = crate::config::probe_desktop_metrics();
                ScreenshotTranslateManager::trigger(&m);
            }
            0
        }
        WM_RBUTTONUP => {
            let x = (lparam & 0xFFFF) as i16 as f32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as f32;
            let mut action = 0u8; // 0 = none, 1 = close, 2 = recapture
            SESSION.with(|cell| {
                if let Ok(guard) = cell.try_borrow() {
                    if let Some(sess) = guard.as_ref() {
                        if let Some(h) = sess.hit_rects.iter().find(|h| h.contains(x, y)) {
                            if h.id == BtnId::Retranslate {
                                action = 2;
                                return;
                            }
                        }
                        if !sess.pinned {
                            action = 1;
                        }
                    }
                }
            });
            if action == 1 {
                close_session();
            } else if action == 2 {
                close_session();
                let m = crate::config::probe_desktop_metrics();
                ScreenshotTranslateManager::trigger(&m);
            }
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

pub struct ScreenshotTranslateManager;

impl ScreenshotTranslateManager {
    pub fn sync(
        ai: &AiConfig,
        tr: &TranslateHotkeyConfig,
        glass: Option<&Arc<NativeGlassLib>>,
    ) {
        TR_CFG_CACHE.with(|c| {
            if let Ok(mut g) = c.try_borrow_mut() {
                *g = (ai.clone(), tr.clone());
            }
        });
        GLASS_CACHE.with(|c| {
            if let Ok(mut g) = c.try_borrow_mut() {
                *g = glass.cloned();
            }
        });
    }

    pub fn trigger(_metrics: &DesktopGridMetrics) {
        let already_open = SESSION.with(|c| c.try_borrow().ok().is_some_and(|g| g.is_some()));
        if already_open {
            close_session();
            return;
        }
        let Some(glass) = GLASS_CACHE
            .with(|c| c.borrow().clone())
            .or_else(|| NativeGlassLib::try_load().map(Arc::new))
        else {
            return;
        };

        ensure_window_class();
        let Some((vx, vy, vw, vh, raw_bgra)) = capture_virtual_screen_bgra() else {
            return;
        };
        let dim_bgra = make_dimmed_copy(&raw_bgra);

        let hinst = unsafe { GetModuleHandleW(null()) };
        let cls = to_wide_z("DeskPilot.RustYoudaoTranslate");
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                cls.as_ptr(),
                to_wide_z("DeskPilot 截屏翻译").as_ptr(),
                WS_POPUP,
                vx,
                vy,
                vw,
                vh,
                null_mut(),
                null_mut(),
                hinst,
                null(),
            )
        };
        if hwnd.is_null() {
            return;
        }
        let dcomp_host = glass.create_dcomp_host(hwnd);
        if dcomp_host.is_null() {
            unsafe { DestroyWindow(hwnd) };
            return;
        }

        let (_, tr_cfg) = load_fresh_translate_config();
        let src_lang = if tr_cfg.source_lang.is_empty() {
            "auto".to_string()
        } else {
            tr_cfg.source_lang
        };
        let dst_lang = if tr_cfg.target_lang.is_empty() {
            "zh".to_string()
        } else {
            tr_cfg.target_lang
        };

        SESSION.with(|cell| {
            let mut sess = TranslateSession {
                hwnd,
                dcomp_host,
                glass,
                win_x: vx,
                win_y: vy,
                win_w: vw,
                win_h: vh,
                raw_bgra,
                dim_bgra,
                raw_w: vw,
                raw_h: vh,
                crop_bgra: Vec::new(),
                crop_w: 0,
                crop_h: 0,
                has_selection: false,
                sel_x: 0,
                sel_y: 0,
                sel_w: 0,
                sel_h: 0,
                drag_mode: DragMode::None,
                drag_start: POINT { x: 0, y: 0 },
                drag_orig_sel: (0, 0, 0, 0),
                drag_orig_win: (vx, vy),
                drag_moved: false,
                pinned: false,
                pinned_topmost: true,
                source_lang: src_lang,
                target_lang: dst_lang,
                detected_lang: String::new(),
                show_overlay_image: true,
                compare_enabled: false,
                extract_trans_mode: false,
                drawer_mode: DrawerMode::None,
                drawer_title: String::new(),
                drawer_text: String::new(),
                open_menu: OpenMenu::None,
                cached_ocr_blocks: Vec::new(),
                blocks: Vec::new(),
                original_text: String::new(),
                translated_text: String::new(),
                error_text: String::new(),
                is_busy: false,
                loading_phase: 0.0,
                compare_scroll: 0.0,
                drawer_scroll: 0.0,
                toast_text: String::new(),
                hovered_btn: None,
                hovered_menu_idx: None,
                tracking_mouse_leave: false,
                last_drag_glass_render: None,
                hit_rects: Vec::with_capacity(24),
                toolbar_rect: (0.0, 0.0, 0.0, 0.0),
                compare_rect: None,
                drawer_rect: None,
                menu_rect: None,
                menu_items: Vec::new(),
                pending_tr: Arc::new(Mutex::new(None)),
                pending_ai: Arc::new(Mutex::new(None)),
                glass_plates: GlassPlateBank::default(),
            };
            sess.render();
            if let Ok(mut guard) = cell.try_borrow_mut() {
                *guard = Some(sess);
            }
        });

        unsafe {
            SetWindowPos(hwnd, HWND_TOPMOST, vx, vy, vw, vh, SWP_SHOWWINDOW);
            ShowWindow(hwnd, SW_SHOW);
            SetForegroundWindow(hwnd);
        }
    }

    pub fn destroy() {
        close_session();
    }
}


#[cfg(test)]
mod tests;
