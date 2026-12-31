//! Sub-tab 3 (`MoveSubView` — 软件搬家 · C盘减负).
//!
//! Pure-Rust Direct2D view styled in Monochrome Obsidian for NTFS junction software
//! migration: system drive telemetry, target NTFS drive selector pills, conditional live
//! copy/verify/swap progress card, migrated records with health badges & undo, and
//! searchable system-drive movable applications.

use crate::layout::Rect;
use crate::maintenance_store::{
    MovableAppInfo, MoveDriveInfo, SoftwareMoveProgress, SoftwareMoveRecord,
};
use crate::maintenance_view::{
    ConfirmOverlay, MaintenanceAction, SubViewOutcome, format_bytes, muted_info_colors,
    muted_warn_colors, paint_badge, paint_pill_chip,
};
use crate::renderer::{FontWeight, FramePainter, TextAlign, TextStyle, VerticalAlign};
use crate::shell::ShellCursor;
use crate::theme::{Color, ThemeMode, ThemePalette};
use crate::widgets::{ButtonState, ButtonVariant, CardLevel, LumeButton, LumeCard, ScrollView};

const SECTION_GAP: f32 = 10.0;
const CARD_PAD: f32 = 12.0;
const HERO_H: f32 = 88.0;
const PROGRESS_CARD_H: f32 = 66.0;
const SECTION_HEADER_H: f32 = 30.0;
const ROW_H: f32 = 68.0;
const ROW_GAP: f32 = 6.0;
const SECTION_TOP_GAP: f32 = 12.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MoveHit {
    TargetDrive(char),
    Rescan,
    RecordOpenTarget(usize),
    RecordUndo(usize),
    AppOpenSource(usize),
    AppMove(usize),
}

#[derive(Debug, Clone, Copy)]
enum MoveDisplayRow {
    MovedHeader { count: usize, y: f32 },
    MovedRecord { index: usize, y: f32 },
    MovableHeader { count: usize, total: usize, y: f32 },
    MovableApp { index: usize, y: f32 },
}

struct MoveLayout {
    hero: Rect,
    rescan_btn: Rect,
    drive_pills: Vec<(char, Rect)>,
    progress_card: Option<Rect>,
    list_card: Rect,
    list_vp: Rect,
}

/// Pure-Rust Direct2D sub-view for NTFS junction software migration & one-click undo.
pub struct MoveSubView {
    scroll: ScrollView,
    hovered: Option<MoveHit>,
    smooth_progress: f32,
}

impl Default for MoveSubView {
    fn default() -> Self {
        Self::new()
    }
}

impl MoveSubView {
    pub fn new() -> Self {
        Self {
            scroll: ScrollView::new(),
            hovered: None,
            smooth_progress: 0.0,
        }
    }

    pub fn on_search_changed(&mut self) {
        self.scroll.jump_to(0.0);
        self.hovered = None;
    }

    pub fn clear_for_idle(&mut self) {
        self.scroll.jump_to(0.0);
        self.hovered = None;
        self.smooth_progress = 0.0;
    }

    #[inline]
    pub fn is_dragging(&self) -> bool {
        self.scroll.dragging_thumb
    }

    pub fn has_active_animations(&self, progress: Option<&SoftwareMoveProgress>) -> bool {
        let scroll_active =
            (self.scroll.target_y - self.scroll.scroll_y).abs() >= ScrollView::STOP_EPSILON_PX;
        let prog_active = progress
            .map(|p| {
                let target = (p.percent.clamp(0, 100) as f32) / 100.0;
                (target - self.smooth_progress).abs() >= 0.002
            })
            .unwrap_or(false);
        scroll_active || prog_active
    }

    pub fn step_animations(&mut self, dt_sec: f32, progress: Option<&SoftwareMoveProgress>) -> bool {
        let mut active = self.scroll.step_animation(dt_sec);
        if let Some(p) = progress {
            let target = (p.percent.clamp(0, 100) as f32) / 100.0;
            let diff = target - self.smooth_progress;
            if diff.abs() < 0.002 {
                self.smooth_progress = target;
            } else {
                let alpha = 1.0 - (-12.0 * dt_sec.clamp(0.0, 0.1)).exp();
                self.smooth_progress = (self.smooth_progress + diff * alpha).clamp(0.0, 1.0);
                active = true;
            }
        } else {
            self.smooth_progress = 0.0;
        }
        active
    }

    fn target_drives(drives: &[MoveDriveInfo]) -> Vec<&MoveDriveInfo> {
        drives
            .iter()
            .filter(|d| d.is_ntfs && !d.is_system)
            .collect()
    }

    fn drive_pill_label(drive: &MoveDriveInfo) -> String {
        let lbl = if drive.label.trim().is_empty() {
            "本地磁盘"
        } else {
            drive.label.trim()
        };
        format!("{}: {}（可用 {}）", drive.letter, lbl, format_bytes(drive.free_bytes))
    }

    fn compute_layout(
        bounds: Rect,
        drives: &[MoveDriveInfo],
        has_progress: bool,
    ) -> MoveLayout {
        let hero = Rect::new(bounds.x, bounds.y, bounds.w, HERO_H.min(bounds.h));
        let rescan_w = 92.0;
        let rescan_h = 30.0;
        let rescan_btn = Rect::new(
            (hero.right() - 16.0 - rescan_w).max(hero.x + 12.0),
            hero.y + 12.0,
            rescan_w,
            rescan_h,
        );

        let targets = Self::target_drives(drives);
        let pill_y = hero.y + 48.0;
        let pill_h = 28.0;
        let max_pill_right = hero.right() - 16.0;
        let mut x = hero.x + 16.0;
        let mut drive_pills = Vec::with_capacity(targets.len());
        for d in targets {
            let label = Self::drive_pill_label(d);
            let est_w = (label.chars().count() as f32 * 9.5 + 24.0).clamp(132.0, 236.0);
            if x + est_w > max_pill_right && !drive_pills.is_empty() {
                break;
            }
            let w = est_w.min((max_pill_right - x).max(0.0));
            if w < 72.0 {
                break;
            }
            drive_pills.push((d.letter, Rect::new(x, pill_y, w, pill_h)));
            x += w + 8.0;
        }

        let mut cursor_y = hero.bottom() + SECTION_GAP;
        let progress_card = if has_progress {
            let h = PROGRESS_CARD_H.min((bounds.bottom() - cursor_y).max(0.0));
            let r = Rect::new(bounds.x, cursor_y, bounds.w, h);
            cursor_y = r.bottom() + SECTION_GAP;
            Some(r)
        } else {
            None
        };

        let list_card = Rect::new(
            bounds.x,
            cursor_y,
            bounds.w,
            (bounds.bottom() - cursor_y).max(0.0),
        );
        let list_vp = list_card.inset(CARD_PAD, CARD_PAD);

        MoveLayout {
            hero,
            rescan_btn,
            drive_pills,
            progress_card,
            list_card,
            list_vp,
        }
    }

    fn filtered_movable_indices(apps: &[MovableAppInfo], search_query: &str) -> Vec<usize> {
        let q = search_query.trim().to_ascii_lowercase();
        if q.is_empty() {
            return (0..apps.len()).collect();
        }
        apps.iter()
            .enumerate()
            .filter(|(_, a)| {
                a.display_name.to_ascii_lowercase().contains(&q)
                    || a.publisher.to_ascii_lowercase().contains(&q)
            })
            .map(|(i, _)| i)
            .collect()
    }

    fn build_rows(
        records: &[SoftwareMoveRecord],
        apps: &[MovableAppInfo],
        search_query: &str,
    ) -> (Vec<MoveDisplayRow>, f32) {
        let filtered = Self::filtered_movable_indices(apps, search_query);
        let mut rows = Vec::with_capacity(records.len() + filtered.len() + 2);
        let mut y = 0.0_f32;

        if !records.is_empty() {
            rows.push(MoveDisplayRow::MovedHeader {
                count: records.len(),
                y,
            });
            y += SECTION_HEADER_H + 4.0;
            for idx in 0..records.len() {
                rows.push(MoveDisplayRow::MovedRecord { index: idx, y });
                y += ROW_H + ROW_GAP;
            }
            y += SECTION_TOP_GAP;
        }

        rows.push(MoveDisplayRow::MovableHeader {
            count: filtered.len(),
            total: apps.len(),
            y,
        });
        y += SECTION_HEADER_H + 4.0;
        for idx in filtered {
            rows.push(MoveDisplayRow::MovableApp { index: idx, y });
            y += ROW_H + ROW_GAP;
        }

        (rows, (y - ROW_GAP).max(0.0))
    }

    fn record_button_rects(row: Rect) -> (Rect, Rect) {
        let btn_h = 28.0;
        let btn_y = row.center_y() - btn_h * 0.5;
        let undo_w = 104.0;
        let open_w = 66.0;
        let undo_btn = Rect::new(row.right() - 12.0 - undo_w, btn_y, undo_w, btn_h);
        let open_btn = Rect::new(undo_btn.x - 8.0 - open_w, btn_y, open_w, btn_h);
        (open_btn, undo_btn)
    }

    fn app_button_rects(row: Rect) -> (Rect, Rect) {
        let btn_h = 28.0;
        let btn_y = row.center_y() - btn_h * 0.5;
        let move_w = 96.0;
        let open_w = 58.0;
        let move_btn = Rect::new(row.right() - 12.0 - move_w, btn_y, move_w, btn_h);
        let open_btn = Rect::new(move_btn.x - 8.0 - open_w, btn_y, open_w, btn_h);
        (open_btn, move_btn)
    }

    #[allow(clippy::too_many_arguments)]
    fn hit_test(
        &self,
        bounds: Rect,
        drives: &[MoveDriveInfo],
        records: &[SoftwareMoveRecord],
        apps: &[MovableAppInfo],
        selected_target_drive: Option<char>,
        has_progress: bool,
        search_query: &str,
        px: f32,
        py: f32,
        busy: bool,
        loading: bool,
    ) -> Option<MoveHit> {
        let lo = Self::compute_layout(bounds, drives, has_progress);
        if !busy && !loading && lo.rescan_btn.contains(px, py) {
            return Some(MoveHit::Rescan);
        }
        if !busy {
            for (ch, rect) in &lo.drive_pills {
                if rect.contains(px, py) {
                    return Some(MoveHit::TargetDrive(*ch));
                }
            }
        }
        if loading || !lo.list_vp.contains(px, py) {
            return None;
        }

        let (rows, _) = Self::build_rows(records, apps, search_query);
        let row_w = (lo.list_vp.w - 14.0).max(0.0);
        for item in rows {
            match item {
                MoveDisplayRow::MovedRecord { index, y } => {
                    let sy = lo.list_vp.y + y - self.scroll.scroll_y;
                    if sy + ROW_H < lo.list_vp.y || sy > lo.list_vp.bottom() {
                        continue;
                    }
                    let row = Rect::new(lo.list_vp.x, sy, row_w, ROW_H);
                    if !row.contains(px, py) {
                        continue;
                    }
                    let (open_btn, undo_btn) = Self::record_button_rects(row);
                    if !records[index].target_dir.is_empty() && open_btn.contains(px, py) {
                        return Some(MoveHit::RecordOpenTarget(index));
                    }
                    if !busy && undo_btn.contains(px, py) {
                        return Some(MoveHit::RecordUndo(index));
                    }
                }
                MoveDisplayRow::MovableApp { index, y } => {
                    let sy = lo.list_vp.y + y - self.scroll.scroll_y;
                    if sy + ROW_H < lo.list_vp.y || sy > lo.list_vp.bottom() {
                        continue;
                    }
                    let row = Rect::new(lo.list_vp.x, sy, row_w, ROW_H);
                    if !row.contains(px, py) {
                        continue;
                    }
                    let (open_btn, move_btn) = Self::app_button_rects(row);
                    if !apps[index].source_dir.is_empty() && open_btn.contains(px, py) {
                        return Some(MoveHit::AppOpenSource(index));
                    }
                    if !busy && selected_target_drive.is_some() && move_btn.contains(px, py) {
                        return Some(MoveHit::AppMove(index));
                    }
                }
                MoveDisplayRow::MovedHeader { .. } | MoveDisplayRow::MovableHeader { .. } => {}
            }
        }
        None
    }

    #[allow(clippy::too_many_arguments)]
    pub fn cursor_at(
        &self,
        bounds: Rect,
        drives: &[MoveDriveInfo],
        records: &[SoftwareMoveRecord],
        apps: &[MovableAppInfo],
        selected_target_drive: Option<char>,
        has_progress: bool,
        search_query: &str,
        px: f32,
        py: f32,
        busy: bool,
        loading: bool,
    ) -> ShellCursor {
        if self.scroll.dragging_thumb {
            return ShellCursor::Hand;
        }
        if self
            .hit_test(
                bounds,
                drives,
                records,
                apps,
                selected_target_drive,
                has_progress,
                search_query,
                px,
                py,
                busy,
                loading,
            )
            .is_some()
        {
            ShellCursor::Hand
        } else {
            ShellCursor::Arrow
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn on_pointer_move(
        &mut self,
        bounds: Rect,
        drives: &[MoveDriveInfo],
        records: &[SoftwareMoveRecord],
        apps: &[MovableAppInfo],
        selected_target_drive: Option<char>,
        has_progress: bool,
        search_query: &str,
        px: f32,
        py: f32,
        busy: bool,
        loading: bool,
    ) -> bool {
        let lo = Self::compute_layout(bounds, drives, has_progress);
        let mut dirty = self.scroll.on_pointer_move(lo.list_vp, px, py);
        let next = self.hit_test(
            bounds,
            drives,
            records,
            apps,
            selected_target_drive,
            has_progress,
            search_query,
            px,
            py,
            busy,
            loading,
        );
        if next != self.hovered {
            self.hovered = next;
            dirty = true;
        }
        dirty
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn on_pointer_down(
        &mut self,
        bounds: Rect,
        drives: &[MoveDriveInfo],
        records: &[SoftwareMoveRecord],
        apps: &[MovableAppInfo],
        selected_target_drive: &mut Option<char>,
        has_progress: bool,
        search_query: &str,
        px: f32,
        py: f32,
        busy: bool,
        loading: bool,
    ) -> (bool, SubViewOutcome) {
        let lo = Self::compute_layout(bounds, drives, has_progress);
        let (_, content_h) = Self::build_rows(records, apps, search_query);
        self.scroll.set_bounds(lo.list_vp.h, content_h);
        if self.scroll.on_pointer_down(lo.list_vp, px, py) {
            return (true, SubViewOutcome::None);
        }

        let Some(hit) = self.hit_test(
            bounds,
            drives,
            records,
            apps,
            *selected_target_drive,
            has_progress,
            search_query,
            px,
            py,
            busy,
            loading,
        ) else {
            return (false, SubViewOutcome::None);
        };

        match hit {
            MoveHit::TargetDrive(ch) => {
                if *selected_target_drive != Some(ch) {
                    *selected_target_drive = Some(ch);
                    (true, SubViewOutcome::None)
                } else {
                    (false, SubViewOutcome::None)
                }
            }
            MoveHit::Rescan => (true, SubViewOutcome::Action(MaintenanceAction::ScanSoftwareMove)),
            MoveHit::RecordOpenTarget(idx) => {
                if let Some(rec) = records.get(idx) {
                    if !rec.target_dir.is_empty() {
                        return (
                            true,
                            SubViewOutcome::Action(MaintenanceAction::OpenFolder(
                                rec.target_dir.clone(),
                            )),
                        );
                    }
                }
                (false, SubViewOutcome::None)
            }
            MoveHit::RecordUndo(idx) => {
                if let Some(rec) = records.get(idx) {
                    return (
                        true,
                        SubViewOutcome::Confirm(ConfirmOverlay {
                            title: format!("确认将「{}」回退到原盘？", rec.app_name),
                            body: format!(
                                "将解除 NTFS 目录联接并把 {} 数据复制回原路径：\n{}\n请先关闭该软件再执行回退。",
                                format_bytes(rec.size_bytes),
                                rec.source_dir
                            ),
                            confirm_label: "确认回退原盘".to_string(),
                            is_danger: false,
                            pending_action: MaintenanceAction::ExecuteSoftwareUndo(rec.clone()),
                        }),
                    );
                }
                (false, SubViewOutcome::None)
            }
            MoveHit::AppOpenSource(idx) => {
                if let Some(app) = apps.get(idx) {
                    if !app.source_dir.is_empty() {
                        return (
                            true,
                            SubViewOutcome::Action(MaintenanceAction::OpenFolder(
                                app.source_dir.clone(),
                            )),
                        );
                    }
                }
                (false, SubViewOutcome::None)
            }
            MoveHit::AppMove(idx) => {
                if let (Some(app), Some(target_drive)) = (apps.get(idx), *selected_target_drive) {
                    let admin_note = if app.requires_admin {
                        "\n该目录位于系统受保护路径，执行时可能需要管理员权限。"
                    } else {
                        ""
                    };
                    return (
                        true,
                        SubViewOutcome::Confirm(ConfirmOverlay {
                            title: format!("确认将「{}」搬家到 {}: 盘？", app.display_name, target_drive),
                            body: format!(
                                "将复制 {} 文件到 {}: 盘并在原路径创建 NTFS 目录联接（原快捷方式与更新均保持兼容）。\n请先关闭该软件进程。{}",
                                format_bytes(app.size_bytes),
                                target_drive,
                                admin_note
                            ),
                            confirm_label: format!("搬家到 {}:", target_drive),
                            is_danger: false,
                            pending_action: MaintenanceAction::ExecuteSoftwareMove {
                                app: app.clone(),
                                target_drive,
                            },
                        }),
                    );
                }
                (false, SubViewOutcome::None)
            }
        }
    }

    pub fn on_pointer_up(&mut self) -> bool {
        let was = self.scroll.dragging_thumb;
        self.scroll.on_pointer_up();
        was
    }

    pub fn on_mouse_leave(&mut self) -> bool {
        let mut dirty = self.hovered.take().is_some();
        if self.scroll.scrollbar_hovered {
            self.scroll.scrollbar_hovered = false;
            dirty = true;
        }
        dirty
    }

    #[allow(clippy::too_many_arguments)]
    pub fn on_wheel(
        &mut self,
        bounds: Rect,
        drives: &[MoveDriveInfo],
        records: &[SoftwareMoveRecord],
        apps: &[MovableAppInfo],
        has_progress: bool,
        search_query: &str,
        delta_lines: f32,
        px: f32,
        py: f32,
    ) -> bool {
        let lo = Self::compute_layout(bounds, drives, has_progress);
        if !lo.list_card.contains(px, py) {
            return false;
        }
        let (_, content_h) = Self::build_rows(records, apps, search_query);
        self.scroll.set_bounds(lo.list_vp.h, content_h);
        if !self.scroll.is_scrollable() {
            return false;
        }
        self.scroll.on_wheel(delta_lines);
        true
    }

    #[allow(clippy::too_many_arguments)]
    pub fn paint(
        &mut self,
        painter: &mut FramePainter<'_>,
        bounds: Rect,
        mode: ThemeMode,
        palette: &ThemePalette,
        drives: &[MoveDriveInfo],
        records: &[SoftwareMoveRecord],
        apps: &[MovableAppInfo],
        selected_target_drive: Option<char>,
        progress: Option<&SoftwareMoveProgress>,
        search_query: &str,
        busy: bool,
        loading: bool,
    ) {
        if bounds.is_empty() {
            return;
        }
        let lo = Self::compute_layout(bounds, drives, progress.is_some());
        let is_light = palette.is_light();

        // 1. Hero card: system drive stats + target NTFS drive pills + rescan button.
        LumeCard::paint(painter, lo.hero, mode, palette, CardLevel::Outer, false);
        let sys_drive = drives.iter().find(|d| d.is_system);
        let sys_summary = if let Some(sd) = sys_drive {
            format!(
                "系统盘 {}: · 可用 {} / 共 {}",
                sd.letter,
                format_bytes(sd.free_bytes),
                format_bytes(sd.total_bytes)
            )
        } else {
            "系统盘 C: · 点击右侧「重新扫描」检测磁盘与可搬家软件".to_string()
        };
        let title_w = (lo.rescan_btn.x - lo.hero.x - 24.0).max(0.0);
        painter.draw_text(
            &sys_summary,
            Rect::new(lo.hero.x + 16.0, lo.hero.y + 14.0, title_w, 24.0),
            TextStyle::new(13.5)
                .with_weight(FontWeight::SemiBold)
                .with_valign(VerticalAlign::Center)
                .with_ellipsis(true),
            palette.fg_primary,
        );

        LumeButton::paint_with_font(
            painter,
            lo.rescan_btn,
            if loading { "扫描中..." } else { "重新扫描" },
            ButtonVariant::Secondary,
            false,
            ButtonState {
                hovered: self.hovered == Some(MoveHit::Rescan),
                pressed: false,
                disabled: busy || loading,
            },
            palette,
            11.5,
        );

        if lo.drive_pills.is_empty() {
            painter.draw_text(
                "未检测到可用的非系统 NTFS 目标盘（NTFS 目录联接要求目标盘为 NTFS 文件系统）",
                Rect::new(lo.hero.x + 16.0, lo.hero.y + 48.0, (lo.hero.w - 32.0).max(0.0), 26.0),
                TextStyle::new(11.5)
                    .with_valign(VerticalAlign::Center)
                    .with_ellipsis(true),
                muted_warn_colors(is_light).0,
            );
        } else {
            for (ch, rect) in &lo.drive_pills {
                if let Some(drive) = drives.iter().find(|d| d.letter == *ch) {
                    let label = Self::drive_pill_label(drive);
                    paint_pill_chip(
                        painter,
                        *rect,
                        &label,
                        selected_target_drive == Some(*ch),
                        self.hovered == Some(MoveHit::TargetDrive(*ch)),
                        busy,
                        palette,
                    );
                }
            }
        }

        // 2. Conditional Live Progress Bar card.
        if let (Some(prog_rect), Some(prog)) = (lo.progress_card, progress) {
            LumeCard::paint(painter, prog_rect, mode, palette, CardLevel::Outer, false);
            let pct = prog.percent.clamp(0, 100);
            let left_txt = format!("{} · {}%", prog.stage, pct);
            let right_txt = format!(
                "{} / {} 文件 · {} / {}",
                prog.copied_files,
                prog.total_files,
                format_bytes(prog.copied_bytes),
                format_bytes(prog.total_bytes)
            );
            let inner_w = (prog_rect.w - 32.0).max(0.0);
            painter.draw_text(
                &left_txt,
                Rect::new(prog_rect.x + 16.0, prog_rect.y + 11.0, inner_w * 0.5, 20.0),
                TextStyle::new(12.5)
                    .with_weight(FontWeight::SemiBold)
                    .with_valign(VerticalAlign::Center)
                    .with_ellipsis(true),
                palette.fg_primary,
            );
            painter.draw_text(
                &right_txt,
                Rect::new(prog_rect.x + 16.0 + inner_w * 0.5, prog_rect.y + 11.0, inner_w * 0.5, 20.0),
                TextStyle::new(11.5)
                    .with_align(TextAlign::Trailing)
                    .with_valign(VerticalAlign::Center)
                    .with_ellipsis(true),
                palette.fg_secondary,
            );

            let track = Rect::new(prog_rect.x + 16.0, prog_rect.y + 40.0, inner_w, 8.0);
            let track_bg = if is_light {
                Color::from_rgba(24, 25, 29, 24)
            } else {
                Color::WHITE.with_alpha(0.11)
            };
            let fill_col = if is_light {
                Color::from_rgb(0x1E, 0x20, 0x26)
            } else {
                Color::from_rgb(0xEB, 0xEC, 0xF0)
            };
            painter.fill_rounded_rect(track, 4.0, track_bg);
            let frac = self.smooth_progress.max((pct as f32) / 100.0).clamp(0.0, 1.0);
            if frac > 0.001 && track.w > 0.0 {
                let fill_w = (track.w * frac).max(8.0_f32.min(track.w));
                painter.fill_rounded_rect(Rect::new(track.x, track.y, fill_w, track.h), 4.0, fill_col);
            }
        }

        // 3. Scrollable body with 2 sections (已搬家软件 + 系统盘可搬家大软件).
        LumeCard::paint(painter, lo.list_card, mode, palette, CardLevel::Outer, false);
        if loading {
            painter.draw_text(
                "正在扫描系统盘大型软件与 NTFS 搬家记录...",
                lo.list_vp,
                TextStyle::new(13.0)
                    .with_align(TextAlign::Center)
                    .with_valign(VerticalAlign::Center),
                palette.fg_secondary,
            );
            return;
        }

        let (rows, content_h) = Self::build_rows(records, apps, search_query);
        self.scroll.set_bounds(lo.list_vp.h, content_h);
        if records.is_empty() && apps.is_empty() {
            painter.draw_text(
                "暂未发现可搬家大型软件（点击右上角「重新扫描」开始分析）",
                lo.list_vp,
                TextStyle::new(12.5)
                    .with_align(TextAlign::Center)
                    .with_valign(VerticalAlign::Center),
                palette.fg_secondary,
            );
            return;
        }

        let row_w = (lo.list_vp.w - 14.0).max(0.0);
        let (info_fg, info_bg, info_bd) = muted_info_colors(is_light);
        let (warn_fg, warn_bg, warn_bd) = muted_warn_colors(is_light);
        let move_cta_label = selected_target_drive
            .map(|ch| format!("搬家到 {}:", ch))
            .unwrap_or_else(|| "无可用目标盘".to_string());

        painter.push_clip(lo.list_vp);
        for item in rows {
            match item {
                MoveDisplayRow::MovedHeader { count, y } => {
                    let sy = lo.list_vp.y + y - self.scroll.scroll_y;
                    if sy + SECTION_HEADER_H < lo.list_vp.y || sy > lo.list_vp.bottom() {
                        continue;
                    }
                    painter.draw_text(
                        &format!("已搬家软件 ({})", count),
                        Rect::new(lo.list_vp.x + 2.0, sy, row_w, SECTION_HEADER_H),
                        TextStyle::new(12.5)
                            .with_weight(FontWeight::SemiBold)
                            .with_valign(VerticalAlign::Center),
                        palette.fg_primary,
                    );
                }
                MoveDisplayRow::MovedRecord { index, y } => {
                    let sy = lo.list_vp.y + y - self.scroll.scroll_y;
                    if sy + ROW_H < lo.list_vp.y || sy > lo.list_vp.bottom() {
                        continue;
                    }
                    let rec = &records[index];
                    let row = Rect::new(lo.list_vp.x, sy, row_w, ROW_H);
                    let row_hov = matches!(
                        self.hovered,
                        Some(MoveHit::RecordOpenTarget(i) | MoveHit::RecordUndo(i)) if i == index
                    );
                    LumeCard::paint(painter, row, mode, palette, CardLevel::Inner, row_hov);

                    let (open_btn, undo_btn) = Self::record_button_rects(row);
                    let size_w = 82.0;
                    let size_x = (open_btn.x - 10.0 - size_w).max(row.x + 14.0);
                    let text_w = (size_x - (row.x + 14.0) - 8.0).max(0.0);

                    let badge_w = 76.0;
                    let name_w = (text_w - badge_w - 8.0).max(40.0);
                    painter.draw_text(
                        &rec.app_name,
                        Rect::new(row.x + 14.0, row.y + 10.0, name_w, 22.0),
                        TextStyle::new(13.0)
                            .with_weight(FontWeight::SemiBold)
                            .with_valign(VerticalAlign::Center)
                            .with_ellipsis(true),
                        palette.fg_primary,
                    );

                    let (bfg, bbg, bbd, blbl) = if rec.junction_healthy {
                        (info_fg, info_bg, info_bd, "联接正常")
                    } else {
                        (warn_fg, warn_bg, warn_bd, "联接已变更")
                    };
                    paint_badge(
                        painter,
                        Rect::new(row.x + 14.0 + name_w + 6.0, row.y + 11.0, badge_w, 20.0),
                        blbl,
                        bfg,
                        bbg,
                        bbd,
                    );

                    let path_line = format!("{}  →  {}", rec.source_dir, rec.target_dir);
                    painter.draw_text(
                        &path_line,
                        Rect::new(row.x + 14.0, row.y + 38.0, text_w, 20.0),
                        TextStyle::new(11.5)
                            .with_valign(VerticalAlign::Center)
                            .with_ellipsis(true),
                        palette.fg_secondary,
                    );

                    painter.draw_text(
                        &format_bytes(rec.size_bytes),
                        Rect::new(size_x, row.y, size_w, row.h),
                        TextStyle::new(12.5)
                            .with_weight(FontWeight::SemiBold)
                            .with_align(TextAlign::Trailing)
                            .with_valign(VerticalAlign::Center),
                        palette.fg_primary,
                    );

                    LumeButton::paint_with_font(
                        painter,
                        open_btn,
                        "现位置",
                        ButtonVariant::Secondary,
                        false,
                        ButtonState {
                            hovered: self.hovered == Some(MoveHit::RecordOpenTarget(index)),
                            pressed: false,
                            disabled: rec.target_dir.is_empty(),
                        },
                        palette,
                        11.5,
                    );
                    LumeButton::paint_with_font(
                        painter,
                        undo_btn,
                        "一键回退原盘",
                        ButtonVariant::Secondary,
                        false,
                        ButtonState {
                            hovered: self.hovered == Some(MoveHit::RecordUndo(index)),
                            pressed: false,
                            disabled: busy,
                        },
                        palette,
                        11.5,
                    );
                }
                MoveDisplayRow::MovableHeader { count, total, y } => {
                    let sy = lo.list_vp.y + y - self.scroll.scroll_y;
                    if sy + SECTION_HEADER_H < lo.list_vp.y || sy > lo.list_vp.bottom() {
                        continue;
                    }
                    let hdr_txt = if count == total {
                        format!("系统盘可搬家大软件 ({})", count)
                    } else {
                        format!("系统盘可搬家大软件 ({} / {})", count, total)
                    };
                    painter.draw_text(
                        &hdr_txt,
                        Rect::new(lo.list_vp.x + 2.0, sy, row_w, SECTION_HEADER_H),
                        TextStyle::new(12.5)
                            .with_weight(FontWeight::SemiBold)
                            .with_valign(VerticalAlign::Center),
                        palette.fg_primary,
                    );
                }
                MoveDisplayRow::MovableApp { index, y } => {
                    let sy = lo.list_vp.y + y - self.scroll.scroll_y;
                    if sy + ROW_H < lo.list_vp.y || sy > lo.list_vp.bottom() {
                        continue;
                    }
                    let app = &apps[index];
                    let row = Rect::new(lo.list_vp.x, sy, row_w, ROW_H);
                    let row_hov = matches!(
                        self.hovered,
                        Some(MoveHit::AppOpenSource(i) | MoveHit::AppMove(i)) if i == index
                    );
                    LumeCard::paint(painter, row, mode, palette, CardLevel::Inner, row_hov);

                    let (open_btn, move_btn) = Self::app_button_rects(row);
                    let size_w = 82.0;
                    let size_x = (open_btn.x - 10.0 - size_w).max(row.x + 14.0);
                    let text_w = (size_x - (row.x + 14.0) - 8.0).max(0.0);

                    let admin_w = if app.requires_admin { 54.0 } else { 0.0 };
                    let name_w = (text_w - if admin_w > 0.0 { admin_w + 8.0 } else { 0.0 }).max(40.0);
                    let title_line = if app.publisher.trim().is_empty() {
                        app.display_name.clone()
                    } else {
                        format!("{}  ·  {}", app.display_name, app.publisher)
                    };
                    painter.draw_text(
                        &title_line,
                        Rect::new(row.x + 14.0, row.y + 10.0, name_w, 22.0),
                        TextStyle::new(13.0)
                            .with_weight(FontWeight::SemiBold)
                            .with_valign(VerticalAlign::Center)
                            .with_ellipsis(true),
                        palette.fg_primary,
                    );

                    if app.requires_admin {
                        paint_badge(
                            painter,
                            Rect::new(row.x + 14.0 + name_w + 6.0, row.y + 11.0, admin_w, 20.0),
                            "需授权",
                            warn_fg,
                            warn_bg,
                            warn_bd,
                        );
                    }

                    painter.draw_text(
                        &app.source_dir,
                        Rect::new(row.x + 14.0, row.y + 38.0, text_w, 20.0),
                        TextStyle::new(11.5)
                            .with_valign(VerticalAlign::Center)
                            .with_ellipsis(true),
                        palette.fg_secondary,
                    );

                    painter.draw_text(
                        &format_bytes(app.size_bytes),
                        Rect::new(size_x, row.y, size_w, row.h),
                        TextStyle::new(12.5)
                            .with_weight(FontWeight::SemiBold)
                            .with_align(TextAlign::Trailing)
                            .with_valign(VerticalAlign::Center),
                        palette.fg_primary,
                    );

                    LumeButton::paint_with_font(
                        painter,
                        open_btn,
                        "定位",
                        ButtonVariant::Secondary,
                        false,
                        ButtonState {
                            hovered: self.hovered == Some(MoveHit::AppOpenSource(index)),
                            pressed: false,
                            disabled: app.source_dir.is_empty(),
                        },
                        palette,
                        11.5,
                    );
                    LumeButton::paint_with_font(
                        painter,
                        move_btn,
                        &move_cta_label,
                        ButtonVariant::Primary,
                        false,
                        ButtonState {
                            hovered: self.hovered == Some(MoveHit::AppMove(index)),
                            pressed: false,
                            disabled: busy || selected_target_drive.is_none(),
                        },
                        palette,
                        11.5,
                    );
                }
            }
        }
        painter.pop_clip();
        self.scroll.paint_scrollbar(painter, lo.list_vp, palette);
    }
}
