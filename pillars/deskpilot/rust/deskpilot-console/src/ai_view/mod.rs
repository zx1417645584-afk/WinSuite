//! AI workspace views for `deskpilot-console` (Monochrome Obsidian aesthetic).
//!
//! - [`translate`]: Tab 8 (`ConsoleTab::AiTranslate`) DeepSeek real-time streaming translator,
//!   screenshot-translate hotkey status, history drawer, and DPAPI-backed settings modal.
//! - [`autowatch`]: Tab 6 (`ConsoleTab::AutoWatchAi`) background desktop watcher & AI
//!   zone suggestion workspace.

pub mod autowatch;
pub mod translate;

pub use autowatch::AutoWatchAiView;
pub use translate::AiTranslateView;

use windows::Win32::System::SystemInformation::GetLocalTime;

use crate::ai_store::{AiConfigSnapshot, AutoWatchConfigSnapshot, TranslateConfigSnapshot};
use crate::ime_input::{INPUT_PAD_X, TextInputState};
use crate::layout::Rect;
use crate::renderer::{FontWeight, FramePainter, TextAlign, TextStyle, VerticalAlign};
use crate::theme::{Color, ThemePalette};
use crate::widgets::ToastKind;

/// Maximum number of in-memory translation history entries kept in the side drawer.
pub const MAX_TRANSLATE_HISTORY: usize = 30;

/// Actions emitted by [`AiTranslateView`] to `ConsoleShell` for config persistence,
/// WinHTTP background streaming, clipboard access, IPC hotkey triggers, and toasts.
#[derive(Debug, Clone)]
pub enum AiTranslateAction {
    SaveConfigAndMaybeRetranslate {
        ai: AiConfigSnapshot,
        translate: TranslateConfigSnapshot,
        retranslate: bool,
    },
    StartTranslate {
        text: String,
        ai: AiConfigSnapshot,
        translate: TranslateConfigSnapshot,
    },
    StopTranslate,
    TriggerScreenshotTranslate,
    TestDeepSeekConnection(AiConfigSnapshot),
    SaveTranslateSettingsModal {
        ai: AiConfigSnapshot,
        translate: TranslateConfigSnapshot,
    },
    CopyText(String),
    ReadClipboardAndTranslate,
    Toast {
        msg: String,
        kind: ToastKind,
    },
}

/// Actions emitted by [`AutoWatchAiView`] to `ConsoleShell` for background watcher daemon
/// control, AI config persistence, desktop zone diagnostics, suggestion adoption, and toasts.
#[derive(Debug, Clone)]
pub enum AutoWatchAction {
    SaveAutoWatch {
        cfg: AutoWatchConfigSnapshot,
        restart_daemon: bool,
    },
    UpdateCooldownOnly(i32),
    TriggerDaemonNow,
    RefreshDaemonStatus,
    OpenDiagLogDir,
    SaveAiConfig(AiConfigSnapshot),
    RunAiDesktopDiagnostics(AiConfigSnapshot),
    AdoptAiSuggestion {
        full_path: String,
        suggested_zone_id: String,
        item_name: String,
        zone_name: String,
    },
    Toast {
        msg: String,
        kind: ToastKind,
    },
}

/// Single in-memory translation history record (capped at [`MAX_TRANSLATE_HISTORY`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranslateHistoryItem {
    pub mode_icon: String,
    pub time_hms: String,
    pub target_label: String,
    pub source: String,
    pub result: String,
}

/// Formats the current local wall-clock time as `HH:MM:SS` via Win32 `GetLocalTime`.
pub fn format_local_hms() -> String {
    let st = unsafe { GetLocalTime() };
    format!("{:02}:{:02}:{:02}", st.wHour, st.wMinute, st.wSecond)
}

/// Estimates horizontal button/pill width in DIP for mixed CJK/ASCII labels.
pub fn estimate_label_width(label: &str, font_size: f32) -> f32 {
    let mut w = 0.0_f32;
    for ch in label.chars() {
        if ch.is_ascii_whitespace() {
            w += font_size * 0.34;
        } else if ch.is_ascii() {
            w += font_size * 0.58;
        } else {
            w += font_size * 1.02;
        }
    }
    w
}

/// Estimates wrapped text height in DIP (used both as layout fallback and in headless unit tests).
pub fn estimate_wrapped_text_height(text: &str, max_width: f32, font_size: f32) -> f32 {
    let line_h = font_size * 1.48;
    let avail_w = max_width.max(font_size * 2.0);
    let mut total_lines = 0usize;
    for raw_line in text.split('\n') {
        if raw_line.is_empty() {
            total_lines += 1;
            continue;
        }
        let mut line_w = 0.0_f32;
        let mut wrapped = 1usize;
        for ch in raw_line.chars() {
            let cw = if ch.is_ascii_whitespace() {
                font_size * 0.34
            } else if ch.is_ascii() {
                font_size * 0.58
            } else {
                font_size * 1.02
            };
            if line_w + cw > avail_w && line_w > 0.0 {
                wrapped += 1;
                line_w = cw;
            } else {
                line_w += cw;
            }
        }
        total_lines += wrapped;
    }
    (total_lines.max(1) as f32) * line_h
}

/// Paints a restrained Monochrome Obsidian pill badge.
pub fn paint_monochrome_badge(
    painter: &mut FramePainter<'_>,
    rect: Rect,
    label: &str,
    palette: &ThemePalette,
    emphasize: bool,
) {
    if rect.is_empty() {
        return;
    }
    let is_light = palette.is_light();
    let (bg, border, fg) = if emphasize {
        if is_light {
            (
                Color::from_rgb(0x1C, 0x1E, 0x24),
                Color::TRANSPARENT,
                Color::WHITE,
            )
        } else {
            (
                Color::from_rgb(0xEF, 0xEF, 0xF2),
                Color::TRANSPARENT,
                Color::from_rgb(0x12, 0x13, 0x16),
            )
        }
    } else if is_light {
        (
            Color::from_rgba(24, 25, 29, 14),
            Color::from_rgba(24, 25, 29, 28),
            palette.fg_secondary,
        )
    } else {
        (
            Color::from_rgba(255, 255, 255, 16),
            Color::from_rgba(255, 255, 255, 32),
            palette.fg_secondary,
        )
    };
    let radius = rect.h * 0.5;
    painter.fill_rounded_rect(rect, radius, bg);
    if border.a > 0.0 {
        painter.stroke_rounded_rect(rect, radius, border, 1.0);
    }
    let style = TextStyle::new(11.0)
        .with_weight(if emphasize {
            FontWeight::SemiBold
        } else {
            FontWeight::Medium
        })
        .with_align(TextAlign::Center)
        .with_valign(VerticalAlign::Center)
        .with_wrap(false)
        .with_ellipsis(true);
    painter.draw_text(label, rect.inset(6.0, 0.0), style, fg);
}

/// Paints a masked (`•`) secret [`TextInputState`] field without ever exposing plaintext on screen.
pub fn paint_masked_input(
    painter: &mut FramePainter<'_>,
    input: &TextInputState,
    rect: Rect,
    palette: &ThemePalette,
    font_size: f32,
    hovered: bool,
) {
    if rect.is_empty() {
        return;
    }
    let radius = 10.0;
    let bg = if hovered && !input.focused {
        palette.input_bg.lerp(palette.control_hover_bg, 0.35)
    } else {
        palette.input_bg
    };
    painter.fill_rounded_rect(rect, radius, bg);
    let (border, bw) = if input.focused {
        (palette.input_focus_border, 1.5)
    } else if hovered {
        (palette.fg_muted.with_alpha(0.45), 1.0)
    } else {
        (palette.search_border, 1.0)
    };
    painter.stroke_rounded_rect(rect, radius, border, bw);

    let inner = rect.inset(INPUT_PAD_X, 2.0);
    if inner.is_empty() {
        return;
    }
    let style = TextStyle::new(font_size)
        .with_weight(FontWeight::Regular)
        .with_align(TextAlign::Leading)
        .with_valign(VerticalAlign::Center)
        .with_wrap(false)
        .with_ellipsis(true);

    if input.text.is_empty() {
        painter.draw_text(&input.placeholder, inner, style, palette.fg_muted);
        if input.focused && input.caret_blink_sec < 0.53 {
            let cy_top = inner.center_y() - font_size * 0.58;
            let cy_bot = inner.center_y() + font_size * 0.58;
            painter.draw_line(inner.x + 1.0, cy_top, inner.x + 1.0, cy_bot, palette.fg_primary, 1.5);
        }
        return;
    }

    let char_count = input.text.chars().count();
    let masked: String = "•".repeat(char_count.min(48));
    let before_chars = input.text[..input.cursor_byte.min(input.text.len())]
        .chars()
        .count()
        .min(48);
    let masked_before: String = "•".repeat(before_chars);

    painter.push_clip(inner);
    painter.draw_text(&masked, inner, style, palette.fg_primary);
    if input.focused && input.caret_blink_sec < 0.53 {
        let caret_offset = painter
            .measure_text(&masked_before, style, inner.w.max(200.0), inner.h)
            .width;
        let cx = (inner.x + caret_offset).clamp(inner.x + 1.0, inner.right() - 1.0);
        let cy_top = inner.center_y() - font_size * 0.58;
        let cy_bot = inner.center_y() + font_size * 0.58;
        painter.draw_line(cx, cy_top, cx, cy_bot, palette.fg_primary, 1.5);
    }
    painter.pop_clip();
}
