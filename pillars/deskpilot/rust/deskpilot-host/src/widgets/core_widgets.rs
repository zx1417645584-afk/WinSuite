//! Core 6 built-in optical liquid-glass desktop widgets:
//! 1. Clock (card / minimal / analog + lunar subtitle)
//! 2. Pomodoro (ring gauge + Focus/Short/Long Break + Start/Pause/Reset)
//! 3. Countdown (target date parser + days remaining + progress bar)
//! 4. QuickNote (inline keyboard editing + config persistence)
//! 5. AudioSpectrum (multi-palette smoothed reactive bars)
//! 6. Media (live SMTC metadata + Prev / Play-Pause / Next controls)

use core::cell::UnsafeCell;

use deskpilot_glass::{
    OverlayBitmapLayer, OverlayPrimitive, OverlayRichText, OverlayTextAlign, measure_text_size,
};
use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GWL_EXSTYLE, GetClientRect, GetWindowLongW, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SetForegroundWindow, SetTimer, SetWindowLongW, SetWindowPos, WS_EX_NOACTIVATE,
};

use crate::clipboard::{read_system_clipboard_text, write_system_clipboard_text};
use crate::config::{DesktopWidgetsConfig, save_widget_string};
use crate::control_center::RoundedAlbumArtCache;
use crate::ime_edit::{
    ImeCompositionOutcome, TextEditAction, TextEditState, disable_ime_for_window,
    enable_ime_for_window,
};
use crate::providers::{append_ring_gauge_primitives, compute_lunar_info, days_in_gregorian_month};
use crate::smtc::{SMTC_CMD_NEXT, SMTC_CMD_PLAY_PAUSE, SMTC_CMD_PREV};

use super::base::{
    COL_ACCENT_AMBER, COL_ACCENT_CYAN, COL_ACCENT_MINT, COL_ACCENT_ROSE, COL_ACCENT_VIOLET,
    COL_CARD_BORDER, COL_CARD_SUB, COL_TEXT_MUTED, COL_TEXT_PRIMARY, COL_TEXT_SUB, MediaGlyphKind,
    PomodoroPhase, TIMER_WIDGET_MEDIA_FEEDBACK_ID, WIDGET_MEDIA_FEEDBACK_MS, WidgetBreakpoint,
    WidgetHit, WidgetInstance, WidgetKind, WidgetRuntimeState, compute_multiline_caret_offset,
    compute_widget_fold_padding, local_system_time, push_ellipse, push_line,
    push_media_transport_glyph, push_pill_button, push_rect, push_text, push_text_wrap,
    weekday_zh, widget_inner_radius,
};

const MEDIA_WIDGET_ART_RADIUS_RATIO: f32 = 14.0 / 56.0;

thread_local! {
    static MEDIA_WIDGET_ART: UnsafeCell<RoundedAlbumArtCache> =
        UnsafeCell::new(RoundedAlbumArtCache::default());
}

fn sync_media_widget_album_art(has_session: bool) -> bool {
    MEDIA_WIDGET_ART.with(|cell| {
        // SAFETY: Widget ticks, clicks, and scene builds run sequentially on the single UI
        // thread and never re-enter while `OverlayPrimitive` slices are borrowed for present.
        let cache = unsafe { &mut *cell.get() };
        cache.sync(has_session, MEDIA_WIDGET_ART_RADIUS_RATIO)
    })
}

fn media_widget_album_art_layer<'a>(
    has_session: bool,
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
) -> Option<OverlayBitmapLayer<'a>> {
    let _ = sync_media_widget_album_art(has_session);
    let (ptr, len, src_w, src_h) = MEDIA_WIDGET_ART.with(|cell| {
        // SAFETY: No mutable borrow is active; `sync_media_widget_album_art` completed above.
        let cache = unsafe { &*cell.get() };
        cache.raw_parts()
    })?;
    // SAFETY: The rounded album-art buffer stays immutable and alive in `MEDIA_WIDGET_ART` on
    // this UI thread throughout the synchronous `dcomp_present_primitives` call that consumes
    // `out`, before control returns to the Win32 message loop.
    let pbgra = unsafe { core::slice::from_raw_parts(ptr, len) };
    Some(OverlayBitmapLayer {
        pbgra,
        src_w,
        src_h,
        src_rect: None,
        dst_left: left,
        dst_top: top,
        dst_right: right,
        dst_bottom: bottom,
        opacity: 1.0,
    })
}

pub fn build_core_widget_scene<'a>(
    kind: WidgetKind,
    cfg: &DesktopWidgetsConfig,
    state: &WidgetRuntimeState,
    w: f32,
    h: f32,
    dpi: f32,
    out: &mut Vec<OverlayPrimitive<'a>>,
    hits: &mut Vec<WidgetHit>,
) {
    match kind {
        WidgetKind::Clock => render_clock(state, w, h, dpi, out, hits),
        WidgetKind::Pomodoro => render_pomodoro(cfg, state, w, h, dpi, out, hits),
        WidgetKind::Countdown => render_countdown(cfg, state, w, h, dpi, out, hits),
        WidgetKind::QuickNote => render_quick_note(cfg, state, w, h, dpi, out, hits),
        WidgetKind::AudioSpectrum => render_audio_spectrum(cfg, state, w, h, dpi, out, hits),
        WidgetKind::Media => render_media(state, w, h, dpi, out, hits),
        _ => {}
    }
}

pub fn tick_core_widget(w: &mut WidgetInstance) -> bool {
    match w.kind {
        WidgetKind::Clock | WidgetKind::Countdown => true,
        WidgetKind::Pomodoro => {
            if !w.state.pomo_running {
                return false;
            }
            if w.state.pomo_remaining_sec > 0 {
                w.state.pomo_remaining_sec -= 1;
            }
            if w.state.pomo_remaining_sec <= 0 {
                match w.state.pomo_phase {
                    PomodoroPhase::Focus => {
                        w.state.pomo_completed += 1;
                        w.state.pomo_phase = if w.state.pomo_completed % 4 == 0 {
                            PomodoroPhase::LongBreak
                        } else {
                            PomodoroPhase::ShortBreak
                        };
                    }
                    PomodoroPhase::ShortBreak | PomodoroPhase::LongBreak => {
                        w.state.pomo_phase = PomodoroPhase::Focus;
                    }
                }
                w.state.pomo_remaining_sec = phase_total_seconds(&w.cfg, w.state.pomo_phase);
                w.state.pomo_running = false;
            }
            true
        }
        WidgetKind::Media => {
            if let Some(smtc) = w.smtc.as_ref() {
                let snap = smtc.query_snapshot();
                let changed = snap.title != w.state.media_snap.title
                    || snap.artist != w.state.media_snap.artist
                    || snap.is_playing != w.state.media_snap.is_playing
                    || snap.has_session != w.state.media_snap.has_session;
                w.state.media_snap = snap;
                let art_changed = sync_media_widget_album_art(w.state.media_snap.has_session);
                return changed || art_changed || w.state.media_snap.is_playing;
            }
            sync_media_widget_album_art(false)
        }
        WidgetKind::AudioSpectrum => {
            let n = w.state.spectrum_bars.len().max(1);
            let (live, fft_bins) = super::audio_loopback::sample_spectrum_bars(n);
            let mut max_delta = 0.0f32;
            for (i, bar) in w.state.spectrum_bars.iter_mut().enumerate() {
                let target = if live {
                    fft_bins.get(i).copied().unwrap_or(0.08).clamp(0.08, 0.98)
                } else {
                    0.08
                };
                let prev = *bar;
                let next = if target > prev {
                    prev * 0.35 + target * 0.65
                } else {
                    prev * 0.72 + target * 0.28
                };
                max_delta = max_delta.max((next - prev).abs());
                *bar = next;
            }
            live || max_delta > 0.004
        }
        _ => false,
    }
}

pub fn handle_core_click(w: &mut WidgetInstance, action: &str, _index: i32) -> bool {
    match action {
        "clock_style" => {
            let next = match w.state.clock_style.to_ascii_lowercase().as_str() {
                "card" => "minimal",
                "minimal" => "analog",
                _ => "card",
            };
            w.state.clock_style = next.to_string();
            w.cfg.clock_style = next.to_string();
            let _ = save_widget_string(None, "ClockStyle", next);
            let (lw, lh) = WidgetKind::Clock.logical_size(&w.cfg);
            let dpi_x = if w.metrics.dpi_scale_x > 0.1 {
                w.metrics.dpi_scale_x
            } else {
                1.0
            };
            let dpi_y = if w.metrics.dpi_scale_y > 0.1 {
                w.metrics.dpi_scale_y
            } else {
                1.0
            };
            let nw = (lw * dpi_x).round().max(120.0) as i32;
            let nh = (lh * dpi_y).round().max(64.0) as i32;
            let work_r = w.metrics.work_left + w.metrics.work_w;
            let work_b = w.metrics.work_top + w.metrics.work_h;
            if work_r > w.metrics.work_left && work_b > w.metrics.work_top {
                w.logical_x = w
                    .logical_x
                    .clamp(w.metrics.work_left, (work_r - nw).max(w.metrics.work_left));
                w.logical_y = w
                    .logical_y
                    .clamp(w.metrics.work_top, (work_b - nh).max(w.metrics.work_top));
            }
            let (pad_x, pad_y) = compute_widget_fold_padding(
                w.logical_x,
                w.logical_y,
                nw,
                nh,
                &w.metrics,
                &w.fold_cfg,
            );
            w.logical_w = nw;
            w.logical_h = nh;
            w.fold_pad_x = pad_x;
            w.fold_pad_y = pad_y;
            w.win_rect = (w.logical_x, w.logical_y, nw, nh);
            w.sync_sig = super::compute_widget_sync_sig_with_fold(
                w.kind,
                &w.cfg,
                &w.fold_cfg,
                &w.metrics,
                w.win_rect,
                w.visible,
            );
            w.backdrop_buf.clear();
            w.last_sig = 0;
            if !w.hwnd.is_null() {
                let anchor = crate::desktop::resolve_above_desktop_anchor(w.hwnd);
                unsafe {
                    SetWindowPos(
                        w.hwnd,
                        anchor,
                        w.logical_x - pad_x,
                        w.logical_y - pad_y,
                        nw + pad_x * 2,
                        nh + pad_y * 2,
                        SWP_NOACTIVATE,
                    );
                }
            }
            true
        }
        "pomo_toggle" => {
            w.state.pomo_running = !w.state.pomo_running;
            true
        }
        "pomo_reset" => {
            w.state.pomo_running = false;
            w.state.pomo_remaining_sec = phase_total_seconds(&w.cfg, w.state.pomo_phase);
            true
        }
        "pomo_mode" => {
            w.state.pomo_phase = match w.state.pomo_phase {
                PomodoroPhase::Focus => PomodoroPhase::ShortBreak,
                PomodoroPhase::ShortBreak => PomodoroPhase::LongBreak,
                PomodoroPhase::LongBreak => PomodoroPhase::Focus,
            };
            w.state.pomo_running = false;
            w.state.pomo_remaining_sec = phase_total_seconds(&w.cfg, w.state.pomo_phase);
            true
        }
        "cd_plus7" => {
            w.state.countdown_offset_days = (w.state.countdown_offset_days + 7).min(3650);
            true
        }
        "cd_reset" => {
            w.state.countdown_offset_days = 0;
            true
        }
        "note_edit" => {
            if w.state.note_editing {
                finish_note_edit(w)
            } else {
                w.state.note_edit.sync_external(&w.state.note_text);
                w.state.note_editing = true;
                super::set_widget_edit_focus_hwnd(w.hwnd, true);
                if !w.hwnd.is_null() {
                    enable_ime_for_window(w.hwnd);
                    unsafe {
                        let ex = GetWindowLongW(w.hwnd, GWL_EXSTYLE);
                        SetWindowLongW(w.hwnd, GWL_EXSTYLE, ex & !(WS_EX_NOACTIVATE as i32));
                        SetWindowPos(
                            w.hwnd,
                            std::ptr::null_mut(),
                            0,
                            0,
                            0,
                            0,
                            SWP_NOMOVE | SWP_NOSIZE | SWP_FRAMECHANGED,
                        );
                        SetForegroundWindow(w.hwnd);
                        SetFocus(w.hwnd);
                    }
                    let (cx, cy, lh) = note_ime_anchor(w);
                    TextEditState::handle_ime_start_composition(w.hwnd, cx, cy, lh);
                }
                true
            }
        }
        "note_clear" => {
            w.state.note_edit.clear();
            w.state.note_text.clear();
            let _ = save_widget_string(None, "NoteText", "");
            true
        }
        "spec_palette" => {
            let next = match w.state.spectrum_palette.to_ascii_lowercase().as_str() {
                "aurora" => "neon",
                "neon" => "sunset",
                "sunset" => "ocean",
                _ => "aurora",
            };
            w.state.spectrum_palette = next.to_string();
            w.cfg.spectrum_palette = next.to_string();
            let _ = save_widget_string(None, "SpectrumPalette", next);
            true
        }
        "media_prev" => {
            if let Some(s) = w.smtc.as_ref() {
                let _ = s.send_command(SMTC_CMD_PREV);
                w.state.media_snap = s.query_snapshot();
                let _ = sync_media_widget_album_art(w.state.media_snap.has_session);
                if !w.hwnd.is_null() {
                    unsafe {
                        SetTimer(
                            w.hwnd,
                            TIMER_WIDGET_MEDIA_FEEDBACK_ID,
                            WIDGET_MEDIA_FEEDBACK_MS,
                            None,
                        );
                    }
                }
            }
            true
        }
        "media_play" => {
            if let Some(s) = w.smtc.as_ref() {
                let _ = s.send_command(SMTC_CMD_PLAY_PAUSE);
                w.state.media_snap = s.query_snapshot();
                let _ = sync_media_widget_album_art(w.state.media_snap.has_session);
                if !w.hwnd.is_null() {
                    unsafe {
                        SetTimer(
                            w.hwnd,
                            TIMER_WIDGET_MEDIA_FEEDBACK_ID,
                            WIDGET_MEDIA_FEEDBACK_MS,
                            None,
                        );
                    }
                }
            }
            true
        }
        "media_next" => {
            if let Some(s) = w.smtc.as_ref() {
                let _ = s.send_command(SMTC_CMD_NEXT);
                w.state.media_snap = s.query_snapshot();
                let _ = sync_media_widget_album_art(w.state.media_snap.has_session);
                if !w.hwnd.is_null() {
                    unsafe {
                        SetTimer(
                            w.hwnd,
                            TIMER_WIDGET_MEDIA_FEEDBACK_ID,
                            WIDGET_MEDIA_FEEDBACK_MS,
                            None,
                        );
                    }
                }
            }
            true
        }
        _ => false,
    }
}

pub fn note_ime_anchor(w: &WidgetInstance) -> (i32, i32, i32) {
    let dpi = w.dpi();
    let (wf, hf) = if !w.hwnd.is_null() {
        let mut rc: RECT = unsafe { core::mem::zeroed() };
        if unsafe { GetClientRect(w.hwnd, &mut rc) } != 0 {
            (
                (rc.right - rc.left).max(1) as f32,
                (rc.bottom - rc.top).max(1) as f32,
            )
        } else {
            (w.win_rect.2.max(1) as f32, w.win_rect.3.max(1) as f32)
        }
    } else {
        (w.win_rect.2.max(200) as f32, w.win_rect.3.max(150) as f32)
    };
    let safe_dpi = if dpi > 0.1 { dpi } else { 1.0 };
    let bp = WidgetBreakpoint::classify(wf, hf, safe_dpi);
    let compact = bp == WidgetBreakpoint::Compact || (hf / safe_dpi) < 130.0;
    let pad = if compact { 10.0 * dpi } else { 14.0 * dpi };
    let box_top = if compact { 32.0 * dpi } else { 38.0 * dpi };
    let footer_h = if bp == WidgetBreakpoint::Expanded && (hf / safe_dpi) >= 260.0 {
        22.0 * dpi
    } else {
        0.0
    };
    let box_bot = hf - pad - footer_h;
    let tx_l = pad + 10.0 * dpi;
    let tx_t = box_top + 8.0 * dpi;
    let tx_r = (wf - pad - 10.0 * dpi).max(tx_l + 20.0);
    let tx_b = (box_bot - 8.0 * dpi).max(tx_t + 20.0);
    let font_sz = if bp == WidgetBreakpoint::Expanded && (wf / safe_dpi) >= 320.0 {
        12.5 * dpi
    } else {
        11.5 * dpi
    };
    let (full_display, _, _) = w.state.note_edit.display_text_with_composition();
    let caret_byte = w.state.note_edit.caret_byte_in_display().min(full_display.len());
    let (dx, dy, lh) =
        compute_multiline_caret_offset(&full_display, caret_byte, font_sz, (tx_r - tx_l).max(16.0));
    let cx = (tx_l + dx).min(tx_r).round() as i32;
    let cy = (tx_t + dy).min((tx_b - lh).max(tx_t)).round() as i32;
    (cx, cy, lh.max(14.0 * dpi).round() as i32)
}

pub fn finish_note_edit(w: &mut WidgetInstance) -> bool {
    if !w.state.note_editing {
        return false;
    }
    w.state.note_edit.handle_ime_end_composition();
    w.state.note_text.clone_from(&w.state.note_edit.text);
    w.state.note_editing = false;
    super::set_widget_edit_focus_hwnd(w.hwnd, false);
    if !w.hwnd.is_null() {
        disable_ime_for_window(w.hwnd);
        unsafe {
            let ex = GetWindowLongW(w.hwnd, GWL_EXSTYLE);
            SetWindowLongW(w.hwnd, GWL_EXSTYLE, ex | (WS_EX_NOACTIVATE as i32));
            let anchor = crate::desktop::resolve_above_desktop_anchor(w.hwnd);
            SetWindowPos(
                w.hwnd,
                anchor,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
        }
    }
    let _ = save_widget_string(None, "NoteText", &w.state.note_text);
    true
}

pub fn handle_note_keydown(
    w: &mut WidgetInstance,
    vk: u32,
    ctrl: bool,
    shift: bool,
) -> (bool, bool) {
    if !w.state.note_editing {
        return (false, false);
    }
    let act = w.state.note_edit.handle_keydown(
        vk,
        ctrl,
        shift,
        read_system_clipboard_text,
        |s| {
            let _ = write_system_clipboard_text(s);
        },
    );
    match act {
        TextEditAction::Cancel => (true, finish_note_edit(w)),
        TextEditAction::Submit => {
            w.state.note_edit.insert_str("\n");
            w.state.note_text.clone_from(&w.state.note_edit.text);
            if !w.hwnd.is_null() {
                let (cx, cy, lh) = note_ime_anchor(w);
                TextEditState::handle_ime_start_composition(w.hwnd, cx, cy, lh);
            }
            (true, true)
        }
        TextEditAction::TextChanged => {
            w.state.note_text.clone_from(&w.state.note_edit.text);
            if !w.hwnd.is_null() {
                let (cx, cy, lh) = note_ime_anchor(w);
                TextEditState::handle_ime_start_composition(w.hwnd, cx, cy, lh);
            }
            (true, true)
        }
        TextEditAction::CaretOrSelectionChanged => {
            if !w.hwnd.is_null() {
                let (cx, cy, lh) = note_ime_anchor(w);
                TextEditState::handle_ime_start_composition(w.hwnd, cx, cy, lh);
            }
            (true, true)
        }
        TextEditAction::Copied => (true, false),
        TextEditAction::Ignored => (false, false),
    }
}

pub fn handle_note_char(w: &mut WidgetInstance, wparam: usize) -> (bool, bool) {
    if !w.state.note_editing {
        return (false, false);
    }
    match w.state.note_edit.handle_char(wparam) {
        TextEditAction::Cancel => (true, finish_note_edit(w)),
        TextEditAction::Submit => {
            w.state.note_edit.insert_str("\n");
            w.state.note_text.clone_from(&w.state.note_edit.text);
            if !w.hwnd.is_null() {
                let (cx, cy, lh) = note_ime_anchor(w);
                TextEditState::handle_ime_start_composition(w.hwnd, cx, cy, lh);
            }
            (true, true)
        }
        TextEditAction::TextChanged => {
            w.state.note_text.clone_from(&w.state.note_edit.text);
            if !w.hwnd.is_null() {
                let (cx, cy, lh) = note_ime_anchor(w);
                TextEditState::handle_ime_start_composition(w.hwnd, cx, cy, lh);
            }
            (true, true)
        }
        TextEditAction::CaretOrSelectionChanged => (true, true),
        TextEditAction::Copied => (true, false),
        TextEditAction::Ignored => (w.state.note_edit.high_surrogate.is_some(), false),
    }
}

pub fn handle_note_ime_composition(
    w: &mut WidgetInstance,
    hwnd: HWND,
    lparam: isize,
) -> ImeCompositionOutcome {
    if !w.state.note_editing {
        return ImeCompositionOutcome::default();
    }
    let (cx, cy, lh) = note_ime_anchor(w);
    let outcome = w
        .state
        .note_edit
        .handle_ime_composition(hwnd, lparam, cx, cy, lh);
    w.state.note_text.clone_from(&w.state.note_edit.text);
    if outcome.changed {
        let (ncx, ncy, nlh) = note_ime_anchor(w);
        TextEditState::handle_ime_start_composition(hwnd, ncx, ncy, nlh);
    }
    outcome
}

pub fn handle_note_ime_end(w: &mut WidgetInstance) -> bool {
    let had = !w.state.note_edit.composition.is_empty();
    w.state.note_edit.handle_ime_end_composition();
    had
}

// ---------------------------------------------------------------------------
// 1. Clock
// ---------------------------------------------------------------------------

fn render_clock<'a>(
    state: &WidgetRuntimeState,
    w: f32,
    h: f32,
    dpi: f32,
    out: &mut Vec<OverlayPrimitive<'a>>,
    hits: &mut Vec<WidgetHit>,
) {
    let now = local_system_time();
    let safe_dpi = if dpi > 0.1 { dpi } else { 1.0 };
    let lw = w / safe_dpi;
    let lh = h / safe_dpi;
    let bp = WidgetBreakpoint::classify(w, h, safe_dpi);
    let compact = bp == WidgetBreakpoint::Compact;
    let expanded = bp == WidgetBreakpoint::Expanded;
    let pad = if compact { 10.0 * dpi } else { 16.0 * dpi };
    let lunar = compute_lunar_info(now.wYear as i32, now.wMonth as u32, now.wDay as u32);
    let style = state.clock_style.to_ascii_lowercase();

    if style == "analog" {
        let show_date = !compact && lh >= 130.0;
        let show_style_btn = lw >= 180.0 && lh >= 110.0;
        let cx = w * 0.5;
        let cy = if show_date { h * 0.46 } else { h * 0.5 };
        let max_r = if show_date {
            (w * 0.42).min((h - 32.0 * dpi) * 0.44)
        } else {
            w.min(h) * 0.42
        };
        let r = max_r.max(24.0 * dpi);
        push_ellipse(out, cx, cy, r, r, 0x160F_172A, 0x4AFF_FFFF, 1.5 * dpi);
        for i in 0..12 {
            let ang = (i as f32) * std::f32::consts::TAU / 12.0 - std::f32::consts::FRAC_PI_2;
            let inner = if i % 3 == 0 { r * 0.80 } else { r * 0.87 };
            let outer = r * 0.94;
            push_line(
                out,
                cx + ang.cos() * inner,
                cy + ang.sin() * inner,
                cx + ang.cos() * outer,
                cy + ang.sin() * outer,
                if i % 3 == 0 { COL_TEXT_PRIMARY } else { COL_TEXT_MUTED },
                if i % 3 == 0 { 2.0 * dpi } else { 1.1 * dpi },
            );
        }
        let sec = now.wSecond as f32;
        let min = now.wMinute as f32 + sec / 60.0;
        let hr = (now.wHour % 12) as f32 + min / 60.0;
        let hr_a = hr * std::f32::consts::TAU / 12.0 - std::f32::consts::FRAC_PI_2;
        let min_a = min * std::f32::consts::TAU / 60.0 - std::f32::consts::FRAC_PI_2;
        let sec_a = sec * std::f32::consts::TAU / 60.0 - std::f32::consts::FRAC_PI_2;
        push_line(out, cx, cy, cx + hr_a.cos() * r * 0.50, cy + hr_a.sin() * r * 0.50, COL_TEXT_PRIMARY, 3.2 * dpi);
        push_line(out, cx, cy, cx + min_a.cos() * r * 0.72, cy + min_a.sin() * r * 0.72, COL_TEXT_SUB, 2.2 * dpi);
        push_line(out, cx, cy, cx + sec_a.cos() * r * 0.80, cy + sec_a.sin() * r * 0.80, COL_ACCENT_CYAN, 1.3 * dpi);
        push_ellipse(out, cx, cy, 3.5 * dpi, 3.5 * dpi, COL_ACCENT_CYAN, COL_TEXT_PRIMARY, 1.0);
        if show_date {
            let date_sz = if expanded { 12.0 * dpi } else { 10.5 * dpi };
            let date_txt = if expanded {
                format!(
                    "{:02}月{:02}日 {} · 农历{}",
                    now.wMonth,
                    now.wDay,
                    weekday_zh(now.wDayOfWeek),
                    lunar.month_day_text
                )
            } else {
                format!("{:02}月{:02}日 {}", now.wMonth, now.wDay, weekday_zh(now.wDayOfWeek))
            };
            push_text(
                out,
                date_txt,
                pad,
                h - 28.0 * dpi,
                w - pad,
                h - 8.0 * dpi,
                date_sz,
                true,
                COL_TEXT_SUB,
                OverlayTextAlign::Center,
            );
        }
        if show_style_btn {
            push_pill_button(
                out,
                hits,
                "clock_style",
                0,
                "样式",
                w - 52.0 * dpi,
                8.0 * dpi,
                w - 10.0 * dpi,
                26.0 * dpi,
                COL_CARD_SUB,
                COL_TEXT_SUB,
                dpi,
            );
        }
        return;
    }

    let time_str = format!("{:02}:{:02}", now.wHour, now.wMinute);
    let sec_str = format!(":{:02}", now.wSecond);
    let date_str = if lw < 220.0 {
        format!("{:02}月{:02}日 {}", now.wMonth, now.wDay, weekday_zh(now.wDayOfWeek))
    } else if expanded {
        format!(
            "{}年{:02}月{:02}日 {} · 农历{} · 第{}周",
            now.wYear,
            now.wMonth,
            now.wDay,
            weekday_zh(now.wDayOfWeek),
            lunar.month_day_text,
            lunar.week_of_year
        )
    } else {
        format!(
            "{}年{:02}月{:02}日 {} · 农历{}",
            now.wYear,
            now.wMonth,
            now.wDay,
            weekday_zh(now.wDayOfWeek),
            lunar.month_day_text
        )
    };

    if style == "minimal" {
        if compact {
            let font_sz = (lh * 0.42).clamp(22.0, 32.0) * dpi;
            push_text(
                out,
                if lw < 185.0 { time_str } else { format!("{}{}", time_str, sec_str) },
                pad,
                8.0 * dpi,
                w - pad,
                h - 8.0 * dpi,
                font_sz,
                true,
                COL_TEXT_PRIMARY,
                OverlayTextAlign::Center,
            );
        } else {
            let date_top = (h - 32.0 * dpi).max(h * 0.62);
            let avail_h_logical = ((date_top - 18.0 * dpi) / safe_dpi).max(20.0);
            let base_hero = if expanded {
                (lw * 0.14).clamp(38.0, 56.0)
            } else {
                34.0
            };
            let hero_sz = base_hero.min(avail_h_logical * 0.78).max(20.0) * dpi;
            push_text(
                out,
                format!("{}{}", time_str, sec_str),
                pad,
                14.0 * dpi,
                w - pad,
                date_top - 4.0 * dpi,
                hero_sz,
                true,
                COL_TEXT_PRIMARY,
                OverlayTextAlign::Center,
            );
            push_text(
                out,
                date_str,
                pad,
                date_top,
                w - pad,
                h - 10.0 * dpi,
                if expanded { 12.5 * dpi } else { 11.0 * dpi },
                false,
                COL_TEXT_SUB,
                OverlayTextAlign::Center,
            );
        }
    } else if compact {
        let hero_sz = (lh * 0.44).clamp(22.0, 34.0) * dpi;
        let show_sec = lw >= 190.0;
        let time_r = if show_sec { w - 58.0 * dpi } else { w - pad };
        push_text(
            out,
            time_str,
            pad,
            8.0 * dpi,
            time_r,
            h - 8.0 * dpi,
            hero_sz,
            true,
            COL_TEXT_PRIMARY,
            OverlayTextAlign::Leading,
        );
        if show_sec {
            push_text(
                out,
                sec_str,
                w - 60.0 * dpi,
                h * 0.34,
                w - pad,
                h - 10.0 * dpi,
                (hero_sz * 0.48).max(13.0 * dpi),
                true,
                COL_ACCENT_CYAN,
                OverlayTextAlign::Trailing,
            );
        }
    } else {
        let date_top = h - if expanded { 36.0 * dpi } else { 32.0 * dpi };
        let time_top = 30.0 * dpi;
        let time_bot = (date_top - 4.0 * dpi).max(time_top + 20.0 * dpi);
        let avail_h_logical = ((time_bot - time_top) / safe_dpi).max(20.0);
        let base_hero = if expanded {
            (lw * 0.165).clamp(44.0, 62.0)
        } else {
            (lw * 0.165).clamp(24.0, 40.0)
        };
        let hero_sz = base_hero.min(avail_h_logical * 0.78).max(20.0) * dpi;
        let sec_sz = (hero_sz * 0.45).clamp(
            13.0 * dpi,
            if expanded { 28.0 * dpi } else { 18.0 * dpi },
        );
        let sec_col_w = if expanded { 88.0 * dpi } else { 70.0 * dpi };
        push_text(
            out,
            "实时时钟",
            pad,
            12.0 * dpi,
            w - 72.0 * dpi,
            28.0 * dpi,
            if expanded { 11.5 * dpi } else { 10.5 * dpi },
            true,
            COL_ACCENT_CYAN,
            OverlayTextAlign::Leading,
        );
        push_text(
            out,
            time_str,
            pad,
            time_top,
            w - sec_col_w,
            time_bot,
            hero_sz,
            true,
            COL_TEXT_PRIMARY,
            OverlayTextAlign::Leading,
        );
        let sec_top = (date_top - sec_sz * 1.45 - 6.0 * dpi).max(time_top);
        push_text(
            out,
            sec_str,
            w - sec_col_w - 4.0 * dpi,
            sec_top,
            w - pad,
            date_top - 6.0 * dpi,
            sec_sz,
            true,
            COL_ACCENT_CYAN,
            OverlayTextAlign::Trailing,
        );
        push_text(
            out,
            date_str,
            pad,
            date_top,
            w - pad,
            h - 10.0 * dpi,
            if expanded { 12.2 * dpi } else { 11.0 * dpi },
            false,
            COL_TEXT_SUB,
            OverlayTextAlign::Leading,
        );
    }

    if !compact {
        push_pill_button(
            out,
            hits,
            "clock_style",
            0,
            "样式",
            w - 56.0 * dpi,
            10.0 * dpi,
            w - 12.0 * dpi,
            28.0 * dpi,
            COL_CARD_SUB,
            COL_TEXT_SUB,
            dpi,
        );
    }
}

// ---------------------------------------------------------------------------
// 2. Pomodoro
// ---------------------------------------------------------------------------

pub fn phase_total_seconds(cfg: &DesktopWidgetsConfig, phase: PomodoroPhase) -> i32 {
    match phase {
        PomodoroPhase::Focus => cfg.focus_minutes.clamp(1, 180) * 60,
        PomodoroPhase::ShortBreak => cfg.short_break_minutes.clamp(1, 60) * 60,
        PomodoroPhase::LongBreak => cfg.long_break_minutes.clamp(1, 90) * 60,
    }
}

fn render_pomodoro<'a>(
    cfg: &DesktopWidgetsConfig,
    state: &WidgetRuntimeState,
    w: f32,
    h: f32,
    dpi: f32,
    out: &mut Vec<OverlayPrimitive<'a>>,
    hits: &mut Vec<WidgetHit>,
) {
    let safe_dpi = if dpi > 0.1 { dpi } else { 1.0 };
    let lw = w / safe_dpi;
    let lh = h / safe_dpi;
    let bp = WidgetBreakpoint::classify(w, h, safe_dpi);
    let compact = bp == WidgetBreakpoint::Compact || lh < 138.0 || lw < 200.0;
    let expanded = !compact && (bp == WidgetBreakpoint::Expanded);
    let pad = if compact { 10.0 * dpi } else { 14.0 * dpi };
    let (phase_name, accent) = match state.pomo_phase {
        PomodoroPhase::Focus => ("番茄专注", COL_ACCENT_ROSE),
        PomodoroPhase::ShortBreak => ("短暂休息", COL_ACCENT_MINT),
        PomodoroPhase::LongBreak => ("深度长休", COL_ACCENT_CYAN),
    };
    let total = phase_total_seconds(cfg, state.pomo_phase).max(1);
    let pct = ((state.pomo_remaining_sec.max(0) * 100) / total).clamp(0, 100);
    let mins = state.pomo_remaining_sec.max(0) / 60;
    let secs = state.pomo_remaining_sec.max(0) % 60;

    if compact {
        push_text(
            out,
            format!("🍅 {}", phase_name),
            pad,
            8.0 * dpi,
            w - 50.0 * dpi,
            24.0 * dpi,
            10.5 * dpi,
            true,
            COL_TEXT_PRIMARY,
            OverlayTextAlign::Leading,
        );
        push_pill_button(
            out,
            hits,
            "pomo_mode",
            0,
            "切",
            w - 42.0 * dpi,
            7.0 * dpi,
            w - pad,
            24.0 * dpi,
            COL_CARD_SUB,
            COL_TEXT_SUB,
            dpi,
        );
        let btn_h = 24.0 * dpi;
        let btn_y = h - pad - btn_h;
        let bar_y = btn_y - 10.0 * dpi;
        let timer_avail_h = ((bar_y - 30.0 * dpi) / safe_dpi).max(18.0);
        let timer_sz = (lh * 0.28).min(timer_avail_h * 0.78).clamp(16.0, 32.0) * dpi;
        push_text(
            out,
            format!("{:02}:{:02}", mins, secs),
            pad,
            26.0 * dpi,
            w - pad,
            bar_y - 4.0 * dpi,
            timer_sz,
            true,
            COL_TEXT_PRIMARY,
            OverlayTextAlign::Center,
        );
        let bar_rad = widget_inner_radius(pad, w - pad * 2.0, 4.5 * dpi);
        push_rect(out, pad, bar_y, w - pad, bar_y + 4.5 * dpi, bar_rad, 0x26FF_FFFF, 0, 0.0);
        push_rect(
            out,
            pad,
            bar_y,
            pad + (w - pad * 2.0) * (pct as f32 / 100.0).clamp(0.04, 1.0),
            bar_y + 4.5 * dpi,
            bar_rad,
            accent,
            0,
            0.0,
        );
        let mid = w * 0.56;
        push_pill_button(
            out,
            hits,
            "pomo_toggle",
            0,
            if state.pomo_running { "⏸" } else { "▶" },
            pad,
            btn_y,
            mid - 3.0 * dpi,
            btn_y + btn_h,
            if state.pomo_running { 0x66FB_BF24 } else { 0x6634_D399 },
            COL_TEXT_PRIMARY,
            dpi,
        );
        push_pill_button(
            out,
            hits,
            "pomo_reset",
            0,
            "↺",
            mid + 3.0 * dpi,
            btn_y,
            w - pad,
            btn_y + btn_h,
            COL_CARD_SUB,
            COL_TEXT_SUB,
            dpi,
        );
        return;
    }

    push_text(
        out,
        format!("🍅 {} · 已完成 {}", phase_name, state.pomo_completed),
        pad,
        10.0 * dpi,
        w - 64.0 * dpi,
        28.0 * dpi,
        if expanded { 12.0 * dpi } else { 11.0 * dpi },
        true,
        COL_TEXT_PRIMARY,
        OverlayTextAlign::Leading,
    );
    push_pill_button(
        out,
        hits,
        "pomo_mode",
        0,
        "切换",
        w - 56.0 * dpi,
        9.0 * dpi,
        w - 12.0 * dpi,
        28.0 * dpi,
        COL_CARD_SUB,
        COL_TEXT_SUB,
        dpi,
    );

    let btn_h = if expanded { 32.0 * dpi } else { 28.0 * dpi };
    let btn_y = h - btn_h - 12.0 * dpi;
    let content_top = 36.0 * dpi;
    let content_h = (btn_y - content_top - 8.0 * dpi).max(60.0 * dpi);
    let ring_d = if expanded {
        (content_h * 0.88).min(w * 0.38).clamp(84.0 * dpi, 132.0 * dpi)
    } else {
        84.0 * dpi
    };
    let ring_y = content_top + ((content_h - ring_d) * 0.42).max(0.0);
    append_ring_gauge_primitives(out, w * 0.28, ring_y, ring_d, "进度", pct, accent, dpi);

    let time_sz = if expanded {
        (lw * 0.115).clamp(32.0, 44.0) * dpi
    } else {
        30.0 * dpi
    };
    let text_mid = ring_y + ring_d * 0.46;
    push_text(
        out,
        format!("{:02}:{:02}", mins, secs),
        w * 0.48,
        (text_mid - 26.0 * dpi).max(content_top),
        w - pad,
        text_mid + 24.0 * dpi,
        time_sz,
        true,
        COL_TEXT_PRIMARY,
        OverlayTextAlign::Center,
    );
    push_text(
        out,
        if state.pomo_running {
            "计时进行中…"
        } else if expanded {
            "点击下方开始专注"
        } else {
            "点击开始专注"
        },
        w * 0.48,
        text_mid + 24.0 * dpi,
        w - pad,
        (text_mid + 46.0 * dpi).min(btn_y - 4.0 * dpi),
        if expanded { 11.5 * dpi } else { 10.5 * dpi },
        false,
        COL_TEXT_SUB,
        OverlayTextAlign::Center,
    );

    let mid = w * 0.58;
    push_pill_button(
        out,
        hits,
        "pomo_toggle",
        0,
        if state.pomo_running { "⏸ 暂停" } else { "▶ 开始" },
        pad,
        btn_y,
        mid - 4.0 * dpi,
        btn_y + btn_h,
        if state.pomo_running { 0x66FB_BF24 } else { 0x6634_D399 },
        COL_TEXT_PRIMARY,
        dpi,
    );
    push_pill_button(
        out,
        hits,
        "pomo_reset",
        0,
        "↺ 重置",
        mid + 4.0 * dpi,
        btn_y,
        w - pad,
        btn_y + btn_h,
        COL_CARD_SUB,
        COL_TEXT_SUB,
        dpi,
    );
}

// ---------------------------------------------------------------------------
// 3. Countdown
// ---------------------------------------------------------------------------

pub fn parse_ymd(s: &str) -> Option<(i32, u32, u32)> {
    let parts: Vec<&str> = s
        .trim()
        .split(|c| c == '-' || c == '/' || c == '.')
        .filter(|p| !p.is_empty())
        .collect();
    if parts.len() < 3 {
        return None;
    }
    let y = parts[0].parse::<i32>().ok()?;
    let m = parts[1].parse::<u32>().ok()?.clamp(1, 12);
    let d = parts[2].parse::<u32>().ok()?.clamp(1, days_in_gregorian_month(y, m));
    Some((y, m, d))
}

pub fn days_from_civil(y: i32, m: u32, d: u32) -> i64 {
    let y_adj = y as i64 - if m <= 2 { 1 } else { 0 };
    let era = if y_adj >= 0 { y_adj } else { y_adj - 399 } / 400;
    let yoe = (y_adj - era * 400) as u64;
    let mp = if m > 2 { m - 3 } else { m + 9 } as u64;
    let doy = (153 * mp + 2) / 5 + d as u64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe as i64 - 719468
}

fn render_countdown<'a>(
    cfg: &DesktopWidgetsConfig,
    state: &WidgetRuntimeState,
    w: f32,
    h: f32,
    dpi: f32,
    out: &mut Vec<OverlayPrimitive<'a>>,
    hits: &mut Vec<WidgetHit>,
) {
    let now = local_system_time();
    let safe_dpi = if dpi > 0.1 { dpi } else { 1.0 };
    let lw = w / safe_dpi;
    let lh = h / safe_dpi;
    let bp = WidgetBreakpoint::classify(w, h, safe_dpi);
    let compact = bp == WidgetBreakpoint::Compact;
    let expanded = bp == WidgetBreakpoint::Expanded;
    let pad = if compact { 10.0 * dpi } else { 16.0 * dpi };
    let today_days = days_from_civil(now.wYear as i32, now.wMonth as u32, now.wDay as u32);
    let (ty, tm, td) = parse_ymd(&cfg.countdown_target_date)
        .unwrap_or((now.wYear as i32 + 1, 1, 1));
    let target_days = days_from_civil(ty, tm, td) + state.countdown_offset_days as i64;
    let diff = target_days - today_days;

    let title = if cfg.countdown_title.trim().is_empty() {
        "目标倒计时"
    } else {
        cfg.countdown_title.trim()
    };
    let show_controls = lw >= 205.0 && lh >= 92.0;
    push_text(
        out,
        format!("⏳ {}", title),
        pad,
        if compact { 8.0 * dpi } else { 12.0 * dpi },
        if show_controls { w - 92.0 * dpi } else { w - pad },
        if compact { 24.0 * dpi } else { 30.0 * dpi },
        if compact { 11.0 * dpi } else if expanded { 13.0 * dpi } else { 12.0 * dpi },
        true,
        COL_TEXT_PRIMARY,
        OverlayTextAlign::Leading,
    );
    if show_controls {
        push_pill_button(
            out,
            hits,
            "cd_plus7",
            0,
            "+7天",
            w - 88.0 * dpi,
            10.0 * dpi,
            w - 48.0 * dpi,
            28.0 * dpi,
            COL_CARD_SUB,
            COL_TEXT_SUB,
            dpi,
        );
        push_pill_button(
            out,
            hits,
            "cd_reset",
            0,
            "↺",
            w - 42.0 * dpi,
            10.0 * dpi,
            w - 14.0 * dpi,
            28.0 * dpi,
            COL_CARD_SUB,
            COL_TEXT_SUB,
            dpi,
        );
    }

    let (big_num, suffix, accent) = if diff > 0 {
        (format!("{}", diff), "天后到达", COL_ACCENT_AMBER)
    } else if diff == 0 {
        ("今天".to_string(), "目标达成日", COL_ACCENT_MINT)
    } else {
        (format!("{}", -diff), "天前已过", COL_ACCENT_CYAN)
    };
    let frac = if diff <= 0 {
        1.0
    } else {
        (1.0 - (diff as f32 / 365.0).min(1.0)).clamp(0.08, 1.0)
    };

    if compact {
        let bar_h = 4.5 * dpi;
        let bar_y = h - 10.0 * dpi - bar_h;
        let hero_sz = (lh * 0.34).clamp(22.0, 32.0) * dpi;
        push_text(
            out,
            big_num,
            pad,
            24.0 * dpi,
            w * 0.56,
            bar_y - 4.0 * dpi,
            hero_sz,
            true,
            accent,
            OverlayTextAlign::Leading,
        );
        push_text(
            out,
            suffix,
            w * 0.52,
            28.0 * dpi,
            w - pad,
            bar_y - 4.0 * dpi,
            10.5 * dpi,
            true,
            COL_TEXT_SUB,
            OverlayTextAlign::Trailing,
        );
        let bar_rad = widget_inner_radius(pad, w - pad * 2.0, bar_h);
        push_rect(out, pad, bar_y, w - pad, bar_y + bar_h, bar_rad, 0x26FF_FFFF, 0, 0.0);
        push_rect(
            out,
            pad,
            bar_y,
            pad + (w - pad * 2.0) * frac,
            bar_y + bar_h,
            bar_rad,
            accent,
            0,
            0.0,
        );
        return;
    }

    let bar_h = if expanded { 7.5 * dpi } else { 6.0 * dpi };
    let bar_y = h - if expanded { 40.0 * dpi } else { 34.0 * dpi };
    let num_top = 32.0 * dpi;
    let num_bot = (bar_y - 6.0 * dpi).max(num_top + 18.0 * dpi);
    let avail_h_logical = ((num_bot - num_top) / safe_dpi).max(18.0);
    let base_hero = if expanded {
        (lw * 0.14).clamp(42.0, 56.0)
    } else {
        38.0
    };
    let hero_sz = base_hero.min(avail_h_logical * 0.78).max(16.0) * dpi;
    let suffix_sz = (if expanded { 14.0f32 } else { 12.5f32 })
        .min(avail_h_logical * 0.56)
        .max(10.0)
        * dpi;
    push_text(
        out,
        big_num,
        pad,
        num_top,
        w * 0.58,
        num_bot,
        hero_sz,
        true,
        accent,
        OverlayTextAlign::Leading,
    );
    push_text(
        out,
        suffix,
        w * 0.56,
        (num_bot - suffix_sz * 1.45).max(num_top),
        w - pad,
        num_bot,
        suffix_sz,
        true,
        COL_TEXT_SUB,
        OverlayTextAlign::Trailing,
    );

    let bar_rad = widget_inner_radius(pad, w - pad * 2.0, bar_h);
    push_rect(out, pad, bar_y, w - pad, bar_y + bar_h, bar_rad, 0x26FF_FFFF, 0, 0.0);
    push_rect(
        out,
        pad,
        bar_y,
        pad + (w - pad * 2.0) * frac,
        bar_y + bar_h,
        bar_rad,
        accent,
        0,
        0.0,
    );
    let footer_txt = if expanded {
        format!(
            "目标日期 {:04}-{:02}-{:02} · 年度进度 {:.0}%",
            ty,
            tm,
            td,
            frac * 100.0
        )
    } else {
        format!("目标日期 {:04}-{:02}-{:02}", ty, tm, td)
    };
    push_text(
        out,
        footer_txt,
        pad,
        h - if expanded { 26.0 * dpi } else { 24.0 * dpi },
        w - pad,
        h - 6.0 * dpi,
        if expanded { 11.0 * dpi } else { 10.0 * dpi },
        false,
        COL_TEXT_MUTED,
        OverlayTextAlign::Leading,
    );
}

// ---------------------------------------------------------------------------
// 4. QuickNote
// ---------------------------------------------------------------------------

fn render_quick_note<'a>(
    cfg: &DesktopWidgetsConfig,
    state: &WidgetRuntimeState,
    w: f32,
    h: f32,
    dpi: f32,
    out: &mut Vec<OverlayPrimitive<'a>>,
    hits: &mut Vec<WidgetHit>,
) {
    let safe_dpi = if dpi > 0.1 { dpi } else { 1.0 };
    let lw = w / safe_dpi;
    let lh = h / safe_dpi;
    let bp = WidgetBreakpoint::classify(w, h, safe_dpi);
    let compact = bp == WidgetBreakpoint::Compact || lh < 130.0;
    let expanded = bp == WidgetBreakpoint::Expanded;
    let pad = if compact { 10.0 * dpi } else { 14.0 * dpi };
    let show_clear = lw >= 210.0;
    let title = if cfg.note_title.trim().is_empty() {
        "桌面轻便签"
    } else {
        cfg.note_title.trim()
    };
    let title_right = if show_clear { w - 106.0 * dpi } else { w - 62.0 * dpi };
    push_text(
        out,
        format!("📝 {}", title),
        pad,
        if compact { 8.0 * dpi } else { 11.0 * dpi },
        title_right,
        if compact { 26.0 * dpi } else { 30.0 * dpi },
        if compact { 11.0 * dpi } else { 12.0 * dpi },
        true,
        COL_ACCENT_AMBER,
        OverlayTextAlign::Leading,
    );
    let edit_l = if show_clear { w - 104.0 * dpi } else { w - 58.0 * dpi };
    let edit_r = if show_clear { w - 50.0 * dpi } else { w - pad };
    push_pill_button(
        out,
        hits,
        "note_edit",
        0,
        if state.note_editing { "✓ 保存" } else if show_clear { "✎ 编辑" } else { "✎" },
        edit_l,
        if compact { 7.0 * dpi } else { 10.0 * dpi },
        edit_r,
        if compact { 25.0 * dpi } else { 29.0 * dpi },
        if state.note_editing { 0x6634_D399 } else { COL_CARD_SUB },
        COL_TEXT_PRIMARY,
        dpi,
    );
    if show_clear {
        push_pill_button(
            out,
            hits,
            "note_clear",
            0,
            "清空",
            w - 46.0 * dpi,
            if compact { 7.0 * dpi } else { 10.0 * dpi },
            w - 12.0 * dpi,
            if compact { 25.0 * dpi } else { 29.0 * dpi },
            COL_CARD_SUB,
            COL_TEXT_SUB,
            dpi,
        );
    }

    let box_top = if compact { 32.0 * dpi } else { 38.0 * dpi };
    let show_footer = expanded && lh >= 260.0;
    let footer_h = if show_footer { 22.0 * dpi } else { 0.0 };
    let box_bot = h - pad - footer_h;
    push_rect(
        out,
        pad,
        box_top,
        w - pad,
        box_bot,
        widget_inner_radius(pad, w - pad * 2.0, box_bot - box_top),
        if state.note_editing { 0x2A0F_172A } else { 0x160F_172A },
        if state.note_editing { COL_ACCENT_AMBER } else { COL_CARD_BORDER },
        if state.note_editing { 1.3 } else { 1.0 },
    );

    let tx_l = pad + 10.0 * dpi;
    let tx_t = box_top + 8.0 * dpi;
    let tx_r = (w - pad - 10.0 * dpi).max(tx_l + 20.0);
    let tx_b = (box_bot - 8.0 * dpi).max(tx_t + 20.0);
    let font_sz = if expanded && lw >= 320.0 {
        12.5 * dpi
    } else {
        11.5 * dpi
    };

    if state.note_editing {
        if state.note_edit.has_selection() && state.note_edit.composition.is_empty() {
            push_rect(
                out,
                pad + 4.0 * dpi,
                box_top + 4.0 * dpi,
                w - pad - 4.0 * dpi,
                box_bot - 4.0 * dpi,
                widget_inner_radius(
                    pad + 4.0 * dpi,
                    w - pad * 2.0 - 8.0 * dpi,
                    box_bot - box_top - 8.0 * dpi,
                ),
                0x28FB_BF24,
                0,
                0.0,
            );
        }
        let (full_display, comp_start, comp_end) = state.note_edit.display_text_with_composition();
        if !full_display.is_empty() {
            push_text_wrap(
                out,
                full_display.clone(),
                tx_l,
                tx_t,
                tx_r,
                tx_b,
                font_sz,
                false,
                COL_TEXT_PRIMARY,
            );
        }
        let inner_w = (tx_r - tx_l).max(16.0);
        // Live IME composition pre-edit underline
        if comp_start < comp_end && comp_end <= full_display.len() {
            let (sx, sy, lh) =
                compute_multiline_caret_offset(&full_display, comp_start, font_sz, inner_w);
            let (ex, ey, _) =
                compute_multiline_caret_offset(&full_display, comp_end, font_sz, inner_w);
            let ux0 = (tx_l + if (ey - sy).abs() < 1.0 { sx } else { 0.0 }).min(tx_r);
            let ux1 = (tx_l + ex).min(tx_r);
            let uy = (tx_t + ey + lh - 1.0 * dpi).min(tx_b);
            if ux1 > ux0 + 0.5 && uy >= tx_t && uy <= tx_b {
                push_line(
                    out,
                    ux0,
                    uy,
                    ux1,
                    uy,
                    COL_ACCENT_AMBER,
                    (1.5 * dpi).max(1.2),
                );
            }
        }
        // Caret line at exact multiline caret position
        let caret_byte = state.note_edit.caret_byte_in_display().min(full_display.len());
        let (dx, dy, lh) =
            compute_multiline_caret_offset(&full_display, caret_byte, font_sz, inner_w);
        let cx = (tx_l + dx).min(tx_r - 1.0 * dpi);
        let cy0 = (tx_t + dy + 1.0 * dpi).min(tx_b - 2.0 * dpi);
        let cy1 = (tx_t + dy + lh - 1.0 * dpi).min(tx_b);
        if cy1 > cy0 + 2.0 {
            push_line(
                out,
                cx,
                cy0,
                cx,
                cy1,
                COL_TEXT_PRIMARY,
                (1.4 * dpi).max(1.2),
            );
        }
    } else {
        let body = if state.note_text.trim().is_empty() {
            "点击右上角「编辑」即可直接键入便签内容（Esc 保存）".to_string()
        } else {
            state.note_text.clone()
        };
        push_text_wrap(
            out,
            body,
            tx_l,
            tx_t,
            tx_r,
            tx_b,
            font_sz,
            false,
            if state.note_text.trim().is_empty() {
                COL_TEXT_MUTED
            } else {
                COL_TEXT_PRIMARY
            },
        );
    }
    if show_footer {
        let chars = state.note_text.chars().count();
        let lines = state.note_text.lines().count().max(1);
        push_text(
            out,
            format!("{} 字 · {} 行", chars, lines),
            pad + 4.0 * dpi,
            box_bot + 3.0 * dpi,
            w - pad - 4.0 * dpi,
            h - 4.0 * dpi,
            9.8 * dpi,
            false,
            COL_TEXT_MUTED,
            OverlayTextAlign::Trailing,
        );
    }
}

// ---------------------------------------------------------------------------
// 5. AudioSpectrum
// ---------------------------------------------------------------------------

fn spectrum_bar_color(palette: &str, frac: f32) -> u32 {
    let t = frac.clamp(0.0, 1.0);
    let (c0, c1) = match palette {
        "neon" => ((236u8, 72u8, 153u8), (56u8, 189u8, 248u8)),
        "sunset" => ((251u8, 146u8, 60u8), (244u8, 63u8, 94u8)),
        "ocean" => ((34u8, 211u8, 238u8), (99u8, 102u8, 241u8)),
        _ => ((52u8, 211u8, 153u8), (56u8, 189u8, 248u8)),
    };
    let r = (c0.0 as f32 + (c1.0 as f32 - c0.0 as f32) * t).round() as u32;
    let g = (c0.1 as f32 + (c1.1 as f32 - c0.1 as f32) * t).round() as u32;
    let b = (c0.2 as f32 + (c1.2 as f32 - c0.2 as f32) * t).round() as u32;
    0xE800_0000 | (r << 16) | (g << 8) | b
}

fn render_audio_spectrum<'a>(
    _cfg: &DesktopWidgetsConfig,
    state: &WidgetRuntimeState,
    w: f32,
    h: f32,
    dpi: f32,
    out: &mut Vec<OverlayPrimitive<'a>>,
    hits: &mut Vec<WidgetHit>,
) {
    let safe_dpi = if dpi > 0.1 { dpi } else { 1.0 };
    let lw = w / safe_dpi;
    let lh = h / safe_dpi;
    let bp = WidgetBreakpoint::classify(w, h, safe_dpi);
    let compact = bp == WidgetBreakpoint::Compact;
    let expanded = bp == WidgetBreakpoint::Expanded;
    let pad = if compact { 8.0 * dpi } else { 12.0 * dpi };
    let pal = state.spectrum_palette.to_ascii_lowercase();
    let show_header = lh >= 80.0;
    let show_palette_btn = show_header && lw >= 185.0;

    if show_header {
        let label = if state.media_snap.is_playing && !state.media_snap.title.is_empty() {
            format!("♪ {}", state.media_snap.title)
        } else if expanded {
            format!("♪ 音频频谱 · {}", pal.to_ascii_uppercase())
        } else {
            "♪ 音频频谱".to_string()
        };
        push_text(
            out,
            label,
            pad,
            7.0 * dpi,
            if show_palette_btn { w - 64.0 * dpi } else { w - pad },
            if expanded { 25.0 * dpi } else { 22.0 * dpi },
            if expanded { 11.0 * dpi } else { 10.0 * dpi },
            true,
            COL_TEXT_SUB,
            OverlayTextAlign::Leading,
        );
        if show_palette_btn {
            push_pill_button(
                out,
                hits,
                "spec_palette",
                0,
                "配色",
                w - 54.0 * dpi,
                6.0 * dpi,
                w - 10.0 * dpi,
                22.0 * dpi,
                COL_CARD_SUB,
                COL_TEXT_SUB,
                dpi,
            );
        }
    }

    let n = state.spectrum_bars.len().max(1);
    let inner_w = (w - pad * 2.0).max(20.0);
    let gap = (if compact { 1.8 } else { 2.5 } * dpi).max(1.2);
    let bar_w = ((inner_w - gap * (n.saturating_sub(1) as f32)) / n as f32).max(2.0);
    let base_y = h - if compact { 8.0 * dpi } else { 10.0 * dpi };
    let top_margin = if show_header {
        if expanded { 30.0 * dpi } else { 26.0 * dpi }
    } else {
        8.0 * dpi
    };
    let max_h = (base_y - top_margin).max(14.0);

    for (i, &val) in state.spectrum_bars.iter().enumerate() {
        let bh = (val.clamp(0.06, 1.0) * max_h).max(4.0 * dpi);
        let x0 = pad + (i as f32) * (bar_w + gap);
        let col = spectrum_bar_color(&pal, i as f32 / (n.saturating_sub(1).max(1) as f32));
        push_rect(
            out,
            x0,
            base_y - bh,
            x0 + bar_w,
            base_y,
            widget_inner_radius(pad, bar_w, bh).min(4.0 * dpi),
            col,
            0,
            0.0,
        );
    }
}

// ---------------------------------------------------------------------------
// 6. Media
// ---------------------------------------------------------------------------

fn render_media<'a>(
    state: &WidgetRuntimeState,
    w: f32,
    h: f32,
    dpi: f32,
    out: &mut Vec<OverlayPrimitive<'a>>,
    hits: &mut Vec<WidgetHit>,
) {
    let safe_dpi = if dpi > 0.1 { dpi } else { 1.0 };
    let lw = w / safe_dpi;
    let lh = h / safe_dpi;
    let bp = WidgetBreakpoint::classify(w, h, safe_dpi);
    let compact = bp == WidgetBreakpoint::Compact;
    let expanded = bp == WidgetBreakpoint::Expanded;
    let pad = if compact { 10.0 * dpi } else { 14.0 * dpi };

    let btn_h = if compact {
        22.0 * dpi
    } else if expanded {
        30.0 * dpi
    } else {
        26.0 * dpi
    };
    let btn_y = h - pad - btn_h;
    let top_avail = (btn_y - pad - 8.0 * dpi).max(28.0 * dpi);
    let art_sz = if compact {
        top_avail.clamp(28.0 * dpi, 42.0 * dpi)
    } else if expanded {
        top_avail.clamp(56.0 * dpi, 108.0 * dpi)
    } else {
        56.0 * dpi
    };
    let art_t = pad;
    let art_r = pad + art_sz;
    let art_b = art_t + art_sz;
    let art_rad = widget_inner_radius(pad, art_sz, art_sz);

    if let Some(art_layer) =
        media_widget_album_art_layer(state.media_snap.has_session, pad, art_t, art_r, art_b)
    {
        push_rect(
            out,
            pad,
            art_t,
            art_r,
            art_b,
            art_rad,
            0xD814_1B2D,
            0x24FF_FFFF,
            1.0 * dpi,
        );
        out.push(OverlayPrimitive::Bitmap(art_layer));
        push_rect(out, pad, art_t, art_r, art_b, art_rad, 0, 0x4CFF_FFFF, 1.0);
    } else {
        push_rect(
            out,
            pad,
            art_t,
            art_r,
            art_b,
            art_rad,
            if state.media_snap.is_playing { 0x4838_BDF8 } else { 0x26FF_FFFF },
            COL_CARD_BORDER,
            1.0,
        );
        push_text(
            out,
            if state.media_snap.is_playing { "♫" } else { "♪" },
            pad,
            art_t,
            art_r,
            art_b,
            (art_sz * 0.42).clamp(16.0 * dpi, 34.0 * dpi),
            true,
            if state.media_snap.is_playing { COL_ACCENT_CYAN } else { COL_TEXT_SUB },
            OverlayTextAlign::Center,
        );
    }

    let tx = pad + art_sz + if compact { 8.0 * dpi } else { 12.0 * dpi };
    let title = if state.media_snap.has_session && !state.media_snap.title.trim().is_empty() {
        state.media_snap.title.as_str()
    } else {
        "等待媒体播放"
    };
    let artist = if state.media_snap.has_session && !state.media_snap.artist.trim().is_empty() {
        state.media_snap.artist.as_str()
    } else {
        "打开任意音乐/视频即可联动 SMTC"
    };
    let title_sz = if compact {
        12.0 * dpi
    } else if expanded {
        16.0 * dpi
    } else {
        13.5 * dpi
    };
    let show_artist = !compact || lh >= 92.0;
    push_text(
        out,
        title,
        tx,
        art_t + if compact { 0.0 } else { 2.0 * dpi },
        w - pad,
        if show_artist {
            art_t + (if expanded { 30.0 * dpi } else { 26.0 * dpi })
        } else {
            art_b
        },
        title_sz,
        true,
        COL_TEXT_PRIMARY,
        OverlayTextAlign::Leading,
    );
    if show_artist {
        let artist_t = art_t + if expanded { 32.0 * dpi } else { 28.0 * dpi };
        push_text(
            out,
            artist,
            tx,
            artist_t,
            w - pad,
            (artist_t + 22.0 * dpi).min(btn_y - 4.0 * dpi),
            if expanded { 12.0 * dpi } else { 11.0 * dpi },
            false,
            COL_TEXT_SUB,
            OverlayTextAlign::Leading,
        );
        if expanded && lh >= 168.0 {
            let status_txt = if state.media_snap.is_playing {
                "● 正在播放 · SMTC 已连接"
            } else if state.media_snap.has_session {
                "◐ 已暂停 · 点击继续播放"
            } else {
                "○ 等待系统媒体会话"
            };
            push_text(
                out,
                status_txt,
                tx,
                artist_t + 24.0 * dpi,
                w - pad,
                (artist_t + 44.0 * dpi).min(btn_y - 4.0 * dpi),
                10.5 * dpi,
                false,
                if state.media_snap.is_playing { COL_ACCENT_MINT } else { COL_TEXT_MUTED },
                OverlayTextAlign::Leading,
            );
        }
    }

    let short_btns = lw < 250.0;
    let gap = if short_btns { 5.0 * dpi } else { 8.0 * dpi };
    let bw = (w - pad * 2.0 - gap * 2.0) / 3.0;
    let play_kind = if state.media_snap.is_playing {
        MediaGlyphKind::Pause
    } else {
        MediaGlyphKind::Play
    };
    push_media_pill_button(
        out,
        hits,
        "media_prev",
        MediaGlyphKind::Prev,
        if short_btns { None } else { Some("上一首") },
        false,
        pad,
        btn_y,
        pad + bw,
        btn_y + btn_h,
        COL_CARD_SUB,
        COL_TEXT_PRIMARY,
        dpi,
    );
    push_media_pill_button(
        out,
        hits,
        "media_play",
        play_kind,
        if short_btns {
            None
        } else if state.media_snap.is_playing {
            Some("暂停")
        } else {
            Some("播放")
        },
        false,
        pad + bw + gap,
        btn_y,
        pad + bw * 2.0 + gap,
        btn_y + btn_h,
        if state.media_snap.is_playing { 0x66A7_8BFA } else { 0x6638_BDF8 },
        COL_TEXT_PRIMARY,
        dpi,
    );
    push_media_pill_button(
        out,
        hits,
        "media_next",
        MediaGlyphKind::Next,
        if short_btns { None } else { Some("下一首") },
        true,
        pad + bw * 2.0 + gap * 2.0,
        btn_y,
        w - pad,
        btn_y + btn_h,
        COL_CARD_SUB,
        COL_TEXT_PRIMARY,
        dpi,
    );
    let _ = COL_ACCENT_VIOLET;
}

#[allow(clippy::too_many_arguments)]
fn push_media_pill_button(
    out: &mut Vec<OverlayPrimitive<'_>>,
    hits: &mut Vec<WidgetHit>,
    action: &'static str,
    kind: MediaGlyphKind,
    label: Option<&str>,
    glyph_after_label: bool,
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
    fill_argb: u32,
    fg_argb: u32,
    dpi: f32,
) {
    let p = super::base::current_widget_palette();
    let r = widget_inner_radius(10.0 * dpi, right - left, bottom - top);
    let is_subtle = fill_argb == COL_CARD_SUB;
    let eff_fill = if is_subtle {
        p.subtle_pill_fill()
    } else if p.is_light_bg && (fill_argb >> 24) < 0xC8 {
        (fill_argb & 0x00FF_FFFF) | 0xD400_0000
    } else {
        fill_argb
    };
    let eff_border = if is_subtle {
        p.subtle_pill_border()
    } else {
        0x34FF_FFFF
    };
    let eff_fg = if is_subtle {
        super::base::map_widget_text_color(fg_argb, p).0
    } else {
        0xFCFF_FFFF
    };
    push_rect(
        out,
        left,
        top,
        right,
        bottom,
        r,
        eff_fill,
        eff_border,
        1.25 * dpi,
    );
    let cy = (top + bottom) * 0.5;
    let glyph_sz = (10.5 * dpi).clamp(8.5, 14.0);
    if let Some(lbl) = label {
        let fs = (10.5 * dpi).clamp(9.0, 15.0);
        let avail_w = (right - left - 8.0 * dpi).max(16.0);
        let (text_w, _) = measure_text_size(lbl, fs, true, avail_w, false);
        let icon_gap = 5.0 * dpi;
        let total_w = (glyph_sz + icon_gap + text_w).min(avail_w);
        let start_x = ((left + right - total_w) * 0.5).max(left + 4.0 * dpi);
        if glyph_after_label {
            let text_r = (start_x + text_w + 2.0 * dpi).min(right - glyph_sz - 6.0 * dpi);
            crate::glass::push_desktop_glass_text(
                out,
                OverlayRichText {
                    text: lbl.to_string(),
                    left: start_x,
                    top,
                    right: text_r.max(start_x + 8.0),
                    bottom,
                    font_size: fs,
                    bold: true,
                    color_argb: eff_fg,
                    align: OverlayTextAlign::Leading,
                    valign_top: false,
                    wrap: false,
                    ellipsis: true,
                },
                dpi,
            );
            let gx = (start_x + text_w + icon_gap + glyph_sz * 0.5)
                .min(right - 4.0 * dpi - glyph_sz * 0.5);
            push_media_transport_glyph(out, kind, gx, cy, glyph_sz, eff_fg);
        } else {
            let gx = start_x + glyph_sz * 0.5;
            push_media_transport_glyph(out, kind, gx, cy, glyph_sz, eff_fg);
            crate::glass::push_desktop_glass_text(
                out,
                OverlayRichText {
                    text: lbl.to_string(),
                    left: start_x + glyph_sz + icon_gap,
                    top,
                    right: right - 4.0 * dpi,
                    bottom,
                    font_size: fs,
                    bold: true,
                    color_argb: eff_fg,
                    align: OverlayTextAlign::Leading,
                    valign_top: false,
                    wrap: false,
                    ellipsis: true,
                },
                dpi,
            );
        }
    } else {
        push_media_transport_glyph(out, kind, (left + right) * 0.5, cy, glyph_sz, eff_fg);
    }
    hits.push(WidgetHit {
        action,
        index: 0,
        left,
        top,
        right,
        bottom,
    });
}
