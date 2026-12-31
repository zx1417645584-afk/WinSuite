//! Shared Win32 Chinese IME (IMM32) & Rich Text Editing Module for `deskpilot-host`.
//!
//! Pure-Rust, zero extra Cargo dependencies (links `imm32.dll` directly via Win32 FFI).
//! Provides:
//! - Full Chinese/CJK IME candidate & composition window positioning (`CFS_POINT` +
//!   `CFS_EXCLUDE` / `CFS_CANDIDATEPOS` fallback) so Microsoft Pinyin, Sogou, QQ Pinyin,
//!   WeType, and Rime candidate popups always anchor directly beneath the caret.
//! - Live pre-edit (`GCS_COMPSTR`) inline underlined display + commit (`GCS_RESULTSTR`)
//!   with double-insertion suppression against `DefWindowProcW` -> `WM_CHAR`.
//! - Full UTF-16 surrogate pair decoding on `WM_CHAR` (Emoji & CJK Extension B).
//! - UTF-8 char-boundary-safe editing: Left/Right/Home/End, Shift selection, Ctrl word-nav,
//!   Backspace/Delete, Ctrl+A/C/X/V (with multiline clipboard sanitization), Submit/Cancel.

#![allow(dead_code)]

use std::ffi::c_void;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{HWND, POINT, RECT};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, VK_BACK, VK_CONTROL, VK_DELETE, VK_END, VK_ESCAPE, VK_HOME, VK_LEFT, VK_RETURN,
    VK_RIGHT, VK_SHIFT,
};

// ---------------------------------------------------------------------------
// Win32 IME Window Messages & IMM32 Constants
// ---------------------------------------------------------------------------

pub const WM_IME_STARTCOMPOSITION: u32 = 0x010D;
pub const WM_IME_ENDCOMPOSITION: u32 = 0x010E;
pub const WM_IME_COMPOSITION: u32 = 0x010F;
pub const WM_IME_SETCONTEXT: u32 = 0x0281;
pub const WM_IME_NOTIFY: u32 = 0x0282;
pub const WM_IME_CHAR: u32 = 0x0286;

pub const GCS_COMPSTR: u32 = 0x0008;
pub const GCS_COMPATTR: u32 = 0x0010;
pub const GCS_CURSORPOS: u32 = 0x0080;
pub const GCS_RESULTSTR: u32 = 0x0800;

pub const CFS_DEFAULT: u32 = 0x0000;
pub const CFS_RECT: u32 = 0x0001;
pub const CFS_POINT: u32 = 0x0002;
pub const CFS_FORCE_POSITION: u32 = 0x0020;
pub const CFS_CANDIDATEPOS: u32 = 0x0040;
pub const CFS_EXCLUDE: u32 = 0x0080;

pub const IACE_CHILDREN: u32 = 0x0001;
pub const IACE_DEFAULT: u32 = 0x0010;
pub const IACE_IGNORENOCONTEXT: u32 = 0x0020;

pub const ISC_SHOWUICOMPOSITIONWINDOW: isize = 0x8000_0000u32 as isize;
pub const ISC_SHOWUICANDIDATEWINDOW: isize = 0x0000_0001;

const VK_A: u32 = 0x41;
const VK_C: u32 = 0x43;
const VK_V: u32 = 0x56;
const VK_X: u32 = 0x58;

// ---------------------------------------------------------------------------
// Direct IMM32 FFI (`imm32.dll`)
// ---------------------------------------------------------------------------

type HIMC = *mut c_void;

#[repr(C)]
struct CompositionForm {
    dw_style: u32,
    pt_current_pos: POINT,
    rc_area: RECT,
}

#[repr(C)]
struct CandidateForm {
    dw_index: u32,
    dw_style: u32,
    pt_current_pos: POINT,
    rc_area: RECT,
}

#[link(name = "imm32")]
unsafe extern "system" {
    fn ImmGetContext(hwnd: HWND) -> HIMC;
    fn ImmReleaseContext(hwnd: HWND, himc: HIMC) -> i32;
    fn ImmSetCompositionWindow(himc: HIMC, lp_comp_form: *const CompositionForm) -> i32;
    fn ImmSetCandidateWindow(himc: HIMC, lp_candidate: *const CandidateForm) -> i32;
    fn ImmGetCompositionStringW(
        himc: HIMC,
        dw_index: u32,
        lp_buf: *mut c_void,
        dw_buf_len: u32,
    ) -> i32;
    fn ImmAssociateContextEx(hwnd: HWND, himc: HIMC, dw_flags: u32) -> i32;
}

/// RAII guard ensuring every non-null `ImmGetContext` is paired with `ImmReleaseContext`.
struct ImmContextGuard {
    hwnd: HWND,
    himc: HIMC,
}

impl ImmContextGuard {
    fn acquire(hwnd: HWND) -> Option<Self> {
        if hwnd.is_null() {
            return None;
        }
        let himc = unsafe { ImmGetContext(hwnd) };
        if himc.is_null() {
            None
        } else {
            Some(Self { hwnd, himc })
        }
    }
}

impl Drop for ImmContextGuard {
    fn drop(&mut self) {
        unsafe {
            ImmReleaseContext(self.hwnd, self.himc);
        }
    }
}

/// Explicitly associates the default system IME context with `hwnd` (useful for custom
/// `WS_POPUP` / `WS_EX_NOREDIRECTIONBITMAP` overlays on `WM_CREATE` or focus activation).
pub fn enable_ime_for_window(hwnd: HWND) -> bool {
    if hwnd.is_null() {
        return false;
    }
    unsafe { ImmAssociateContextEx(hwnd, null_mut(), IACE_DEFAULT) != 0 }
}

/// Disables IME input for `hwnd` (e.g., when switching focus away from editable controls).
pub fn disable_ime_for_window(hwnd: HWND) -> bool {
    if hwnd.is_null() {
        return false;
    }
    unsafe { ImmAssociateContextEx(hwnd, null_mut(), 0) != 0 }
}

/// Strips `ISC_SHOWUICOMPOSITIONWINDOW` from `WM_IME_SETCONTEXT`'s `lparam` before
/// forwarding to `DefWindowProcW`, so our inline Direct2D composition underline renders
/// cleanly without the floating legacy Win32 composition box overlapping it.
pub fn strip_ime_composition_window_flag(lparam: isize) -> isize {
    lparam & !ISC_SHOWUICOMPOSITIONWINDOW
}

/// Queries whether either `Ctrl` key is currently depressed.
pub fn is_ctrl_down() -> bool {
    unsafe { GetKeyState(VK_CONTROL as i32) < 0 }
}

/// Queries whether either `Shift` key is currently depressed.
pub fn is_shift_down() -> bool {
    unsafe { GetKeyState(VK_SHIFT as i32) < 0 }
}

/// Positions both the IMM32 composition window (`CFS_POINT`) and candidate window
/// (`CFS_EXCLUDE`, falling back to `CFS_CANDIDATEPOS`) directly at `(caret_x, caret_y + line_h)`
/// in client coordinates.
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

    let comp_form = CompositionForm {
        dw_style: CFS_POINT,
        pt_current_pos: POINT {
            x: caret_x,
            y: below_y,
        },
        rc_area: exclude_rect,
    };
    unsafe {
        ImmSetCompositionWindow(ctx.himc, &comp_form);
    }

    let cand_exclude = CandidateForm {
        dw_index: 0,
        dw_style: CFS_EXCLUDE,
        pt_current_pos: POINT {
            x: caret_x,
            y: below_y,
        },
        rc_area: exclude_rect,
    };
    let ok = unsafe { ImmSetCandidateWindow(ctx.himc, &cand_exclude) };
    if ok == 0 {
        let cand_pos = CandidateForm {
            dw_index: 0,
            dw_style: CFS_CANDIDATEPOS,
            pt_current_pos: POINT {
                x: caret_x,
                y: below_y,
            },
            rc_area: exclude_rect,
        };
        unsafe {
            ImmSetCandidateWindow(ctx.himc, &cand_pos);
        }
    }
}

unsafe fn read_imm_string(himc: HIMC, index: u32) -> Option<String> {
    let byte_len = unsafe { ImmGetCompositionStringW(himc, index, null_mut(), 0) };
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
            buf.as_mut_ptr() as *mut c_void,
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
// Public Outcomes & Actions
// ---------------------------------------------------------------------------

/// Result of handling a `WM_KEYDOWN` or `WM_CHAR` event on [`TextEditState`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextEditAction {
    /// Event was not consumed by text editing (e.g. Up/Down navigation or ignored control key).
    Ignored,
    /// `text` content was modified (insert, backspace, delete, cut, paste).
    TextChanged,
    /// Caret position or selection range changed without modifying `text`.
    CaretOrSelectionChanged,
    /// `Ctrl+C` copied selection (or all text) to clipboard.
    Copied,
    /// User pressed `Enter` (`VK_RETURN`).
    Submit,
    /// User pressed `Escape` (`VK_ESCAPE`).
    Cancel,
}

impl TextEditAction {
    pub fn text_changed(self) -> bool {
        matches!(self, Self::TextChanged)
    }

    pub fn needs_redraw(self) -> bool {
        matches!(self, Self::TextChanged | Self::CaretOrSelectionChanged)
    }

    pub fn is_handled(self) -> bool {
        !matches!(self, Self::Ignored)
    }
}

/// Result of handling `WM_IME_COMPOSITION`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ImeCompositionOutcome {
    /// True when `GCS_RESULTSTR` was extracted and committed into `text`.
    /// Callers MUST return `0` (suppressing `DefWindowProcW`) when this is `true`,
    /// otherwise Windows synthesizes duplicate `WM_CHAR` messages for the committed text.
    pub handled_result: bool,
    /// True when either `text` or `composition` changed and the UI should redraw.
    pub changed: bool,
    /// Committed string if `GCS_RESULTSTR` produced non-empty text.
    pub committed: Option<String>,
}

// ---------------------------------------------------------------------------
// TextEditState
// ---------------------------------------------------------------------------

/// Reusable UTF-8 / UTF-16-surrogate / Win32-IME text editing state for custom-drawn UI fields.
#[derive(Debug, Clone, Default)]
pub struct TextEditState {
    pub text: String,
    /// Caret byte offset into `text` (always maintained on a UTF-8 char boundary).
    pub cursor_byte: usize,
    /// Selection anchor byte offset into `text` (if `Some(a)`, selection is `min(a, cursor)..max(a, cursor)`).
    pub sel_anchor_byte: Option<usize>,
    /// Live Chinese/CJK IME pre-edit composition string (rendered inline with underline).
    pub composition: String,
    /// Pending UTF-16 high surrogate (`0xD800..=0xDBFF`) awaiting its low surrogate on `WM_CHAR`.
    pub high_surrogate: Option<u16>,
    /// Optional maximum Unicode scalar character limit (default `None` = unlimited).
    pub max_chars: Option<usize>,
    /// If `false` (default), pasted newlines/tabs are sanitized into spaces for single-line inputs.
    pub allow_newlines: bool,
    /// Prevents `WM_KEYDOWN` + `TranslateMessage`-synthesized `WM_CHAR` double-firing for BS/Enter/Esc.
    suppress_next_ctrl_char: Option<u16>,
}

impl TextEditState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_text(text: impl Into<String>) -> Self {
        let text = text.into();
        let cursor_byte = text.len();
        Self {
            text,
            cursor_byte,
            ..Self::default()
        }
    }

    pub fn with_max_chars(mut self, max_chars: usize) -> Self {
        self.max_chars = Some(max_chars);
        self
    }

    pub fn with_allow_newlines(mut self, allow: bool) -> Self {
        self.allow_newlines = allow;
        self
    }

    /// Synchronizes from an external `String` field without clobbering cursor, selection,
    /// or live IME composition when the content is already identical.
    pub fn sync_external(&mut self, external: &str) {
        if self.text == external {
            self.normalize_invariants();
            return;
        }
        self.text.clear();
        self.text.push_str(external);
        self.cursor_byte = self.text.len();
        self.sel_anchor_byte = None;
        self.composition.clear();
        self.high_surrogate = None;
        self.suppress_next_ctrl_char = None;
    }

    /// Replaces entire text, placing caret at the end and clearing selection & composition.
    pub fn set_text(&mut self, text: impl Into<String>) {
        self.text = text.into();
        self.cursor_byte = self.text.len();
        self.sel_anchor_byte = None;
        self.composition.clear();
        self.high_surrogate = None;
        self.suppress_next_ctrl_char = None;
    }

    /// Clears text, selection, composition, and resets caret to `0`.
    pub fn clear(&mut self) {
        self.text.clear();
        self.cursor_byte = 0;
        self.sel_anchor_byte = None;
        self.composition.clear();
        self.high_surrogate = None;
        self.suppress_next_ctrl_char = None;
    }

    fn normalize_invariants(&mut self) {
        self.cursor_byte = clamp_char_boundary(&self.text, self.cursor_byte);
        if let Some(anchor) = self.sel_anchor_byte {
            let clamped = clamp_char_boundary(&self.text, anchor);
            if clamped == self.cursor_byte {
                self.sel_anchor_byte = None;
            } else {
                self.sel_anchor_byte = Some(clamped);
            }
        }
    }

    /// Returns ordered selection byte range `(start, end)` with `start < end`, or `None`.
    pub fn selection_range(&self) -> Option<(usize, usize)> {
        let anchor = clamp_char_boundary(&self.text, self.sel_anchor_byte?);
        let cursor = clamp_char_boundary(&self.text, self.cursor_byte);
        if anchor == cursor {
            None
        } else if anchor < cursor {
            Some((anchor, cursor))
        } else {
            Some((cursor, anchor))
        }
    }

    pub fn has_selection(&self) -> bool {
        self.selection_range().is_some()
    }

    pub fn selected_text(&self) -> Option<&str> {
        let (start, end) = self.selection_range()?;
        Some(&self.text[start..end])
    }

    pub fn select_all(&mut self) -> bool {
        self.normalize_invariants();
        if self.text.is_empty() {
            self.sel_anchor_byte = None;
            self.cursor_byte = 0;
            return false;
        }
        let changed = self.sel_anchor_byte != Some(0) || self.cursor_byte != self.text.len();
        self.sel_anchor_byte = Some(0);
        self.cursor_byte = self.text.len();
        changed
    }

    pub fn clear_selection(&mut self) {
        self.sel_anchor_byte = None;
    }

    /// Deletes the active selection (if any) and positions the caret at the deleted span's start.
    pub fn delete_selection(&mut self) -> bool {
        self.normalize_invariants();
        if let Some((start, end)) = self.selection_range() {
            self.text.replace_range(start..end, "");
            self.cursor_byte = start;
            self.sel_anchor_byte = None;
            true
        } else {
            false
        }
    }

    /// Moves the caret to Unicode scalar index `char_idx`, optionally extending selection.
    pub fn set_cursor_char_index(&mut self, char_idx: usize, extend_selection: bool) {
        self.normalize_invariants();
        let target = self
            .text
            .char_indices()
            .nth(char_idx)
            .map_or(self.text.len(), |(byte_idx, _)| byte_idx);
        if extend_selection {
            if self.sel_anchor_byte.is_none() {
                self.sel_anchor_byte = Some(self.cursor_byte);
            }
            self.cursor_byte = target;
            if self.sel_anchor_byte == Some(self.cursor_byte) {
                self.sel_anchor_byte = None;
            }
        } else {
            self.cursor_byte = target;
            self.sel_anchor_byte = None;
        }
    }

    /// Inserts `s` at the caret (replacing any active selection), enforcing `max_chars` if set,
    /// and advances `cursor_byte` to the end of the inserted slice.
    pub fn insert_str(&mut self, s: &str) {
        self.normalize_invariants();
        if s.is_empty() {
            return;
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
                    self.text.replace_range(replace_start..replace_end, "");
                    self.cursor_byte = replace_start;
                    self.sel_anchor_byte = None;
                }
                return;
            }
            truncate_to_chars(s, avail)
        } else {
            s
        };

        self.text.replace_range(replace_start..replace_end, to_insert);
        self.cursor_byte = replace_start + to_insert.len();
        self.sel_anchor_byte = None;
    }

    /// Handles a Win32 `WM_CHAR` UTF-16 code unit (`wparam`).
    ///
    /// - Decodes UTF-16 surrogate pairs (`0xD800..=0xDBFF` followed by `0xDC00..=0xDFFF`)
    ///   so Emoji (`🚀`, etc.) and CJK Extension B characters commit cleanly.
    /// - Ignores control characters `< 0x20` and `0x7F` (`DEL`), while handling Backspace
    ///   (`0x08`), Enter (`0x0D`), and Escape (`0x1B`) cleanly without double-firing when
    ///   [`Self::handle_keydown`] already processed the corresponding `WM_KEYDOWN`.
    pub fn handle_char(&mut self, wparam: usize) -> TextEditAction {
        self.normalize_invariants();
        let unit = (wparam & 0xFFFF) as u16;

        // 1. High surrogate: buffer and wait for paired low surrogate.
        if (0xD800..=0xDBFF).contains(&unit) {
            self.suppress_next_ctrl_char = None;
            self.high_surrogate = Some(unit);
            return TextEditAction::Ignored;
        }

        // 2. Low surrogate: pair with buffered high surrogate if present.
        if (0xDC00..=0xDFFF).contains(&unit) {
            self.suppress_next_ctrl_char = None;
            if let Some(hi) = self.high_surrogate.take() {
                let code_point =
                    0x10000 + ((((hi as u32) - 0xD800) << 10) | ((unit as u32) - 0xDC00));
                if let Some(ch) = char::from_u32(code_point) {
                    let mut buf = [0u8; 4];
                    let before_len = self.text.len();
                    let before_sel = self.sel_anchor_byte;
                    self.insert_str(ch.encode_utf8(&mut buf));
                    if self.text.len() != before_len || before_sel.is_some() {
                        return TextEditAction::TextChanged;
                    }
                }
            }
            return TextEditAction::Ignored;
        }

        // Any non-surrogate clears any dangling high surrogate.
        self.high_surrogate = None;

        // 3. Control characters (< 0x20 and 0x7F).
        if unit < 0x20 || unit == 0x7F {
            let suppressed = self.suppress_next_ctrl_char.take();
            match unit {
                0x08 => {
                    if suppressed == Some(0x08) {
                        return TextEditAction::Ignored;
                    }
                    if self.backspace_one(false) {
                        return TextEditAction::TextChanged;
                    }
                    return TextEditAction::Ignored;
                }
                0x0D => {
                    if suppressed == Some(0x0D) {
                        return TextEditAction::Ignored;
                    }
                    return TextEditAction::Submit;
                }
                0x1B => {
                    if suppressed == Some(0x1B) {
                        return TextEditAction::Ignored;
                    }
                    return TextEditAction::Cancel;
                }
                _ => return TextEditAction::Ignored,
            }
        }

        self.suppress_next_ctrl_char = None;

        // 4. Normal BMP Unicode scalar value.
        if let Some(ch) = char::from_u32(unit as u32) {
            let mut buf = [0u8; 4];
            let s = ch.encode_utf8(&mut buf);
            let before_text = self.text.len();
            let had_sel = self.has_selection();
            self.insert_str(s);
            if self.text.len() != before_text || had_sel {
                return TextEditAction::TextChanged;
            }
        }
        TextEditAction::Ignored
    }

    /// Handles a Win32 `WM_KEYDOWN` virtual key event.
    ///
    /// Supports:
    /// - `VK_LEFT`, `VK_RIGHT`, `VK_HOME`, `VK_END` (with `Shift` selection & `Ctrl` word jump)
    /// - `VK_BACK`, `VK_DELETE` (selection delete, char delete, or `Ctrl` word delete)
    /// - `Ctrl+A` (select all), `Ctrl+C` (copy selection or all), `Ctrl+X` (cut selection),
    ///   `Ctrl+V` (paste with UTF-8 / multiline sanitization)
    /// - `VK_RETURN` -> [`TextEditAction::Submit`], `VK_ESCAPE` -> [`TextEditAction::Cancel`]
    pub fn handle_keydown(
        &mut self,
        vk: u32,
        ctrl: bool,
        shift: bool,
        read_clipboard: impl FnOnce() -> Option<String>,
        write_clipboard: impl FnOnce(&str),
    ) -> TextEditAction {
        self.normalize_invariants();
        self.high_surrogate = None;
        self.suppress_next_ctrl_char = None;

        if ctrl {
            match vk {
                VK_A => {
                    if self.text.is_empty() {
                        return TextEditAction::Ignored;
                    }
                    self.select_all();
                    return TextEditAction::CaretOrSelectionChanged;
                }
                VK_C => {
                    if let Some(sel) = self.selected_text() {
                        write_clipboard(sel);
                        return TextEditAction::Copied;
                    }
                    if !self.text.is_empty() {
                        write_clipboard(&self.text);
                        return TextEditAction::Copied;
                    }
                    return TextEditAction::Ignored;
                }
                VK_X => {
                    if let Some((start, end)) = self.selection_range() {
                        let cut = self.text[start..end].to_string();
                        write_clipboard(&cut);
                        self.delete_selection();
                        return TextEditAction::TextChanged;
                    }
                    return TextEditAction::Ignored;
                }
                VK_V => {
                    if let Some(raw) = read_clipboard() {
                        let sanitized = sanitize_pasted_text(&raw, self.allow_newlines);
                        if !sanitized.is_empty() {
                            let before_text = self.text.clone();
                            self.insert_str(&sanitized);
                            if self.text != before_text {
                                return TextEditAction::TextChanged;
                            }
                        }
                    }
                    return TextEditAction::Ignored;
                }
                _ => {}
            }
        }

        match vk {
            v if v == VK_RETURN as u32 => {
                self.suppress_next_ctrl_char = Some(0x0D);
                TextEditAction::Submit
            }
            v if v == VK_ESCAPE as u32 => {
                self.suppress_next_ctrl_char = Some(0x1B);
                TextEditAction::Cancel
            }
            v if v == VK_BACK as u32 => {
                self.suppress_next_ctrl_char = Some(0x08);
                if self.backspace_one(ctrl) {
                    TextEditAction::TextChanged
                } else {
                    TextEditAction::Ignored
                }
            }
            v if v == VK_DELETE as u32 => {
                if self.delete_one(ctrl) {
                    TextEditAction::TextChanged
                } else {
                    TextEditAction::Ignored
                }
            }
            v if v == VK_LEFT as u32 => self.move_left(ctrl, shift),
            v if v == VK_RIGHT as u32 => self.move_right(ctrl, shift),
            v if v == VK_HOME as u32 => self.move_home(shift),
            v if v == VK_END as u32 => self.move_end(shift),
            _ => TextEditAction::Ignored,
        }
    }

    fn backspace_one(&mut self, by_word: bool) -> bool {
        if self.delete_selection() {
            return true;
        }
        if self.cursor_byte == 0 {
            return false;
        }
        let target = if by_word {
            prev_word_boundary(&self.text, self.cursor_byte)
        } else {
            prev_char_boundary(&self.text, self.cursor_byte)
        };
        if target < self.cursor_byte {
            self.text.replace_range(target..self.cursor_byte, "");
            self.cursor_byte = target;
            true
        } else {
            false
        }
    }

    fn delete_one(&mut self, by_word: bool) -> bool {
        if self.delete_selection() {
            return true;
        }
        if self.cursor_byte >= self.text.len() {
            return false;
        }
        let target = if by_word {
            next_word_boundary(&self.text, self.cursor_byte)
        } else {
            next_char_boundary(&self.text, self.cursor_byte)
        };
        if target > self.cursor_byte {
            self.text.replace_range(self.cursor_byte..target, "");
            true
        } else {
            false
        }
    }

    fn move_left(&mut self, by_word: bool, shift: bool) -> TextEditAction {
        let prev_cursor = self.cursor_byte;
        let prev_anchor = self.sel_anchor_byte;
        if shift {
            if self.sel_anchor_byte.is_none() {
                self.sel_anchor_byte = Some(self.cursor_byte);
            }
            self.cursor_byte = if by_word {
                prev_word_boundary(&self.text, self.cursor_byte)
            } else {
                prev_char_boundary(&self.text, self.cursor_byte)
            };
            if self.sel_anchor_byte == Some(self.cursor_byte) {
                self.sel_anchor_byte = None;
            }
        } else if let Some((start, _end)) = self.selection_range() {
            self.cursor_byte = start;
            self.sel_anchor_byte = None;
        } else {
            self.cursor_byte = if by_word {
                prev_word_boundary(&self.text, self.cursor_byte)
            } else {
                prev_char_boundary(&self.text, self.cursor_byte)
            };
        }
        if self.cursor_byte != prev_cursor || self.sel_anchor_byte != prev_anchor {
            TextEditAction::CaretOrSelectionChanged
        } else {
            TextEditAction::Ignored
        }
    }

    fn move_right(&mut self, by_word: bool, shift: bool) -> TextEditAction {
        let prev_cursor = self.cursor_byte;
        let prev_anchor = self.sel_anchor_byte;
        if shift {
            if self.sel_anchor_byte.is_none() {
                self.sel_anchor_byte = Some(self.cursor_byte);
            }
            self.cursor_byte = if by_word {
                next_word_boundary(&self.text, self.cursor_byte)
            } else {
                next_char_boundary(&self.text, self.cursor_byte)
            };
            if self.sel_anchor_byte == Some(self.cursor_byte) {
                self.sel_anchor_byte = None;
            }
        } else if let Some((_start, end)) = self.selection_range() {
            self.cursor_byte = end;
            self.sel_anchor_byte = None;
        } else {
            self.cursor_byte = if by_word {
                next_word_boundary(&self.text, self.cursor_byte)
            } else {
                next_char_boundary(&self.text, self.cursor_byte)
            };
        }
        if self.cursor_byte != prev_cursor || self.sel_anchor_byte != prev_anchor {
            TextEditAction::CaretOrSelectionChanged
        } else {
            TextEditAction::Ignored
        }
    }

    fn move_home(&mut self, shift: bool) -> TextEditAction {
        let prev_cursor = self.cursor_byte;
        let prev_anchor = self.sel_anchor_byte;
        if shift {
            if self.sel_anchor_byte.is_none() {
                self.sel_anchor_byte = Some(self.cursor_byte);
            }
            self.cursor_byte = 0;
            if self.sel_anchor_byte == Some(0) {
                self.sel_anchor_byte = None;
            }
        } else {
            self.cursor_byte = 0;
            self.sel_anchor_byte = None;
        }
        if self.cursor_byte != prev_cursor || self.sel_anchor_byte != prev_anchor {
            TextEditAction::CaretOrSelectionChanged
        } else {
            TextEditAction::Ignored
        }
    }

    fn move_end(&mut self, shift: bool) -> TextEditAction {
        let prev_cursor = self.cursor_byte;
        let prev_anchor = self.sel_anchor_byte;
        let end = self.text.len();
        if shift {
            if self.sel_anchor_byte.is_none() {
                self.sel_anchor_byte = Some(self.cursor_byte);
            }
            self.cursor_byte = end;
            if self.sel_anchor_byte == Some(end) {
                self.sel_anchor_byte = None;
            }
        } else {
            self.cursor_byte = end;
            self.sel_anchor_byte = None;
        }
        if self.cursor_byte != prev_cursor || self.sel_anchor_byte != prev_anchor {
            TextEditAction::CaretOrSelectionChanged
        } else {
            TextEditAction::Ignored
        }
    }

    // -----------------------------------------------------------------------
    // Win32 IME Handlers
    // -----------------------------------------------------------------------

    /// Handles `WM_IME_STARTCOMPOSITION` by anchoring both the composition window
    /// (`CFS_POINT`) and candidate window (`CFS_EXCLUDE` / `CFS_CANDIDATEPOS`) at
    /// `(caret_x, caret_y + line_h)` in client coordinates.
    pub fn handle_ime_start_composition(hwnd: HWND, caret_x: i32, caret_y: i32, line_h: i32) {
        position_ime_windows(hwnd, caret_x, caret_y, line_h);
    }

    /// Updates live pre-edit composition text directly (also used by `handle_ime_composition`
    /// and headless unit tests). Returns `true` if `self.composition` changed.
    pub fn set_composition(&mut self, comp: &str) -> bool {
        self.high_surrogate = None;
        if self.composition == comp {
            return false;
        }
        self.composition.clear();
        self.composition.push_str(comp);
        true
    }

    /// Commits a finalized IME result string into `self.text` (replacing any active selection)
    /// and clears `self.composition`. Returns `true` if `text` or `composition` changed.
    pub fn commit_composition(&mut self, result: &str) -> bool {
        self.high_surrogate = None;
        let had_comp = !self.composition.is_empty();
        self.composition.clear();
        if result.is_empty() {
            return had_comp;
        }
        let sanitized = sanitize_pasted_text(result, self.allow_newlines);
        if sanitized.is_empty() {
            return had_comp;
        }
        let before = self.text.clone();
        self.insert_str(&sanitized);
        had_comp || self.text != before
    }

    /// Handles `WM_IME_COMPOSITION`:
    /// - Commits `GCS_RESULTSTR` into `self.text` at `cursor_byte` (replacing selection),
    ///   clears `self.composition`, and sets `outcome.handled_result = true` so the caller
    ///   suppresses `DefWindowProcW` and avoids duplicate `WM_CHAR` insertion.
    /// - Updates `self.composition` from `GCS_COMPSTR` for live inline underlined pre-edit.
    /// - Re-positions the IME candidate window to track `(caret_x, caret_y + line_h)`.
    pub fn handle_ime_composition(
        &mut self,
        hwnd: HWND,
        lparam: isize,
        caret_x: i32,
        caret_y: i32,
        line_h: i32,
    ) -> ImeCompositionOutcome {
        self.normalize_invariants();
        self.high_surrogate = None;
        let mut outcome = ImeCompositionOutcome::default();

        if lparam == 0 {
            if !self.composition.is_empty() {
                self.composition.clear();
                outcome.changed = true;
            }
            position_ime_windows(hwnd, caret_x, caret_y, line_h);
            return outcome;
        }

        let Some(ctx) = ImmContextGuard::acquire(hwnd) else {
            return outcome;
        };

        let has_result = (lparam & (GCS_RESULTSTR as isize)) != 0;
        let has_comp = (lparam & (GCS_COMPSTR as isize)) != 0;

        if has_result {
            if let Some(res) = unsafe { read_imm_string(ctx.himc, GCS_RESULTSTR) } {
                let changed = self.commit_composition(&res);
                outcome.handled_result = true;
                if changed {
                    outcome.changed = true;
                }
                if !res.is_empty() {
                    outcome.committed = Some(res);
                }
            } else {
                // Result flag set even if string was empty/unavailable: clear stale pre-edit.
                if !self.composition.is_empty() {
                    self.composition.clear();
                    outcome.changed = true;
                }
                outcome.handled_result = true;
            }
        }

        if has_comp {
            if let Some(comp) = unsafe { read_imm_string(ctx.himc, GCS_COMPSTR) } {
                if self.set_composition(&comp) {
                    outcome.changed = true;
                }
            }
        } else if has_result && !self.composition.is_empty() {
            self.composition.clear();
            outcome.changed = true;
        }

        drop(ctx);
        position_ime_windows(hwnd, caret_x, caret_y, line_h);
        outcome
    }

    /// Handles `WM_IME_ENDCOMPOSITION` by clearing any active pre-edit string.
    pub fn handle_ime_end_composition(&mut self) {
        self.composition.clear();
        self.high_surrogate = None;
    }

    // -----------------------------------------------------------------------
    // Display & Caret Projection Helpers
    // -----------------------------------------------------------------------

    /// Returns `(full_display, comp_start_byte, comp_end_byte)` where `full_display` splices
    /// the live IME `composition` at the caret (or over the active selection while composing).
    ///
    /// Invariants:
    /// - `comp_start_byte` and `comp_end_byte` are always valid UTF-8 boundaries in `full_display`.
    /// - `&full_display[comp_start_byte..comp_end_byte] == self.composition.as_str()`.
    pub fn display_text_with_composition(&self) -> (String, usize, usize) {
        let cursor = clamp_char_boundary(&self.text, self.cursor_byte);
        if self.composition.is_empty() {
            return (self.text.clone(), cursor, cursor);
        }
        let (start, end) = self.selection_range().unwrap_or((cursor, cursor));
        let mut full =
            String::with_capacity(self.text.len() - (end - start) + self.composition.len());
        full.push_str(&self.text[..start]);
        let comp_start = full.len();
        full.push_str(&self.composition);
        let comp_end = full.len();
        full.push_str(&self.text[end..]);
        (full, comp_start, comp_end)
    }

    /// Returns the byte offset of the caret within `display_text_with_composition().0`.
    pub fn caret_byte_in_display(&self) -> usize {
        let cursor = clamp_char_boundary(&self.text, self.cursor_byte);
        if self.composition.is_empty() {
            cursor
        } else {
            let (start, _) = self.selection_range().unwrap_or((cursor, cursor));
            start + self.composition.len()
        }
    }

    /// Returns the caret position as a Unicode scalar (`char`) index within
    /// `display_text_with_composition().0`.
    pub fn caret_char_index(&self) -> usize {
        let cursor = clamp_char_boundary(&self.text, self.cursor_byte);
        if self.composition.is_empty() {
            self.text[..cursor].chars().count()
        } else {
            let (start, _) = self.selection_range().unwrap_or((cursor, cursor));
            self.text[..start].chars().count() + self.composition.chars().count()
        }
    }
}

// ---------------------------------------------------------------------------
// UTF-8 Boundary & Sanitization Helpers
// ---------------------------------------------------------------------------

fn clamp_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn prev_char_boundary(s: &str, idx: usize) -> usize {
    let i = clamp_char_boundary(s, idx);
    if i == 0 {
        return 0;
    }
    s[..i].char_indices().next_back().map_or(0, |(pos, _)| pos)
}

fn next_char_boundary(s: &str, idx: usize) -> usize {
    let i = clamp_char_boundary(s, idx);
    if i >= s.len() {
        return s.len();
    }
    s[i..]
        .chars()
        .next()
        .map_or(s.len(), |ch| i + ch.len_utf8())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CharClass {
    Whitespace,
    AsciiWord,
    UnicodeWord,
    Punct,
}

fn classify_char(ch: char) -> CharClass {
    if ch.is_whitespace() {
        CharClass::Whitespace
    } else if ch.is_ascii_alphanumeric() || ch == '_' {
        CharClass::AsciiWord
    } else if ch.is_alphanumeric() {
        CharClass::UnicodeWord
    } else {
        CharClass::Punct
    }
}

fn prev_word_boundary(s: &str, idx: usize) -> usize {
    let mut i = clamp_char_boundary(s, idx);
    // 1. Skip whitespace immediately left of cursor.
    while i > 0 {
        let prev = prev_char_boundary(s, i);
        let ch = s[prev..i].chars().next().unwrap_or(' ');
        if classify_char(ch) == CharClass::Whitespace {
            i = prev;
        } else {
            break;
        }
    }
    if i == 0 {
        return 0;
    }
    // 2. Skip contiguous run of the same non-whitespace class.
    let prev = prev_char_boundary(s, i);
    let target_class = classify_char(s[prev..i].chars().next().unwrap_or(' '));
    i = prev;
    while i > 0 {
        let p = prev_char_boundary(s, i);
        let ch = s[p..i].chars().next().unwrap_or(' ');
        if classify_char(ch) == target_class {
            i = p;
        } else {
            break;
        }
    }
    i
}

fn next_word_boundary(s: &str, idx: usize) -> usize {
    let mut i = clamp_char_boundary(s, idx);
    if i >= s.len() {
        return s.len();
    }
    let first_ch = s[i..].chars().next().unwrap_or(' ');
    let first_class = classify_char(first_ch);
    if first_class != CharClass::Whitespace {
        while i < s.len() {
            let ch = s[i..].chars().next().unwrap_or(' ');
            if classify_char(ch) == first_class {
                i += ch.len_utf8();
            } else {
                break;
            }
        }
    }
    // Advance past following whitespace to land cleanly on next word start.
    while i < s.len() {
        let ch = s[i..].chars().next().unwrap_or(' ');
        if classify_char(ch) == CharClass::Whitespace {
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    i
}

fn truncate_to_chars(s: &str, max_chars: usize) -> &str {
    match s.char_indices().nth(max_chars) {
        Some((byte_idx, _)) => &s[..byte_idx],
        None => s,
    }
}

/// Sanitizes pasted UTF-8 text: strips NUL / control bytes and (for single-line fields)
/// flattens internal CR/LF/TAB runs into spaces while trimming outer line breaks.
pub fn sanitize_pasted_text(raw: &str, allow_newlines: bool) -> String {
    if allow_newlines {
        let mut out = String::with_capacity(raw.len());
        let mut chars = raw.chars().peekable();
        while let Some(ch) = chars.next() {
            match ch {
                '\r' => {
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                    out.push('\n');
                }
                '\n' | '\t' => out.push(ch),
                c if (c as u32) < 0x20 || c == '\x7F' => {}
                c => out.push(c),
            }
        }
        return out;
    }

    let trimmed = raw.trim_matches(|c| c == '\r' || c == '\n');
    let mut out = String::with_capacity(trimmed.len());
    let mut prev_was_space_from_break = false;
    let mut chars = trimmed.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                if !prev_was_space_from_break {
                    out.push(' ');
                    prev_was_space_from_break = true;
                }
            }
            '\n' | '\t' => {
                if !prev_was_space_from_break {
                    out.push(' ');
                    prev_was_space_from_break = true;
                }
            }
            c if (c as u32) < 0x20 || c == '\x7F' => {}
            c => {
                out.push(c);
                prev_was_space_from_break = false;
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Comprehensive Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn noop_read() -> Option<String> {
        None
    }
    fn noop_write(_: &str) {}

    #[test]
    fn cjk_and_ascii_cursor_movement_and_editing() {
        let mut ed = TextEditState::with_text("A中B文!");
        assert_eq!(ed.cursor_byte, "A中B文!".len());
        assert_eq!(ed.caret_char_index(), 5);

        // Move Left across '!', '文' (3 bytes), 'B' (1 byte)
        assert_eq!(
            ed.handle_keydown(VK_LEFT as u32, false, false, noop_read, noop_write),
            TextEditAction::CaretOrSelectionChanged
        );
        assert_eq!(ed.caret_char_index(), 4);
        assert_eq!(&ed.text[..ed.cursor_byte], "A中B文");

        ed.handle_keydown(VK_LEFT as u32, false, false, noop_read, noop_write);
        assert_eq!(ed.caret_char_index(), 3);
        assert_eq!(&ed.text[..ed.cursor_byte], "A中B");

        // Backspace deletes 'B'
        assert_eq!(
            ed.handle_keydown(VK_BACK as u32, false, false, noop_read, noop_write),
            TextEditAction::TextChanged
        );
        assert_eq!(ed.text, "A中文!");
        assert_eq!(ed.caret_char_index(), 2);

        // Trailing WM_CHAR(0x08) synthesized by TranslateMessage must NOT double-delete!
        assert_eq!(ed.handle_char(0x08), TextEditAction::Ignored);
        assert_eq!(ed.text, "A中文!");

        // Delete removes '文' (3-byte CJK char) cleanly
        assert_eq!(
            ed.handle_keydown(VK_DELETE as u32, false, false, noop_read, noop_write),
            TextEditAction::TextChanged
        );
        assert_eq!(ed.text, "A中!");
        assert_eq!(ed.caret_char_index(), 2);

        // Home -> 0, Right -> after 'A', insert "测"
        assert_eq!(
            ed.handle_keydown(VK_HOME as u32, false, false, noop_read, noop_write),
            TextEditAction::CaretOrSelectionChanged
        );
        assert_eq!(ed.cursor_byte, 0);
        assert_eq!(ed.caret_char_index(), 0);

        ed.handle_keydown(VK_RIGHT as u32, false, false, noop_read, noop_write);
        assert_eq!(ed.cursor_byte, 1);
        ed.insert_str("测");
        assert_eq!(ed.text, "A测中!");
        assert_eq!(ed.caret_char_index(), 2);

        // End -> len
        assert_eq!(
            ed.handle_keydown(VK_END as u32, false, false, noop_read, noop_write),
            TextEditAction::CaretOrSelectionChanged
        );
        assert_eq!(ed.cursor_byte, ed.text.len());
        assert_eq!(ed.caret_char_index(), 4);

        // Standalone handle_char(0x08) without prior VK_BACK deletes '!'
        assert_eq!(ed.handle_char(0x08), TextEditAction::TextChanged);
        assert_eq!(ed.text, "A测中");
    }

    #[test]
    fn ctrl_a_overwrite_copy_cut_paste_and_shift_selection() {
        let mut ed = TextEditState::with_text("桌面整理DeskPilot");
        let mut clip = String::new();

        // Ctrl+A selects entire buffer
        assert_eq!(
            ed.handle_keydown(VK_A, true, false, noop_read, noop_write),
            TextEditAction::CaretOrSelectionChanged
        );
        assert_eq!(ed.selected_text(), Some("桌面整理DeskPilot"));

        // Ctrl+C copies selection
        assert_eq!(
            ed.handle_keydown(VK_C, true, false, noop_read, |s| clip = s.to_string()),
            TextEditAction::Copied
        );
        assert_eq!(clip, "桌面整理DeskPilot");

        // Typing / inserting overwrites selection
        ed.insert_str("你好");
        assert_eq!(ed.text, "你好");
        assert!(!ed.has_selection());
        assert_eq!(ed.cursor_byte, "你好".len());

        // Ctrl+C with NO selection copies all text
        clip.clear();
        assert_eq!(
            ed.handle_keydown(VK_C, true, false, noop_read, |s| clip = s.to_string()),
            TextEditAction::Copied
        );
        assert_eq!(clip, "你好");

        // Shift+Left selects '好', Ctrl+X cuts only '好'
        assert_eq!(
            ed.handle_keydown(VK_LEFT as u32, false, true, noop_read, noop_write),
            TextEditAction::CaretOrSelectionChanged
        );
        assert_eq!(ed.selected_text(), Some("好"));
        clip.clear();
        assert_eq!(
            ed.handle_keydown(VK_X, true, false, noop_read, |s| clip = s.to_string()),
            TextEditAction::TextChanged
        );
        assert_eq!(clip, "好");
        assert_eq!(ed.text, "你");
        assert!(!ed.has_selection());

        // Ctrl+X with no selection does nothing
        clip.clear();
        assert_eq!(
            ed.handle_keydown(VK_X, true, false, noop_read, |s| clip = s.to_string()),
            TextEditAction::Ignored
        );
        assert!(clip.is_empty());
        assert_eq!(ed.text, "你");

        // Ctrl+V pastes sanitized multiline UTF-8 clipboard
        assert_eq!(
            ed.handle_keydown(
                VK_V,
                true,
                false,
                || Some("世界\r\n第一行\t第二行\x00\r\n".to_string()),
                noop_write,
            ),
            TextEditAction::TextChanged
        );
        assert_eq!(ed.text, "你世界 第一行 第二行");

        // Enter & Escape actions + TranslateMessage duplicate suppression
        assert_eq!(
            ed.handle_keydown(VK_RETURN as u32, false, false, noop_read, noop_write),
            TextEditAction::Submit
        );
        assert_eq!(ed.handle_char(0x0D), TextEditAction::Ignored);
        assert_eq!(
            ed.handle_keydown(VK_ESCAPE as u32, false, false, noop_read, noop_write),
            TextEditAction::Cancel
        );
        assert_eq!(ed.handle_char(0x1B), TextEditAction::Ignored);
    }

    #[test]
    fn utf16_surrogate_pair_decoding_emoji_and_cjk_ext_b() {
        let mut ed = TextEditState::new();

        // 🚀 = U+1F680 -> UTF-16 surrogate pair (0xD83D, 0xDE80)
        assert_eq!(ed.handle_char(0xD83D), TextEditAction::Ignored);
        assert_eq!(ed.high_surrogate, Some(0xD83D));
        assert_eq!(ed.handle_char(0xDE80), TextEditAction::TextChanged);
        assert_eq!(ed.high_surrogate, None);
        assert_eq!(ed.text, "🚀");

        // CJK Extension B '𠮷' = U+20BB7 -> UTF-16 surrogate pair (0xD842, 0xDFB7)
        assert_eq!(ed.handle_char(0xD842), TextEditAction::Ignored);
        assert_eq!(ed.handle_char(0xDFB7), TextEditAction::TextChanged);
        assert_eq!(ed.text, "🚀𠮷");
        assert_eq!(ed.caret_char_index(), 2);

        // Dangling high surrogate followed by normal ASCII recovers cleanly
        assert_eq!(ed.handle_char(0xD83D), TextEditAction::Ignored);
        assert_eq!(ed.handle_char('!' as usize), TextEditAction::TextChanged);
        assert_eq!(ed.high_surrogate, None);
        assert_eq!(ed.text, "🚀𠮷!");

        // Control chars (< 0x20 except BS/Enter/Esc) and 0x7F are ignored
        assert_eq!(ed.handle_char(0x01), TextEditAction::Ignored); // Ctrl+A
        assert_eq!(ed.handle_char(0x03), TextEditAction::Ignored); // Ctrl+C
        assert_eq!(ed.handle_char(0x16), TextEditAction::Ignored); // Ctrl+V
        assert_eq!(ed.handle_char(0x7F), TextEditAction::Ignored); // Ctrl+Backspace DEL
        assert_eq!(ed.text, "🚀𠮷!");
    }

    #[test]
    fn ime_preedit_display_commit_over_selection_and_end_clear() {
        let mut ed = TextEditState::with_text("打开文件");
        // Select "文件" via Shift+Left x2
        ed.handle_keydown(VK_LEFT as u32, false, true, noop_read, noop_write);
        ed.handle_keydown(VK_LEFT as u32, false, true, noop_read, noop_write);
        assert_eq!(ed.selected_text(), Some("文件"));

        // Live IME pre-edit composition replaces visual selection span while composing
        assert!(ed.set_composition("zhuomian"));
        let (display, comp_start, comp_end) = ed.display_text_with_composition();
        assert_eq!(display, "打开zhuomian");
        assert_eq!(&display[comp_start..comp_end], "zhuomian");
        assert_eq!(comp_start, "打开".len());
        assert_eq!(comp_end, "打开zhuomian".len());
        assert_eq!(ed.caret_char_index(), 2 + "zhuomian".len());
        // Original text hasn't been destructively overwritten yet until commit
        assert_eq!(ed.text, "打开文件");

        // Commit finalized Chinese text replaces selection and clears composition
        assert!(ed.commit_composition("桌面"));
        assert_eq!(ed.text, "打开桌面");
        assert!(ed.composition.is_empty());
        assert!(!ed.has_selection());
        let (display_after, s2, e2) = ed.display_text_with_composition();
        assert_eq!(display_after, "打开桌面");
        assert_eq!(s2, e2);
        assert_eq!(s2, "打开桌面".len());
        assert_eq!(ed.caret_char_index(), 4);

        // End composition clears any pending pre-edit cleanly
        ed.set_composition("ceshi");
        assert!(!ed.composition.is_empty());
        ed.handle_ime_end_composition();
        assert!(ed.composition.is_empty());
    }

    #[test]
    fn sync_external_and_max_chars_and_null_hwnd_safety() {
        let mut ed = TextEditState::with_text("hello").with_max_chars(6);
        ed.handle_keydown(VK_LEFT as u32, false, false, noop_read, noop_write);
        assert_eq!(ed.cursor_byte, 4);

        // Identical external string preserves caret position
        ed.sync_external("hello");
        assert_eq!(ed.cursor_byte, 4);

        // Changed external string resets caret to end & clears composition
        ed.set_composition("ni");
        ed.sync_external("你好");
        assert_eq!(ed.text, "你好");
        assert_eq!(ed.cursor_byte, "你好".len());
        assert!(ed.composition.is_empty());

        // max_chars cap truncates cleanly on UTF-8 boundary
        ed.insert_str("世界和平啊");
        assert_eq!(ed.text, "你好世界和平");
        assert_eq!(ed.text.chars().count(), 6);

        // Null HWND IME calls are 100% safe no-ops
        TextEditState::handle_ime_start_composition(null_mut(), 100, 40, 24);
        let outcome = ed.handle_ime_composition(null_mut(), GCS_RESULTSTR as isize, 100, 40, 24);
        assert!(!outcome.handled_result);
        assert!(!outcome.changed);
    }
}
