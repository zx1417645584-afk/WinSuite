//! Native-grade Chinese IME (IMM32) + DirectWrite single-line text input widget for `deskpilot-console`.
//!
//! Features:
//! - Full UTF-8 char-boundary-safe editing (ASCII, CJK BMP, Emoji & CJK Extension B surrogate pairs).
//! - Exact UTF-8 byte <-> UTF-16 code-unit conversion (`utf8_byte_to_utf16_pos`, `utf16_pos_to_utf8_byte`)
//!   for DirectWrite `IDWriteTextLayout::HitTestPoint` / `HitTestTextPosition` & IMM32 cursor offsets.
//! - Native Win32 IMM32 candidate & composition window anchoring directly below the caret
//!   (`ImmGetContext` / `ImmSetCompositionWindow` / `ImmSetCandidateWindow` / `ImmReleaseContext` RAII).
//! - Safe RAII Win32 UTF-16 clipboard (`CF_UNICODETEXT`) read/write with `GlobalSize` bounds guard.
//! - Up to 32-step undo stack, `Ctrl+A/C/V/X/Z`, horizontal scroll-to-caret, selection highlight,
//!   inline IME pre-edit underline, and blinking 1.5px caret.

use std::ffi::c_void;

use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND, POINT, RECT};
use windows::Win32::Graphics::DirectWrite::IDWriteTextLayout;
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows::Win32::UI::Input::Ime::{
    CANDIDATEFORM, CFS_CANDIDATEPOS, CFS_EXCLUDE, CFS_POINT, COMPOSITIONFORM, GCS_COMPSTR,
    GCS_CURSORPOS, GCS_RESULTSTR, HIMC, IACE_DEFAULT, IME_COMPOSITION_STRING,
    ImmAssociateContextEx, ImmGetCompositionStringW, ImmGetContext, ImmReleaseContext,
    ImmSetCandidateWindow, ImmSetCompositionWindow,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    VK_BACK, VK_DELETE, VK_END, VK_HOME, VK_LEFT, VK_RIGHT,
};

use crate::layout::Rect;
use crate::renderer::{D2DRenderer, FontWeight, FramePainter, TextAlign, TextStyle, VerticalAlign};
use crate::theme::ThemePalette;

/// Win32 `CF_UNICODETEXT` clipboard format identifier.
const CF_UNICODETEXT: u32 = 13;

/// Maximum undo history entries retained per [`TextInputState`].
pub const MAX_UNDO_STEPS: usize = 32;

/// Default horizontal inner padding inside the input box in DIP.
pub const INPUT_PAD_X: f32 = 10.0;

/// Win32 `ISC_SHOWUICOMPOSITIONWINDOW` flag stripped on `WM_IME_SETCONTEXT` so our inline
/// Direct2D underlined pre-edit renders cleanly without a floating legacy Win32 composition box.
pub const ISC_SHOWUICOMPOSITIONWINDOW: isize = 0x8000_0000u32 as isize;

const VK_A: u16 = 0x41;
const VK_C: u16 = 0x43;
const VK_V: u16 = 0x56;
const VK_X: u16 = 0x58;
const VK_Z: u16 = 0x5A;

// ---------------------------------------------------------------------------
// RAII Guards (IMM32 & Win32 Clipboard)
// ---------------------------------------------------------------------------

struct ImmContextGuard {
    hwnd: HWND,
    himc: HIMC,
}

impl ImmContextGuard {
    fn acquire(hwnd: HWND) -> Option<Self> {
        if hwnd.0.is_null() {
            return None;
        }
        let himc = unsafe { ImmGetContext(hwnd) };
        if himc.0.is_null() {
            None
        } else {
            Some(Self { hwnd, himc })
        }
    }
}

impl Drop for ImmContextGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = ImmReleaseContext(self.hwnd, self.himc);
        }
    }
}

struct ClipboardGuard;

impl ClipboardGuard {
    fn open(hwnd: HWND) -> Option<Self> {
        let owner = if hwnd.0.is_null() { None } else { Some(hwnd) };
        unsafe { OpenClipboard(owner).ok()? };
        Some(Self)
    }
}

impl Drop for ClipboardGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

struct GlobalLockGuard {
    hmem: HGLOBAL,
    ptr: *mut c_void,
}

impl GlobalLockGuard {
    fn lock(hmem: HGLOBAL) -> Option<Self> {
        if hmem.0.is_null() {
            return None;
        }
        let ptr = unsafe { GlobalLock(hmem) };
        if ptr.is_null() {
            None
        } else {
            Some(Self { hmem, ptr })
        }
    }
}

impl Drop for GlobalLockGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = GlobalUnlock(self.hmem);
        }
    }
}

// ---------------------------------------------------------------------------
// Win32 Clipboard Helpers (`CF_UNICODETEXT`)
// ---------------------------------------------------------------------------

/// Safely reads UTF-16 `CF_UNICODETEXT` from the Win32 clipboard using RAII guards.
pub fn read_clipboard_text(hwnd: HWND) -> Option<String> {
    let _clip = ClipboardGuard::open(hwnd)?;
    let handle = unsafe { GetClipboardData(CF_UNICODETEXT).ok()? };
    if handle.0.is_null() {
        return None;
    }
    let hmem = HGLOBAL(handle.0);
    let byte_size = unsafe { GlobalSize(hmem) };
    if byte_size < 2 {
        return Some(String::new());
    }
    let lock = GlobalLockGuard::lock(hmem)?;
    let max_u16 = byte_size / 2;
    let slice = unsafe { std::slice::from_raw_parts(lock.ptr as *const u16, max_u16) };
    let nul_pos = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
    Some(String::from_utf16_lossy(&slice[..nul_pos]))
}

/// Safely writes UTF-16 `CF_UNICODETEXT` to the Win32 clipboard using RAII guards.
pub fn write_clipboard_text(hwnd: HWND, text: &str) -> bool {
    let mut utf16: Vec<u16> = text.encode_utf16().collect();
    utf16.push(0);
    let byte_len = utf16.len() * std::mem::size_of::<u16>();

    let Some(_clip) = ClipboardGuard::open(hwnd) else {
        return false;
    };
    if unsafe { EmptyClipboard() }.is_err() {
        return false;
    }
    let Ok(hmem) = (unsafe { GlobalAlloc(GMEM_MOVEABLE, byte_len) }) else {
        return false;
    };

    {
        let Some(lock) = GlobalLockGuard::lock(hmem) else {
            unsafe {
                let _ = GlobalFree(Some(hmem));
            }
            return false;
        };
        unsafe {
            std::ptr::copy_nonoverlapping(utf16.as_ptr(), lock.ptr as *mut u16, utf16.len());
        }
    }

    if unsafe { SetClipboardData(CF_UNICODETEXT, Some(HANDLE(hmem.0))) }.is_err() {
        unsafe {
            let _ = GlobalFree(Some(hmem));
        }
        return false;
    }
    true
}

// ---------------------------------------------------------------------------
// IMM32 Helpers
// ---------------------------------------------------------------------------

/// Strips `ISC_SHOWUICOMPOSITIONWINDOW` from `WM_IME_SETCONTEXT`'s `lparam` before forwarding
/// to `DefWindowProcW`, keeping the inline Direct2D pre-edit underline unobscured.
#[inline]
pub const fn strip_ime_composition_window_flag(lparam: isize) -> isize {
    lparam & !ISC_SHOWUICOMPOSITIONWINDOW
}

/// Explicitly associates the default system IME context with `hwnd`.
pub fn enable_ime_for_window(hwnd: HWND) -> bool {
    if hwnd.0.is_null() {
        return false;
    }
    unsafe { ImmAssociateContextEx(hwnd, HIMC::default(), IACE_DEFAULT).as_bool() }
}

/// Positions both the IMM32 composition window (`CFS_POINT`) and candidate popup
/// (`CFS_EXCLUDE` with `CFS_CANDIDATEPOS` fallback) directly beneath the caret in physical pixels.
pub fn position_ime_windows(hwnd: HWND, caret_x: i32, caret_y: i32, line_h: i32) {
    let Some(ctx) = ImmContextGuard::acquire(hwnd) else {
        return;
    };
    let h = line_h.max(1);
    let below_y = caret_y.saturating_add(h);
    let exclude_rect = RECT {
        left: caret_x,
        top: caret_y,
        right: caret_x.saturating_add(2),
        bottom: below_y,
    };

    let comp_form = COMPOSITIONFORM {
        dwStyle: CFS_POINT,
        ptCurrentPos: POINT {
            x: caret_x,
            y: below_y,
        },
        rcArea: exclude_rect,
    };
    unsafe {
        let _ = ImmSetCompositionWindow(ctx.himc, &comp_form);
    }

    let cand_exclude = CANDIDATEFORM {
        dwIndex: 0,
        dwStyle: CFS_EXCLUDE,
        ptCurrentPos: POINT {
            x: caret_x,
            y: below_y,
        },
        rcArea: exclude_rect,
    };
    let ok = unsafe { ImmSetCandidateWindow(ctx.himc, &cand_exclude) };
    if !ok.as_bool() {
        let cand_pos = CANDIDATEFORM {
            dwIndex: 0,
            dwStyle: CFS_CANDIDATEPOS,
            ptCurrentPos: POINT {
                x: caret_x,
                y: below_y,
            },
            rcArea: exclude_rect,
        };
        unsafe {
            let _ = ImmSetCandidateWindow(ctx.himc, &cand_pos);
        }
    }
}

unsafe fn read_imm_string(himc: HIMC, index: IME_COMPOSITION_STRING) -> Option<String> {
    let byte_len = unsafe { ImmGetCompositionStringW(himc, index, None, 0) };
    if byte_len < 0 {
        return None;
    }
    if byte_len == 0 {
        return Some(String::new());
    }
    let u16_len = (byte_len as usize) / 2;
    let mut buf = vec![0u16; u16_len];
    let written = unsafe {
        ImmGetCompositionStringW(
            himc,
            index,
            Some(buf.as_mut_ptr() as *mut c_void),
            (u16_len * 2) as u32,
        )
    };
    if written < 0 {
        return None;
    }
    let actual_u16 = ((written as usize) / 2).min(buf.len());
    let slice = &buf[..actual_u16];
    let trimmed_len = slice.iter().rposition(|&c| c != 0).map_or(0, |i| i + 1);
    Some(String::from_utf16_lossy(&slice[..trimmed_len]))
}

// ---------------------------------------------------------------------------
// UTF-8 <-> UTF-16 Offset Conversions (Critical for CJK & Surrogate Pairs)
// ---------------------------------------------------------------------------

/// Clamps `byte_idx` downward to the nearest valid UTF-8 char boundary in `text`.
#[inline]
pub fn clamp_char_boundary(text: &str, byte_idx: usize) -> usize {
    let mut i = byte_idx.min(text.len());
    while i > 0 && !text.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// Converts a UTF-8 byte offset in `text` to the corresponding UTF-16 code-unit offset
/// expected by DirectWrite (`IDWriteTextLayout::HitTestTextPosition`) and Win32 IMM32.
///
/// If `byte_idx` is not on a UTF-8 char boundary or exceeds `text.len()`, it is safely
/// clamped downward to a valid char boundary first.
pub fn utf8_byte_to_utf16_pos(text: &str, byte_idx: usize) -> u32 {
    let clamped = clamp_char_boundary(text, byte_idx);
    text[..clamped]
        .chars()
        .map(|ch| ch.len_utf16() as u32)
        .sum()
}

/// Converts a DirectWrite / Win32 UTF-16 code-unit offset back to a valid UTF-8 byte offset
/// in `text`.
///
/// Always returns a valid UTF-8 `is_char_boundary` index in `0..=text.len()`. If `utf16_pos`
/// lands inside a UTF-16 surrogate pair (e.g. an Emoji or CJK Extension B character), it snaps
/// cleanly to that character's starting UTF-8 byte boundary.
pub fn utf16_pos_to_utf8_byte(text: &str, utf16_pos: u32) -> usize {
    let mut acc: u32 = 0;
    for (byte_idx, ch) in text.char_indices() {
        if acc >= utf16_pos {
            return byte_idx;
        }
        let len16 = ch.len_utf16() as u32;
        if acc + len16 > utf16_pos {
            // Landed mid-surrogate pair: snap to valid char start boundary.
            return byte_idx;
        }
        acc += len16;
    }
    text.len()
}

#[inline]
fn prev_char_boundary(text: &str, byte_idx: usize) -> usize {
    let i = clamp_char_boundary(text, byte_idx);
    if i == 0 {
        return 0;
    }
    text[..i]
        .char_indices()
        .next_back()
        .map_or(0, |(pos, _)| pos)
}

#[inline]
fn next_char_boundary(text: &str, byte_idx: usize) -> usize {
    let i = clamp_char_boundary(text, byte_idx);
    if i >= text.len() {
        return text.len();
    }
    text[i..]
        .chars()
        .next()
        .map_or(text.len(), |ch| i + ch.len_utf8())
}

fn truncate_to_chars(s: &str, max_chars: usize) -> &str {
    match s.char_indices().nth(max_chars) {
        Some((byte_idx, _)) => &s[..byte_idx],
        None => s,
    }
}

/// Strips line breaks (`\r`, `\n`) and control characters for single-line input fields.
fn filter_single_line(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if !ch.is_control() {
            out.push(ch);
        }
    }
    out
}

/// Fallback width estimate in DIP when no DirectWrite layout is available (e.g. headless tests).
fn estimate_text_width_dip(s: &str, font_size: f32) -> f32 {
    let mut w = 0.0_f32;
    for ch in s.chars() {
        if ch.is_ascii_whitespace() {
            w += font_size * 0.32;
        } else if ch.is_ascii() {
            w += font_size * 0.56;
        } else {
            w += font_size * 1.0;
        }
    }
    w
}

/// Fallback x-to-byte hit-testing when no DirectWrite layout is available.
fn estimate_hit_test_byte(s: &str, local_x: f32, font_size: f32) -> usize {
    if local_x <= 0.0 || s.is_empty() {
        return 0;
    }
    let mut acc = 0.0_f32;
    for (byte_idx, ch) in s.char_indices() {
        let cw = if ch.is_ascii_whitespace() {
            font_size * 0.32
        } else if ch.is_ascii() {
            font_size * 0.56
        } else {
            font_size * 1.0
        };
        if local_x < acc + cw * 0.5 {
            return byte_idx;
        }
        acc += cw;
    }
    s.len()
}

// ---------------------------------------------------------------------------
// TextInputState
// ---------------------------------------------------------------------------

/// Native-grade single-line Chinese IME & DirectWrite text input state.
#[derive(Debug, Clone)]
pub struct TextInputState {
    pub text: String,
    pub placeholder: String,
    pub cursor_byte: usize,
    pub anchor_byte: usize,
    pub scroll_x: f32,
    pub focused: bool,
    pub ime_composing: bool,
    pub ime_preedit: String,
    pub ime_preedit_cursor: usize,
    pub caret_blink_sec: f32,
    pub dragging_select: bool,
    pub max_chars: Option<usize>,
    pub undo_stack: Vec<(String, usize)>,
    high_surrogate: Option<u16>,
    last_caret_x: f32,
    last_font_size: f32,
    caret_x_dirty: bool,
}

impl Default for TextInputState {
    fn default() -> Self {
        Self::new("")
    }
}

impl TextInputState {
    /// Creates an empty text input with the given placeholder text.
    pub fn new(placeholder: impl Into<String>) -> Self {
        Self {
            text: String::new(),
            placeholder: placeholder.into(),
            cursor_byte: 0,
            anchor_byte: 0,
            scroll_x: 0.0,
            focused: false,
            ime_composing: false,
            ime_preedit: String::new(),
            ime_preedit_cursor: 0,
            caret_blink_sec: 0.0,
            dragging_select: false,
            max_chars: None,
            undo_stack: Vec::new(),
            high_surrogate: None,
            last_caret_x: 0.0,
            last_font_size: 13.0,
            caret_x_dirty: true,
        }
    }

    /// Creates a pre-populated text input with the caret placed at the end.
    pub fn with_text(text: impl Into<String>, placeholder: impl Into<String>) -> Self {
        let mut s = Self::new(placeholder);
        let initial = filter_single_line(&text.into());
        let len = initial.len();
        s.text = initial;
        s.cursor_byte = len;
        s.anchor_byte = len;
        s.caret_x_dirty = true;
        s
    }

    /// Sets an optional Unicode scalar (`char`) length cap.
    pub fn with_max_chars(mut self, max_chars: usize) -> Self {
        self.max_chars = Some(max_chars);
        self
    }

    /// Replaces the entire buffer, placing the caret at the end and clearing selection & IME pre-edit.
    pub fn set_text(&mut self, text: impl Into<String>) {
        let filtered = filter_single_line(&text.into());
        let final_text = if let Some(limit) = self.max_chars {
            truncate_to_chars(&filtered, limit).to_string()
        } else {
            filtered
        };
        let len = final_text.len();
        self.text = final_text;
        self.cursor_byte = len;
        self.anchor_byte = len;
        self.scroll_x = 0.0;
        self.ime_composing = false;
        self.ime_preedit.clear();
        self.ime_preedit_cursor = 0;
        self.high_surrogate = None;
        self.caret_x_dirty = true;
    }

    /// Clears the text buffer (recording an undo snapshot if non-empty).
    pub fn clear(&mut self) {
        if !self.text.is_empty() {
            self.push_undo();
        }
        self.text.clear();
        self.cursor_byte = 0;
        self.anchor_byte = 0;
        self.scroll_x = 0.0;
        self.ime_composing = false;
        self.ime_preedit.clear();
        self.ime_preedit_cursor = 0;
        self.high_surrogate = None;
        self.caret_blink_sec = 0.0;
        self.caret_x_dirty = true;
    }

    fn normalize_invariants(&mut self) {
        self.cursor_byte = clamp_char_boundary(&self.text, self.cursor_byte);
        self.anchor_byte = clamp_char_boundary(&self.text, self.anchor_byte);
        self.ime_preedit_cursor = clamp_char_boundary(&self.ime_preedit, self.ime_preedit_cursor);
    }

    fn push_undo(&mut self) {
        self.normalize_invariants();
        if let Some((last_text, last_cursor)) = self.undo_stack.last() {
            if *last_text == self.text && *last_cursor == self.cursor_byte {
                return;
            }
        }
        if self.undo_stack.len() >= MAX_UNDO_STEPS {
            self.undo_stack.remove(0);
        }
        self.undo_stack.push((self.text.clone(), self.cursor_byte));
    }

    /// Returns the ordered byte selection range `(start, end)` with `start < end`, or `None`.
    pub fn selection_range(&self) -> Option<(usize, usize)> {
        let a = clamp_char_boundary(&self.text, self.anchor_byte);
        let c = clamp_char_boundary(&self.text, self.cursor_byte);
        if a == c {
            None
        } else if a < c {
            Some((a, c))
        } else {
            Some((c, a))
        }
    }

    #[inline]
    pub fn has_selection(&self) -> bool {
        self.selection_range().is_some()
    }

    /// Returns the currently selected UTF-8 slice, or `""` when no selection is active.
    pub fn selected_text(&self) -> &str {
        match self.selection_range() {
            Some((start, end)) => &self.text[start..end],
            None => "",
        }
    }

    /// Selects the entire text buffer.
    pub fn select_all(&mut self) {
        self.normalize_invariants();
        self.anchor_byte = 0;
        self.cursor_byte = self.text.len();
        self.caret_blink_sec = 0.0;
        self.caret_x_dirty = true;
    }

    /// Deletes the active selection (if any) and positions the caret at the deleted span's start.
    pub fn delete_selection(&mut self) -> bool {
        self.normalize_invariants();
        let Some((start, end)) = self.selection_range() else {
            return false;
        };
        self.push_undo();
        self.text.replace_range(start..end, "");
        self.cursor_byte = start;
        self.anchor_byte = start;
        self.caret_blink_sec = 0.0;
        self.caret_x_dirty = true;
        true
    }

    /// Restores the most recent undo snapshot (up to 32 steps). Returns `true` if undone.
    pub fn undo(&mut self) -> bool {
        let Some((prev_text, prev_cursor)) = self.undo_stack.pop() else {
            return false;
        };
        self.text = prev_text;
        self.cursor_byte = clamp_char_boundary(&self.text, prev_cursor);
        self.anchor_byte = self.cursor_byte;
        self.ime_composing = false;
        self.ime_preedit.clear();
        self.ime_preedit_cursor = 0;
        self.caret_blink_sec = 0.0;
        self.caret_x_dirty = true;
        true
    }

    /// Inserts `s` at the caret (replacing any active selection), filtering line breaks and
    /// control characters, enforcing `max_chars`, and pushing an undo snapshot.
    pub fn insert_str(&mut self, s: &str) -> bool {
        self.normalize_invariants();
        let clean = filter_single_line(s);
        if clean.is_empty() {
            return false;
        }
        let (replace_start, replace_end) = self
            .selection_range()
            .unwrap_or((self.cursor_byte, self.cursor_byte));

        let to_insert: &str = if let Some(limit) = self.max_chars {
            let kept_chars = self.text[..replace_start].chars().count()
                + self.text[replace_end..].chars().count();
            let avail = limit.saturating_sub(kept_chars);
            if avail == 0 {
                if replace_start != replace_end {
                    return self.delete_selection();
                }
                return false;
            }
            truncate_to_chars(&clean, avail)
        } else {
            &clean
        };

        if to_insert.is_empty() && replace_start == replace_end {
            return false;
        }

        self.push_undo();
        self.text.replace_range(replace_start..replace_end, to_insert);
        self.cursor_byte = replace_start + to_insert.len();
        self.anchor_byte = self.cursor_byte;
        self.caret_blink_sec = 0.0;
        self.caret_x_dirty = true;
        true
    }

    /// Deletes the active selection or the single UTF-8 character immediately before the caret.
    pub fn backspace(&mut self) -> bool {
        self.normalize_invariants();
        if self.delete_selection() {
            return true;
        }
        if self.cursor_byte == 0 {
            return false;
        }
        let prev = prev_char_boundary(&self.text, self.cursor_byte);
        self.push_undo();
        self.text.replace_range(prev..self.cursor_byte, "");
        self.cursor_byte = prev;
        self.anchor_byte = prev;
        self.caret_blink_sec = 0.0;
        self.caret_x_dirty = true;
        true
    }

    /// Deletes the active selection or the single UTF-8 character immediately after the caret.
    pub fn delete(&mut self) -> bool {
        self.normalize_invariants();
        if self.delete_selection() {
            return true;
        }
        if self.cursor_byte >= self.text.len() {
            return false;
        }
        let next = next_char_boundary(&self.text, self.cursor_byte);
        self.push_undo();
        self.text.replace_range(self.cursor_byte..next, "");
        self.anchor_byte = self.cursor_byte;
        self.caret_blink_sec = 0.0;
        self.caret_x_dirty = true;
        true
    }

    /// Moves the caret one character left (or collapses selection to its start if `!shift`).
    pub fn move_left(&mut self, shift: bool) -> bool {
        self.normalize_invariants();
        let prev_c = self.cursor_byte;
        let prev_a = self.anchor_byte;
        if shift {
            self.cursor_byte = prev_char_boundary(&self.text, self.cursor_byte);
        } else if let Some((start, _)) = self.selection_range() {
            self.cursor_byte = start;
            self.anchor_byte = start;
        } else {
            self.cursor_byte = prev_char_boundary(&self.text, self.cursor_byte);
            self.anchor_byte = self.cursor_byte;
        }
        let changed = self.cursor_byte != prev_c || self.anchor_byte != prev_a;
        if changed {
            self.caret_blink_sec = 0.0;
            self.caret_x_dirty = true;
        }
        changed
    }

    /// Moves the caret one character right (or collapses selection to its end if `!shift`).
    pub fn move_right(&mut self, shift: bool) -> bool {
        self.normalize_invariants();
        let prev_c = self.cursor_byte;
        let prev_a = self.anchor_byte;
        if shift {
            self.cursor_byte = next_char_boundary(&self.text, self.cursor_byte);
        } else if let Some((_, end)) = self.selection_range() {
            self.cursor_byte = end;
            self.anchor_byte = end;
        } else {
            self.cursor_byte = next_char_boundary(&self.text, self.cursor_byte);
            self.anchor_byte = self.cursor_byte;
        }
        let changed = self.cursor_byte != prev_c || self.anchor_byte != prev_a;
        if changed {
            self.caret_blink_sec = 0.0;
            self.caret_x_dirty = true;
        }
        changed
    }

    /// Moves the caret to byte offset `0`.
    pub fn move_home(&mut self, shift: bool) -> bool {
        self.normalize_invariants();
        let prev_c = self.cursor_byte;
        let prev_a = self.anchor_byte;
        self.cursor_byte = 0;
        if !shift {
            self.anchor_byte = 0;
        }
        let changed = self.cursor_byte != prev_c || self.anchor_byte != prev_a;
        if changed {
            self.caret_blink_sec = 0.0;
            self.caret_x_dirty = true;
        }
        changed
    }

    /// Moves the caret to `text.len()`.
    pub fn move_end(&mut self, shift: bool) -> bool {
        self.normalize_invariants();
        let prev_c = self.cursor_byte;
        let prev_a = self.anchor_byte;
        self.cursor_byte = self.text.len();
        if !shift {
            self.anchor_byte = self.cursor_byte;
        }
        let changed = self.cursor_byte != prev_c || self.anchor_byte != prev_a;
        if changed {
            self.caret_blink_sec = 0.0;
            self.caret_x_dirty = true;
        }
        changed
    }

    /// Handles `WM_KEYDOWN` shortcuts (`Ctrl+A/C/V/X/Z`, `Backspace`, `Delete`,
    /// `Left/Right/Home/End`). Returns `true` if the key event was handled.
    pub fn handle_key_down(&mut self, vk: u16, ctrl: bool, shift: bool, hwnd: HWND) -> bool {
        self.normalize_invariants();
        self.high_surrogate = None;

        if ctrl {
            match vk {
                VK_A => {
                    self.select_all();
                    return true;
                }
                VK_C => {
                    let sel = self.selected_text();
                    let to_copy = if !sel.is_empty() {
                        sel
                    } else if !self.text.is_empty() {
                        &self.text
                    } else {
                        return false;
                    };
                    return write_clipboard_text(hwnd, to_copy);
                }
                VK_X => {
                    let sel = self.selected_text().to_string();
                    if sel.is_empty() {
                        return false;
                    }
                    let _ = write_clipboard_text(hwnd, &sel);
                    return self.delete_selection();
                }
                VK_V => {
                    if let Some(clip) = read_clipboard_text(hwnd) {
                        return self.insert_str(&clip);
                    }
                    return false;
                }
                VK_Z => {
                    return self.undo();
                }
                _ => {}
            }
        }

        match vk {
            v if v == VK_BACK.0 => self.backspace(),
            v if v == VK_DELETE.0 => self.delete(),
            v if v == VK_LEFT.0 => self.move_left(shift),
            v if v == VK_RIGHT.0 => self.move_right(shift),
            v if v == VK_HOME.0 => self.move_home(shift),
            v if v == VK_END.0 => self.move_end(shift),
            _ => false,
        }
    }

    /// Handles a decoded Unicode character (filtering out control characters).
    pub fn handle_char(&mut self, ch: char) -> bool {
        if ch.is_control() {
            return false;
        }
        let mut buf = [0u8; 4];
        let s = ch.encode_utf8(&mut buf);
        self.insert_str(s)
    }

    /// Handles raw Win32 `WM_CHAR` UTF-16 `wparam` code units with full surrogate pair decoding
    /// (Emoji & CJK Extension B).
    pub fn handle_wm_char(&mut self, wparam: usize) -> bool {
        let unit = (wparam & 0xFFFF) as u16;
        if (0xD800..=0xDBFF).contains(&unit) {
            self.high_surrogate = Some(unit);
            return false;
        }
        if (0xDC00..=0xDFFF).contains(&unit) {
            if let Some(hi) = self.high_surrogate.take() {
                let cp = 0x10000 + ((((hi as u32) - 0xD800) << 10) | ((unit as u32) - 0xDC00));
                if let Some(ch) = char::from_u32(cp) {
                    return self.handle_char(ch);
                }
            }
            return false;
        }
        self.high_surrogate = None;
        if let Some(ch) = char::from_u32(unit as u32) {
            self.handle_char(ch)
        } else {
            false
        }
    }

    /// Advances caret blink timer when focused. Returns `true` only when caret visibility toggles
    /// (approximately every 0.53s) so idle focused inputs avoid unnecessary 60Hz repaints.
    pub fn step_caret_blink(&mut self, dt_sec: f32) -> bool {
        if !self.focused || self.ime_composing {
            return false;
        }
        const HALF_PERIOD: f32 = 0.53;
        const FULL_PERIOD: f32 = HALF_PERIOD * 2.0;
        let was_visible = self.caret_blink_sec < HALF_PERIOD;
        self.caret_blink_sec = (self.caret_blink_sec + dt_sec.max(0.0)) % FULL_PERIOD;
        let now_visible = self.caret_blink_sec < HALF_PERIOD;
        was_visible != now_visible
    }

    // -----------------------------------------------------------------------
    // Native IMM32 Chinese IME Lifecycle
    // -----------------------------------------------------------------------

    /// Computes `(display_text, preedit_byte_range, caret_byte_in_display)` by splicing any active
    /// `ime_preedit` over the active selection or at `cursor_byte`.
    pub fn display_text_and_ranges(&self) -> (String, Option<(usize, usize)>, usize) {
        let cursor = clamp_char_boundary(&self.text, self.cursor_byte);
        if self.ime_preedit.is_empty() {
            return (self.text.clone(), None, cursor);
        }
        let (start, end) = self.selection_range().unwrap_or((cursor, cursor));
        let preedit_cur = clamp_char_boundary(&self.ime_preedit, self.ime_preedit_cursor);
        let mut full =
            String::with_capacity(self.text.len() - (end - start) + self.ime_preedit.len());
        full.push_str(&self.text[..start]);
        let ps = full.len();
        full.push_str(&self.ime_preedit);
        let pe = full.len();
        full.push_str(&self.text[end..]);
        (full, Some((ps, pe)), ps + preedit_cur)
    }

    fn current_caret_x_dip(&self) -> f32 {
        if !self.caret_x_dirty {
            return self.last_caret_x;
        }
        let (display, _, caret_byte) = self.display_text_and_ranges();
        estimate_text_width_dip(&display[..caret_byte], self.last_font_size)
    }

    fn anchor_ime_candidate_window(&self, hwnd: HWND, rect: Rect, dpi: f32) {
        if hwnd.0.is_null() {
            return;
        }
        let scale = dpi.max(48.0) / 96.0;
        let inner_left = rect.x + INPUT_PAD_X;
        let inner_right = (rect.right() - INPUT_PAD_X).max(inner_left);
        let caret_dip_x = (inner_left + self.current_caret_x_dip() - self.scroll_x)
            .clamp(inner_left, inner_right);
        let caret_phys_x = (caret_dip_x * scale).round() as i32;
        let caret_phys_y = (rect.y * scale).round() as i32;
        let line_phys_h = (rect.h.max(20.0) * scale).round() as i32;
        position_ime_windows(hwnd, caret_phys_x, caret_phys_y, line_phys_h);
    }

    /// Handles `WM_IME_STARTCOMPOSITION`: anchors both the composition and candidate windows
    /// directly beneath the current caret position.
    pub fn handle_ime_start(&mut self, hwnd: HWND, rect: Rect, dpi: f32) {
        self.normalize_invariants();
        self.ime_composing = true;
        self.caret_blink_sec = 0.0;
        self.anchor_ime_candidate_window(hwnd, rect, dpi);
    }

    /// Updates live pre-edit text & cursor directly (also useful for headless testing).
    pub fn set_ime_preedit(&mut self, preedit: &str, cursor_byte: usize) -> bool {
        let clamped = clamp_char_boundary(preedit, cursor_byte);
        let changed = self.ime_preedit != preedit
            || self.ime_preedit_cursor != clamped
            || self.ime_composing != !preedit.is_empty();
        self.ime_preedit.clear();
        self.ime_preedit.push_str(preedit);
        self.ime_preedit_cursor = clamped;
        self.ime_composing = !self.ime_preedit.is_empty();
        if changed {
            self.caret_blink_sec = 0.0;
            self.caret_x_dirty = true;
        }
        changed
    }

    /// Commits a finalized IME result string into `self.text` and clears any active pre-edit.
    pub fn commit_ime_result(&mut self, result: &str) -> bool {
        let had_preedit = !self.ime_preedit.is_empty() || self.ime_composing;
        self.ime_preedit.clear();
        self.ime_preedit_cursor = 0;
        self.ime_composing = false;
        let inserted = self.insert_str(result);
        if had_preedit {
            self.caret_x_dirty = true;
        }
        had_preedit || inserted
    }

    /// Handles `WM_IME_COMPOSITION`:
    /// - Reads `GCS_RESULTSTR` to commit finalized Chinese/CJK text and clear pre-edit.
    /// - Reads `GCS_COMPSTR` (and `GCS_CURSORPOS`) to update underlined inline pre-edit text.
    /// - Refreshes the candidate window anchor directly below the updated caret.
    ///
    /// Returns `true` when content or pre-edit changed (caller should suppress `DefWindowProcW`
    /// when `GCS_RESULTSTR` is set to avoid duplicate `WM_CHAR` insertion).
    pub fn handle_ime_composition(
        &mut self,
        hwnd: HWND,
        lparam: isize,
        rect: Rect,
        dpi: f32,
    ) -> bool {
        self.normalize_invariants();
        self.high_surrogate = None;
        let mut changed = false;

        if lparam == 0 {
            if !self.ime_preedit.is_empty() || self.ime_composing {
                self.ime_preedit.clear();
                self.ime_preedit_cursor = 0;
                self.ime_composing = false;
                self.caret_x_dirty = true;
                changed = true;
            }
            self.anchor_ime_candidate_window(hwnd, rect, dpi);
            return changed;
        }

        let Some(ctx) = ImmContextGuard::acquire(hwnd) else {
            return false;
        };

        let has_result = (lparam & (GCS_RESULTSTR.0 as isize)) != 0;
        let has_comp = (lparam & (GCS_COMPSTR.0 as isize)) != 0;
        let has_cursor = (lparam & (GCS_CURSORPOS.0 as isize)) != 0;

        if has_result {
            if let Some(res) = unsafe { read_imm_string(ctx.himc, GCS_RESULTSTR) } {
                if self.commit_ime_result(&res) {
                    changed = true;
                }
            } else if !self.ime_preedit.is_empty() || self.ime_composing {
                self.ime_preedit.clear();
                self.ime_preedit_cursor = 0;
                self.ime_composing = false;
                self.caret_x_dirty = true;
                changed = true;
            }
        }

        if has_comp {
            if let Some(comp) = unsafe { read_imm_string(ctx.himc, GCS_COMPSTR) } {
                let comp_cursor_byte = if has_cursor {
                    let pos = unsafe { ImmGetCompositionStringW(ctx.himc, GCS_CURSORPOS, None, 0) };
                    if pos >= 0 {
                        utf16_pos_to_utf8_byte(&comp, pos as u32)
                    } else {
                        comp.len()
                    }
                } else {
                    comp.len()
                };
                if self.set_ime_preedit(&comp, comp_cursor_byte) {
                    changed = true;
                }
            }
        } else if has_result && (!self.ime_preedit.is_empty() || self.ime_composing) {
            self.ime_preedit.clear();
            self.ime_preedit_cursor = 0;
            self.ime_composing = false;
            self.caret_x_dirty = true;
            changed = true;
        }

        drop(ctx);
        self.anchor_ime_candidate_window(hwnd, rect, dpi);
        changed
    }

    /// Handles `WM_IME_ENDCOMPOSITION` by clearing composition flags and pre-edit text.
    pub fn handle_ime_end(&mut self) {
        self.ime_composing = false;
        self.ime_preedit.clear();
        self.ime_preedit_cursor = 0;
        self.high_surrogate = None;
        self.caret_x_dirty = true;
    }

    // -----------------------------------------------------------------------
    // DirectWrite Exact Hit-Testing & Pointer Drag Selection
    // -----------------------------------------------------------------------

    fn input_text_style(font_size: f32) -> TextStyle {
        TextStyle::new(font_size)
            .with_weight(FontWeight::Regular)
            .with_align(TextAlign::Leading)
            .with_valign(VerticalAlign::Center)
            .with_wrap(false)
            .with_ellipsis(false)
    }

    /// Maps a local point `(local_x, local_y)` inside a DirectWrite `IDWriteTextLayout` to a
    /// guaranteed valid UTF-8 byte offset in `text`.
    pub fn hit_test_layout(
        layout: &IDWriteTextLayout,
        text: &str,
        local_x: f32,
        local_y: f32,
    ) -> usize {
        let utf16_pos = FramePainter::layout_hit_test_utf16(layout, local_x, local_y);
        utf16_pos_to_utf8_byte(text, utf16_pos)
    }

    /// Computes the DIP x-coordinate of `byte_offset` inside `layout`.
    pub fn caret_x_in_layout(
        layout: &IDWriteTextLayout,
        text: &str,
        byte_offset: usize,
    ) -> f32 {
        let utf16_pos = utf8_byte_to_utf16_pos(text, byte_offset);
        FramePainter::layout_caret_x(layout, utf16_pos)
    }

    fn hit_test_byte_with_renderer(
        &self,
        renderer: Option<&mut D2DRenderer>,
        rect: Rect,
        font_size: f32,
        px: f32,
        py: f32,
    ) -> usize {
        let inner = rect.inset(INPUT_PAD_X, 2.0);
        let local_x = px - inner.x + self.scroll_x;
        let local_y = (py - inner.y).clamp(0.0, inner.h.max(1.0));
        if let Some(ren) = renderer {
            let style = Self::input_text_style(font_size);
            if let Ok(layout) = ren.create_text_layout(&self.text, style, 100_000.0, inner.h) {
                return Self::hit_test_layout(&layout, &self.text, local_x, local_y);
            }
        }
        estimate_hit_test_byte(&self.text, local_x, font_size)
    }

    /// Handles left-button pointer down inside or outside `rect`.
    /// Focuses and positions the caret (or extends selection if `shift` is held) when inside `rect`.
    pub fn on_pointer_down(
        &mut self,
        renderer: Option<&mut D2DRenderer>,
        rect: Rect,
        font_size: f32,
        px: f32,
        py: f32,
        shift: bool,
    ) -> bool {
        self.normalize_invariants();
        if !rect.contains(px, py) {
            let was_focused = self.focused;
            self.focused = false;
            self.dragging_select = false;
            return was_focused;
        }
        self.focused = true;
        self.dragging_select = true;
        self.last_font_size = font_size;
        let target = self.hit_test_byte_with_renderer(renderer, rect, font_size, px, py);
        self.cursor_byte = target;
        if !shift {
            self.anchor_byte = target;
        }
        self.caret_blink_sec = 0.0;
        self.caret_x_dirty = true;
        true
    }

    /// Updates drag-selection while left mouse button is held down.
    pub fn on_pointer_move(
        &mut self,
        renderer: Option<&mut D2DRenderer>,
        rect: Rect,
        font_size: f32,
        px: f32,
        py: f32,
    ) -> bool {
        if !self.dragging_select {
            return false;
        }
        self.normalize_invariants();
        let target = self.hit_test_byte_with_renderer(renderer, rect, font_size, px, py);
        if target != self.cursor_byte {
            self.cursor_byte = target;
            self.caret_blink_sec = 0.0;
            self.caret_x_dirty = true;
            return true;
        }
        false
    }

    /// Ends active drag-selection on pointer up.
    pub fn on_pointer_up(&mut self) {
        self.dragging_select = false;
    }

    // -----------------------------------------------------------------------
    // Direct2D / DirectWrite Rendering
    // -----------------------------------------------------------------------

    /// Paints the input box with default `10.0` DIP corner radius.
    pub fn paint(
        &mut self,
        painter: &mut FramePainter<'_>,
        rect: Rect,
        palette: &ThemePalette,
        font_size: f32,
        hovered: bool,
    ) {
        self.paint_with_radius(painter, rect, palette, font_size, hovered, 10.0);
    }

    /// Paints the input box with a custom corner `radius` (e.g. `19.0` for the top pill search bar).
    pub fn paint_with_radius(
        &mut self,
        painter: &mut FramePainter<'_>,
        rect: Rect,
        palette: &ThemePalette,
        font_size: f32,
        hovered: bool,
        radius: f32,
    ) {
        if rect.is_empty() {
            return;
        }
        self.normalize_invariants();
        self.last_font_size = font_size;

        // 1. Container background & focus/hover border
        let bg = if hovered && !self.focused {
            palette.input_bg.lerp(palette.control_hover_bg, 0.35)
        } else {
            palette.input_bg
        };
        painter.fill_rounded_rect(rect, radius, bg);

        let (border_color, border_w) = if self.focused {
            (palette.input_focus_border, 1.5)
        } else if hovered {
            (palette.fg_muted.with_alpha(0.45), 1.0)
        } else {
            (palette.search_border, 1.0)
        };
        painter.stroke_rounded_rect(rect, radius, border_color, border_w);

        let inner = rect.inset(INPUT_PAD_X, 2.0);
        if inner.is_empty() {
            return;
        }

        let style = Self::input_text_style(font_size);
        let (display, preedit_range, caret_byte) = self.display_text_and_ranges();

        // 2. Build DirectWrite layout for exact caret / selection / pre-edit metrics
        let layout_opt = if display.is_empty() {
            None
        } else {
            painter
                .create_text_layout(&display, style, 100_000.0, inner.h)
                .ok()
        };

        let caret_x = match &layout_opt {
            Some(layout) => Self::caret_x_in_layout(layout, &display, caret_byte),
            None => 0.0,
        };
        let total_w = match &layout_opt {
            Some(layout) => Self::caret_x_in_layout(layout, &display, display.len()),
            None => 0.0,
        };
        self.last_caret_x = caret_x;
        self.caret_x_dirty = false;

        // 3. Keep caret smoothly visible inside horizontal scroll viewport
        if total_w <= inner.w {
            self.scroll_x = 0.0;
        } else {
            let pad_right = 4.0;
            if caret_x - self.scroll_x > inner.w - pad_right {
                self.scroll_x = (caret_x - (inner.w - pad_right)).max(0.0);
            } else if caret_x - self.scroll_x < 0.0 {
                self.scroll_x = caret_x.max(0.0);
            }
            let max_scroll = (total_w - inner.w + pad_right).max(0.0);
            self.scroll_x = self.scroll_x.clamp(0.0, max_scroll);
        }

        painter.push_clip(inner);

        if display.is_empty() {
            if !self.placeholder.is_empty() {
                painter.draw_text(&self.placeholder, inner, style, palette.fg_muted);
            }
        } else if let Some(layout) = &layout_opt {
            // 4. Selection highlight (when not actively composing IME pre-edit)
            if preedit_range.is_none() {
                if let Some((sel_s, sel_e)) = self.selection_range() {
                    let x0 = Self::caret_x_in_layout(layout, &display, sel_s);
                    let x1 = Self::caret_x_in_layout(layout, &display, sel_e);
                    let sel_h = (font_size * 1.35).min(inner.h - 2.0).max(12.0);
                    let sel_y = inner.center_y() - sel_h * 0.5;
                    let sel_rect = Rect::new(
                        inner.x + x0.min(x1) - self.scroll_x,
                        sel_y,
                        (x1 - x0).abs().max(2.0),
                        sel_h,
                    );
                    painter.fill_rounded_rect(sel_rect, 3.0, palette.accent.with_alpha(0.32));
                }
            }

            // 5. Text content
            painter.draw_text_layout(inner.x - self.scroll_x, inner.y, layout, palette.fg_primary);

            // 6. Inline IME pre-edit underline
            if let Some((ps, pe)) = preedit_range {
                if ps < pe {
                    let px0 = Self::caret_x_in_layout(layout, &display, ps);
                    let px1 = Self::caret_x_in_layout(layout, &display, pe);
                    let underline_y = (inner.center_y() + font_size * 0.68).min(inner.bottom() - 1.5);
                    painter.draw_line(
                        inner.x + px0 - self.scroll_x,
                        underline_y,
                        inner.x + px1 - self.scroll_x,
                        underline_y,
                        palette.accent_fg,
                        1.5,
                    );
                }
            }
        }

        // 7. Crisp 1.5px blinking caret
        let caret_visible = self.focused && (self.caret_blink_sec < 0.53 || self.ime_composing);
        if caret_visible {
            let cx = inner.x + caret_x - self.scroll_x;
            let caret_h = (font_size * 1.28).min(inner.h - 4.0).max(12.0);
            let cy0 = inner.center_y() - caret_h * 0.5;
            let cy1 = cy0 + caret_h;
            painter.draw_line(cx, cy0, cx, cy1, palette.accent_fg, 1.5);
        }

        painter.pop_clip();
    }
}

// ---------------------------------------------------------------------------
// Headless Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf8_utf16_offset_roundtrip_ascii_cjk_and_surrogates() {
        // Mix of 1-byte ASCII, 3-byte Chinese BMP, and 4-byte Emoji/CJK-Ext-B (2 UTF-16 units)
        let s = "A中🚀𠮷!";
        // Byte offsets:
        // 'A'  = 0..1  (utf16: 0..1)
        // '中' = 1..4  (utf16: 1..2)
        // '🚀' = 4..8  (utf16: 2..4)
        // '𠮷' = 8..12 (utf16: 4..6)
        // '!'  = 12..13(utf16: 6..7)
        let pairs: &[(usize, u32)] = &[
            (0, 0),
            (1, 1),
            (4, 2),
            (8, 4),
            (12, 6),
            (13, 7),
        ];
        for &(b, u16_pos) in pairs {
            assert_eq!(utf8_byte_to_utf16_pos(s, b), u16_pos);
            assert_eq!(utf16_pos_to_utf8_byte(s, u16_pos), b);
        }

        // Mid-character UTF-8 byte clamps safely downward
        assert_eq!(utf8_byte_to_utf16_pos(s, 2), 1); // inside '中'
        assert_eq!(utf8_byte_to_utf16_pos(s, 6), 2); // inside '🚀'
        assert_eq!(utf8_byte_to_utf16_pos(s, 999), 7);

        // Mid-surrogate UTF-16 code unit snaps safely to valid UTF-8 char boundary
        let b_mid_emoji = utf16_pos_to_utf8_byte(s, 3);
        assert!(s.is_char_boundary(b_mid_emoji));
        assert_eq!(b_mid_emoji, 4);
        let b_mid_extb = utf16_pos_to_utf8_byte(s, 5);
        assert!(s.is_char_boundary(b_mid_extb));
        assert_eq!(b_mid_extb, 8);
        assert_eq!(utf16_pos_to_utf8_byte(s, 99), s.len());
    }

    #[test]
    fn editing_selection_delete_undo_and_boundaries() {
        let mut input = TextInputState::new("搜索壁纸或设置...");
        assert!(input.insert_str("桌面\r\n整理\x07Desk"));
        assert_eq!(input.text, "桌面整理Desk");
        assert_eq!(input.cursor_byte, input.text.len());
        assert_eq!(input.anchor_byte, input.text.len());

        // Move left across 'k','s','e','D'
        for _ in 0..4 {
            assert!(input.move_left(false));
        }
        assert_eq!(&input.text[..input.cursor_byte], "桌面整理");

        // Shift+Left x2 selects "整理"
        assert!(input.move_left(true));
        assert!(input.move_left(true));
        assert_eq!(input.selected_text(), "整理");

        // Delete selection
        assert!(input.delete_selection());
        assert_eq!(input.text, "桌面Desk");
        assert!(!input.has_selection());
        assert_eq!(input.cursor_byte, "桌面".len());

        // Backspace removes '面', Delete removes 'D'
        assert!(input.backspace());
        assert_eq!(input.text, "桌Desk");
        assert!(input.delete());
        assert_eq!(input.text, "桌esk");

        // Undo unwinds step by step cleanly
        assert!(input.undo());
        assert_eq!(input.text, "桌Desk");
        assert!(input.undo());
        assert_eq!(input.text, "桌面Desk");
        assert!(input.undo());
        assert_eq!(input.text, "桌面整理Desk");
        assert!(input.undo());
        assert_eq!(input.text, "");
        assert!(!input.undo());
    }

    #[test]
    fn undo_stack_respects_32_step_cap_and_max_chars() {
        let mut input = TextInputState::new("");
        for i in 0..40 {
            let ch = char::from_u32('a' as u32 + (i % 26)).unwrap();
            assert!(input.handle_char(ch));
        }
        assert_eq!(input.undo_stack.len(), MAX_UNDO_STEPS);

        let mut capped = TextInputState::new("").with_max_chars(4);
        assert!(capped.insert_str("你好世界和平"));
        assert_eq!(capped.text, "你好世界");
        assert!(!capped.handle_char('!'));
        assert!(!capped.handle_char('\n'));
        assert!(!capped.handle_char('\x1B'));

        // Select all + replace works even when at max_chars
        capped.select_all();
        assert_eq!(capped.selected_text(), "你好世界");
        assert!(capped.insert_str("测试"));
        assert_eq!(capped.text, "测试");
    }

    #[test]
    fn ime_preedit_commit_surrogate_and_null_hwnd_safety() {
        let mut input = TextInputState::with_text("打开文件", "");
        input.move_left(true);
        input.move_left(true);
        assert_eq!(input.selected_text(), "文件");

        // Pre-edit splices over active selection without destroying underlying text yet
        assert!(input.set_ime_preedit("zhuo'mian", 4));
        assert!(input.ime_composing);
        let (display, range, caret_b) = input.display_text_and_ranges();
        assert_eq!(display, "打开zhuo'mian");
        let (ps, pe) = range.expect("preedit range present");
        assert_eq!(&display[ps..pe], "zhuo'mian");
        assert_eq!(caret_b, ps + 4);
        assert_eq!(input.text, "打开文件");

        // Commit replaces selection & clears pre-edit
        assert!(input.commit_ime_result("桌面"));
        assert_eq!(input.text, "打开桌面");
        assert!(!input.ime_composing);
        assert!(input.ime_preedit.is_empty());

        // UTF-16 surrogate pair via handle_wm_char (🚀 = U+1F680)
        assert!(!input.handle_wm_char(0xD83D));
        assert!(input.handle_wm_char(0xDE80));
        assert_eq!(input.text, "打开桌面🚀");

        // Null HWND IME calls are safe no-ops
        let rect = Rect::new(20.0, 20.0, 200.0, 36.0);
        input.handle_ime_start(HWND::default(), rect, 144.0);
        assert!(input.ime_composing);
        let changed = input.handle_ime_composition(HWND::default(), 0, rect, 144.0);
        assert!(changed);
        assert!(!input.ime_composing);
        input.handle_ime_end();
        assert!(!input.ime_composing);
    }

    #[test]
    fn key_navigation_and_pointer_drag_selection_headless() {
        let mut input = TextInputState::with_text("你好World", "");
        let null_hwnd = HWND::default();

        // Home & End via handle_key_down
        assert!(input.handle_key_down(VK_HOME.0, false, false, null_hwnd));
        assert_eq!(input.cursor_byte, 0);
        assert!(input.handle_key_down(VK_RIGHT.0, false, true, null_hwnd));
        assert_eq!(input.selected_text(), "你");
        assert!(input.handle_key_down(VK_END.0, false, true, null_hwnd));
        assert_eq!(input.selected_text(), "你好World");

        // Ctrl+A selects all, Backspace clears, Ctrl+Z restores
        assert!(input.handle_key_down(VK_A, true, false, null_hwnd));
        assert!(input.handle_key_down(VK_BACK.0, false, false, null_hwnd));
        assert_eq!(input.text, "");
        assert!(input.handle_key_down(VK_Z, true, false, null_hwnd));
        assert_eq!(input.text, "你好World");

        // Pointer click & drag selection (headless fallback path)
        let rect = Rect::new(0.0, 0.0, 220.0, 36.0);
        assert!(input.on_pointer_down(None, rect, 13.0, 12.0, 18.0, false));
        assert!(input.focused);
        assert!(input.dragging_select);
        assert!(input.on_pointer_move(None, rect, 13.0, 150.0, 18.0));
        assert!(input.has_selection());
        input.on_pointer_up();
        assert!(!input.dragging_select);
    }
}
