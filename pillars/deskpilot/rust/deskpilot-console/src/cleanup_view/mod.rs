//! Cleanup Radar (Tab 1) & Loose-File Smart Organizer / Undo Stack (Tab 2) pure-Rust Direct2D views.
//!
//! 1:1 functional parity with `src/UI/MainWindow.Cleanup.cs`, styled strictly in DeskPilot's
//! **Monochrome Obsidian** aesthetic (dark `#121212` obsidian surfaces, frosted-white `Primary`
//! buttons, graphite `Secondary` controls, muted semantic badges, zero plastic neon blocks).

pub mod loose;
pub mod radar;

pub use loose::LooseFilesView;
pub use radar::CleanupRadarView;

use crate::cleanup_store::{CleanupFinding, CleanupSeverity, LooseFilePlanItem};
use crate::layout::Rect;
use crate::renderer::{FontWeight, FramePainter, TextAlign, TextStyle, VerticalAlign};
use crate::theme::{Color, ThemePalette};
use crate::widgets::ToastKind;

/// Actions emitted by [`CleanupRadarView`] and [`LooseFilesView`] up to `ConsoleShell`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CleanupAction {
    /// Re-scan desktop items and re-run the 6 Kleaner Cleanup Radar engines.
    RescanCleanupRadar,
    /// Move unique `full_path` list safely into the Windows Recycle Bin.
    RecycleSelected(Vec<String>),
    /// Reveal a file or folder in Windows Explorer.
    RevealInExplorer(String),
    /// Add `full_path` to `ProtectedPaths`, save config, and re-analyze.
    IgnoreAndProtect(String),
    /// Re-scan loose desktop files and reload `transactions.json`.
    RescanLooseFiles,
    /// Execute loose-file moves into managed desktop archive folders.
    ExecuteLooseMoves(Vec<LooseFilePlanItem>),
    /// Undo a reversible transaction batch by `tx_id`.
    UndoTransaction(String),
    /// Display a toast notification.
    Toast { msg: String, kind: ToastKind },
}

// ============================================================================
// Shared Monochrome Obsidian Primitives
// ============================================================================

#[inline]
pub(super) const fn severity_pill_short_label(sev: CleanupSeverity) -> &'static str {
    match sev {
        CleanupSeverity::Critical => "必清",
        CleanupSeverity::Security => "安全",
        CleanupSeverity::Recommended => "建议",
        CleanupSeverity::Review => "待确认",
        CleanupSeverity::Optimize => "大体积",
    }
}

/// Semantic `(fg, bg, border)` tones for severity badges harmonized with Lume Dark / Glass / Light.
pub(super) fn severity_badge_colors(sev: CleanupSeverity, is_light: bool) -> (Color, Color, Color) {
    let fg = if is_light {
        match sev {
            CleanupSeverity::Critical => Color::from_rgb(0xDC, 0x26, 0x26),    // 珊瑚红
            CleanupSeverity::Security => Color::from_rgb(0x4F, 0x46, 0xE5),    // 靛蓝
            CleanupSeverity::Recommended => Color::from_rgb(0xD9, 0x77, 0x06), // 琥珀
            CleanupSeverity::Review => Color::from_rgb(0xB4, 0x53, 0x09),      // 暖琥珀
            CleanupSeverity::Optimize => Color::from_rgb(0x6D, 0x28, 0xD9),    // 紫灰
        }
    } else {
        match sev {
            CleanupSeverity::Critical => Color::from_rgb(0xF8, 0x71, 0x71),    // 珊瑚红
            CleanupSeverity::Security => Color::from_rgb(0x81, 0x8C, 0xF8),    // 靛蓝
            CleanupSeverity::Recommended => Color::from_rgb(0xFB, 0xBF, 0x24), // 琥珀
            CleanupSeverity::Review => Color::from_rgb(0xEA, 0xB3, 0x08),      // 暖琥珀
            CleanupSeverity::Optimize => Color::from_rgb(0xA7, 0x8B, 0xFA),    // 紫灰
        }
    };
    let bg = fg.with_alpha(if is_light { 0.11 } else { 0.15 });
    let border = fg.with_alpha(if is_light { 0.28 } else { 0.34 });
    (fg, bg, border)
}

/// Returns `(badge_label, fg, bg, border)` for a finding, giving system caches / Recycle Bin
/// a distinct sky-blue semantic badge for instant visual scanning.
pub(super) fn finding_badge_meta(
    finding: &CleanupFinding,
    is_light: bool,
) -> (&'static str, Color, Color, Color) {
    if finding.engine == "system_junk" || finding.engine == "recycle_bin" {
        let fg = if is_light {
            if finding.engine == "recycle_bin" {
                Color::from_rgb(0x03, 0x69, 0xA1)
            } else {
                Color::from_rgb(0x02, 0x84, 0xC7)
            }
        } else if finding.engine == "recycle_bin" {
            Color::from_rgb(0x60, 0xC5, 0xFA)
        } else {
            Color::from_rgb(0x38, 0xBD, 0xF8)
        };
        let bg = fg.with_alpha(if is_light { 0.11 } else { 0.15 });
        let border = fg.with_alpha(if is_light { 0.28 } else { 0.34 });
        let label = if finding.engine == "recycle_bin" {
            "回收站"
        } else {
            "系统缓存"
        };
        return (label, fg, bg, border);
    }

    let (fg, bg, border) = severity_badge_colors(finding.severity, is_light);
    let label = match finding.severity {
        CleanupSeverity::Critical => "必清",
        CleanupSeverity::Security => "安全",
        CleanupSeverity::Recommended => "建议",
        CleanupSeverity::Review => "待确认",
        CleanupSeverity::Optimize => "空间优化",
    };
    (label, fg, bg, border)
}

/// Health score semantic accent color: `>= 90` emerald, `70..=89` amber gold, `< 70` coral red.
pub(super) fn health_score_color(score: u32, is_light: bool) -> Color {
    if score >= 90 {
        if is_light {
            Color::from_rgb(0x05, 0x96, 0x69)
        } else {
            Color::from_rgb(0x34, 0xD3, 0x99)
        }
    } else if score >= 70 {
        if is_light {
            Color::from_rgb(0xD9, 0x77, 0x06)
        } else {
            Color::from_rgb(0xFB, 0xBF, 0x24)
        }
    } else if is_light {
        Color::from_rgb(0xDC, 0x26, 0x26)
    } else {
        Color::from_rgb(0xF8, 0x71, 0x71)
    }
}

/// Restrained semantic color for per-card byte size readout (soft amber / ice-blue / sky-blue,
/// replacing harsh neon green).
pub(super) fn reclaim_size_color(
    finding: &CleanupFinding,
    is_light: bool,
    palette: &ThemePalette,
) -> Color {
    if finding.severity == CleanupSeverity::Optimize {
        return if is_light {
            Color::from_rgb(0x4F, 0x46, 0xE5)
        } else {
            Color::from_rgb(0xA5, 0xB8, 0xFF)
        };
    }
    if finding.engine == "system_junk" || finding.engine == "recycle_bin" {
        return if is_light {
            Color::from_rgb(0x02, 0x84, 0xC7)
        } else {
            Color::from_rgb(0x7D, 0xD3, 0xFC)
        };
    }
    if finding.reclaim_bytes >= 50 * 1024 * 1024 {
        return if is_light {
            Color::from_rgb(0xB4, 0x53, 0x09)
        } else {
            Color::from_rgb(0xFC, 0xD3, 0x4D)
        };
    }
    if is_light {
        palette.fg_secondary
    } else {
        Color::from_rgb(0xCB, 0xD5, 0xE1)
    }
}

/// Restrained semantic `(fg, bg, border)` tones for loose-file type badges.
pub(super) fn loose_type_badge_colors(
    group: &str,
    label: &str,
    is_light: bool,
) -> (Color, Color, Color) {
    let fg = if is_light {
        match group {
            "archive" => Color::from_rgb(0x9A, 0x5B, 0x0A),
            "media" => Color::from_rgb(0x36, 0x54, 0x78),
            "doc" => Color::from_rgb(0x24, 0x66, 0x55),
            "temp" => Color::from_rgb(0x58, 0x4A, 0x7D),
            _ if label == "压缩包" => Color::from_rgb(0x9A, 0x5B, 0x0A),
            _ => Color::from_rgb(0x4B, 0x52, 0x60),
        }
    } else {
        match group {
            "archive" => Color::from_rgb(0xDF, 0xB4, 0x73),
            "media" => Color::from_rgb(0xAE, 0xBB, 0xD0),
            "doc" => Color::from_rgb(0x8F, 0xC4, 0xB4),
            "temp" => Color::from_rgb(0xB8, 0xAF, 0xCF),
            _ if label == "压缩包" => Color::from_rgb(0xDF, 0xB4, 0x73),
            _ => Color::from_rgb(0xB2, 0xBA, 0xC8),
        }
    };
    let bg = fg.with_alpha(if is_light { 0.11 } else { 0.14 });
    let border = fg.with_alpha(if is_light { 0.25 } else { 0.28 });
    (fg, bg, border)
}

/// Paints a crisp Monochrome Obsidian checkbox (`18×18` recommended).
pub(super) fn paint_checkbox(
    painter: &mut FramePainter<'_>,
    rect: Rect,
    checked: bool,
    hovered: bool,
    disabled: bool,
    palette: &ThemePalette,
) {
    if rect.is_empty() {
        return;
    }
    let is_light = palette.is_light();
    let radius = 5.0_f32.min(rect.h * 0.35);
    let alpha_scale = if disabled { 0.45 } else { 1.0 };

    let (mut bg, mut border, mut check_col) = if checked {
        if is_light {
            (
                Color::from_rgb(0x18, 0x19, 0x1D),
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
            Color::WHITE,
            if hovered && !disabled {
                Color::from_rgb(0x52, 0x56, 0x62)
            } else {
                Color::from_rgb(0xC2, 0xC6, 0xD0)
            },
            Color::TRANSPARENT,
        )
    } else {
        (
            Color::from_rgb(0x1B, 0x1D, 0x22),
            Color::WHITE.with_alpha(if hovered && !disabled { 0.44 } else { 0.22 }),
            Color::TRANSPARENT,
        )
    };

    bg = bg.with_alpha(bg.a * alpha_scale);
    border = border.with_alpha(border.a * alpha_scale);
    check_col = check_col.with_alpha(check_col.a * alpha_scale);

    painter.fill_rounded_rect(rect, radius, bg);
    if border.a > 0.0 {
        painter.stroke_rounded_rect(rect, radius, border, 1.2);
    }

    if checked && check_col.a > 0.0 {
        let cx = rect.center_x();
        let cy = rect.center_y();
        let pts = [
            (cx - 4.0, cy + 0.2),
            (cx - 1.2, cy + 3.1),
            (cx + 4.3, cy - 3.0),
        ];
        painter.draw_polyline(&pts, false, check_col, 1.8);
    }
}

/// Paints a small non-interactive shield outline in place of a checkbox for `SecureMove` findings.
pub(super) fn paint_shield_icon(painter: &mut FramePainter<'_>, rect: Rect, color: Color) {
    if rect.is_empty() || color.a <= 0.0 {
        return;
    }
    let cx = rect.center_x();
    let top = rect.y + 2.0;
    let mid = rect.y + rect.h * 0.56;
    let bot = rect.bottom() - 1.5;
    let half_w = rect.w * 0.38;
    let pts = [
        (cx, top),
        (cx + half_w, top + 2.5),
        (cx + half_w, mid),
        (cx, bot),
        (cx - half_w, mid),
        (cx - half_w, top + 2.5),
    ];
    painter.draw_polyline(&pts, true, color, 1.35);
}

/// Paints a compact rounded semantic badge with subtle translucent fill and hairline rim.
pub(super) fn paint_badge(
    painter: &mut FramePainter<'_>,
    rect: Rect,
    label: &str,
    fg: Color,
    bg: Color,
    border: Color,
) {
    if rect.is_empty() || label.is_empty() {
        return;
    }
    let radius = 5.0_f32.min(rect.h * 0.5);
    painter.fill_rounded_rect(rect, radius, bg);
    if border.a > 0.0 {
        painter.stroke_rounded_rect(rect, radius, border, 1.0);
    }
    painter.draw_text(
        label,
        rect.inset(4.0, 0.0),
        TextStyle::new(10.5)
            .with_weight(FontWeight::SemiBold)
            .with_align(TextAlign::Center)
            .with_valign(VerticalAlign::Center)
            .with_ellipsis(true),
        fg,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleanup_store::{
        CleanupFinding, CleanupSafeAction, CleanupSeverity, CleanupSummary, LooseFilePlanItem,
        TransactionRecord,
    };
    use crate::layout::Rect;

    fn make_finding(
        id: &str,
        sev: CleanupSeverity,
        action: CleanupSafeAction,
        item_id: &str,
        name: &str,
        path: &str,
        bytes: u64,
    ) -> CleanupFinding {
        CleanupFinding {
            id: id.to_string(),
            engine: "test".to_string(),
            severity: sev,
            safe_action: action,
            item_id: item_id.to_string(),
            item_name: name.to_string(),
            full_path: path.to_string(),
            reveal_path: path.to_string(),
            title: format!("Title for {name}"),
            what_is_it: "测试说明".to_string(),
            why_cleanable: "测试原因".to_string(),
            impact: "移入回收站".to_string(),
            reclaim_bytes: bytes,
        }
    }

    fn make_sample_summary() -> CleanupSummary {
        let findings = vec![
            // Critical + Recycle
            make_finding(
                "f1",
                CleanupSeverity::Critical,
                CleanupSafeAction::Recycle,
                "item1",
                "broken.lnk",
                r"C:\Users\Demo\Desktop\broken.lnk",
                1024,
            ),
            // Critical + SecureMove (edge case: must NEVER be auto-selected or checkbox-clickable)
            make_finding(
                "f2",
                CleanupSeverity::Critical,
                CleanupSafeAction::SecureMove,
                "item2",
                "api_keys.env",
                r"C:\Users\Demo\Desktop\api_keys.env",
                512,
            ),
            // Security + SecureMove (normal API key warning)
            make_finding(
                "f3",
                CleanupSeverity::Security,
                CleanupSafeAction::SecureMove,
                "item3",
                "secret.pem",
                r"C:\Users\Demo\Desktop\secret.pem",
                2048,
            ),
            // Recommended + Recycle
            make_finding(
                "f4",
                CleanupSeverity::Recommended,
                CleanupSafeAction::Recycle,
                "item4",
                "setup_old.exe",
                r"C:\Users\Demo\Desktop\setup_old.exe",
                50_000_000,
            ),
            // Recommended + Inspect (must NEVER be selected by quick-select)
            make_finding(
                "f5",
                CleanupSeverity::Recommended,
                CleanupSafeAction::Inspect,
                "item5",
                "maybe_dup.pdf",
                r"C:\Users\Demo\Desktop\maybe_dup.pdf",
                4096,
            ),
            // Review + Archive (must NEVER be selected by quick-select)
            make_finding(
                "f6",
                CleanupSeverity::Review,
                CleanupSafeAction::Archive,
                "item6",
                "old_notes.txt",
                r"C:\Users\Demo\Desktop\old_notes.txt",
                8192,
            ),
            // Optimize + Archive
            make_finding(
                "f7",
                CleanupSeverity::Optimize,
                CleanupSafeAction::Archive,
                "item7",
                "huge_video.mp4",
                r"C:\Users\Demo\Desktop\huge_video.mp4",
                200_000_000,
            ),
            // Duplicate finding referencing same file as f1 (tests dedupe + synced checkbox)
            make_finding(
                "f8",
                CleanupSeverity::Recommended,
                CleanupSafeAction::Recycle,
                "item1",
                "broken.lnk",
                r"C:\Users\Demo\Desktop\broken.lnk",
                1024,
            ),
        ];
        CleanupSummary {
            health_score: 72,
            total_desktop_items: 20,
            total_reclaim_bytes: 50_015_872,
            optimize_total_bytes: 200_000_000,
            counts: [2, 1, 3, 1, 1],
            findings,
        }
    }

    #[test]
    fn radar_zero_auto_check_redline_on_fresh_scan() {
        let mut view = CleanupRadarView::new();
        // Pre-seed a stale selection before fresh scan to verify clearing
        view.selected_paths
            .insert(r"C:\Users\Demo\Desktop\stale.tmp".to_string());
        view.apply_scan_result(make_sample_summary());

        assert!(
            view.selected_paths.is_empty(),
            "0-Auto-Check Redline violated: selected_paths must be empty after apply_scan_result"
        );
        assert_eq!(view.selected_count(), 0);
        assert_eq!(view.selected_reclaim_bytes(), 0);
        assert_eq!(view.filtered_len(), 8);
    }

    #[test]
    fn radar_quick_select_never_selects_secure_move_inspect_or_archive() {
        let bounds = Rect::new(0.0, 0.0, 1100.0, 720.0);
        let mut view = CleanupRadarView::new();
        view.apply_scan_result(make_sample_summary());

        // Click "仅选 必清"
        let (crit_pt, crit_rec_pt, _refresh_pt) = view.debug_header_btn_centers(bounds);
        let (handled, act) = view.on_pointer_down(bounds, crit_pt.0, crit_pt.1);
        assert!(handled);
        assert!(act.is_none());

        assert_eq!(view.selected_count(), 1);
        assert!(view.is_path_selected(r"C:\Users\Demo\Desktop\broken.lnk"));
        assert!(!view.is_path_selected(r"C:\Users\Demo\Desktop\api_keys.env"));
        assert!(!view.is_path_selected(r"C:\Users\Demo\Desktop\secret.pem"));
        assert!(!view.is_path_selected(r"C:\Users\Demo\Desktop\maybe_dup.pdf"));
        assert!(!view.is_path_selected(r"C:\Users\Demo\Desktop\old_notes.txt"));
        assert!(!view.is_path_selected(r"C:\Users\Demo\Desktop\huge_video.mp4"));

        // Click "选 必清 + 建议"
        let (handled2, act2) = view.on_pointer_down(bounds, crit_rec_pt.0, crit_rec_pt.1);
        assert!(handled2);
        assert!(act2.is_none());

        // Only broken.lnk (Critical+Recycle) and setup_old.exe (Recommended+Recycle)
        assert_eq!(view.selected_count(), 2);
        assert!(view.is_path_selected(r"C:\Users\Demo\Desktop\broken.lnk"));
        assert!(view.is_path_selected(r"C:\Users\Demo\Desktop\setup_old.exe"));
        assert!(!view.is_path_selected(r"C:\Users\Demo\Desktop\api_keys.env"));
        assert!(!view.is_path_selected(r"C:\Users\Demo\Desktop\secret.pem"));
        assert!(!view.is_path_selected(r"C:\Users\Demo\Desktop\maybe_dup.pdf"));
        assert!(!view.is_path_selected(r"C:\Users\Demo\Desktop\old_notes.txt"));
        assert!(!view.is_path_selected(r"C:\Users\Demo\Desktop\huge_video.mp4"));

        // Deduplicated bytes: 1024 (item1 counted ONCE despite f1 & f8) + 50_000_000
        assert_eq!(view.selected_reclaim_bytes(), 50_001_024);

        // SecureMove card (vis_idx 1 = api_keys.env, vis_idx 2 = secret.pem) MUST have no checkbox hitbox
        assert!(view.debug_card_checkbox_center(bounds, 0).is_some());
        assert!(view.debug_card_checkbox_center(bounds, 1).is_none());
        assert!(view.debug_card_checkbox_center(bounds, 2).is_none());

        // Clicking Recycle emits RecycleSelected with unique paths
        let rec_pt = view.debug_footer_recycle_center(bounds);
        let (handled3, act3) = view.on_pointer_down(bounds, rec_pt.0, rec_pt.1);
        assert!(handled3);
        match act3 {
            Some(CleanupAction::RecycleSelected(paths)) => {
                assert_eq!(paths.len(), 2);
                assert!(paths.contains(&r"C:\Users\Demo\Desktop\broken.lnk".to_string()));
                assert!(paths.contains(&r"C:\Users\Demo\Desktop\setup_old.exe".to_string()));
            }
            other => panic!("expected RecycleSelected, got {other:?}"),
        }
    }

    #[test]
    fn loose_view_toggle_dispatch_and_cleanup_tx_undo_redline() {
        let bounds = Rect::new(0.0, 0.0, 1100.0, 680.0);
        let mut view = LooseFilesView::new();

        let plan = vec![
            LooseFilePlanItem {
                item_id: "p1".to_string(),
                item_name: "photo.png".to_string(),
                source_path: r"C:\Users\Demo\Desktop\photo.png".to_string(),
                target_folder_name: "【散落图片与素材】".to_string(),
                target_path: r"C:\Users\Demo\Desktop\【散落图片与素材】\photo.png".to_string(),
                file_type_group: "media".to_string(),
                file_type_label: "图片/影音".to_string(),
                size_bytes: 204_800,
                selected: true,
            },
            LooseFilePlanItem {
                item_id: "p2".to_string(),
                item_name: "archive.zip".to_string(),
                source_path: r"C:\Users\Demo\Desktop\archive.zip".to_string(),
                target_folder_name: "【压缩包归档】".to_string(),
                target_path: r"C:\Users\Demo\Desktop\【压缩包归档】\archive.zip".to_string(),
                file_type_group: "archive".to_string(),
                file_type_label: "压缩包".to_string(),
                size_bytes: 4_096_000,
                selected: true,
            },
        ];

        let txs = vec![
            TransactionRecord {
                id: "tx_cleanup".to_string(),
                timestamp: "2026-12-30 10:00:00".to_string(),
                title: "清理雷达：安全移入回收站 (2 项)".to_string(),
                tx_type: "cleanup".to_string(),
                entries: Vec::new(),
                undone: false,
                undone_at: None,
            },
            TransactionRecord {
                id: "tx_loose".to_string(),
                timestamp: "2026-12-30 09:50:00".to_string(),
                title: "散落文件归类 (3 项)".to_string(),
                tx_type: "loose_files".to_string(),
                entries: Vec::new(),
                undone: false,
                undone_at: None,
            },
            TransactionRecord {
                id: "tx_done".to_string(),
                timestamp: "2026-12-30 09:40:00".to_string(),
                title: "散落文件归类 (1 项)".to_string(),
                tx_type: "loose_files".to_string(),
                entries: Vec::new(),
                undone: true,
                undone_at: Some("2026-12-30 09:41:00".to_string()),
            },
        ];

        view.apply_data(plan, txs);
        assert_eq!(view.selected_count(), 2);

        // Toggle first row off via pointer click
        let row0_pt = view.debug_plan_row_center(bounds, 0).expect("row 0");
        let (h0, a0) = view.on_pointer_down(bounds, row0_pt.0, row0_pt.1);
        assert!(h0);
        assert!(a0.is_none());
        assert_eq!(view.selected_count(), 1);

        // Click Primary footer button -> ExecuteLooseMoves with the 1 remaining item
        let run_pt = view.debug_footer_run_center(bounds);
        let (h_run, a_run) = view.on_pointer_down(bounds, run_pt.0, run_pt.1);
        assert!(h_run);
        match a_run {
            Some(CleanupAction::ExecuteLooseMoves(items)) => {
                assert_eq!(items.len(), 1);
                assert_eq!(items[0].item_name, "archive.zip");
            }
            other => panic!("expected ExecuteLooseMoves, got {other:?}"),
        }

        // Toggle second row off -> 0 selected
        let row1_pt = view.debug_plan_row_center(bounds, 1).expect("row 1");
        let (h1, _) = view.on_pointer_down(bounds, row1_pt.0, row1_pt.1);
        assert!(h1);
        assert_eq!(view.selected_count(), 0);

        // Click Primary footer button with 0 selected -> RescanLooseFiles
        let run_pt_zero = view.debug_footer_run_center(bounds);
        let (h_rescan, a_rescan) = view.on_pointer_down(bounds, run_pt_zero.0, run_pt_zero.1);
        assert!(h_rescan);
        assert_eq!(a_rescan, Some(CleanupAction::RescanLooseFiles));

        // Clicking Undo area on tx 0 ("cleanup") MUST do nothing (no Undo button exposed)
        let tx0_pt = view.debug_tx_undo_center(bounds, 0);
        let (h_tx0, a_tx0) = view.on_pointer_down(bounds, tx0_pt.0, tx0_pt.1);
        assert!(!h_tx0);
        assert!(a_tx0.is_none());

        // Clicking Undo button on tx 1 ("loose_files", not undone) emits UndoTransaction("tx_loose")
        let tx1_pt = view.debug_tx_undo_center(bounds, 1);
        let (h_tx1, a_tx1) = view.on_pointer_down(bounds, tx1_pt.0, tx1_pt.1);
        assert!(h_tx1);
        assert_eq!(
            a_tx1,
            Some(CleanupAction::UndoTransaction("tx_loose".to_string()))
        );

        // Clicking Undo area on tx 2 (already undone) MUST do nothing
        let tx2_pt = view.debug_tx_undo_center(bounds, 2);
        let (h_tx2, a_tx2) = view.on_pointer_down(bounds, tx2_pt.0, tx2_pt.1);
        assert!(!h_tx2);
        assert!(a_tx2.is_none());
    }
}
