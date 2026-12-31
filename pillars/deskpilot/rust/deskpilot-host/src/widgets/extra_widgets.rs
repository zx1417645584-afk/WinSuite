//! Remaining 6 built-in optical liquid-glass desktop widgets:
//! 7. Calendar (monthly grid + lunar subtitle + month nav + Today jump)
//! 8. Weather (async wttr.in cache + city/temp/range + manual refresh)
//! 9. Todo (interactive checklist + completion progress + clear done)
//! 10. Almanac (Gregorian + Lunar + GanZhi + 宜/忌 glass pills)
//! 11. Perf (CPU/MEM/GPU triple ring gauges + live net up/down speeds)
//! 12. Photo (WIC PBGRA slideshow bezel + Prev/Pause/Next controls)

use deskpilot_glass::{OverlayBitmapLayer, OverlayPrimitive, OverlayTextAlign, measure_text_size};
use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GWL_EXSTYLE, GetClientRect, GetWindowLongW, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SetForegroundWindow, SetWindowLongW, SetWindowPos, WS_EX_NOACTIVATE,
};

use crate::clipboard::{read_system_clipboard_text, write_system_clipboard_text};
use crate::config::{DesktopWidgetsConfig, TodoItemConfig, save_todo_items_to_config};
use crate::ime_edit::{
    ImeCompositionOutcome, TextEditAction, TextEditState, disable_ime_for_window,
    enable_ime_for_window,
};
use crate::providers::{
    append_ring_gauge_primitives, cached_weather, compute_lunar_info, day_of_week,
    days_in_gregorian_month, format_speed, request_weather_async, sample_telemetry_now,
};

use super::base::{
    COL_ACCENT_AMBER, COL_ACCENT_CYAN, COL_ACCENT_MINT, COL_ACCENT_ROSE, COL_ACCENT_VIOLET,
    COL_CARD_BORDER, COL_CARD_SUB, COL_TEXT_MUTED, COL_TEXT_PRIMARY, COL_TEXT_SUB,
    WM_WIDGET_WEATHER_READY, WidgetBreakpoint, WidgetHit, WidgetInstance, WidgetKind,
    WidgetRuntimeState, local_system_time, push_line, push_pill_button, push_rect, push_text,
    weekday_zh, widget_inner_radius,
};

pub fn build_extra_widget_scene<'a>(
    kind: WidgetKind,
    cfg: &DesktopWidgetsConfig,
    state: &'a WidgetRuntimeState,
    w: f32,
    h: f32,
    dpi: f32,
    out: &mut Vec<OverlayPrimitive<'a>>,
    hits: &mut Vec<WidgetHit>,
) {
    match kind {
        WidgetKind::Calendar => render_calendar(state, w, h, dpi, out, hits),
        WidgetKind::Weather => render_weather(cfg, state, w, h, dpi, out, hits),
        WidgetKind::Todo => render_todo(state, w, h, dpi, out, hits),
        WidgetKind::Almanac => render_almanac(w, h, dpi, out),
        WidgetKind::Perf => render_perf(state, w, h, dpi, out),
        WidgetKind::Photo => render_photo(state, w, h, dpi, out, hits),
        _ => {}
    }
}

pub fn tick_extra_widget(w: &mut WidgetInstance) -> bool {
    match w.kind {
        WidgetKind::Calendar | WidgetKind::Almanac => true,
        WidgetKind::Weather => {
            request_weather_async(
                &w.cfg.weather_city,
                false,
                w.hwnd as usize,
                WM_WIDGET_WEATHER_READY,
            );
            w.state.weather = cached_weather(&w.cfg.weather_city);
            true
        }
        WidgetKind::Perf => {
            w.state.telemetry = sample_telemetry_now();
            true
        }
        WidgetKind::Photo => {
            if w.state.photo.paused || w.state.photo.files.len() <= 1 {
                return false;
            }
            let interval_ms = (w.cfg.photo_interval_seconds.clamp(4, 3600) as u32) * 1000;
            w.state.photo.elapsed_ms = w.state.photo.elapsed_ms.saturating_add(2_000);
            if w.state.photo.elapsed_ms >= interval_ms {
                w.state.photo.elapsed_ms = 0;
                w.state.photo.index = (w.state.photo.index + 1) % w.state.photo.files.len();
                w.state.decode_current_photo(520, 360);
                return true;
            }
            false
        }
        _ => false,
    }
}

pub fn handle_extra_click(w: &mut WidgetInstance, action: &str, index: i32) -> bool {
    match action {
        "cal_prev" => {
            if w.state.cal_month <= 1 {
                w.state.cal_month = 12;
                w.state.cal_year -= 1;
            } else {
                w.state.cal_month -= 1;
            }
            true
        }
        "cal_next" => {
            if w.state.cal_month >= 12 {
                w.state.cal_month = 1;
                w.state.cal_year += 1;
            } else {
                w.state.cal_month += 1;
            }
            true
        }
        "cal_today" => {
            let now = local_system_time();
            w.state.cal_year = now.wYear as i32;
            w.state.cal_month = now.wMonth as u32;
            true
        }
        "weather_refresh" => {
            request_weather_async(
                &w.cfg.weather_city,
                true,
                w.hwnd as usize,
                WM_WIDGET_WEATHER_READY,
            );
            w.state.weather = cached_weather(&w.cfg.weather_city);
            true
        }
        "todo_toggle" => {
            let idx = index as usize;
            if let Some(item) = w.state.todo_items.get_mut(idx) {
                item.done = !item.done;
                let _ = save_todo_items_to_config(None, &w.state.todo_items);
                return true;
            }
            false
        }
        "todo_delete" => {
            let idx = index as usize;
            if idx < w.state.todo_items.len() {
                w.state.todo_items.remove(idx);
                if w.state.todo_scroll > 0 && w.state.todo_scroll >= w.state.todo_items.len() {
                    w.state.todo_scroll = w.state.todo_items.len().saturating_sub(1);
                }
                let _ = save_todo_items_to_config(None, &w.state.todo_items);
                return true;
            }
            false
        }
        "todo_input" => {
            w.state.todo_edit.sync_external(&w.state.todo_input);
            w.state.todo_input_focused = true;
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
                let (cx, cy, lh) = todo_ime_anchor(w);
                TextEditState::handle_ime_start_composition(w.hwnd, cx, cy, lh);
            }
            true
        }
        "todo_add_submit" => submit_todo_input(w),
        "todo_clear_done" => {
            let before = w.state.todo_items.len();
            w.state.todo_items.retain(|it| !it.done);
            if w.state.todo_items.len() != before {
                w.state.todo_scroll = w
                    .state
                    .todo_scroll
                    .min(w.state.todo_items.len().saturating_sub(1));
                let _ = save_todo_items_to_config(None, &w.state.todo_items);
                return true;
            }
            false
        }
        "photo_prev" => {
            if !w.state.photo.files.is_empty() {
                let len = w.state.photo.files.len();
                w.state.photo.index = (w.state.photo.index + len - 1) % len;
                w.state.photo.elapsed_ms = 0;
                w.state.decode_current_photo(520, 360);
                return true;
            }
            false
        }
        "photo_next" => {
            if !w.state.photo.files.is_empty() {
                w.state.photo.index = (w.state.photo.index + 1) % w.state.photo.files.len();
                w.state.photo.elapsed_ms = 0;
                w.state.decode_current_photo(520, 360);
                return true;
            }
            false
        }
        "photo_pause" => {
            w.state.photo.paused = !w.state.photo.paused;
            true
        }
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// 7. Calendar
// ---------------------------------------------------------------------------

fn render_calendar<'a>(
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
    let compact = bp == WidgetBreakpoint::Compact || lh < 185.0 || lw < 215.0;
    let expanded = !compact && (lw >= 330.0 || lh >= 320.0);
    let pad = if compact { 10.0 * dpi } else { 14.0 * dpi };
    let lunar = compute_lunar_info(now.wYear as i32, now.wMonth as u32, now.wDay as u32);

    let show_today_btn = lw >= 230.0;
    let title = if compact {
        format!("{}/{:02}", state.cal_year % 100, state.cal_month)
    } else {
        format!("{}年{:02}月", state.cal_year, state.cal_month)
    };
    let header_btn_h = if compact { 18.0 * dpi } else { 19.0 * dpi };
    let header_top = if compact { 7.0 * dpi } else { 10.0 * dpi };
    let title_right = if show_today_btn {
        w - 116.0 * dpi
    } else {
        w - 66.0 * dpi
    };
    push_text(
        out,
        title,
        pad,
        header_top,
        title_right,
        header_top + header_btn_h + 1.0 * dpi,
        if compact { 12.0 * dpi } else if expanded { 16.0 * dpi } else { 14.0 * dpi },
        true,
        COL_TEXT_PRIMARY,
        OverlayTextAlign::Leading,
    );
    if show_today_btn {
        push_pill_button(
            out,
            hits,
            "cal_prev",
            0,
            "‹",
            w - 112.0 * dpi,
            header_top,
            w - 86.0 * dpi,
            header_top + header_btn_h,
            COL_CARD_SUB,
            COL_TEXT_PRIMARY,
            dpi,
        );
        push_pill_button(
            out,
            hits,
            "cal_today",
            0,
            "今天",
            w - 82.0 * dpi,
            header_top,
            w - 42.0 * dpi,
            header_top + header_btn_h,
            COL_CARD_SUB,
            COL_ACCENT_CYAN,
            dpi,
        );
        push_pill_button(
            out,
            hits,
            "cal_next",
            0,
            "›",
            w - 38.0 * dpi,
            header_top,
            w - 12.0 * dpi,
            header_top + header_btn_h,
            COL_CARD_SUB,
            COL_TEXT_PRIMARY,
            dpi,
        );
    } else {
        push_pill_button(
            out,
            hits,
            "cal_prev",
            0,
            "‹",
            w - 62.0 * dpi,
            header_top,
            w - 38.0 * dpi,
            header_top + header_btn_h,
            COL_CARD_SUB,
            COL_TEXT_PRIMARY,
            dpi,
        );
        push_pill_button(
            out,
            hits,
            "cal_next",
            0,
            "›",
            w - 34.0 * dpi,
            header_top,
            w - pad,
            header_top + header_btn_h,
            COL_CARD_SUB,
            COL_TEXT_PRIMARY,
            dpi,
        );
    }

    let grid_w = w - pad * 2.0;
    let col_w = grid_w / 7.0;
    let header_y = if compact { 28.0 * dpi } else { 36.0 * dpi };
    let week_h = if compact { 14.0 * dpi } else { 18.0 * dpi };
    let week_labels = ["日", "一", "二", "三", "四", "五", "六"];
    for (i, lbl) in week_labels.iter().enumerate() {
        let x0 = pad + (i as f32) * col_w;
        push_text(
            out,
            *lbl,
            x0,
            header_y,
            x0 + col_w,
            header_y + week_h,
            if compact { 9.0 * dpi } else if expanded { 11.5 * dpi } else { 10.0 * dpi },
            true,
            if i == 0 || i == 6 { COL_ACCENT_ROSE } else { COL_TEXT_MUTED },
            OverlayTextAlign::Center,
        );
    }

    let first_dow = day_of_week(state.cal_year, state.cal_month, 1) as usize;
    let dim = days_in_gregorian_month(state.cal_year, state.cal_month);
    let total_slots = first_dow + dim as usize;
    let num_rows = total_slots.div_ceil(7).clamp(5, 6) as f32;
    let show_footer = !compact && lh >= 185.0;
    let rows_top = header_y + week_h + 2.0 * dpi;
    let footer_h = if show_footer { 26.0 * dpi } else { 8.0 * dpi };
    let row_h = ((h - rows_top - footer_h) / num_rows).max(11.0 * dpi);
    let day_font = if compact {
        (row_h * 0.62).clamp(8.5 * dpi, 10.5 * dpi)
    } else if expanded {
        (row_h * 0.42).clamp(12.0 * dpi, 15.5 * dpi)
    } else {
        11.0 * dpi
    };

    for day in 1..=dim {
        let slot = first_dow + (day as usize) - 1;
        let row = slot / 7;
        let col = slot % 7;
        let x0 = pad + (col as f32) * col_w;
        let y0 = rows_top + (row as f32) * row_h;
        let is_today = state.cal_year == now.wYear as i32
            && state.cal_month == now.wMonth as u32
            && day == now.wDay as u32;
        if is_today {
            push_rect(
                out,
                x0 + 2.5 * dpi,
                y0 + 1.5 * dpi,
                x0 + col_w - 2.5 * dpi,
                y0 + row_h - 1.5 * dpi,
                widget_inner_radius(pad + 2.5 * dpi, col_w - 5.0 * dpi, row_h - 3.0 * dpi),
                0xC838_BDF8,
                0x60FF_FFFF,
                1.0,
            );
        }
        push_text(
            out,
            format!("{}", day),
            x0,
            y0,
            x0 + col_w,
            y0 + row_h,
            day_font,
            is_today,
            if is_today {
                0xFF0F_172A
            } else if col == 0 || col == 6 {
                0xE0FD_A4AF
            } else {
                COL_TEXT_PRIMARY
            },
            OverlayTextAlign::Center,
        );
    }

    if show_footer {
        let footer_txt = if expanded {
            format!(
                "农历{} · {} · 第{}周",
                lunar.month_day_text, lunar.ganzhi_year, lunar.week_of_year
            )
        } else {
            format!("农历{} · 第{}周", lunar.month_day_text, lunar.week_of_year)
        };
        push_text(
            out,
            footer_txt,
            pad,
            h - 24.0 * dpi,
            w - pad,
            h - 6.0 * dpi,
            if expanded { 11.2 * dpi } else { 10.0 * dpi },
            false,
            COL_TEXT_SUB,
            OverlayTextAlign::Leading,
        );
    }
}

// ---------------------------------------------------------------------------
// 8. Weather
// ---------------------------------------------------------------------------

fn render_weather<'a>(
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
    let compact = bp == WidgetBreakpoint::Compact || lh < 112.0;
    let expanded = !compact && bp == WidgetBreakpoint::Expanded;
    let pad = if compact { 10.0 * dpi } else { 16.0 * dpi };
    let wd = &state.weather;
    let city = if !wd.city.trim().is_empty() {
        wd.city.trim()
    } else if !cfg.weather_city.trim().is_empty() {
        cfg.weather_city.trim()
    } else {
        "本地"
    };

    let short_refresh = lw < 210.0;
    push_text(
        out,
        format!("📍 {}", city),
        pad,
        if compact { 8.0 * dpi } else { 12.0 * dpi },
        if short_refresh { w - 38.0 * dpi } else { w - 68.0 * dpi },
        if compact { 25.0 * dpi } else { 30.0 * dpi },
        if compact { 11.0 * dpi } else if expanded { 13.5 * dpi } else { 12.0 * dpi },
        true,
        COL_ACCENT_CYAN,
        OverlayTextAlign::Leading,
    );
    push_pill_button(
        out,
        hits,
        "weather_refresh",
        0,
        if short_refresh { "↻" } else { "↻ 刷新" },
        if short_refresh { w - 34.0 * dpi } else { w - 64.0 * dpi },
        if compact { 7.0 * dpi } else { 10.0 * dpi },
        w - if compact { pad } else { 12.0 * dpi },
        if compact { 25.0 * dpi } else { 29.0 * dpi },
        COL_CARD_SUB,
        COL_TEXT_SUB,
        dpi,
    );

    if compact {
        let icon_w = 42.0 * dpi;
        let row_t = 26.0 * dpi;
        let row_b = h - 8.0 * dpi;
        push_text(
            out,
            wd.glyph.clone(),
            pad,
            row_t,
            pad + icon_w,
            row_b,
            26.0 * dpi,
            false,
            COL_ACCENT_AMBER,
            OverlayTextAlign::Center,
        );
        push_text(
            out,
            wd.temp_c.clone(),
            pad + icon_w + 4.0 * dpi,
            row_t,
            w - pad,
            row_b,
            (lh * 0.30).clamp(22.0, 30.0) * dpi,
            true,
            COL_TEXT_PRIMARY,
            OverlayTextAlign::Leading,
        );
        return;
    }

    let body_top = 34.0 * dpi;
    let footer_h = if expanded { 32.0 * dpi } else { 26.0 * dpi };
    let footer_top = h - footer_h - 10.0 * dpi;
    let body_h_logical = ((footer_top - body_top) / safe_dpi).max(28.0);
    let desc_h_logical = if expanded { 20.0 } else { 17.0 };
    let temp_avail_h_logical = (body_h_logical - desc_h_logical - 2.0).max(16.0);
    let base_glyph = if expanded {
        (lw * 0.14).clamp(40.0, 56.0)
    } else {
        36.0
    };
    let base_temp = if expanded {
        (lw * 0.14).clamp(40.0, 56.0)
    } else {
        36.0
    };
    let glyph_sz = base_glyph.min((body_h_logical - 4.0) * 0.72).max(18.0) * dpi;
    let temp_sz = base_temp.min(temp_avail_h_logical * 0.78).max(16.0) * dpi;
    let icon_w = if expanded {
        (glyph_sz * 1.6).clamp(48.0 * dpi, 74.0 * dpi)
    } else {
        (glyph_sz * 1.6).clamp(42.0 * dpi, 58.0 * dpi)
    };
    let desc_top = (body_top + temp_avail_h_logical * dpi)
        .min(footer_top - desc_h_logical * dpi - 2.0 * dpi);
    let desc_sz = (if expanded { 14.0f32 } else { 12.5f32 }).min(desc_h_logical * 0.74) * dpi;

    push_text(
        out,
        wd.glyph.clone(),
        pad,
        body_top + 2.0 * dpi,
        pad + icon_w,
        (body_top + 68.0 * dpi).min(footer_top - 4.0 * dpi),
        glyph_sz,
        false,
        COL_ACCENT_AMBER,
        OverlayTextAlign::Center,
    );
    push_text(
        out,
        wd.temp_c.clone(),
        pad + icon_w + 4.0 * dpi,
        body_top,
        w - pad,
        desc_top.max(body_top + 16.0 * dpi),
        temp_sz,
        true,
        COL_TEXT_PRIMARY,
        OverlayTextAlign::Leading,
    );
    push_text(
        out,
        wd.desc.clone(),
        pad + icon_w + 6.0 * dpi,
        desc_top,
        w - pad,
        (desc_top + desc_h_logical * dpi).min(footer_top - 2.0 * dpi),
        desc_sz,
        true,
        COL_TEXT_SUB,
        OverlayTextAlign::Leading,
    );

    if expanded && lh >= 210.0 {
        let extra_y = desc_top + 26.0 * dpi;
        if extra_y + 20.0 * dpi < footer_top {
            push_text(
                out,
                format!(
                    "状态：{} · 城市：{}",
                    if wd.loaded { "实时在线" } else { "待同步" },
                    city
                ),
                pad + icon_w + 6.0 * dpi,
                extra_y,
                w - pad,
                extra_y + 20.0 * dpi,
                11.0 * dpi,
                false,
                COL_TEXT_MUTED,
                OverlayTextAlign::Leading,
            );
        }
    }

    push_rect(
        out,
        pad,
        footer_top,
        w - pad,
        h - 12.0 * dpi,
        widget_inner_radius(pad, w - pad * 2.0, h - 12.0 * dpi - footer_top),
        0x1A0F_172A,
        COL_CARD_BORDER,
        1.0,
    );
    push_text(
        out,
        if wd.loaded {
            wd.range.clone()
        } else {
            "在线天气已就绪 · 点击刷新获取实时温度".to_string()
        },
        pad + 8.0 * dpi,
        footer_top,
        w - pad - 8.0 * dpi,
        h - 12.0 * dpi,
        if expanded { 11.5 * dpi } else { 10.5 * dpi },
        false,
        COL_TEXT_SUB,
        OverlayTextAlign::Center,
    );
}

// ---------------------------------------------------------------------------
// 9. Todo (Add / Toggle / Single-Delete / Mouse-Wheel Scroll)
// ---------------------------------------------------------------------------

pub fn todo_ime_anchor(w: &WidgetInstance) -> (i32, i32, i32) {
    let dpi = w.dpi();
    let safe_dpi = if dpi > 0.1 { dpi } else { 1.0 };
    let (wf, hf) = if !w.hwnd.is_null() {
        let mut rc: RECT = unsafe { core::mem::zeroed() };
        if unsafe { GetClientRect(w.hwnd, &mut rc) } != 0 {
            (
                (rc.right - rc.left).max(1) as f32,
                (rc.bottom - rc.top).max(1) as f32,
            )
        } else {
            (w.win_rect.2.max(200) as f32, w.win_rect.3.max(120) as f32)
        }
    } else {
        (w.win_rect.2.max(200) as f32, w.win_rect.3.max(120) as f32)
    };
    let bp = WidgetBreakpoint::classify(wf, hf, safe_dpi);
    let compact = bp == WidgetBreakpoint::Compact || (hf / safe_dpi) < 140.0;
    let pad = if compact { 10.0 * dpi } else { 14.0 * dpi };
    let input_y = if compact { 28.0 * dpi } else { 34.0 * dpi };
    let input_h = if compact { 22.0 * dpi } else { 26.0 * dpi };
    let add_btn_w = if compact { 24.0 * dpi } else { 28.0 * dpi };
    let input_r = wf - pad - add_btn_w - 5.0 * dpi;
    let tx_l = pad + 8.0 * dpi;
    let tx_r = (input_r - 6.0 * dpi).max(tx_l + 16.0);
    let font_sz = 11.0 * dpi;
    let (full_display, _, _) = w.state.todo_edit.display_text_with_composition();
    let caret_byte = w.state.todo_edit.caret_byte_in_display().min(full_display.len());
    let dx = measure_text_size(&full_display[..caret_byte], font_sz, false, 4096.0, false).0;
    let cx = (tx_l + dx).min(tx_r).round() as i32;
    let cy = (input_y + 2.0 * dpi).round() as i32;
    let lh = (input_h - 2.0 * dpi).max(16.0 * dpi).round() as i32;
    (cx, cy, lh)
}

pub fn finish_todo_input(w: &mut WidgetInstance) -> bool {
    if !w.state.todo_input_focused {
        return false;
    }
    w.state.todo_edit.handle_ime_end_composition();
    w.state.todo_input.clone_from(&w.state.todo_edit.text);
    w.state.todo_input_focused = false;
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
    true
}

pub fn submit_todo_input(w: &mut WidgetInstance) -> bool {
    w.state.todo_edit.handle_ime_end_composition();
    w.state.todo_input.clone_from(&w.state.todo_edit.text);
    let title = w.state.todo_edit.text.trim().to_string();
    if title.is_empty() {
        return finish_todo_input(w);
    }
    let st = local_system_time();
    let time_hint = format!("{:02}:{:02}", st.wHour, st.wMinute);
    let id = format!(
        "td_{:x}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(1)
    );
    w.state.todo_items.push(TodoItemConfig {
        id,
        title,
        time_hint,
        done: false,
    });
    w.state.todo_edit.clear();
    w.state.todo_input.clear();
    w.state.todo_scroll = w.state.todo_items.len().saturating_sub(4);
    let _ = save_todo_items_to_config(None, &w.state.todo_items);
    true
}

pub fn handle_todo_keydown(
    w: &mut WidgetInstance,
    vk: u32,
    ctrl: bool,
    shift: bool,
) -> (bool, bool) {
    if !w.state.todo_input_focused {
        return (false, false);
    }
    let act = w.state.todo_edit.handle_keydown(
        vk,
        ctrl,
        shift,
        read_system_clipboard_text,
        |s| {
            let _ = write_system_clipboard_text(s);
        },
    );
    match act {
        TextEditAction::Cancel => (true, finish_todo_input(w)),
        TextEditAction::Submit => (true, submit_todo_input(w)),
        TextEditAction::TextChanged => {
            w.state.todo_input.clone_from(&w.state.todo_edit.text);
            if !w.hwnd.is_null() {
                let (cx, cy, lh) = todo_ime_anchor(w);
                TextEditState::handle_ime_start_composition(w.hwnd, cx, cy, lh);
            }
            (true, true)
        }
        TextEditAction::CaretOrSelectionChanged => {
            if !w.hwnd.is_null() {
                let (cx, cy, lh) = todo_ime_anchor(w);
                TextEditState::handle_ime_start_composition(w.hwnd, cx, cy, lh);
            }
            (true, true)
        }
        TextEditAction::Copied => (true, false),
        TextEditAction::Ignored => (false, false),
    }
}

pub fn handle_todo_char(w: &mut WidgetInstance, wparam: usize) -> (bool, bool) {
    if !w.state.todo_input_focused {
        return (false, false);
    }
    match w.state.todo_edit.handle_char(wparam) {
        TextEditAction::Cancel => (true, finish_todo_input(w)),
        TextEditAction::Submit => (true, submit_todo_input(w)),
        TextEditAction::TextChanged => {
            w.state.todo_input.clone_from(&w.state.todo_edit.text);
            if !w.hwnd.is_null() {
                let (cx, cy, lh) = todo_ime_anchor(w);
                TextEditState::handle_ime_start_composition(w.hwnd, cx, cy, lh);
            }
            (true, true)
        }
        TextEditAction::CaretOrSelectionChanged => (true, true),
        TextEditAction::Copied => (true, false),
        TextEditAction::Ignored => (w.state.todo_edit.high_surrogate.is_some(), false),
    }
}

pub fn handle_todo_ime_composition(
    w: &mut WidgetInstance,
    hwnd: HWND,
    lparam: isize,
) -> ImeCompositionOutcome {
    if !w.state.todo_input_focused {
        return ImeCompositionOutcome::default();
    }
    let (cx, cy, lh) = todo_ime_anchor(w);
    let outcome = w
        .state
        .todo_edit
        .handle_ime_composition(hwnd, lparam, cx, cy, lh);
    w.state.todo_input.clone_from(&w.state.todo_edit.text);
    if outcome.changed {
        let (ncx, ncy, nlh) = todo_ime_anchor(w);
        TextEditState::handle_ime_start_composition(hwnd, ncx, ncy, nlh);
    }
    outcome
}

pub fn handle_todo_ime_end(w: &mut WidgetInstance) -> bool {
    let had = !w.state.todo_edit.composition.is_empty();
    w.state.todo_edit.handle_ime_end_composition();
    had
}

pub fn handle_todo_scroll(w: &mut WidgetInstance, wheel_delta: i16) -> bool {
    let dpi = w.dpi();
    let safe_dpi = if dpi > 0.1 { dpi } else { 1.0 };
    let lh = (w.logical_h.max(108) as f32) / safe_dpi;
    let visible_rows = (((lh - 77.0) / 35.0).floor().max(1.0)) as usize;
    if w.state.todo_items.len() <= visible_rows {
        return false;
    }
    let max_scroll = w.state.todo_items.len().saturating_sub(visible_rows);
    let old = w.state.todo_scroll;
    if wheel_delta > 0 {
        w.state.todo_scroll = w.state.todo_scroll.saturating_sub(1);
    } else if wheel_delta < 0 {
        w.state.todo_scroll = (w.state.todo_scroll + 1).min(max_scroll);
    }
    w.state.todo_scroll != old
}

fn render_todo<'a>(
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
    let compact = bp == WidgetBreakpoint::Compact || lh < 140.0;
    let expanded = !compact && (lw >= 330.0 || lh >= 300.0);
    let pad = if compact { 10.0 * dpi } else { 14.0 * dpi };
    let total = state.todo_items.len();
    let done_cnt = state.todo_items.iter().filter(|it| it.done).count();
    let show_clear_done = lw >= 215.0;

    push_text(
        out,
        if lw < 200.0 {
            format!("✅ 待办 ({}/{})", done_cnt, total)
        } else {
            format!("✅ 待办清单 ({}/{})", done_cnt, total)
        },
        pad,
        if compact { 7.0 * dpi } else { 10.0 * dpi },
        if show_clear_done { w - 78.0 * dpi } else { w - pad },
        if compact { 24.0 * dpi } else { 29.0 * dpi },
        if compact { 11.2 * dpi } else if expanded { 13.5 * dpi } else { 12.5 * dpi },
        true,
        COL_TEXT_PRIMARY,
        OverlayTextAlign::Leading,
    );
    if show_clear_done {
        push_pill_button(
            out,
            hits,
            "todo_clear_done",
            0,
            "清已完成",
            w - 74.0 * dpi,
            if compact { 6.0 * dpi } else { 9.0 * dpi },
            w - 12.0 * dpi,
            if compact { 24.0 * dpi } else { 28.0 * dpi },
            COL_CARD_SUB,
            COL_TEXT_SUB,
            dpi,
        );
    }

    // Inline Quick-Add Input Bar + '+' submit button
    let input_y = if compact { 28.0 * dpi } else { 34.0 * dpi };
    let input_h = if compact { 22.0 * dpi } else { 26.0 * dpi };
    let add_btn_w = if compact { 24.0 * dpi } else { 28.0 * dpi };
    let input_r = w - pad - add_btn_w - 5.0 * dpi;
    push_rect(
        out,
        pad,
        input_y,
        input_r,
        input_y + input_h,
        widget_inner_radius(pad, input_r - pad, input_h),
        if state.todo_input_focused { 0x361E_293B } else { 0x1E0F_172A },
        if state.todo_input_focused { COL_ACCENT_CYAN } else { COL_CARD_BORDER },
        if state.todo_input_focused { 1.4 } else { 1.0 },
    );
    let tx_l = pad + 8.0 * dpi;
    let tx_r = (input_r - 6.0 * dpi).max(tx_l + 16.0);
    let font_sz = 11.0 * dpi;
    let (full_display, comp_start, comp_end) = state.todo_edit.display_text_with_composition();

    // Selection highlight when focused & no active IME composition
    if state.todo_input_focused && state.todo_edit.composition.is_empty() && !full_display.is_empty()
    {
        if let Some((sel_s, sel_e)) = state.todo_edit.selection_range() {
            let sc = sel_s.min(full_display.len());
            let ec = sel_e.min(full_display.len());
            if sc < ec {
                let sx0 = (tx_l
                    + measure_text_size(&full_display[..sc], font_sz, false, 4096.0, false).0)
                    .min(tx_r);
                let sx1 = (tx_l
                    + measure_text_size(&full_display[..ec], font_sz, false, 4096.0, false).0)
                    .min(tx_r);
                if sx1 > sx0 + 0.5 {
                    push_rect(
                        out,
                        sx0,
                        input_y + 4.0 * dpi,
                        sx1,
                        input_y + input_h - 4.0 * dpi,
                        widget_inner_radius(pad + 4.0 * dpi, sx1 - sx0, input_h - 8.0 * dpi),
                        0x5538_BDF8,
                        0,
                        0.0,
                    );
                }
            }
        }
    }

    if full_display.is_empty() {
        let ph = if state.todo_input_focused {
            "输入待办按 Enter..."
        } else {
            "+ 添加新待办..."
        };
        push_text(
            out,
            ph,
            tx_l,
            input_y,
            tx_r,
            input_y + input_h,
            font_sz,
            false,
            COL_TEXT_MUTED,
            OverlayTextAlign::Leading,
        );
    } else {
        push_text(
            out,
            full_display.clone(),
            tx_l,
            input_y,
            tx_r,
            input_y + input_h,
            font_sz,
            false,
            COL_TEXT_PRIMARY,
            OverlayTextAlign::Leading,
        );
    }

    // Live IME composition underline
    if state.todo_input_focused && comp_start < comp_end && comp_end <= full_display.len() {
        let ux0 = (tx_l
            + measure_text_size(&full_display[..comp_start], font_sz, false, 4096.0, false).0)
            .min(tx_r);
        let ux1 = (tx_l
            + measure_text_size(&full_display[..comp_end], font_sz, false, 4096.0, false).0)
            .min(tx_r);
        if ux1 > ux0 + 0.5 {
            let uy = input_y + input_h - 4.0 * dpi;
            push_line(
                out,
                ux0,
                uy,
                ux1,
                uy,
                COL_ACCENT_CYAN,
                (1.5 * dpi).max(1.2),
            );
        }
    }

    // Caret line at exact caret_char_index()
    if state.todo_input_focused {
        let caret_chars = state.todo_edit.caret_char_index();
        let caret_byte = full_display
            .char_indices()
            .nth(caret_chars)
            .map_or(full_display.len(), |(b, _)| b);
        let cdx = measure_text_size(&full_display[..caret_byte], font_sz, false, 4096.0, false).0;
        let cx = (tx_l + cdx).min(tx_r - 1.0 * dpi);
        push_line(
            out,
            cx,
            input_y + 5.0 * dpi,
            cx,
            input_y + input_h - 5.0 * dpi,
            COL_TEXT_PRIMARY,
            (1.4 * dpi).max(1.2),
        );
    }
    hits.push(WidgetHit {
        action: "todo_input",
        index: 0,
        left: pad,
        top: input_y,
        right: input_r,
        bottom: input_y + input_h,
    });
    push_pill_button(
        out,
        hits,
        "todo_add_submit",
        0,
        "+",
        input_r + 5.0 * dpi,
        input_y,
        w - pad,
        input_y + input_h,
        0x3438_BDF8,
        COL_TEXT_PRIMARY,
        dpi,
    );

    let list_top = input_y + input_h + 7.0 * dpi;
    if state.todo_items.is_empty() {
        push_rect(
            out,
            pad,
            list_top,
            w - pad,
            h - 14.0 * dpi,
            widget_inner_radius(pad, w - pad * 2.0, h - 14.0 * dpi - list_top),
            0x140F_172A,
            COL_CARD_BORDER,
            1.0,
        );
        push_text(
            out,
            "暂无待办项 · 点击上方输入框快速添加",
            pad + 8.0 * dpi,
            list_top,
            w - pad - 8.0 * dpi,
            h - 14.0 * dpi,
            11.0 * dpi,
            false,
            COL_TEXT_MUTED,
            OverlayTextAlign::Center,
        );
        return;
    }

    let row_h = if compact {
        24.0 * dpi
    } else if expanded {
        32.0 * dpi
    } else {
        30.0 * dpi
    };
    let gap = if compact { 4.0 * dpi } else { 5.0 * dpi };
    let mut y = list_top;
    let del_w = if compact { 20.0 * dpi } else { 24.0 * dpi };
    let show_time = lw >= 225.0;
    let start_idx = state.todo_scroll.min(state.todo_items.len().saturating_sub(1));
    for (offset, item) in state.todo_items.iter().skip(start_idx).enumerate() {
        let idx = start_idx + offset;
        if y + row_h > h - 10.0 * dpi {
            break;
        }
        push_rect(
            out,
            pad,
            y,
            w - pad,
            y + row_h,
            widget_inner_radius(pad, w - pad * 2.0, row_h),
            if item.done { 0x1634_D399 } else { 0x1E0F_172A },
            if item.done { 0x4834_D399 } else { COL_CARD_BORDER },
            1.0,
        );
        push_text(
            out,
            if item.done { "☑" } else { "☐" },
            pad + 5.0 * dpi,
            y,
            pad + 25.0 * dpi,
            y + row_h,
            if compact { 11.5 * dpi } else { 12.5 * dpi },
            true,
            if item.done { COL_ACCENT_MINT } else { COL_ACCENT_CYAN },
            OverlayTextAlign::Center,
        );
        let del_left = w - pad - del_w;
        let right_edge = if !show_time || item.time_hint.trim().is_empty() {
            del_left - 4.0 * dpi
        } else {
            del_left - 40.0 * dpi
        };
        push_text(
            out,
            item.title.clone(),
            pad + 26.0 * dpi,
            y,
            right_edge,
            y + row_h,
            if compact { 10.5 * dpi } else if expanded { 12.0 * dpi } else { 11.2 * dpi },
            !item.done,
            if item.done { COL_TEXT_MUTED } else { COL_TEXT_PRIMARY },
            OverlayTextAlign::Leading,
        );
        if show_time && !item.time_hint.trim().is_empty() {
            push_text(
                out,
                item.time_hint.clone(),
                right_edge,
                y,
                del_left - 2.0 * dpi,
                y + row_h,
                9.5 * dpi,
                false,
                COL_TEXT_MUTED,
                OverlayTextAlign::Trailing,
            );
        }
        // Single-item delete '×' button
        push_text(
            out,
            "×",
            del_left,
            y,
            w - pad - 2.0 * dpi,
            y + row_h,
            12.5 * dpi,
            true,
            COL_TEXT_MUTED,
            OverlayTextAlign::Center,
        );
        hits.push(WidgetHit {
            action: "todo_delete",
            index: idx as i32,
            left: del_left,
            top: y,
            right: w - pad,
            bottom: y + row_h,
        });
        hits.push(WidgetHit {
            action: "todo_toggle",
            index: idx as i32,
            left: pad,
            top: y,
            right: del_left,
            bottom: y + row_h,
        });
        y += row_h + gap;
    }
}

// ---------------------------------------------------------------------------
// 10. Almanac
// ---------------------------------------------------------------------------

fn render_almanac<'a>(w: f32, h: f32, dpi: f32, out: &mut Vec<OverlayPrimitive<'a>>) {
    let now = local_system_time();
    let lunar = compute_lunar_info(now.wYear as i32, now.wMonth as u32, now.wDay as u32);
    let safe_dpi = if dpi > 0.1 { dpi } else { 1.0 };
    let lw = w / safe_dpi;
    let lh = h / safe_dpi;
    let bp = WidgetBreakpoint::classify(w, h, safe_dpi);
    let compact = bp == WidgetBreakpoint::Compact || lh < 165.0 || lw < 205.0;
    let expanded = !compact && (lw >= 330.0 || lh >= 280.0);
    let pad = if compact { 10.0 * dpi } else { 16.0 * dpi };

    push_text(
        out,
        if compact {
            format!("🏮 黄历 · {:02}月 {}", now.wMonth, weekday_zh(now.wDayOfWeek))
        } else {
            format!("🏮 今日黄历 · {}年{:02}月 {}", now.wYear, now.wMonth, weekday_zh(now.wDayOfWeek))
        },
        pad,
        if compact { 8.0 * dpi } else { 12.0 * dpi },
        w - pad,
        if compact { 23.0 * dpi } else { 28.0 * dpi },
        if compact { 10.0 * dpi } else if expanded { 12.0 * dpi } else { 11.0 * dpi },
        true,
        COL_ACCENT_AMBER,
        OverlayTextAlign::Leading,
    );

    let day_box_w = if compact {
        56.0 * dpi
    } else if expanded {
        94.0 * dpi
    } else {
        78.0 * dpi
    };
    let day_top = if compact { 25.0 * dpi } else { 34.0 * dpi };
    let day_bot = if compact { 66.0 * dpi } else if expanded { 108.0 * dpi } else { 96.0 * dpi };
    push_text(
        out,
        format!("{:02}", now.wDay),
        pad,
        day_top,
        pad + day_box_w,
        day_bot,
        if compact { 30.0 * dpi } else if expanded { 54.0 * dpi } else { 44.0 * dpi },
        true,
        COL_TEXT_PRIMARY,
        OverlayTextAlign::Leading,
    );
    push_text(
        out,
        format!("农历 {}", lunar.month_day_text),
        pad + day_box_w + 4.0 * dpi,
        day_top + if compact { 4.0 * dpi } else { 8.0 * dpi },
        w - pad,
        day_top + if compact { 22.0 * dpi } else { 30.0 * dpi },
        if compact { 12.5 * dpi } else if expanded { 17.5 * dpi } else { 15.0 * dpi },
        true,
        COL_TEXT_PRIMARY,
        OverlayTextAlign::Leading,
    );
    push_text(
        out,
        format!("{} · 第{}周", lunar.ganzhi_year, lunar.week_of_year),
        pad + day_box_w + 4.0 * dpi,
        day_top + if compact { 24.0 * dpi } else { 32.0 * dpi },
        w - pad,
        day_bot,
        if compact { 9.8 * dpi } else if expanded { 12.2 * dpi } else { 11.0 * dpi },
        false,
        COL_TEXT_SUB,
        OverlayTextAlign::Leading,
    );

    let yi_top = if compact {
        day_bot + 4.0 * dpi
    } else if expanded {
        114.0 * dpi
    } else {
        104.0 * dpi
    };
    let avail_cards_h = (h - yi_top - pad).max(24.0 * dpi);
    let show_ji = avail_cards_h >= 64.0 * dpi;
    let card_gap = if compact { 6.0 * dpi } else { 10.0 * dpi };
    let card_h = if show_ji {
        ((avail_cards_h - card_gap) * 0.5).clamp(28.0 * dpi, if expanded { 68.0 * dpi } else { 46.0 * dpi })
    } else {
        avail_cards_h.clamp(24.0 * dpi, 46.0 * dpi)
    };
    let badge_w = if compact { 28.0 * dpi } else { 36.0 * dpi };
    let card_text_sz = if compact {
        10.5 * dpi
    } else if expanded {
        13.0 * dpi
    } else {
        11.5 * dpi
    };

    push_rect(
        out,
        pad,
        yi_top,
        w - pad,
        yi_top + card_h,
        widget_inner_radius(pad, w - pad * 2.0, card_h),
        0x2434_D399,
        0x5234_D399,
        1.0,
    );
    push_text(
        out,
        "宜",
        pad + 6.0 * dpi,
        yi_top,
        pad + badge_w,
        yi_top + card_h,
        if compact { 12.0 * dpi } else if expanded { 16.0 * dpi } else { 14.0 * dpi },
        true,
        COL_ACCENT_MINT,
        OverlayTextAlign::Center,
    );
    push_text(
        out,
        lunar.yi_text,
        pad + badge_w + 4.0 * dpi,
        yi_top,
        w - pad - 8.0 * dpi,
        yi_top + card_h,
        card_text_sz,
        false,
        COL_TEXT_PRIMARY,
        OverlayTextAlign::Leading,
    );

    if show_ji {
        let ji_top = (yi_top + card_h + card_gap).min(h - card_h - pad * 0.75);
        push_rect(
            out,
            pad,
            ji_top,
            w - pad,
            ji_top + card_h,
            widget_inner_radius(pad, w - pad * 2.0, card_h),
            0x24FB_7185,
            0x52FB_7185,
            1.0,
        );
        push_text(
            out,
            "忌",
            pad + 6.0 * dpi,
            ji_top,
            pad + badge_w,
            ji_top + card_h,
            if compact { 12.0 * dpi } else if expanded { 16.0 * dpi } else { 14.0 * dpi },
            true,
            COL_ACCENT_ROSE,
            OverlayTextAlign::Center,
        );
        push_text(
            out,
            lunar.ji_text,
            pad + badge_w + 4.0 * dpi,
            ji_top,
            w - pad - 8.0 * dpi,
            ji_top + card_h,
            card_text_sz,
            false,
            COL_TEXT_PRIMARY,
            OverlayTextAlign::Leading,
        );
    }
}

// ---------------------------------------------------------------------------
// 11. Perf
// ---------------------------------------------------------------------------

fn render_perf<'a>(
    state: &WidgetRuntimeState,
    w: f32,
    h: f32,
    dpi: f32,
    out: &mut Vec<OverlayPrimitive<'a>>,
) {
    let safe_dpi = if dpi > 0.1 { dpi } else { 1.0 };
    let lw = w / safe_dpi;
    let lh = h / safe_dpi;
    let bp = WidgetBreakpoint::classify(w, h, safe_dpi);
    let compact = bp == WidgetBreakpoint::Compact || lh < 125.0 || lw < 220.0;
    let expanded = !compact && bp == WidgetBreakpoint::Expanded;
    let pad = if compact { 10.0 * dpi } else { 14.0 * dpi };
    let t = &state.telemetry;

    let show_header = lh >= 98.0;
    let show_net_bar = lh >= 118.0;
    if show_header {
        push_text(
            out,
            if compact { "⚡ 性能" } else { "⚡ 系统性能仪表" },
            pad,
            if compact { 7.0 * dpi } else { 10.0 * dpi },
            w - pad,
            if compact { 23.0 * dpi } else { 28.0 * dpi },
            if compact { 10.5 * dpi } else if expanded { 12.8 * dpi } else { 11.5 * dpi },
            true,
            COL_TEXT_PRIMARY,
            OverlayTextAlign::Leading,
        );
    }

    let inner_w = (w - pad * 2.0).max(60.0 * dpi);
    let top_y = if show_header {
        if compact { 24.0 * dpi } else { 34.0 * dpi }
    } else {
        pad
    };
    let bar_h = if expanded { 30.0 * dpi } else { 26.0 * dpi };
    let bar_y = h - bar_h - 12.0 * dpi;
    let avail_h = if show_net_bar {
        (bar_y - top_y - 6.0 * dpi).max(36.0 * dpi)
    } else {
        (h - top_y - pad).max(36.0 * dpi)
    };
    let max_ring_by_w = (inner_w / 3.15).max(36.0 * dpi);
    let ring_d = if compact {
        avail_h.min(max_ring_by_w).clamp(38.0 * dpi, 58.0 * dpi)
    } else if expanded {
        avail_h.min(max_ring_by_w).clamp(66.0 * dpi, 108.0 * dpi)
    } else {
        66.0 * dpi
    };
    let ring_y = top_y + ((avail_h - ring_d) * 0.45).max(0.0);
    let gauge_start = out.len();
    append_ring_gauge_primitives(out, pad + inner_w * 0.17, ring_y, ring_d, "CPU", t.cpu_percent, COL_ACCENT_CYAN, dpi);
    append_ring_gauge_primitives(out, pad + inner_w * 0.50, ring_y, ring_d, "内存", t.mem_percent, COL_ACCENT_MINT, dpi);
    append_ring_gauge_primitives(out, pad + inner_w * 0.83, ring_y, ring_d, "GPU", t.gpu_percent, COL_ACCENT_VIOLET, dpi);
    crate::glass::adapt_ring_gauge_texts(out, gauge_start, super::base::current_widget_palette(), dpi);

    if show_net_bar {
        push_rect(
            out,
            pad,
            bar_y,
            w - pad,
            bar_y + bar_h,
            widget_inner_radius(pad, w - pad * 2.0, bar_h),
            0x1A0F_172A,
            COL_CARD_BORDER,
            1.0,
        );
        let net_txt = if expanded {
            format!(
                "上传 ↑ {}   ·   下载 ↓ {}",
                format_speed(t.up_kbps),
                format_speed(t.down_kbps)
            )
        } else {
            format!("↑ {}   ·   ↓ {}", format_speed(t.up_kbps), format_speed(t.down_kbps))
        };
        push_text(
            out,
            net_txt,
            pad + 8.0 * dpi,
            bar_y,
            w - pad - 8.0 * dpi,
            bar_y + bar_h,
            if expanded { 11.8 * dpi } else { 10.8 * dpi },
            true,
            COL_TEXT_SUB,
            OverlayTextAlign::Center,
        );
    }
}

// ---------------------------------------------------------------------------
// 12. Photo
// ---------------------------------------------------------------------------

fn render_photo<'a>(
    state: &'a WidgetRuntimeState,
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
    let compact = bp == WidgetBreakpoint::Compact || lh < 130.0 || lw < 195.0;
    let expanded = !compact && bp == WidgetBreakpoint::Expanded;
    let pad = if compact { 8.0 * dpi } else { 10.0 * dpi };
    let bar_h = if compact {
        20.0 * dpi
    } else if expanded {
        26.0 * dpi
    } else {
        22.0 * dpi
    };
    let bar_y = h - pad - bar_h;
    let img_top = pad;
    let img_bot = (bar_y - 6.0 * dpi).max(img_top + 24.0 * dpi);
    let img_left = pad;
    let img_right = w - pad;

    push_rect(
        out,
        img_left,
        img_top,
        img_right,
        img_bot,
        widget_inner_radius(pad, img_right - img_left, img_bot - img_top),
        0x200F_172A,
        COL_CARD_BORDER,
        1.0,
    );

    if !state.photo.pbgra.is_empty() && state.photo.img_w > 0 && state.photo.img_h > 0 {
        let box_w = (img_right - img_left - 4.0 * dpi).max(16.0);
        let box_h = (img_bot - img_top - 4.0 * dpi).max(16.0);
        let sx = box_w / state.photo.img_w as f32;
        let sy = box_h / state.photo.img_h as f32;
        let scale = sx.min(sy);
        let dw = state.photo.img_w as f32 * scale;
        let dh = state.photo.img_h as f32 * scale;
        let dx0 = img_left + 2.0 * dpi + (box_w - dw) * 0.5;
        let dy0 = img_top + 2.0 * dpi + (box_h - dh) * 0.5;
        out.push(OverlayPrimitive::Bitmap(OverlayBitmapLayer {
            pbgra: &state.photo.pbgra,
            src_w: state.photo.img_w,
            src_h: state.photo.img_h,
            src_rect: None,
            dst_left: dx0,
            dst_top: dy0,
            dst_right: dx0 + dw,
            dst_bottom: dy0 + dh,
            opacity: 1.0,
        }));
    } else {
        push_text(
            out,
            if compact { "🖼 请选择相册" } else { "🖼 未找到图片 · 请在设置中指定相册文件夹" },
            img_left + 10.0 * dpi,
            img_top,
            img_right - 10.0 * dpi,
            img_bot,
            if compact { 10.0 * dpi } else { 11.0 * dpi },
            false,
            COL_TEXT_MUTED,
            OverlayTextAlign::Center,
        );
    }

    let show_caption = lw >= 205.0;
    if show_caption {
        let caption = state
            .photo
            .decoded_path
            .as_ref()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .map(|name| format!("{} ({}/{})", name, state.photo.index + 1, state.photo.files.len().max(1)))
            .unwrap_or_else(|| "桌面相框".to_string());
        push_text(
            out,
            caption,
            pad + 2.0 * dpi,
            bar_y,
            w - 104.0 * dpi,
            bar_y + bar_h,
            if expanded { 11.2 * dpi } else { 10.2 * dpi },
            false,
            COL_TEXT_SUB,
            OverlayTextAlign::Leading,
        );
        push_pill_button(
            out,
            hits,
            "photo_prev",
            0,
            "‹",
            w - 98.0 * dpi,
            bar_y,
            w - 72.0 * dpi,
            bar_y + bar_h,
            COL_CARD_SUB,
            COL_TEXT_PRIMARY,
            dpi,
        );
        push_pill_button(
            out,
            hits,
            "photo_pause",
            0,
            if state.photo.paused { "▶" } else { "⏸" },
            w - 68.0 * dpi,
            bar_y,
            w - 40.0 * dpi,
            bar_y + bar_h,
            COL_CARD_SUB,
            COL_TEXT_PRIMARY,
            dpi,
        );
        push_pill_button(
            out,
            hits,
            "photo_next",
            0,
            "›",
            w - 36.0 * dpi,
            bar_y,
            w - pad,
            bar_y + bar_h,
            COL_CARD_SUB,
            COL_TEXT_PRIMARY,
            dpi,
        );
    } else {
        let gap = 5.0 * dpi;
        let bw = (w - pad * 2.0 - gap * 2.0) / 3.0;
        push_pill_button(
            out,
            hits,
            "photo_prev",
            0,
            "‹",
            pad,
            bar_y,
            pad + bw,
            bar_y + bar_h,
            COL_CARD_SUB,
            COL_TEXT_PRIMARY,
            dpi,
        );
        push_pill_button(
            out,
            hits,
            "photo_pause",
            0,
            if state.photo.paused { "▶" } else { "⏸" },
            pad + bw + gap,
            bar_y,
            pad + bw * 2.0 + gap,
            bar_y + bar_h,
            COL_CARD_SUB,
            COL_TEXT_PRIMARY,
            dpi,
        );
        push_pill_button(
            out,
            hits,
            "photo_next",
            0,
            "›",
            pad + bw * 2.0 + gap * 2.0,
            bar_y,
            w - pad,
            bar_y + bar_h,
            COL_CARD_SUB,
            COL_TEXT_PRIMARY,
            dpi,
        );
    }
}
