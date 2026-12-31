//! Dynamic Island geometry, hit-testing, clock formatting & app profile matching.

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IslandMode {
    Collapsed,
    Alert,
    Expanded,
    Shelf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IslandAlertInfo {
    pub app_key: String,
    pub app_name: String,
    pub title: String,
    pub subtitle: String,
    pub accent_hex: String,
    pub glyph: String,
    pub target_hwnd: usize,
    pub target_pid: u32,
}

/// Computes exact DPI-aware top-center Dynamic Island rectangle while cleanly avoiding WinRust `topbar`.
pub fn compute_island_rect(
    mode: IslandMode,
    cfg: &DynamicIslandConfig,
    metrics: &DesktopGridMetrics,
) -> (i32, i32, i32, i32) {
    let dpi_x = if metrics.dpi_scale_x > 0.1 {
        metrics.dpi_scale_x
    } else {
        1.0
    };
    let dpi_y = if metrics.dpi_scale_y > 0.1 {
        metrics.dpi_scale_y
    } else {
        1.0
    };
    let work_w_dip = (metrics.work_w as f32) / dpi_x;
    let (base_w, base_h) = match mode {
        IslandMode::Collapsed => (328.0f32, 38.0f32),
        IslandMode::Alert => (424.0f32, 54.0f32),
        IslandMode::Expanded => (1044.0f32.min((work_w_dip - 64.0).max(780.0)), 196.0f32),
        IslandMode::Shelf => (600.0f32.min((work_w_dip - 80.0).max(440.0)), 164.0f32),
    };
    let w = (base_w * dpi_x).round() as i32;
    let h = (base_h * dpi_y).round() as i32;
    let raw_x = metrics.work_left
        + ((metrics.work_w - w) / 2)
        + ((cfg.horizontal_offset_px as f32) * dpi_x).round() as i32;
    let min_x = metrics.work_left;
    let max_x = (metrics.work_left + metrics.work_w - w).max(min_x);
    let x = raw_x.clamp(min_x, max_x);
    let top_base = metrics.work_top.max(metrics.top_external_bar_bottom);
    let y = top_base + ((cfg.top_margin_px.max(6) as f32) * dpi_y).round() as i32;
    (x, y, w, h)
}

#[derive(Debug, Clone, Copy)]
pub struct ExpandedColumnBounds {
    pub col_x: [f32; 6],
    pub col_w: [f32; 6],
    #[allow(dead_code)]
    pub pad_x: f32,
    pub pad_y: f32,
    pub inner_h: f32,
}

/// Computes exact 6-column DIP/pixel spans matching `DynamicIslandWindow.cs` (`198, 126, 188, 176, 142, Star`).
pub fn compute_expanded_column_rects(w: f32, h: f32, dpi: f32) -> ExpandedColumnBounds {
    let pad_x = 18.0 * dpi;
    let pad_y = 12.0 * dpi;
    let avail_w = (w - pad_x * 2.0).max(600.0);
    let base_fixed = [198.0f32, 126.0, 188.0, 176.0, 142.0, 178.0];
    let base_sum: f32 = base_fixed.iter().sum();
    let scale = avail_w / base_sum;

    let mut col_w = [0.0f32; 6];
    let mut col_x = [0.0f32; 6];
    let mut cursor = pad_x;
    for i in 0..6 {
        let cw = if i == 5 {
            (pad_x + avail_w - cursor).max(80.0)
        } else {
            (base_fixed[i] * scale).round()
        };
        col_x[i] = cursor;
        col_w[i] = cw;
        cursor += cw;
    }
    ExpandedColumnBounds {
        col_x,
        col_w,
        pad_x,
        pad_y,
        inner_h: (h - pad_y * 2.0).max(80.0),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExpandedHitTarget {
    Collapse,
    OpenConsole,
    OpenDownloads,
    OpenSettings,
    OpenShelf,
    MediaPrev,
    MediaPlayPause,
    MediaNext,
    RefreshWeather,
    CalendarPrevMonth,
    CalendarNextMonth,
    TodoToggle(usize),
    TodoInput,
    TodoAdd,
    None,
}

/// Pure hit-testing for the 6-column Expanded Dynamic Island.
pub fn hit_test_expanded_point(
    px: f32,
    py: f32,
    w: f32,
    h: f32,
    dpi: f32,
    visible_todo_count: usize,
) -> ExpandedHitTarget {
    if w <= 0.0 || h <= 0.0 {
        return ExpandedHitTarget::None;
    }
    let cols = compute_expanded_column_rects(w, h, dpi);
    // Col 0: Toolbar + Media
    let c0_l = cols.col_x[0];
    let c0_r = c0_l + cols.col_w[0] - 12.0 * dpi;
    if px >= c0_l && px <= c0_r {
        let row_y = cols.pad_y;
        let btn_sz = 22.0 * dpi;
        let btn_gap = 5.0 * dpi;
        if py >= row_y - 2.0 * dpi && py <= row_y + btn_sz + 4.0 * dpi {
            if px >= c0_r - btn_sz - 2.0 * dpi {
                return ExpandedHitTarget::Collapse;
            }
            for i in 0..4 {
                let bx = c0_l + (i as f32) * (btn_sz + btn_gap);
                if px >= bx && px <= bx + btn_sz {
                    return match i {
                        0 => ExpandedHitTarget::OpenConsole,
                        1 => ExpandedHitTarget::OpenDownloads,
                        2 => ExpandedHitTarget::OpenSettings,
                        _ => ExpandedHitTarget::OpenShelf,
                    };
                }
            }
        }
        // Media buttons bottom row
        let mb_w = 30.0 * dpi;
        let mb_h = 26.0 * dpi;
        let mb_gap = 8.0 * dpi;
        let mb_total = mb_w * 3.0 + mb_gap * 2.0;
        let mb_x0 = c0_l + ((c0_r - c0_l) - mb_total) * 0.5;
        let mb_y0 = cols.pad_y + cols.inner_h - mb_h - 4.0 * dpi;
        if py >= mb_y0 - 4.0 * dpi && py <= mb_y0 + mb_h + 4.0 * dpi {
            for i in 0..3 {
                let bx = mb_x0 + (i as f32) * (mb_w + mb_gap);
                if px >= bx && px <= bx + mb_w {
                    return match i {
                        0 => ExpandedHitTarget::MediaPrev,
                        1 => ExpandedHitTarget::MediaPlayPause,
                        _ => ExpandedHitTarget::MediaNext,
                    };
                }
            }
        }
        return ExpandedHitTarget::None;
    }

    // Col 1: Weather click to refresh
    let c1_l = cols.col_x[1];
    let c1_r = c1_l + cols.col_w[1];
    if px >= c1_l && px <= c1_r {
        if py >= cols.pad_y + cols.inner_h * 0.55 {
            return ExpandedHitTarget::RefreshWeather;
        }
        return ExpandedHitTarget::None;
    }

    // Col 2: Month Calendar < >
    let c2_l = cols.col_x[2] + 4.0 * dpi;
    let c2_r = cols.col_x[2] + cols.col_w[2] - 10.0 * dpi;
    if px >= c2_l && px <= c2_r {
        let btn_sz = 22.0 * dpi;
        let nav_y = cols.pad_y;
        if py >= nav_y - 2.0 * dpi && py <= nav_y + btn_sz + 4.0 * dpi {
            let next_x = c2_r - btn_sz;
            let prev_x = next_x - btn_sz - 4.0 * dpi;
            if px >= next_x && px <= c2_r {
                return ExpandedHitTarget::CalendarNextMonth;
            }
            if px >= prev_x && px < next_x {
                return ExpandedHitTarget::CalendarPrevMonth;
            }
        }
        return ExpandedHitTarget::None;
    }

    // Col 3: Today Todo list + inline input
    let c3_l = cols.col_x[3] + 6.0 * dpi;
    let c3_r = cols.col_x[3] + cols.col_w[3] - 10.0 * dpi;
    if px >= c3_l && px <= c3_r {
        let add_h = 26.0 * dpi;
        let add_top = cols.pad_y + cols.inner_h - add_h;
        if py >= add_top - 2.0 * dpi && py <= add_top + add_h + 2.0 * dpi {
            let plus_w = 24.0 * dpi;
            if px >= c3_r - plus_w - 4.0 * dpi {
                return ExpandedHitTarget::TodoAdd;
            }
            return ExpandedHitTarget::TodoInput;
        }
        let list_top = cols.pad_y + 24.0 * dpi;
        let row_h = 22.0 * dpi;
        if py >= list_top && py < add_top - 2.0 * dpi {
            let idx = ((py - list_top) / row_h).floor() as usize;
            if idx < visible_todo_count {
                return ExpandedHitTarget::TodoToggle(idx);
            }
        }
        return ExpandedHitTarget::None;
    }

    ExpandedHitTarget::None
}

/// Pure hit-test for Alert capsule (`"close"` vs `"activate"`).
pub fn hit_test_alert_point(px: f32, w: f32, dpi: f32) -> &'static str {
    if px >= (w - 38.0 * dpi) {
        "close"
    } else {
        "activate"
    }
}

/// Legacy compatibility helper preserved for existing geometry test callers.
#[allow(dead_code)]
pub fn hit_test_expanded_action(x: i32, y: i32, w: i32, h: i32) -> &'static str {
    if w <= 0 || h <= 0 {
        return "collapse";
    }
    if y < (h * 56 / 100) {
        return "collapse";
    }
    let col = (x.clamp(0, w - 1) * 5) / w;
    match col {
        0 => "prev",
        1 => "playpause",
        2 => "next",
        3 => "search",
        _ => "console",
    }
}

pub(super) fn format_local_clock_and_date() -> (SYSTEMTIME, String, String, String) {
    let mut st: SYSTEMTIME = unsafe { core::mem::zeroed() };
    unsafe { GetLocalTime(&mut st) };
    let hhmm = format!("{:02}:{:02}", st.wHour, st.wMinute);
    let wd_idx = (st.wDayOfWeek as usize).min(6);
    let short_date = format!("{}月{}日 {}", st.wMonth, st.wDay, WKS_SHORT[wd_idx]);
    let full_wd = format!("今天 · {}", WKS_FULL[wd_idx]);
    (st, hhmm, short_date, full_wd)
}

// --- Real-Time Notification Monitor (Channel A: SHELLHOOK + Channel B: WinEventHook) ---

pub(super) fn extract_unread_count_token(title: &str) -> Option<String> {
    let chars: Vec<char> = title.chars().collect();
    let opens = ['(', '[', '（', '【'];
    let closes = [')', ']', '）', '】'];
    for (i, &c) in chars.iter().enumerate() {
        if opens.contains(&c) {
            for j in (i + 1)..chars.len().min(i + 10) {
                if closes.contains(&chars[j]) {
                    let inner: String = chars[i + 1..j].iter().collect();
                    let trimmed = inner.trim();
                    let digits_only = trimmed.strip_suffix('+').unwrap_or(trimmed);
                    if (1..=4).contains(&digits_only.len())
                        && digits_only.chars().all(|d| d.is_ascii_digit())
                    {
                        return Some(trimmed.to_string());
                    }
                    break;
                }
            }
        }
    }
    None
}

/// 1:1 port of `IslandNotificationMonitor.MatchAppProfile`.
pub fn match_app_profile(
    proc_name_lower: &str,
    window_title: &str,
    hwnd: usize,
    pid: u32,
) -> Option<IslandAlertInfo> {
    if proc_name_lower.is_empty() {
        return None;
    }
    let (app_key, app_name, accent, glyph) = match proc_name_lower {
        "wechat" | "weixin" | "wechatappex" => ("wechat", "微信", "#07C160", "💬"),
        "qq" | "tim" | "qqnt" => ("qq", "QQ", "#12B7F5", "🐧"),
        "telegram" => ("telegram", "Telegram", "#2AABEE", "✈"),
        "dingtalk" => ("dingtalk", "钉钉", "#3296FA", "💼"),
        "feishu" | "lark" => ("feishu", "飞书", "#3370FF", "🪶"),
        "discord" => ("discord", "Discord", "#5865F2", "🎧"),
        "wxwork" => ("wxwork", "企业微信", "#2E7CF6", "🏢"),
        "slack" => ("teams", "Slack", "#818CF8", "💬"),
        "ms-teams" | "teams" => ("teams", "Teams", "#818CF8", "💬"),
        _ => return None,
    };

    let unread_suffix = extract_unread_count_token(window_title)
        .map(|tok| format!(" ({})", tok))
        .unwrap_or_default();

    Some(IslandAlertInfo {
        app_key: app_key.to_string(),
        app_name: app_name.to_string(),
        title: format!("{}{} · 收到新消息", app_name, unread_suffix),
        subtitle: format!("点击切换到{}", app_name),
        accent_hex: accent.to_string(),
        glyph: glyph.to_string(),
        target_hwnd: hwnd,
        target_pid: pid,
    })
}
