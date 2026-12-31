//! Sub-tab 0: Software Uninstaller & Deep Leftover Review (`AppsSubView`).
//!
//! Styled strictly in DeskPilot's Monochrome Obsidian aesthetic with O(visible) scrolling,
//! collapsible leftover review panel, and confirmation-gated destructive actions.

use crate::layout::Rect;
use crate::maintenance_store::{InstalledAppInfo, LeftoverItem, LeftoverKind};
use crate::maintenance_view::{
    ConfirmOverlay, MaintenanceAction, SubViewOutcome, format_bytes, muted_danger_colors,
    muted_info_colors, muted_warn_colors, paint_badge, paint_checkbox, paint_pill_chip,
};
use crate::renderer::{FontWeight, FramePainter, TextAlign, TextStyle, VerticalAlign};
use crate::shell::ShellCursor;
use crate::theme::{ThemeMode, ThemePalette};
use crate::widgets::{ButtonState, ButtonVariant, CardLevel, LumeButton, LumeCard, ScrollView};

const LARGE_APP_THRESHOLD_BYTES: u64 = 100 * 1024 * 1024;
const TOOLBAR_H: f32 = 38.0;
const SECTION_GAP: f32 = 10.0;
const APP_ROW_H: f32 = 60.0;
const APP_ROW_GAP: f32 = 6.0;
const APP_ROW_STRIDE: f32 = APP_ROW_H + APP_ROW_GAP;
const LEFTOVER_ROW_H: f32 = 34.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppFilter {
    All,
    Large100Mb,
    Ghosts,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppSort {
    Name,
    Size,
    Date,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HitTarget {
    Filter(AppFilter),
    ClearAllGhosts,
    ToggleUwp,
    Sort(AppSort),
    Rescan,
    LeftoverClose,
    LeftoverSwitchForce,
    LeftoverToggleAll,
    LeftoverCheck(usize),
    LeftoverReveal(usize),
    LeftoverCleanCta,
    AppOpenDir(usize),
    AppScanLeftovers(usize),
    AppRemoveGhost(usize),
    AppForceUninstall(usize),
    AppUninstall(usize),
}

struct ToolbarLayout {
    filter_all: Rect,
    filter_large: Rect,
    filter_ghosts: Rect,
    clear_ghosts: Rect,
    uwp_toggle: Rect,
    sort_name: Rect,
    sort_size: Rect,
    sort_date: Rect,
    rescan: Rect,
}

struct LeftoverLayout {
    panel: Rect,
    close_btn: Rect,
    warn_banner: Rect,
    switch_force_btn: Rect,
    list_vp: Rect,
    toggle_all_btn: Rect,
    cta_btn: Rect,
}

/// Interactive state for Sub-tab 0 (`软件卸载 & 残留`).
pub struct AppsSubView {
    apps: Vec<InstalledAppInfo>,
    filtered_indices: Vec<usize>,
    ghost_count: usize,
    loading: bool,
    filter: AppFilter,
    sort: AppSort,
    sort_desc: bool,
    include_uwp: bool,
    apps_scroll: ScrollView,

    // Collapsible leftover review panel state.
    leftover_app: Option<InstalledAppInfo>,
    leftover_items: Vec<LeftoverItem>,
    leftover_force_mode: bool,
    leftover_still_present: bool,
    leftover_loading: bool,
    leftover_scroll: ScrollView,

    hovered: Option<HitTarget>,
    hovered_app_row: Option<usize>,
}

impl Default for AppsSubView {
    fn default() -> Self {
        Self::new()
    }
}

impl AppsSubView {
    pub fn new() -> Self {
        Self {
            apps: Vec::new(),
            filtered_indices: Vec::new(),
            ghost_count: 0,
            loading: false,
            filter: AppFilter::All,
            sort: AppSort::Size,
            sort_desc: true,
            include_uwp: false,
            apps_scroll: ScrollView::new(),
            leftover_app: None,
            leftover_items: Vec::new(),
            leftover_force_mode: false,
            leftover_still_present: false,
            leftover_loading: false,
            leftover_scroll: ScrollView::new(),
            hovered: None,
            hovered_app_row: None,
        }
    }

    #[inline]
    pub fn include_uwp(&self) -> bool {
        self.include_uwp
    }

    #[inline]
    pub fn is_leftover_open(&self) -> bool {
        self.leftover_app.is_some()
    }

    pub fn set_loading(&mut self, loading: bool) {
        self.loading = loading;
    }

    pub fn apply_apps_scan(&mut self, apps: Vec<InstalledAppInfo>, search_query: &str) {
        self.ghost_count = apps.iter().filter(|a| a.is_ghost).count();
        self.apps = apps;
        self.loading = false;
        self.rebuild_filtered(search_query);
        self.apps_scroll.jump_to(0.0);
    }

    pub fn on_search_changed(&mut self, search_query: &str) {
        self.rebuild_filtered(search_query);
        self.apps_scroll.jump_to(0.0);
    }

    pub fn set_leftovers_loading(&mut self, app: InstalledAppInfo, force_mode: bool) {
        self.leftover_app = Some(app);
        self.leftover_items.clear();
        self.leftover_force_mode = force_mode;
        self.leftover_still_present = false;
        self.leftover_loading = true;
        self.leftover_scroll.jump_to(0.0);
    }

    pub fn apply_leftovers_scan(
        &mut self,
        app: InstalledAppInfo,
        items: Vec<LeftoverItem>,
        force_mode: bool,
        still_present: bool,
    ) {
        self.leftover_app = Some(app);
        self.leftover_items = items;
        self.leftover_force_mode = force_mode;
        self.leftover_still_present = still_present;
        self.leftover_loading = false;
        self.leftover_scroll.jump_to(0.0);
    }

    pub fn close_leftover_panel(&mut self) -> bool {
        if self.leftover_app.is_none() {
            return false;
        }
        self.leftover_app = None;
        self.leftover_items.clear();
        self.leftover_loading = false;
        self.leftover_still_present = false;
        self.leftover_scroll.jump_to(0.0);
        true
    }

    pub fn clear_for_idle(&mut self) {
        self.apps.clear();
        self.filtered_indices.clear();
        self.ghost_count = 0;
        self.loading = false;
        self.close_leftover_panel();
        self.apps_scroll.jump_to(0.0);
    }

    pub fn has_active_animations(&self) -> bool {
        (self.apps_scroll.target_y - self.apps_scroll.scroll_y).abs() >= ScrollView::STOP_EPSILON_PX
            || (self.leftover_scroll.target_y - self.leftover_scroll.scroll_y).abs()
                >= ScrollView::STOP_EPSILON_PX
    }

    pub fn step_animations(&mut self, dt_sec: f32) -> bool {
        let a = self.apps_scroll.step_animation(dt_sec);
        let b = self.leftover_scroll.step_animation(dt_sec);
        a || b
    }

    pub fn is_dragging(&self) -> bool {
        self.apps_scroll.dragging_thumb || self.leftover_scroll.dragging_thumb
    }

    fn rebuild_filtered(&mut self, search_query: &str) {
        let q = search_query.trim().to_lowercase();
        self.filtered_indices.clear();
        for (idx, app) in self.apps.iter().enumerate() {
            let pass_filter = match self.filter {
                AppFilter::All => true,
                AppFilter::Large100Mb => app.estimated_size_bytes >= LARGE_APP_THRESHOLD_BYTES,
                AppFilter::Ghosts => app.is_ghost,
            };
            if !pass_filter {
                continue;
            }
            if !q.is_empty() {
                let hit = app.display_name.to_lowercase().contains(&q)
                    || app.publisher.to_lowercase().contains(&q)
                    || app.install_location.to_lowercase().contains(&q);
                if !hit {
                    continue;
                }
            }
            self.filtered_indices.push(idx);
        }

        let sort = self.sort;
        let desc = self.sort_desc;
        let apps = &self.apps;
        self.filtered_indices.sort_by(|&a, &b| {
            let ord = match sort {
                AppSort::Name => apps[a]
                    .display_name
                    .to_lowercase()
                    .cmp(&apps[b].display_name.to_lowercase()),
                AppSort::Size => apps[a]
                    .estimated_size_bytes
                    .cmp(&apps[b].estimated_size_bytes),
                AppSort::Date => apps[a].install_date.cmp(&apps[b].install_date),
            };
            let ord = if desc { ord.reverse() } else { ord };
            ord.then_with(|| apps[a].display_name.cmp(&apps[b].display_name))
        });
    }

    // ------------------------------------------------------------------------
    // Layout Geometry
    // ------------------------------------------------------------------------

    fn split_sections(&self, bounds: Rect) -> (Rect, Option<LeftoverLayout>, Rect) {
        let toolbar = Rect::new(bounds.x, bounds.y, bounds.w, TOOLBAR_H);
        let mut cursor_y = toolbar.bottom() + SECTION_GAP;

        let leftover = if self.leftover_app.is_some() {
            let max_panel_h = ((bounds.bottom() - cursor_y) * 0.48).max(160.0);
            let desired_h: f32 = if self.leftover_still_present && !self.leftover_loading {
                258.0
            } else {
                224.0
            };
            let panel_h = desired_h.min(max_panel_h).max(140.0);
            let panel = Rect::new(bounds.x, cursor_y, bounds.w, panel_h);
            cursor_y = panel.bottom() + SECTION_GAP;

            let close_btn = Rect::new(panel.right() - 36.0, panel.y + 8.0, 26.0, 26.0);
            let mut list_top = panel.y + 42.0;
            let (warn_banner, switch_force_btn) =
                if self.leftover_still_present && !self.leftover_loading {
                    let banner = Rect::new(panel.x + 12.0, list_top, (panel.w - 24.0).max(0.0), 30.0);
                    let cta = Rect::new(banner.right() - 104.0, banner.y + 3.0, 98.0, 24.0);
                    list_top = banner.bottom() + 6.0;
                    (banner, cta)
                } else {
                    (Rect::ZERO, Rect::ZERO)
                };

            let footer_h = 40.0;
            let list_h = (panel.bottom() - footer_h - list_top).max(24.0);
            let list_vp = Rect::new(panel.x + 12.0, list_top, (panel.w - 24.0).max(0.0), list_h);
            let footer_y = panel.bottom() - footer_h + 6.0;
            let toggle_all_btn = Rect::new(panel.x + 12.0, footer_y, 78.0, 28.0);
            let cta_w = 216.0_f32.min((panel.w - 110.0).max(120.0));
            let cta_btn = Rect::new(panel.right() - 12.0 - cta_w, footer_y, cta_w, 28.0);

            Some(LeftoverLayout {
                panel,
                close_btn,
                warn_banner,
                switch_force_btn,
                list_vp,
                toggle_all_btn,
                cta_btn,
            })
        } else {
            None
        };

        let list_vp = Rect::new(
            bounds.x,
            cursor_y,
            bounds.w,
            (bounds.bottom() - cursor_y).max(0.0),
        );
        (toolbar, leftover, list_vp)
    }

    fn toolbar_layout(&self, bar: Rect) -> ToolbarLayout {
        let h = 28.0;
        let y = bar.y + (bar.h - h) * 0.5;
        let mut x = bar.x;

        let filter_all = Rect::new(x, y, 74.0, h);
        x += 80.0;
        let filter_large = Rect::new(x, y, 68.0, h);
        x += 74.0;
        let filter_ghosts = Rect::new(x, y, 96.0, h);
        x += 102.0;

        let clear_ghosts = if self.ghost_count > 0 {
            Rect::new(x, y, 108.0, h)
        } else {
            Rect::ZERO
        };

        let mut rx = bar.right();
        let rescan = Rect::new(rx - 56.0, y, 56.0, h);
        rx -= 64.0;
        let sort_date = Rect::new(rx - 44.0, y, 44.0, h);
        rx -= 48.0;
        let sort_size = Rect::new(rx - 44.0, y, 44.0, h);
        rx -= 48.0;
        let sort_name = Rect::new(rx - 44.0, y, 44.0, h);
        rx -= 54.0;
        let uwp_toggle = Rect::new((rx - 82.0).max(x + 4.0), y, 82.0, h);

        ToolbarLayout {
            filter_all,
            filter_large,
            filter_ghosts,
            clear_ghosts,
            uwp_toggle,
            sort_name,
            sort_size,
            sort_date,
            rescan,
        }
    }

    fn app_row_buttons(row: Rect, app: &InstalledAppInfo) -> (Rect, Rect, Rect, Rect) {
        let bh = 26.0;
        let by = row.center_y() - bh * 0.5;
        let mut rx = row.right() - 12.0;

        if app.is_ghost {
            let remove_ghost = Rect::new(rx - 76.0, by, 76.0, bh);
            rx -= 82.0;
            let scan_left = Rect::new(rx - 58.0, by, 58.0, bh);
            rx -= 64.0;
            let open_dir = if app.has_install_dir {
                Rect::new(rx - 46.0, by, 46.0, bh)
            } else {
                Rect::ZERO
            };
            (open_dir, scan_left, Rect::ZERO, remove_ghost)
        } else {
            let uninstall = Rect::new(rx - 94.0, by, 94.0, bh);
            rx -= 100.0;
            let force = Rect::new(rx - 68.0, by, 68.0, bh);
            rx -= 74.0;
            let scan_left = Rect::new(rx - 58.0, by, 58.0, bh);
            rx -= 64.0;
            let open_dir = if app.has_install_dir {
                Rect::new(rx - 46.0, by, 46.0, bh)
            } else {
                Rect::ZERO
            };
            (open_dir, scan_left, force, uninstall)
        }
    }

    fn sync_scroll_bounds(&mut self, leftover: &Option<LeftoverLayout>, list_vp: Rect) {
        let apps_h = (self.filtered_indices.len() as f32) * APP_ROW_STRIDE;
        self.apps_scroll.set_bounds(list_vp.h, apps_h);
        if let Some(lo) = leftover {
            let lo_h = (self.leftover_items.len() as f32) * LEFTOVER_ROW_H;
            self.leftover_scroll.set_bounds(lo.list_vp.h, lo_h);
        }
    }

    fn visible_range(scroll_y: f32, viewport_h: f32, stride: f32, total: usize) -> (usize, usize) {
        if total == 0 || viewport_h <= 0.0 || stride <= 0.0 {
            return (0, 0);
        }
        let first = (scroll_y / stride).floor().max(0.0) as usize;
        let last = (((scroll_y + viewport_h) / stride).ceil().max(0.0) as usize + 1).min(total);
        (first.min(total), last)
    }

    fn leftover_can_reveal(item: &LeftoverItem) -> bool {
        matches!(item.kind, LeftoverKind::Dir | LeftoverKind::Shortcut) && !item.path.is_empty()
    }

    fn hit_test(&self, bounds: Rect, px: f32, py: f32) -> (Option<HitTarget>, Option<usize>) {
        let (toolbar_r, leftover, list_vp) = self.split_sections(bounds);
        let tb = self.toolbar_layout(toolbar_r);

        if tb.filter_all.contains(px, py) {
            return (Some(HitTarget::Filter(AppFilter::All)), None);
        }
        if tb.filter_large.contains(px, py) {
            return (Some(HitTarget::Filter(AppFilter::Large100Mb)), None);
        }
        if tb.filter_ghosts.contains(px, py) {
            return (Some(HitTarget::Filter(AppFilter::Ghosts)), None);
        }
        if tb.clear_ghosts.contains(px, py) {
            return (Some(HitTarget::ClearAllGhosts), None);
        }
        if tb.uwp_toggle.contains(px, py) {
            return (Some(HitTarget::ToggleUwp), None);
        }
        if tb.sort_name.contains(px, py) {
            return (Some(HitTarget::Sort(AppSort::Name)), None);
        }
        if tb.sort_size.contains(px, py) {
            return (Some(HitTarget::Sort(AppSort::Size)), None);
        }
        if tb.sort_date.contains(px, py) {
            return (Some(HitTarget::Sort(AppSort::Date)), None);
        }
        if tb.rescan.contains(px, py) {
            return (Some(HitTarget::Rescan), None);
        }

        if let Some(ref lo) = leftover {
            if lo.close_btn.contains(px, py) {
                return (Some(HitTarget::LeftoverClose), None);
            }
            if lo.switch_force_btn.contains(px, py) {
                return (Some(HitTarget::LeftoverSwitchForce), None);
            }
            if lo.toggle_all_btn.contains(px, py) {
                return (Some(HitTarget::LeftoverToggleAll), None);
            }
            if lo.cta_btn.contains(px, py) {
                return (Some(HitTarget::LeftoverCleanCta), None);
            }
            if lo.list_vp.contains(px, py) && !self.leftover_loading {
                let row_w = lo.list_vp.w - 12.0;
                let (first, last) = Self::visible_range(
                    self.leftover_scroll.scroll_y,
                    lo.list_vp.h,
                    LEFTOVER_ROW_H,
                    self.leftover_items.len(),
                );
                for idx in first..last {
                    let ry = lo.list_vp.y + (idx as f32) * LEFTOVER_ROW_H
                        - self.leftover_scroll.scroll_y;
                    let row = Rect::new(lo.list_vp.x, ry, row_w.max(0.0), LEFTOVER_ROW_H - 2.0);
                    if !row.contains(px, py) {
                        continue;
                    }
                    let reveal_r = Rect::new(row.right() - 48.0, row.y + 4.0, 44.0, 24.0);
                    if Self::leftover_can_reveal(&self.leftover_items[idx])
                        && reveal_r.contains(px, py)
                    {
                        return (Some(HitTarget::LeftoverReveal(idx)), None);
                    }
                    return (Some(HitTarget::LeftoverCheck(idx)), None);
                }
            }
        }

        if list_vp.contains(px, py) {
            let row_w = (list_vp.w - 12.0).max(0.0);
            let (first, last) = Self::visible_range(
                self.apps_scroll.scroll_y,
                list_vp.h,
                APP_ROW_STRIDE,
                self.filtered_indices.len(),
            );
            for vis_i in first..last {
                let app_idx = self.filtered_indices[vis_i];
                let ry = list_vp.y + (vis_i as f32) * APP_ROW_STRIDE - self.apps_scroll.scroll_y;
                let row = Rect::new(list_vp.x, ry, row_w, APP_ROW_H);
                if !row.contains(px, py) {
                    continue;
                }
                let app = &self.apps[app_idx];
                let (open_dir, scan_left, force_btn, primary_btn) = Self::app_row_buttons(row, app);
                if open_dir.contains(px, py) {
                    return (Some(HitTarget::AppOpenDir(app_idx)), Some(vis_i));
                }
                if scan_left.contains(px, py) {
                    return (Some(HitTarget::AppScanLeftovers(app_idx)), Some(vis_i));
                }
                if app.is_ghost && primary_btn.contains(px, py) {
                    return (Some(HitTarget::AppRemoveGhost(app_idx)), Some(vis_i));
                }
                if !app.is_ghost && force_btn.contains(px, py) {
                    return (Some(HitTarget::AppForceUninstall(app_idx)), Some(vis_i));
                }
                if !app.is_ghost && primary_btn.contains(px, py) {
                    return (Some(HitTarget::AppUninstall(app_idx)), Some(vis_i));
                }
                return (None, Some(vis_i));
            }
        }

        (None, None)
    }

    // ------------------------------------------------------------------------
    // Input Handlers
    // ------------------------------------------------------------------------

    pub fn cursor_at(&self, bounds: Rect, px: f32, py: f32, busy: bool) -> ShellCursor {
        let (hit, _) = self.hit_test(bounds, px, py);
        match hit {
            Some(t) if !self.is_disabled(t, busy) => ShellCursor::Hand,
            _ => ShellCursor::Arrow,
        }
    }

    fn is_disabled(&self, target: HitTarget, busy: bool) -> bool {
        match target {
            HitTarget::Filter(_) | HitTarget::Sort(_) | HitTarget::LeftoverClose => false,
            HitTarget::LeftoverCleanCta => {
                busy || self.leftover_loading || !self.leftover_items.iter().any(|i| i.selected)
            }
            HitTarget::LeftoverCheck(_) | HitTarget::LeftoverToggleAll => {
                busy || self.leftover_loading
            }
            HitTarget::LeftoverSwitchForce => busy || self.leftover_loading,
            HitTarget::LeftoverReveal(_) | HitTarget::AppOpenDir(_) => false,
            _ => busy,
        }
    }

    pub fn on_pointer_move(&mut self, bounds: Rect, px: f32, py: f32, busy: bool) -> bool {
        let (_, leftover, list_vp) = self.split_sections(bounds);
        self.sync_scroll_bounds(&leftover, list_vp);
        let mut dirty = false;
        if let Some(ref lo) = leftover {
            dirty |= self.leftover_scroll.on_pointer_move(lo.list_vp, px, py);
        }
        dirty |= self.apps_scroll.on_pointer_move(list_vp, px, py);

        let (hit, row) = self.hit_test(bounds, px, py);
        let hit = hit.filter(|t| !self.is_disabled(*t, busy));
        if hit != self.hovered || row != self.hovered_app_row {
            self.hovered = hit;
            self.hovered_app_row = row;
            dirty = true;
        }
        dirty
    }

    pub(crate) fn on_pointer_down(
        &mut self,
        bounds: Rect,
        px: f32,
        py: f32,
        search_query: &str,
        busy: bool,
    ) -> (bool, SubViewOutcome) {
        let (_, leftover, list_vp) = self.split_sections(bounds);
        self.sync_scroll_bounds(&leftover, list_vp);

        if let Some(ref lo) = leftover {
            if self.leftover_scroll.on_pointer_down(lo.list_vp, px, py) {
                return (true, SubViewOutcome::None);
            }
        }
        if self.apps_scroll.on_pointer_down(list_vp, px, py) {
            return (true, SubViewOutcome::None);
        }

        let (hit, _) = self.hit_test(bounds, px, py);
        let Some(target) = hit else {
            return (false, SubViewOutcome::None);
        };
        if self.is_disabled(target, busy) {
            return (false, SubViewOutcome::None);
        }

        match target {
            HitTarget::Filter(f) => {
                if self.filter != f {
                    self.filter = f;
                    self.rebuild_filtered(search_query);
                    self.apps_scroll.jump_to(0.0);
                    return (true, SubViewOutcome::None);
                }
                (false, SubViewOutcome::None)
            }
            HitTarget::Sort(s) => {
                if self.sort == s {
                    self.sort_desc = !self.sort_desc;
                } else {
                    self.sort = s;
                    self.sort_desc = !matches!(s, AppSort::Name);
                }
                self.rebuild_filtered(search_query);
                self.apps_scroll.jump_to(0.0);
                (true, SubViewOutcome::None)
            }
            HitTarget::ToggleUwp => {
                self.include_uwp = !self.include_uwp;
                (
                    true,
                    SubViewOutcome::Action(MaintenanceAction::ScanApps {
                        include_uwp: self.include_uwp,
                    }),
                )
            }
            HitTarget::Rescan => (
                true,
                SubViewOutcome::Action(MaintenanceAction::ScanApps {
                    include_uwp: self.include_uwp,
                }),
            ),
            HitTarget::ClearAllGhosts => {
                let ghosts: Vec<InstalledAppInfo> =
                    self.apps.iter().filter(|a| a.is_ghost).cloned().collect();
                if ghosts.is_empty() {
                    return (false, SubViewOutcome::None);
                }
                let n = ghosts.len();
                (
                    true,
                    SubViewOutcome::Confirm(ConfirmOverlay {
                        title: format!("清空 {n} 个无效空壳条目"),
                        body: format!(
                            "即将从 Windows 注册表卸载列表中清理 {n} 个已失效的空壳记录（不会删除有效安装目录）。是否继续？"
                        ),
                        confirm_label: format!("清空 {n} 个空壳"),
                        is_danger: true,
                        pending_action: MaintenanceAction::RemoveAllGhosts(ghosts),
                    }),
                )
            }
            HitTarget::LeftoverClose => (self.close_leftover_panel(), SubViewOutcome::None),
            HitTarget::LeftoverSwitchForce => {
                let Some(app) = self.leftover_app.clone() else {
                    return (false, SubViewOutcome::None);
                };
                (
                    true,
                    SubViewOutcome::Action(MaintenanceAction::ScanLeftovers {
                        app,
                        force_mode: true,
                    }),
                )
            }
            HitTarget::LeftoverToggleAll => {
                let all_sel = self.leftover_items.iter().all(|i| i.selected);
                for item in &mut self.leftover_items {
                    item.selected = !all_sel;
                }
                (true, SubViewOutcome::None)
            }
            HitTarget::LeftoverCheck(idx) => {
                if let Some(item) = self.leftover_items.get_mut(idx) {
                    item.selected = !item.selected;
                    return (true, SubViewOutcome::None);
                }
                (false, SubViewOutcome::None)
            }
            HitTarget::LeftoverReveal(idx) => {
                if let Some(item) = self.leftover_items.get(idx) {
                    return (
                        true,
                        SubViewOutcome::Action(MaintenanceAction::RevealInExplorer(
                            item.path.clone(),
                        )),
                    );
                }
                (false, SubViewOutcome::None)
            }
            HitTarget::LeftoverCleanCta => {
                let Some(app) = self.leftover_app.clone() else {
                    return (false, SubViewOutcome::None);
                };
                let selected: Vec<LeftoverItem> = self
                    .leftover_items
                    .iter()
                    .filter(|i| i.selected)
                    .cloned()
                    .collect();
                if selected.is_empty() {
                    return (false, SubViewOutcome::None);
                }
                let n = selected.len();
                let bytes: u64 = selected.iter().map(|i| i.size_bytes).sum();
                let force = self.leftover_force_mode;
                (
                    true,
                    SubViewOutcome::Confirm(ConfirmOverlay {
                        title: if force {
                            format!("强力彻底删除 {} 的 {n} 项", app.display_name)
                        } else {
                            format!("彻底清理 {} 的 {n} 项残留", app.display_name)
                        },
                        body: format!(
                            "即将{}选中的 {n} 项（预计释放 {}），被占用文件将安排重启后清理，此操作不可撤销。",
                            if force { "强力删除" } else { "清理" },
                            format_bytes(bytes)
                        ),
                        confirm_label: if force {
                            format!("强力删除 {n} 项")
                        } else {
                            format!("清理 {n} 项残留")
                        },
                        is_danger: true,
                        pending_action: MaintenanceAction::CleanSelectedLeftovers {
                            app,
                            items: selected,
                            force_mode: force,
                        },
                    }),
                )
            }
            HitTarget::AppOpenDir(idx) => {
                let Some(app) = self.apps.get(idx) else {
                    return (false, SubViewOutcome::None);
                };
                let dir = if !app.install_location.trim().is_empty() {
                    app.install_location.clone()
                } else {
                    app.inferred_install_dir.clone()
                };
                if dir.is_empty() {
                    (false, SubViewOutcome::None)
                } else {
                    (true, SubViewOutcome::Action(MaintenanceAction::OpenFolder(dir)))
                }
            }
            HitTarget::AppScanLeftovers(idx) => {
                let Some(app) = self.apps.get(idx).cloned() else {
                    return (false, SubViewOutcome::None);
                };
                (
                    true,
                    SubViewOutcome::Action(MaintenanceAction::ScanLeftovers {
                        app,
                        force_mode: false,
                    }),
                )
            }
            HitTarget::AppRemoveGhost(idx) => {
                let Some(app) = self.apps.get(idx).cloned() else {
                    return (false, SubViewOutcome::None);
                };
                (
                    true,
                    SubViewOutcome::Confirm(ConfirmOverlay {
                        title: format!("清除空壳条目：{}", app.display_name),
                        body: "该软件的卸载程序或安装目录已不存在，仅移除其无效注册表残留记录。"
                            .to_string(),
                        confirm_label: "确认清除空壳".to_string(),
                        is_danger: true,
                        pending_action: MaintenanceAction::RemoveSingleGhost(app),
                    }),
                )
            }
            HitTarget::AppForceUninstall(idx) => {
                let Some(app) = self.apps.get(idx).cloned() else {
                    return (false, SubViewOutcome::None);
                };
                (
                    true,
                    SubViewOutcome::Action(MaintenanceAction::ScanLeftovers {
                        app,
                        force_mode: true,
                    }),
                )
            }
            HitTarget::AppUninstall(idx) => {
                let Some(app) = self.apps.get(idx).cloned() else {
                    return (false, SubViewOutcome::None);
                };
                (
                    true,
                    SubViewOutcome::Confirm(ConfirmOverlay {
                        title: format!("卸载 {} 并扫描残留", app.display_name),
                        body: "将调用软件自带卸载程序，卸载完成后自动深度扫描目录、服务、快捷方式与注册表残留。"
                            .to_string(),
                        confirm_label: "开始卸载".to_string(),
                        is_danger: false,
                        pending_action: MaintenanceAction::UninstallApp { app, silent: false },
                    }),
                )
            }
        }
    }

    pub fn on_pointer_up(&mut self) -> bool {
        let mut dirty = false;
        if self.apps_scroll.dragging_thumb {
            self.apps_scroll.on_pointer_up();
            dirty = true;
        }
        if self.leftover_scroll.dragging_thumb {
            self.leftover_scroll.on_pointer_up();
            dirty = true;
        }
        dirty
    }

    pub fn on_mouse_leave(&mut self) -> bool {
        let dirty = self.hovered.take().is_some() || self.hovered_app_row.take().is_some();
        dirty
    }

    pub fn on_wheel(&mut self, bounds: Rect, delta_lines: f32, px: f32, py: f32) -> bool {
        let (_, leftover, list_vp) = self.split_sections(bounds);
        self.sync_scroll_bounds(&leftover, list_vp);
        if let Some(ref lo) = leftover {
            if lo.panel.contains(px, py) {
                self.leftover_scroll.on_wheel(delta_lines);
                return true;
            }
        }
        if list_vp.contains(px, py) {
            self.apps_scroll.on_wheel(delta_lines);
            return true;
        }
        false
    }

    // ------------------------------------------------------------------------
    // Painting
    // ------------------------------------------------------------------------

    pub fn paint(
        &mut self,
        painter: &mut FramePainter<'_>,
        bounds: Rect,
        mode: ThemeMode,
        palette: &ThemePalette,
        search_query: &str,
        busy: bool,
    ) {
        if bounds.is_empty() {
            return;
        }
        let (toolbar_r, leftover, list_vp) = self.split_sections(bounds);
        self.sync_scroll_bounds(&leftover, list_vp);

        self.paint_toolbar(painter, toolbar_r, palette, busy);
        if let Some(ref lo) = leftover {
            self.paint_leftover_panel(painter, lo, mode, palette, busy);
        }
        self.paint_app_list(painter, list_vp, mode, palette, search_query, busy);
    }

    fn paint_toolbar(
        &self,
        painter: &mut FramePainter<'_>,
        bar: Rect,
        palette: &ThemePalette,
        busy: bool,
    ) {
        let tb = self.toolbar_layout(bar);
        paint_pill_chip(
            painter,
            tb.filter_all,
            "全部软件",
            self.filter == AppFilter::All,
            self.hovered == Some(HitTarget::Filter(AppFilter::All)),
            false,
            palette,
        );
        paint_pill_chip(
            painter,
            tb.filter_large,
            ">100MB",
            self.filter == AppFilter::Large100Mb,
            self.hovered == Some(HitTarget::Filter(AppFilter::Large100Mb)),
            false,
            palette,
        );
        let ghost_label = format!("无效空壳 ({})", self.ghost_count);
        paint_pill_chip(
            painter,
            tb.filter_ghosts,
            &ghost_label,
            self.filter == AppFilter::Ghosts,
            self.hovered == Some(HitTarget::Filter(AppFilter::Ghosts)),
            false,
            palette,
        );

        if !tb.clear_ghosts.is_empty() {
            let bulk_label = format!("清空 {} 个空壳", self.ghost_count);
            LumeButton::paint_with_font(
                painter,
                tb.clear_ghosts,
                &bulk_label,
                ButtonVariant::Danger,
                true,
                ButtonState {
                    hovered: self.hovered == Some(HitTarget::ClearAllGhosts),
                    pressed: false,
                    disabled: busy,
                },
                palette,
                11.5,
            );
        }

        // UWP store apps checkbox
        let cb = Rect::new(tb.uwp_toggle.x + 2.0, tb.uwp_toggle.center_y() - 8.0, 16.0, 16.0);
        paint_checkbox(
            painter,
            cb,
            self.include_uwp,
            self.hovered == Some(HitTarget::ToggleUwp),
            busy,
            palette,
        );
        painter.draw_text(
            "商店应用",
            Rect::new(cb.right() + 6.0, tb.uwp_toggle.y, (tb.uwp_toggle.right() - cb.right() - 6.0).max(0.0), tb.uwp_toggle.h),
            TextStyle::new(11.5).with_valign(VerticalAlign::Center),
            palette.fg_secondary,
        );

        for (sort, rect, label) in [
            (AppSort::Name, tb.sort_name, "名称"),
            (AppSort::Size, tb.sort_size, "体积"),
            (AppSort::Date, tb.sort_date, "日期"),
        ] {
            paint_pill_chip(
                painter,
                rect,
                label,
                self.sort == sort,
                self.hovered == Some(HitTarget::Sort(sort)),
                false,
                palette,
            );
        }

        LumeButton::paint_with_font(
            painter,
            tb.rescan,
            "重扫",
            ButtonVariant::Secondary,
            true,
            ButtonState {
                hovered: self.hovered == Some(HitTarget::Rescan),
                pressed: false,
                disabled: busy,
            },
            palette,
            11.5,
        );
    }

    fn paint_leftover_panel(
        &self,
        painter: &mut FramePainter<'_>,
        lo: &LeftoverLayout,
        mode: ThemeMode,
        palette: &ThemePalette,
        busy: bool,
    ) {
        LumeCard::paint(painter, lo.panel, mode, palette, CardLevel::Outer, false);
        let Some(ref app) = self.leftover_app else {
            return;
        };
        let is_light = palette.is_light();

        let title = if self.leftover_force_mode {
            format!("强力卸载审查 · {}", app.display_name)
        } else {
            format!("残留深度审查 · {}", app.display_name)
        };
        painter.draw_text(
            &title,
            Rect::new(lo.panel.x + 14.0, lo.panel.y + 8.0, (lo.panel.w - 64.0).max(0.0), 26.0),
            TextStyle::new(13.5)
                .with_weight(FontWeight::SemiBold)
                .with_valign(VerticalAlign::Center)
                .with_ellipsis(true),
            palette.fg_primary,
        );
        LumeButton::paint_with_font(
            painter,
            lo.close_btn,
            "×",
            ButtonVariant::Ghost,
            true,
            ButtonState {
                hovered: self.hovered == Some(HitTarget::LeftoverClose),
                pressed: false,
                disabled: false,
            },
            palette,
            14.0,
        );

        if !lo.warn_banner.is_empty() {
            let (fg, bg, border) = muted_warn_colors(is_light);
            painter.fill_rounded_rect(lo.warn_banner, 8.0, bg);
            painter.stroke_rounded_rect(lo.warn_banner, 8.0, border, 1.0);
            painter.draw_text(
                "检测到应用仍存在于卸载列表中，常规卸载可能未完成。",
                Rect::new(
                    lo.warn_banner.x + 10.0,
                    lo.warn_banner.y,
                    (lo.switch_force_btn.x - lo.warn_banner.x - 16.0).max(0.0),
                    lo.warn_banner.h,
                ),
                TextStyle::new(11.5)
                    .with_valign(VerticalAlign::Center)
                    .with_ellipsis(true),
                fg,
            );
            LumeButton::paint_with_font(
                painter,
                lo.switch_force_btn,
                "改用强力卸载",
                ButtonVariant::Secondary,
                true,
                ButtonState {
                    hovered: self.hovered == Some(HitTarget::LeftoverSwitchForce),
                    pressed: false,
                    disabled: busy || self.leftover_loading,
                },
                palette,
                11.0,
            );
        }

        if self.leftover_loading {
            painter.draw_text(
                "正在深度扫描目录、服务、快捷方式与注册表残留...",
                lo.list_vp,
                TextStyle::new(12.5)
                    .with_align(TextAlign::Center)
                    .with_valign(VerticalAlign::Center),
                palette.fg_secondary,
            );
        } else if self.leftover_items.is_empty() {
            painter.draw_text(
                "未发现可安全清理的残留项。",
                lo.list_vp,
                TextStyle::new(12.5)
                    .with_align(TextAlign::Center)
                    .with_valign(VerticalAlign::Center),
                palette.fg_muted,
            );
        } else {
            painter.push_clip(lo.list_vp);
            let row_w = (lo.list_vp.w - 12.0).max(0.0);
            let (first, last) = Self::visible_range(
                self.leftover_scroll.scroll_y,
                lo.list_vp.h,
                LEFTOVER_ROW_H,
                self.leftover_items.len(),
            );
            for idx in first..last {
                let item = &self.leftover_items[idx];
                let ry = lo.list_vp.y + (idx as f32) * LEFTOVER_ROW_H
                    - self.leftover_scroll.scroll_y;
                let row = Rect::new(lo.list_vp.x, ry, row_w, LEFTOVER_ROW_H - 2.0);
                let hovered_row = matches!(
                    self.hovered,
                    Some(HitTarget::LeftoverCheck(i) | HitTarget::LeftoverReveal(i)) if i == idx
                );
                if hovered_row {
                    painter.fill_rounded_rect(row, 8.0, palette.control_bg);
                }

                let cb = Rect::new(row.x + 6.0, row.center_y() - 8.5, 17.0, 17.0);
                paint_checkbox(
                    painter,
                    cb,
                    item.selected,
                    self.hovered == Some(HitTarget::LeftoverCheck(idx)),
                    busy,
                    palette,
                );

                let (klabel, (kfg, kbg, kbd)) = leftover_kind_badge(item.kind, is_light);
                let badge = Rect::new(cb.right() + 8.0, row.center_y() - 10.0, 56.0, 20.0);
                paint_badge(painter, badge, klabel, kfg, kbg, kbd);

                let can_reveal = Self::leftover_can_reveal(item);
                let reveal_r = Rect::new(row.right() - 48.0, row.y + 4.0, 44.0, 24.0);
                let size_w = 68.0;
                let size_x = if can_reveal {
                    reveal_r.x - size_w - 6.0
                } else {
                    row.right() - size_w - 6.0
                };
                let text_x = badge.right() + 8.0;
                let text_w = (size_x - text_x - 8.0).max(0.0);
                let line = if item.path.is_empty() {
                    item.label.clone()
                } else {
                    format!("{} · {}", item.label, item.path)
                };
                painter.draw_text(
                    &line,
                    Rect::new(text_x, row.y, text_w, row.h),
                    TextStyle::new(11.8)
                        .with_valign(VerticalAlign::Center)
                        .with_ellipsis(true),
                    palette.fg_primary,
                );
                painter.draw_text(
                    &format_bytes(item.size_bytes),
                    Rect::new(size_x, row.y, size_w, row.h),
                    TextStyle::new(11.0)
                        .with_align(TextAlign::Trailing)
                        .with_valign(VerticalAlign::Center),
                    palette.fg_muted,
                );
                if can_reveal {
                    LumeButton::paint_with_font(
                        painter,
                        reveal_r,
                        "定位",
                        ButtonVariant::Ghost,
                        true,
                        ButtonState {
                            hovered: self.hovered == Some(HitTarget::LeftoverReveal(idx)),
                            pressed: false,
                            disabled: false,
                        },
                        palette,
                        11.0,
                    );
                }
            }
            painter.pop_clip();
            self.leftover_scroll
                .paint_scrollbar(painter, lo.list_vp, palette);
        }

        // Footer bar
        let sel_count = self.leftover_items.iter().filter(|i| i.selected).count();
        let all_sel = !self.leftover_items.is_empty() && sel_count == self.leftover_items.len();
        LumeButton::paint_with_font(
            painter,
            lo.toggle_all_btn,
            if all_sel { "取消全选" } else { "全选残留" },
            ButtonVariant::Ghost,
            true,
            ButtonState {
                hovered: self.hovered == Some(HitTarget::LeftoverToggleAll),
                pressed: false,
                disabled: busy || self.leftover_loading || self.leftover_items.is_empty(),
            },
            palette,
            11.5,
        );

        let cta_label = if self.leftover_force_mode {
            format!("强力彻底删除选中的 {sel_count} 项")
        } else {
            format!("彻底清理选中的 {sel_count} 项残留")
        };
        LumeButton::paint_with_font(
            painter,
            lo.cta_btn,
            &cta_label,
            if self.leftover_force_mode {
                ButtonVariant::Danger
            } else {
                ButtonVariant::Primary
            },
            true,
            ButtonState {
                hovered: self.hovered == Some(HitTarget::LeftoverCleanCta),
                pressed: false,
                disabled: busy || self.leftover_loading || sel_count == 0,
            },
            palette,
            11.8,
        );
    }

    fn paint_app_list(
        &self,
        painter: &mut FramePainter<'_>,
        list_vp: Rect,
        mode: ThemeMode,
        palette: &ThemePalette,
        search_query: &str,
        busy: bool,
    ) {
        if self.loading && self.apps.is_empty() {
            LumeCard::paint(painter, list_vp, mode, palette, CardLevel::Outer, false);
            painter.draw_text(
                "正在扫描已安装的软件...",
                list_vp,
                TextStyle::new(13.0)
                    .with_align(TextAlign::Center)
                    .with_valign(VerticalAlign::Center),
                palette.fg_secondary,
            );
            return;
        }

        if self.filtered_indices.is_empty() {
            LumeCard::paint(painter, list_vp, mode, palette, CardLevel::Outer, false);
            let empty_msg = if self.apps.is_empty() {
                "暂无已扫描软件，点击右上角「重扫」获取列表。"
            } else if !search_query.trim().is_empty() {
                "没有匹配当前搜索条件的软件。"
            } else {
                "当前筛选条件下没有软件。"
            };
            painter.draw_text(
                empty_msg,
                list_vp,
                TextStyle::new(13.0)
                    .with_align(TextAlign::Center)
                    .with_valign(VerticalAlign::Center),
                palette.fg_muted,
            );
            return;
        }

        let is_light = palette.is_light();
        let row_w = (list_vp.w - 12.0).max(0.0);
        let (first, last) = Self::visible_range(
            self.apps_scroll.scroll_y,
            list_vp.h,
            APP_ROW_STRIDE,
            self.filtered_indices.len(),
        );

        painter.push_clip(list_vp);
        for vis_i in first..last {
            let app_idx = self.filtered_indices[vis_i];
            let app = &self.apps[app_idx];
            let ry = list_vp.y + (vis_i as f32) * APP_ROW_STRIDE - self.apps_scroll.scroll_y;
            let row = Rect::new(list_vp.x, ry, row_w, APP_ROW_H);

            LumeCard::paint(
                painter,
                row,
                mode,
                palette,
                CardLevel::Inner,
                self.hovered_app_row == Some(vis_i),
            );

            let (open_dir, scan_left, force_btn, primary_btn) = Self::app_row_buttons(row, app);
            let actions_left = if !open_dir.is_empty() {
                open_dir.x
            } else {
                scan_left.x
            };
            let size_w = 76.0;
            let size_r = Rect::new((actions_left - size_w - 10.0).max(row.x + 120.0), row.y, size_w, row.h);
            let text_w = (size_r.x - row.x - 22.0).max(40.0);

            // Row title + optional Ghost/UWP badge.
            let mut title_w = text_w;
            if app.is_ghost {
                let (fg, bg, border) = muted_warn_colors(is_light);
                let bw = 58.0;
                title_w = (text_w - bw - 8.0).max(40.0);
                paint_badge(
                    painter,
                    Rect::new(row.x + 14.0 + title_w + 6.0, row.y + 11.0, bw, 19.0),
                    "无效空壳",
                    fg,
                    bg,
                    border,
                );
            } else if app.is_uwp {
                let (fg, bg, border) = muted_info_colors(is_light);
                let bw = 42.0;
                title_w = (text_w - bw - 8.0).max(40.0);
                paint_badge(
                    painter,
                    Rect::new(row.x + 14.0 + title_w + 6.0, row.y + 11.0, bw, 19.0),
                    "商店",
                    fg,
                    bg,
                    border,
                );
            }

            painter.draw_text(
                &app.display_name,
                Rect::new(row.x + 14.0, row.y + 8.0, title_w, 22.0),
                TextStyle::new(13.2)
                    .with_weight(FontWeight::SemiBold)
                    .with_valign(VerticalAlign::Center)
                    .with_ellipsis(true),
                palette.fg_primary,
            );

            let meta = build_app_meta(app);
            painter.draw_text(
                &meta,
                Rect::new(row.x + 14.0, row.y + 32.0, text_w, 18.0),
                TextStyle::new(11.2)
                    .with_valign(VerticalAlign::Center)
                    .with_ellipsis(true),
                palette.fg_muted,
            );

            painter.draw_text(
                &format_bytes(app.estimated_size_bytes),
                size_r,
                TextStyle::new(12.0)
                    .with_weight(FontWeight::Medium)
                    .with_align(TextAlign::Trailing)
                    .with_valign(VerticalAlign::Center),
                palette.fg_secondary,
            );

            if !open_dir.is_empty() {
                LumeButton::paint_with_font(
                    painter,
                    open_dir,
                    "位置",
                    ButtonVariant::Ghost,
                    true,
                    ButtonState {
                        hovered: self.hovered == Some(HitTarget::AppOpenDir(app_idx)),
                        pressed: false,
                        disabled: false,
                    },
                    palette,
                    11.0,
                );
            }
            LumeButton::paint_with_font(
                painter,
                scan_left,
                "扫残留",
                ButtonVariant::Secondary,
                true,
                ButtonState {
                    hovered: self.hovered == Some(HitTarget::AppScanLeftovers(app_idx)),
                    pressed: false,
                    disabled: busy,
                },
                palette,
                11.0,
            );
            if app.is_ghost {
                LumeButton::paint_with_font(
                    painter,
                    primary_btn,
                    "清除空壳",
                    ButtonVariant::Danger,
                    true,
                    ButtonState {
                        hovered: self.hovered == Some(HitTarget::AppRemoveGhost(app_idx)),
                        pressed: false,
                        disabled: busy,
                    },
                    palette,
                    11.0,
                );
            } else {
                LumeButton::paint_with_font(
                    painter,
                    force_btn,
                    "强力卸载",
                    ButtonVariant::Secondary,
                    true,
                    ButtonState {
                        hovered: self.hovered == Some(HitTarget::AppForceUninstall(app_idx)),
                        pressed: false,
                        disabled: busy,
                    },
                    palette,
                    11.0,
                );
                LumeButton::paint_with_font(
                    painter,
                    primary_btn,
                    "卸载并扫残留",
                    ButtonVariant::Primary,
                    true,
                    ButtonState {
                        hovered: self.hovered == Some(HitTarget::AppUninstall(app_idx)),
                        pressed: false,
                        disabled: busy,
                    },
                    palette,
                    11.0,
                );
            }
        }
        painter.pop_clip();
        self.apps_scroll.paint_scrollbar(painter, list_vp, palette);
    }
}

fn build_app_meta(app: &InstalledAppInfo) -> String {
    let mut parts: Vec<&str> = Vec::with_capacity(4);
    if !app.display_version.trim().is_empty() {
        parts.push(app.display_version.trim());
    }
    if !app.publisher.trim().is_empty() {
        parts.push(app.publisher.trim());
    }
    if !app.install_date.trim().is_empty() {
        parts.push(app.install_date.trim());
    }
    if app.is_ghost && !app.ghost_reason.trim().is_empty() {
        parts.push(app.ghost_reason.trim());
    }
    if parts.is_empty() {
        "已安装应用".to_string()
    } else {
        parts.join(" · ")
    }
}

fn leftover_kind_badge(
    kind: LeftoverKind,
    is_light: bool,
) -> (&'static str, (crate::theme::Color, crate::theme::Color, crate::theme::Color)) {
    match kind {
        LeftoverKind::Dir => ("目录", muted_info_colors(is_light)),
        LeftoverKind::Service => ("服务", muted_danger_colors(is_light)),
        LeftoverKind::Shortcut => ("快捷方式", muted_info_colors(is_light)),
        LeftoverKind::RegHkcu => ("HKCU", muted_warn_colors(is_light)),
        LeftoverKind::RegHklm => ("HKLM", muted_warn_colors(is_light)),
        LeftoverKind::RegHklm32 => ("HKLM32", muted_warn_colors(is_light)),
        LeftoverKind::RegRun => ("自启项", muted_danger_colors(is_light)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::maintenance_view::{MaintenanceSubTab, MaintenanceView};
    use windows::Win32::UI::Input::KeyboardAndMouse::{VK_ESCAPE, VK_RETURN};

    fn sample_app(id: &str, name: &str, size_mb: u64, ghost: bool) -> InstalledAppInfo {
        InstalledAppInfo {
            id: id.to_string(),
            display_name: name.to_string(),
            display_version: "1.0.0".to_string(),
            publisher: "Acme".to_string(),
            install_location: if ghost { String::new() } else { format!("C:\\Apps\\{id}") },
            inferred_install_dir: String::new(),
            uninstall_string: "uninstall.exe".to_string(),
            quiet_uninstall_string: String::new(),
            display_icon: String::new(),
            install_date: "20260501".to_string(),
            estimated_size_bytes: size_mb * 1024 * 1024,
            registry_hive: "HKLM".to_string(),
            registry_subkey: id.to_string(),
            is_uwp: false,
            package_full_name: String::new(),
            is_ghost: ghost,
            ghost_reason: if ghost { "卸载程序缺失".to_string() } else { String::new() },
            has_install_dir: !ghost,
        }
    }

    fn sample_leftover(id: &str, kind: LeftoverKind, selected: bool) -> LeftoverItem {
        LeftoverItem {
            id: id.to_string(),
            kind,
            label: format!("Item {id}"),
            path: format!("C:\\Temp\\{id}"),
            detail: String::new(),
            size_bytes: 2 * 1024 * 1024,
            selected,
            is_main_install_dir: false,
            is_uninstall_registry_key: false,
        }
    }

    #[test]
    fn filter_search_and_confirm_bulk_ghosts() {
        let mut view = MaintenanceView::new();
        let bounds = Rect::new(0.0, 0.0, 960.0, 640.0);
        view.apply_apps_scan(vec![
            sample_app("a1", "Alpha Studio", 250, false),
            sample_app("g1", "Ghost Tool", 0, true),
            sample_app("b1", "Beta Lite", 20, false),
        ]);
        assert_eq!(view.apps_state.filtered_indices.len(), 3);
        assert_eq!(view.apps_state.ghost_count, 1);

        // Search narrows list.
        view.set_search_query("alpha");
        assert_eq!(view.apps_state.filtered_indices.len(), 1);
        view.set_search_query("");
        assert_eq!(view.apps_state.filtered_indices.len(), 3);

        // Click "清空 1 个空壳" -> opens confirmation overlay -> Enter confirms.
        let (_, body) = MaintenanceView::split_bounds(bounds);
        let (toolbar_r, _, _) = view.apps_state.split_sections(body);
        let tb = view.apps_state.toolbar_layout(toolbar_r);
        let (dirty, action) =
            view.on_pointer_down(bounds, tb.clear_ghosts.center_x(), tb.clear_ghosts.center_y());
        assert!(dirty);
        assert!(action.is_none());
        assert!(view.has_open_overlay());

        let (dirty_k, act_k) = view.on_key_down(VK_RETURN.0);
        assert!(dirty_k);
        assert!(!view.has_open_overlay());
        assert!(matches!(act_k, Some(MaintenanceAction::RemoveAllGhosts(v)) if v.len() == 1));
    }

    #[test]
    fn leftover_panel_still_present_and_clean_confirm() {
        let mut view = MaintenanceView::new();
        let bounds = Rect::new(0.0, 0.0, 960.0, 640.0);
        let app = sample_app("a1", "Alpha Studio", 250, false);
        view.apply_leftovers_scan(
            app.clone(),
            vec![
                sample_leftover("l1", LeftoverKind::Dir, true),
                sample_leftover("l2", LeftoverKind::RegHkcu, false),
            ],
            false,
            true,
        );
        assert!(view.apps_state.is_leftover_open());

        let (_, body) = MaintenanceView::split_bounds(bounds);
        let (_, leftover, _) = view.apps_state.split_sections(body);
        let lo = leftover.expect("leftover layout");

        // Click "改用强力卸载" CTA inside warning banner.
        let (dirty, act) = view.on_pointer_down(
            bounds,
            lo.switch_force_btn.center_x(),
            lo.switch_force_btn.center_y(),
        );
        assert!(dirty);
        assert!(matches!(
            act,
            Some(MaintenanceAction::ScanLeftovers { force_mode: true, .. })
        ));

        // Click footer CTA -> confirmation overlay -> Escape dismisses.
        let (dirty, act) =
            view.on_pointer_down(bounds, lo.cta_btn.center_x(), lo.cta_btn.center_y());
        assert!(dirty);
        assert!(act.is_none());
        assert!(view.has_open_overlay());

        let (dirty_esc, act_esc) = view.on_key_down(VK_ESCAPE.0);
        assert!(dirty_esc);
        assert!(act_esc.is_none());
        assert!(!view.has_open_overlay());
    }

    #[test]
    fn idle_trim_respects_busy_transaction_guardrail() {
        let mut view = MaintenanceView::new();
        view.apply_apps_scan(vec![sample_app("a1", "Alpha", 120, false)]);
        view.set_busy_transaction(true, Some("正在卸载...".to_string()));
        view.clear_lists_for_idle();
        assert_eq!(view.apps_state.apps.len(), 1);

        view.set_busy_transaction(false, None);
        view.clear_lists_for_idle();
        assert!(view.apps_state.apps.is_empty());

        view.set_sub_tab(MaintenanceSubTab::SoftwareMove);
        assert_eq!(view.active_sub_tab(), MaintenanceSubTab::SoftwareMove);
    }
}
