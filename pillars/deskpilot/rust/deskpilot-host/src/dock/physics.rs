//! Floating Dock wave physics, undo pin buffer, item filtering & geometry math.

use super::*;

/// 6-second undo buffer for accidentally removed Dock pinned items.
#[derive(Debug, Clone)]
pub struct UndoPinEntry {
    pub index: usize,
    pub item: DockItemConfig,
    pub removed_at: Instant,
}

#[derive(Debug, Default, Clone)]
pub struct UndoPinBuffer {
    last: Option<UndoPinEntry>,
}

impl UndoPinBuffer {
    #[allow(dead_code)]
    pub fn record_removed(&mut self, index: usize, item: DockItemConfig, now: Instant) {
        self.last = Some(UndoPinEntry {
            index,
            item,
            removed_at: now,
        });
    }

    pub fn can_undo(&self, now: Instant) -> bool {
        self.last
            .as_ref()
            .map(|e| now.saturating_duration_since(e.removed_at) <= Duration::from_secs(UNDO_PIN_WINDOW_SECS))
            .unwrap_or(false)
    }

    pub fn peek_label(&self, now: Instant) -> Option<String> {
        if self.can_undo(now) {
            self.last.as_ref().map(|e| resolve_dock_item_tooltip(&e.item))
        } else {
            None
        }
    }

    pub fn take_if_valid(&mut self, now: Instant) -> Option<UndoPinEntry> {
        if self.can_undo(now) {
            self.last.take()
        } else {
            self.last = None;
            None
        }
    }
}

/// Compute clamped icon size during a vertical divider drag (drag inward/upward to enlarge).
pub fn compute_divider_drag_icon_size(start_size: i32, drag_start_y: i32, cur_y: i32) -> i32 {
    let delta_up = drag_start_y - cur_y;
    (start_size + delta_up / 2).clamp(DIVIDER_MIN_ICON_PX, DIVIDER_MAX_ICON_PX)
}

const LAUNCH_BOUNCE_TOTAL_SECS: f64 = 1.35;
const LAUNCH_BOUNCE_HOP_SECS: f64 = 0.45;

/// Pure macOS-style elastic launch hop curve for cold-launching an app from the Dock.
/// Returns upward pixel offset (`>= 0.0`) while bouncing, or `None` once settled (`>= 1.35s`)
/// so the animation timer shuts down cleanly to 0.00% idle CPU.
pub fn compute_launch_bounce_offset_px(elapsed_secs: f64, base_px: f64) -> Option<f64> {
    if !elapsed_secs.is_finite() || elapsed_secs < 0.0 || elapsed_secs >= LAUNCH_BOUNCE_TOTAL_SECS {
        return None;
    }
    let hop_idx = (elapsed_secs / LAUNCH_BOUNCE_HOP_SECS).floor() as usize;
    let frac = (elapsed_secs % LAUNCH_BOUNCE_HOP_SECS) / LAUNCH_BOUNCE_HOP_SECS;
    let amp_ratio = match hop_idx {
        0 => 0.34,
        1 => 0.21,
        _ => 0.11,
    };
    let arc = (frac * PI).sin().max(0.0);
    Some((base_px.max(24.0) * amp_ratio) * arc)
}

#[derive(Debug, Clone)]
pub struct DockSlotState {
    pub config: DockItemConfig,
    pub is_separator: bool,
    pub exe_stem: String,
    pub is_running: bool,
    pub current_scale: f64,
    pub target_scale: f64,
    pub current_lift: f64,
    pub target_lift: f64,
    pub rest_center: f64,
    pub live_center: f64,
    pub press_spring: SpringTransition,
    pub launch_bounce_start: Option<Instant>,
}

/// Pure, testable wave physics engine matching `DockBarWindow.Interaction.cs` 1:1.
#[derive(Debug, Clone)]
pub struct DockWaveEngine {
    pub cfg: DockBarConfig,
    pub slots: Vec<DockSlotState>,
    pub dpi_scale: f64,
    pub fit_scale: f64,
    pub max_width_px: i32,
    pub max_pill_width_px: i32,
    pub win_w: i32,
    pub win_h: i32,
    pub baseline_y: f64,
    pub smooth_mouse_axis: f64,
    pub has_smooth_mouse: bool,
    pub mouse_inside: bool,
    pub hovered_index: Option<usize>,
    pub live_total_span: f64,
}

/// Returns `true` if a Dock `app` item's target exists on this machine (or is a virtual/shell URI).
/// Automatically excludes uninstalled software, deleted shortcuts, and foreign-PC paths.
pub fn is_dock_app_target_available(target: &str) -> bool {
    let clean = target.trim().trim_matches('"');
    if clean.is_empty() {
        return false;
    }
    let lower = clean.to_ascii_lowercase();
    if lower.starts_with("shell:")
        || lower.starts_with("ms-settings:")
        || lower.starts_with("http://")
        || lower.starts_with("https://")
    {
        return true;
    }
    if !Path::new(clean).exists() {
        return false;
    }
    if lower.ends_with(".lnk") {
        if let Some(resolved) = icons::resolve_shortcut_target(clean) {
            let r = resolved.trim().trim_matches('"');
            let is_local_fs = (r.len() >= 3 && r.as_bytes()[1] == b':') || r.starts_with("\\\\");
            if is_local_fs && !r.contains('%') && !Path::new(r).exists() {
                return false;
            }
        }
    }
    true
}

/// Filters out uninstalled/missing `app` Dock items and collapses any resulting redundant separators.
pub fn filter_available_dock_items(items: &[DockItemConfig]) -> Vec<DockItemConfig> {
    let mut out: Vec<DockItemConfig> = Vec::with_capacity(items.len());
    for item in items {
        let is_sep = item.kind.eq_ignore_ascii_case("separator");
        let is_sys = item.kind.eq_ignore_ascii_case("sys");
        if is_sep {
            if out.last().map(|prev| !prev.kind.eq_ignore_ascii_case("separator")).unwrap_or(false) {
                out.push(item.clone());
            }
            continue;
        }
        if is_sys || is_dock_app_target_available(&item.target) {
            out.push(item.clone());
        }
    }
    if out.last().map(|last| last.kind.eq_ignore_ascii_case("separator")).unwrap_or(false) {
        out.pop();
    }
    out
}

pub fn apply_dock_builtin_buttons(
    items: Vec<DockItemConfig>,
    show_launchpad: bool,
    show_control_center: bool,
) -> Vec<DockItemConfig> {
    let mut filtered: Vec<DockItemConfig> = items
        .into_iter()
        .filter(|it| {
            let is_sys = it.kind.eq_ignore_ascii_case("sys");
            if is_sys && it.target.eq_ignore_ascii_case("launchpad") {
                return show_launchpad;
            }
            if is_sys && it.target.eq_ignore_ascii_case("control_center") {
                return show_control_center;
            }
            true
        })
        .collect();

    if show_launchpad
        && !filtered
            .iter()
            .any(|it| it.kind.eq_ignore_ascii_case("sys") && it.target.eq_ignore_ascii_case("launchpad"))
    {
        filtered.insert(
            0,
            DockItemConfig {
                id: "sys_launchpad".to_string(),
                label: "启动台".to_string(),
                kind: "sys".to_string(),
                target: "launchpad".to_string(),
                arguments: String::new(),
            },
        );
    }

    if show_control_center
        && !filtered
            .iter()
            .any(|it| it.kind.eq_ignore_ascii_case("sys") && it.target.eq_ignore_ascii_case("control_center"))
    {
        filtered.push(DockItemConfig {
            id: "sys_control_center".to_string(),
            label: "控制中心".to_string(),
            kind: "sys".to_string(),
            target: "control_center".to_string(),
            arguments: String::new(),
        });
    }

    filter_available_dock_items(&filtered)
}

pub fn resolve_dock_item_tooltip(item: &DockItemConfig) -> String {
    let trimmed = item.label.trim();
    if !trimmed.is_empty() {
        return trimmed.to_string();
    }
    if item.kind.eq_ignore_ascii_case("sys") {
        return match item.target.trim().to_ascii_lowercase().as_str() {
            "launchpad" => "启动台",
            "control_center" => "控制中心",
            "deskpilot" => "DeskPilot",
            "start" => "开始菜单",
            "showdesktop" => "显示桌面",
            "toggleicons" => "显隐桌面图标",
            "taskview" => "任务视图",
            "recycle" => "回收站",
            "thispc" => "此电脑",
            "screenshot" => "系统截图",
            "settings" => "系统设置",
            "taskmgr" => "任务管理器",
            "run" => "运行",
            "clipboard" => "剪贴板",
            "lock" => "锁定屏幕",
            _ => item.target.trim(),
        }
        .to_string();
    }
    Path::new(item.target.trim().trim_matches('"'))
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| item.target.trim().to_string())
}

pub fn dock_style_uses_pill(style: &str) -> bool {
    let s = style.trim();
    !s.eq_ignore_ascii_case("reflection") && !s.eq_ignore_ascii_case("minimal")
}

pub fn dock_style_shows_reflection(cfg: &DockBarConfig) -> bool {
    cfg.style.trim().eq_ignore_ascii_case("reflection")
        || (cfg.show_reflection && !dock_style_uses_pill(&cfg.style))
}

impl DockWaveEngine {
    #[allow(dead_code)]
    pub fn from_config(cfg: DockBarConfig) -> Self {
        Self::from_config_with_dpi(cfg, 1.0, 0)
    }

    pub fn from_config_with_dpi(cfg: DockBarConfig, dpi_scale: f64, max_width_px: i32) -> Self {
        Self::from_config_with_corridor(cfg, dpi_scale, max_width_px, 0)
    }

    pub fn from_config_with_corridor(
        mut cfg: DockBarConfig,
        dpi_scale: f64,
        max_width_px: i32,
        max_pill_width_px: i32,
    ) -> Self {
        cfg.items = apply_dock_builtin_buttons(
            cfg.items,
            cfg.show_launchpad_button,
            cfg.show_control_center_button,
        );
        let mut slots = Vec::with_capacity(cfg.items.len());
        for item in &cfg.items {
            let is_sep = item.kind.eq_ignore_ascii_case("separator");
            let exe_stem = if !is_sep && !item.kind.eq_ignore_ascii_case("sys") {
                app_linker::resolve_executable_name(&item.target)
            } else {
                String::new()
            };
            slots.push(DockSlotState {
                config: item.clone(),
                is_separator: is_sep,
                exe_stem,
                is_running: false,
                current_scale: 1.0,
                target_scale: 1.0,
                current_lift: 0.0,
                target_lift: 0.0,
                rest_center: 0.0,
                live_center: 0.0,
                press_spring: SpringTransition::with_tuning(1.0, 22.0, 0.66),
                launch_bounce_start: None,
            });
        }

        let dpi = if dpi_scale.is_finite() && dpi_scale > 0.25 {
            dpi_scale.clamp(0.5, 4.0)
        } else {
            1.0
        };
        let mut engine = Self {
            cfg,
            slots,
            dpi_scale: dpi,
            fit_scale: 1.0,
            max_width_px,
            max_pill_width_px: max_pill_width_px.max(0),
            win_w: 220,
            win_h: 96,
            baseline_y: 72.0,
            smooth_mouse_axis: 0.0,
            has_smooth_mouse: false,
            mouse_inside: false,
            hovered_index: None,
            live_total_span: 0.0,
        };
        engine.recompute_window_metrics();
        engine
    }

    #[inline]
    pub fn effective_scale(&self) -> f64 {
        self.dpi_scale * self.fit_scale
    }

    #[inline]
    pub fn scaled_base_px(&self) -> f64 {
        (self.cfg.icon_size.clamp(28, 80) as f64 * self.effective_scale()).max(20.0)
    }

    #[inline]
    pub fn scaled_gap_px(&self) -> f64 {
        (self.cfg.icon_spacing.clamp(2, 36) as f64 * self.effective_scale()).max(2.0)
    }

    #[inline]
    pub fn scaled_sep_w(&self) -> f64 {
        (10.0 * self.effective_scale()).max(6.0)
    }

    #[inline]
    pub fn scaled_max_lift(&self) -> f64 {
        self.cfg.hover_lift_px.clamp(0, 26) as f64 * self.effective_scale()
    }

    pub fn recompute_window_metrics(&mut self) {
        let dpi = self.dpi_scale;
        let raw_base = self.cfg.icon_size.clamp(28, 80) as f64 * dpi;
        let raw_gap = self.cfg.icon_spacing.clamp(2, 36) as f64 * dpi;
        let raw_sep = 10.0 * dpi;
        let max_scale = self.cfg.hover_scale.clamp(1.0, 1.80);

        let mut raw_span = 0.0f64;
        for (i, sl) in self.slots.iter().enumerate() {
            if i > 0 {
                raw_span += raw_gap;
            }
            raw_span += if sl.is_separator { raw_sep } else { raw_base };
        }
        let raw_expand = (raw_base * (max_scale - 1.0) * 3.0).ceil() + (64.0 * dpi).ceil();
        let mut fit = 1.0f64;
        if self.max_width_px > 260 {
            let budget = (self.max_width_px as f64 - 24.0 * dpi).max(220.0);
            let needed = raw_span + raw_expand;
            if needed > budget && raw_span > 1.0 {
                fit = fit.min((budget / needed).clamp(0.50, 1.0));
            }
        }
        if self.max_pill_width_px > 0 {
            let pill_budget = (self.max_pill_width_px as f64).max((320.0 * dpi).round());
            let raw_pill_w = raw_span + (28.0 * dpi).round();
            if raw_pill_w > pill_budget && raw_pill_w > 1.0 {
                let target = (pill_budget - 2.0).max(1.0);
                fit = fit.min((target / raw_pill_w).clamp(0.50, 1.0));
            }
        }
        self.fit_scale = fit;

        if self.max_pill_width_px > 0 && self.fit_scale > 0.50 {
            let pill_budget = (self.max_pill_width_px as f64).max((320.0 * dpi).round());
            let b = self.scaled_base_px();
            let g = self.scaled_gap_px();
            let sw = self.scaled_sep_w();
            let mut est_span = 0.0f64;
            for (i, sl) in self.slots.iter().enumerate() {
                if i > 0 {
                    est_span += g;
                }
                est_span += if sl.is_separator { sw } else { b };
            }
            let est_pill_w = est_span.ceil() + (28.0 * self.effective_scale()).round();
            if est_pill_w > pill_budget {
                let ratio = ((pill_budget - 1.0).max(1.0) / est_pill_w).clamp(0.50, 1.0);
                self.fit_scale = (self.fit_scale * ratio).clamp(0.50, 1.0);
            }
        }

        let base = self.scaled_base_px();
        let gap = self.scaled_gap_px();
        let sep_w = self.scaled_sep_w();
        let max_lift = self.scaled_max_lift();
        let show_ref = dock_style_shows_reflection(&self.cfg);
        let ref_h = if show_ref {
            (base * self.cfg.reflection_height_ratio.clamp(0.15, 0.85)).round()
        } else {
            0.0
        };
        let ref_gap = if show_ref {
            (self.cfg.reflection_gap_px.clamp(-4, 14).max(0) as f64 * self.effective_scale()).round()
        } else {
            0.0
        };

        let mut rest_span = 0.0f64;
        for (i, sl) in self.slots.iter().enumerate() {
            if i > 0 {
                rest_span += gap;
            }
            rest_span += if sl.is_separator { sep_w } else { base };
        }
        let expand_pad = (base * (max_scale - 1.0) * 3.0).ceil() + (64.0 * self.effective_scale()).ceil();
        let min_w = (220.0 * dpi).round() as i32;
        self.win_w = ((rest_span + expand_pad).ceil() as i32).max(min_w);
        if self.max_width_px > 260 {
            self.win_w = self.win_w.min(self.max_width_px);
        }
        let top_headroom = (base * max_scale + max_lift + 56.0 * dpi).ceil();
        let pill_shadow_gutter = if dock_style_uses_pill(&self.cfg.style) {
            (10.0 * self.effective_scale()).ceil() + (24.0 * dpi).ceil()
        } else {
            0.0
        };
        let bottom_pad = (ref_h + ref_gap + (20.0 * dpi).ceil()).max(pill_shadow_gutter);
        let min_h = (96.0 * dpi).round() as i32;
        self.win_h = ((top_headroom + bottom_pad).ceil() as i32).max(min_h);
        self.baseline_y = top_headroom;
        self.compute_rest_centers();
        self.layout_slots_frame();
    }

    /// Single source of truth for the Dock glass pill bounding box `(x, y, w, h)` in client pixels.
    pub fn pill_rect(&self) -> (i32, i32, i32, i32) {
        let base = self.scaled_base_px();
        let s = self.effective_scale();
        let pad_x = (28.0 * s).round() as i32;
        let pad_y = (18.0 * s).round() as i32;
        let pill_w = (self.live_total_span.ceil() as i32 + pad_x).clamp((80.0 * s) as i32, (self.win_w - 4).max(40));
        let pill_x = (self.win_w - pill_w) / 2;
        let pill_h = (base.round() as i32 + pad_y).min((self.win_h - 8).max(24));
        let pill_y = (self.baseline_y.round() as i32 - base.round() as i32 - (8.0 * s).round() as i32)
            .clamp(2, (self.win_h - pill_h - 2).max(2));
        (pill_x, pill_y, pill_w, pill_h)
    }

    pub(super) fn compute_rest_centers(&mut self) {
        let base = self.scaled_base_px();
        let gap = self.scaled_gap_px();
        let sep_w = self.scaled_sep_w();
        let mut total = 0.0;
        for (i, sl) in self.slots.iter().enumerate() {
            if i > 0 {
                total += gap;
            }
            total += if sl.is_separator { sep_w } else { base };
        }
        let mut cur = ((self.win_w as f64) - total) * 0.5;
        for (i, sl) in self.slots.iter_mut().enumerate() {
            if i > 0 {
                cur += gap;
            }
            let w = if sl.is_separator { sep_w } else { base };
            sl.rest_center = cur + w * 0.5;
            sl.live_center = sl.rest_center;
            cur += w;
        }
        self.live_total_span = total;
    }

    /// Re-computes symmetric non-overlapping slot centers based on live `current_scale`.
    pub fn layout_slots_frame(&mut self) {
        let base = self.scaled_base_px();
        let gap = self.scaled_gap_px();
        let sep_w = self.scaled_sep_w();
        let mut total = 0.0;
        for (i, sl) in self.slots.iter().enumerate() {
            if i > 0 {
                total += gap;
            }
            total += if sl.is_separator { sep_w } else { base * sl.current_scale };
        }
        let mut cur = ((self.win_w as f64) - total) * 0.5;
        for (i, sl) in self.slots.iter_mut().enumerate() {
            if i > 0 {
                cur += gap;
            }
            let w = if sl.is_separator { sep_w } else { base * sl.current_scale };
            sl.live_center = cur + w * 0.5;
            cur += w;
        }
        self.live_total_span = total;
    }

    /// Steps wave magnification physics for one frame; returns `(any_moving, hovered_index)`.
    pub fn step_wave_physics(
        &mut self,
        dt_sec: f64,
        mouse_inside: bool,
        mouse_axis: f64,
    ) -> (bool, Option<usize>) {
        let dt = dt_sec.clamp(0.001, 0.050);
        self.mouse_inside = mouse_inside;
        let base = self.scaled_base_px();
        let gap = self.scaled_gap_px();
        let effect = if self.cfg.hover_effect.is_empty() {
            "magnify"
        } else {
            self.cfg.hover_effect.as_str()
        };
        let max_scale = self.cfg.hover_scale.clamp(1.0, 1.80);
        let influence_px = base.max((base + gap) * self.cfg.hover_radius.clamp(1.0, 4.5));
        let max_lift = self.scaled_max_lift();
        let eff_scale = self.effective_scale();
        let speed = if self.cfg.animation_speed > 0.01 {
            self.cfg.animation_speed.clamp(0.08, 0.55)
        } else {
            0.26
        };

        let lambda = -(1.0 - speed).ln() * 60.0;
        let alpha = 1.0 - (-lambda * dt).exp();

        if mouse_inside {
            if !self.has_smooth_mouse {
                self.smooth_mouse_axis = mouse_axis;
                self.has_smooth_mouse = true;
            } else {
                let cursor_alpha = 1.0 - (-42.0 * dt).exp();
                self.smooth_mouse_axis += (mouse_axis - self.smooth_mouse_axis) * cursor_alpha;
                if (mouse_axis - self.smooth_mouse_axis).abs() < 0.35 {
                    self.smooth_mouse_axis = mouse_axis;
                }
            }
        } else {
            self.has_smooth_mouse = false;
        }
        let wave_axis = if mouse_inside {
            self.smooth_mouse_axis
        } else {
            mouse_axis
        };

        let mut any_moving = false;
        let mut closest_idx: Option<usize> = None;
        let mut closest_dist = f64::MAX;

        for (i, sl) in self.slots.iter_mut().enumerate() {
            if sl.is_separator {
                continue;
            }
            let hit_dist = (mouse_axis - sl.live_center).abs();
            if mouse_inside && hit_dist < closest_dist {
                closest_dist = hit_dist;
                closest_idx = Some(i);
            }

            if mouse_inside && !effect.eq_ignore_ascii_case("none") {
                let dist = (wave_axis - sl.rest_center).abs();
                if dist < influence_px {
                    let norm = dist / influence_px;
                    let wave = (norm * PI * 0.5).cos();
                    let w2 = wave * wave;
                    if effect.eq_ignore_ascii_case("magnify") {
                        sl.target_scale = 1.0 + (max_scale - 1.0) * w2;
                        sl.target_lift = max_lift * w2;
                    } else if effect.eq_ignore_ascii_case("bounce") {
                        sl.target_scale = 1.0 + ((max_scale - 1.0) * 0.25).min(0.12) * w2;
                        sl.target_lift = max_lift.max(8.0 * eff_scale) * w2;
                    } else if effect.eq_ignore_ascii_case("glow") {
                        sl.target_scale = 1.0 + 0.08 * w2;
                        sl.target_lift = max_lift * 0.35 * w2;
                    } else {
                        sl.target_scale = 1.0;
                        sl.target_lift = 0.0;
                    }
                } else {
                    sl.target_scale = 1.0;
                    sl.target_lift = 0.0;
                }
            } else {
                sl.target_scale = 1.0;
                sl.target_lift = 0.0;
            }

            let ds = sl.target_scale - sl.current_scale;
            if ds.abs() > 0.0025 {
                sl.current_scale += ds * alpha;
                any_moving = true;
            } else {
                sl.current_scale = sl.target_scale;
            }

            let dl = sl.target_lift - sl.current_lift;
            if dl.abs() > 0.04 {
                sl.current_lift += dl * alpha;
                any_moving = true;
            } else {
                sl.current_lift = sl.target_lift;
            }
        }

        self.layout_slots_frame();

        self.hovered_index = closest_idx.filter(|&idx| {
            mouse_inside && closest_dist < (base * self.slots[idx].current_scale * 0.72)
        });
        (any_moving, self.hovered_index)
    }

    pub fn hit_test_separator(&self, x_px: f64) -> Option<usize> {
        let tol = (10.0 * self.effective_scale()).max(8.0);
        for (i, sl) in self.slots.iter().enumerate() {
            if sl.is_separator && (x_px - sl.live_center).abs() <= tol {
                return Some(i);
            }
        }
        None
    }

    pub fn hit_test_separator_2d(&self, x_px: f64, y_px: f64) -> Option<usize> {
        let base = self.scaled_base_px();
        let top = self.baseline_y - base - 8.0 * self.effective_scale();
        let bot = self.baseline_y + 10.0 * self.effective_scale();
        if y_px < top || y_px > bot {
            return None;
        }
        self.hit_test_separator(x_px)
    }

    pub fn set_slot_pressed(&mut self, idx: usize, pressed: bool, now: Instant) {
        if let Some(sl) = self.slots.get_mut(idx) {
            sl.press_spring
                .set_target(if pressed { 0.88 } else { 1.0 }, now);
        }
    }

    pub fn trigger_slot_launch_bounce(&mut self, idx: usize, now: Instant) {
        if let Some(sl) = self.slots.get_mut(idx) {
            if !sl.is_separator {
                sl.launch_bounce_start = Some(now);
            }
        }
    }

    pub fn slot_launch_bounce_px(&self, idx: usize, now: Instant) -> f64 {
        let Some(sl) = self.slots.get(idx) else {
            return 0.0;
        };
        let Some(t0) = sl.launch_bounce_start else {
            return 0.0;
        };
        let elapsed = now.saturating_duration_since(t0).as_secs_f64();
        compute_launch_bounce_offset_px(elapsed, self.scaled_base_px()).unwrap_or(0.0)
    }

    pub fn any_press_spring_running(&mut self, now: Instant) -> bool {
        let base = self.scaled_base_px();
        let mut active = false;
        for sl in &mut self.slots {
            if sl.press_spring.is_running(now) {
                active = true;
            }
            if let Some(t0) = sl.launch_bounce_start {
                let elapsed = now.saturating_duration_since(t0).as_secs_f64();
                if compute_launch_bounce_offset_px(elapsed, base).is_some() {
                    active = true;
                } else {
                    sl.launch_bounce_start = None;
                }
            }
        }
        active
    }

    /// Resize Dock base icon size live (used by divider drag / double-click reset).
    pub fn apply_icon_size(&mut self, new_size: i32) {
        let clamped = new_size.clamp(DIVIDER_MIN_ICON_PX, DIVIDER_MAX_ICON_PX);
        if self.cfg.icon_size == clamped {
            return;
        }
        self.cfg.icon_size = clamped;
        self.recompute_window_metrics();
    }

    #[allow(dead_code)]
    pub fn hit_test_slot(&self, x_px: f64) -> Option<usize> {
        let base = self.scaled_base_px();
        let mut best: Option<(usize, f64)> = None;
        for (i, sl) in self.slots.iter().enumerate() {
            if sl.is_separator {
                continue;
            }
            let half = base * sl.current_scale * 0.56;
            let dist = (x_px - sl.live_center).abs();
            if dist <= half && best.map(|(_, bd)| dist < bd).unwrap_or(true) {
                best = Some((i, dist));
            }
        }
        best.map(|(i, _)| i)
    }

    /// 2D hit-test ensuring transparent headroom above icons NEVER triggers clicks!
    pub fn hit_test_slot_2d(&self, x_px: f64, y_px: f64) -> Option<usize> {
        let base = self.scaled_base_px();
        let pad_v = 8.0 * self.effective_scale();
        let mut best: Option<(usize, f64)> = None;
        for (i, sl) in self.slots.iter().enumerate() {
            if sl.is_separator {
                continue;
            }
            let sz = base * sl.current_scale;
            let top = self.baseline_y - sz - sl.current_lift - pad_v;
            let bot = self.baseline_y + pad_v;
            if y_px < top || y_px > bot {
                continue;
            }
            let half = sz * 0.56;
            let dist = (x_px - sl.live_center).abs();
            if dist <= half && best.map(|(_, bd)| dist < bd).unwrap_or(true) {
                best = Some((i, dist));
            }
        }
        best.map(|(i, _)| i)
    }

    /// Exact interactive region predicate for `WM_NCHITTEST` (`true` -> `HTCLIENT`, `false` -> `HTTRANSPARENT`).
    /// Keeps transparent headroom (above icons) and side expansion margins 100% click-through!
    pub fn hit_test_interactive_2d(&self, x_px: f64, y_px: f64) -> bool {
        if self.slots.is_empty() {
            return false;
        }
        let s = self.effective_scale();
        if dock_style_uses_pill(&self.cfg.style) {
            let (px, py, pw, ph) = self.pill_rect();
            let in_pill = x_px >= px as f64
                && x_px <= (px + pw) as f64
                && y_px >= py as f64
                && y_px <= (py + ph) as f64;
            if in_pill {
                return true;
            }
        } else {
            // Borderless reflection/minimal mode: hit only along the active horizontal slot span & icon band
            let base = self.scaled_base_px();
            let left = ((self.win_w as f64) - self.live_total_span) * 0.5 - 6.0 * s;
            let right = ((self.win_w as f64) + self.live_total_span) * 0.5 + 6.0 * s;
            if x_px >= left
                && x_px <= right
                && y_px >= self.baseline_y - base - 6.0 * s
                && y_px <= self.baseline_y + 10.0 * s
            {
                return true;
            }
        }
        self.hit_test_slot_2d(x_px, y_px).is_some() || self.hit_test_separator_2d(x_px, y_px).is_some()
    }
}

/// Exact 1:1 port of `DockBarWindow.ShouldPauseHoverForBottomTaskbar`.
pub fn should_pause_hover_for_bottom_taskbar(
    is_vertical: bool,
    bottom_margin_px: i32,
    auto_hide_enabled: bool,
    cursor_x: i32,
    cursor_y: i32,
    screen_left: i32,
    screen_right: i32,
    screen_bottom: i32,
    tray_top: i32,
    tray_bottom: i32,
    tray_visible: bool,
) -> bool {
    if is_vertical || bottom_margin_px >= 16 || !auto_hide_enabled {
        return false;
    }
    let slid_out = tray_visible
        && tray_bottom >= screen_bottom - 2
        && tray_top > 0
        && tray_top <= screen_bottom - 16;
    let at_bottom_edge = cursor_x >= screen_left
        && cursor_x <= screen_right
        && cursor_y >= screen_bottom - 2
        && cursor_y <= screen_bottom + 1;
    slid_out || at_bottom_edge
}

pub fn compute_dock_window_rect(
    engine: &DockWaveEngine,
    metrics: &DesktopGridMetrics,
) -> (i32, i32, i32, i32) {
    let w = engine.win_w.min(metrics.work_w.max(metrics.screen_w).max(320));
    let h = engine.win_h.min(metrics.work_h.max(metrics.screen_h).max(200));
    let raw_x = metrics.work_left
        + ((metrics.work_w - w) / 2)
        + ((engine.cfg.horizontal_offset_px as f32 * metrics.dpi_scale_x).round() as i32);
    let min_x = metrics.work_left;
    let max_x = (metrics.work_left + metrics.work_w - w).max(min_x);
    let x = raw_x.clamp(min_x, max_x);
    let bottom_ref = metrics.work_top + metrics.work_h;
    let margin = (engine.cfg.bottom_margin_px as f32 * metrics.dpi_scale_y).round() as i32;
    // Keep the visual pill position identical when the transparent bottom shadow gutter is expanded,
    // allowing the click-through shadow tail to extend downward cleanly within monitor bounds.
    let extra_shadow_b = if dock_style_uses_pill(&engine.cfg.style) {
        let (_, py, _, ph) = engine.pill_rect();
        let avail_b = (h - (py + ph)).max(0);
        let legacy_b = (10.0 * metrics.dpi_scale_y).round() as i32;
        (avail_b - legacy_b).max(0)
    } else {
        0
    };
    let mon_bottom = metrics.work_top + metrics.screen_h.max(metrics.work_h);
    let max_y = (mon_bottom - h).max(metrics.work_top);
    let y = (bottom_ref - h - margin + extra_shadow_b).clamp(metrics.work_top, max_y);
    (x, y, w, h)
}

/// Maps `|angle_deg|` (clamped to `-45°..=+45°`) into 3 zero-clipping window padding tiers:
/// - `0.0` when `|angle_deg| < 0.05` (zero compositor overhead & zero padding)
/// - `25.0` when `0.05 <= |angle_deg| <= 25.0`
/// - `45.0` when `|angle_deg| > 25.0`
pub fn allocated_tilt_tier_deg(angle_deg: f64) -> f64 {
    if !angle_deg.is_finite() {
        return 0.0;
    }
    let abs = angle_deg.clamp(-45.0, 45.0).abs();
    if abs < 0.05 {
        0.0
    } else if abs <= 25.0 {
        25.0
    } else {
        45.0
    }
}

/// Computes symmetric extra transparent pixel padding `(tilt_pad_x, tilt_pad_y)` around an
/// unrotated bar `(bar_w, bar_h)` so rotating around its geometric center up to
/// `allocated_tilt_tier_deg(angle_deg)` never clips, while clamping against monitor bounds.
pub fn compute_tilt_padding(
    bar_w: i32,
    bar_h: i32,
    angle_deg: f64,
    max_win_w: i32,
    max_win_h: i32,
) -> (i32, i32) {
    let tier_deg = allocated_tilt_tier_deg(angle_deg);
    if tier_deg < 0.05 || bar_w <= 0 || bar_h <= 0 {
        return (0, 0);
    }
    let rad = tier_deg.to_radians();
    let bw = bar_w as f64;
    let bh = bar_h as f64;
    // Maximize `bw*cos(θ) + bh*sin(θ)` and `bw*sin(θ) + bh*cos(θ)` over θ ∈ [0, rad]
    // so intermediate angles (e.g. ±30° within the 45° tier) never clip when bw != bh.
    let theta_w = bh.atan2(bw).min(rad);
    let theta_h = bw.atan2(bh).min(rad);
    let rot_w = bw * theta_w.cos() + bh * theta_w.sin();
    let rot_h = bw * theta_h.sin() + bh * theta_h.cos();
    let extra_x = ((rot_w - bw) * 0.5).max(0.0);
    let extra_y = ((rot_h - bh) * 0.5).max(0.0);
    let mut pad_x = extra_x.ceil() as i32 + 4;
    let mut pad_y = extra_y.ceil() as i32 + 4;
    if max_win_w > 0 {
        let cap_x = ((max_win_w - bar_w) / 2).max(0);
        pad_x = pad_x.min(cap_x);
    }
    if max_win_h > 0 {
        let cap_y = ((max_win_h - bar_h) / 2).max(0);
        pad_y = pad_y.min(cap_y);
    }
    (pad_x.max(0), pad_y.max(0))
}

/// Builds a DirectComposition row-vector 4×4 Z-axis planar rotation matrix around `(pivot_x, pivot_y)`:
/// `T(-pivot_x, -pivot_y, 0) * R_z(theta) * T(pivot_x, pivot_y, 0)` where `v' = [x, y, z, 1] * M`.
///
/// Returns `None` when `|angle_deg| < 0.05` so DirectComposition detaches `SetTransform3D` cleanly.
pub fn build_z_tilt_matrix(
    pivot_x: f32,
    pivot_y: f32,
    angle_deg: f64,
) -> Option<windows_numerics::Matrix4x4> {
    if !angle_deg.is_finite() || !pivot_x.is_finite() || !pivot_y.is_finite() {
        return None;
    }
    let clamped = angle_deg.clamp(-45.0, 45.0);
    if clamped.abs() < 0.05 {
        return None;
    }
    let (sin_t, cos_t) = clamped.to_radians().sin_cos();
    let c = cos_t as f32;
    let s = sin_t as f32;
    Some(windows_numerics::Matrix4x4 {
        M11: c,
        M12: s,
        M13: 0.0,
        M14: 0.0,
        M21: -s,
        M22: c,
        M23: 0.0,
        M24: 0.0,
        M31: 0.0,
        M32: 0.0,
        M33: 1.0,
        M34: 0.0,
        M41: pivot_x * (1.0 - c) + pivot_y * s,
        M42: pivot_y * (1.0 - c) - pivot_x * s,
        M43: 0.0,
        M44: 1.0,
    })
}

/// Maps client-space `(lx, ly)` back through the active Z-tilt matrix and strips `(tilt_pad_x, tilt_pad_y)`
/// to yield unrotated bar-local `(bx, by)`.
#[inline]
pub fn unproject_client_to_bar(
    tilt_matrix: Option<&windows_numerics::Matrix4x4>,
    tilt_pad_x: i32,
    tilt_pad_y: i32,
    lx: f64,
    ly: f64,
) -> (f64, f64) {
    let (ux, uy) = if let Some(mat) = tilt_matrix {
        deskpilot_glass::unproject_point_2d(mat, lx as f32, ly as f32)
            .map(|(x, y)| (x as f64, y as f64))
            .unwrap_or((lx, ly))
    } else {
        (lx, ly)
    };
    (ux - tilt_pad_x as f64, uy - tilt_pad_y as f64)
}

/// Computes the symmetric maximum visible pill width for a horizontally centered Floating Dock
/// so it fits cleanly in the corridor between bottom-row desktop cards/widgets on the left and right.
pub fn compute_dock_corridor_max_width(
    work_left: i32,
    work_w: i32,
    dock_pill_top: f32,
    dock_pill_bottom: f32,
    dpi: f32,
    gap_px: f32,
    side_obstacles: &[crate::desktop_layout::RectF],
) -> i32 {
    if work_w <= 0 {
        return 0;
    }
    let dpi = if dpi.is_finite() { dpi.clamp(0.5, 4.0) } else { 1.0 };
    let gap = if gap_px.is_finite() { gap_px.max(0.0) } else { 10.0 * dpi };
    let outer_margin = 18.0 * dpi;
    let center_x = work_left as f32 + work_w as f32 * 0.5;
    let mut left_wall = work_left as f32 + outer_margin;
    let mut right_wall = (work_left + work_w) as f32 - outer_margin;
    let band_top = dock_pill_top - gap;
    let band_bottom = dock_pill_bottom + gap;

    for obs in side_obstacles {
        if obs.w <= 0.0 || obs.h <= 0.0 {
            continue;
        }
        if obs.bottom() <= band_top || obs.y >= band_bottom {
            continue;
        }
        let obs_cx = obs.x + obs.w * 0.5;
        if obs_cx <= center_x {
            left_wall = left_wall.max(obs.right());
        } else {
            right_wall = right_wall.min(obs.x);
        }
    }

    let half_left = center_x - left_wall - gap;
    let half_right = right_wall - center_x - gap;
    let sym_corridor = 2.0 * half_left.min(half_right);
    let min_corridor = (320.0 * dpi).round().min(work_w as f32);
    let max_corridor = (work_w as f32 - 2.0 * outer_margin).max(min_corridor);
    sym_corridor.clamp(min_corridor, max_corridor).floor() as i32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop_layout::RectF;

    fn make_dock_cfg_with_items(count: usize) -> DockBarConfig {
        let mut cfg = DockBarConfig::default();
        cfg.enabled = true;
        cfg.icon_size = 48;
        cfg.icon_spacing = 12;
        cfg.show_launchpad_button = false;
        cfg.show_control_center_button = false;
        cfg.items = (0..count)
            .map(|i| DockItemConfig {
                id: format!("item_{i}"),
                label: format!("App {i}"),
                kind: "sys".into(),
                target: "thispc".into(),
                arguments: String::new(),
            })
            .collect();
        cfg
    }

    #[test]
    fn dock_corridor_uses_full_screen_width_without_bottom_cards() {
        let top_only = [
            RectF::new(18.0, 18.0, 302.0, 224.0),
            RectF::new(1600.0, 18.0, 302.0, 224.0),
        ];
        let full_w = compute_dock_corridor_max_width(0, 1920, 960.0, 1026.0, 1.0, 10.0, &[]);
        let with_top_w =
            compute_dock_corridor_max_width(0, 1920, 960.0, 1026.0, 1.0, 10.0, &top_only);
        assert_eq!(full_w, 1864);
        assert_eq!(with_top_w, full_w);

        let eng = DockWaveEngine::from_config_with_corridor(
            make_dock_cfg_with_items(12),
            1.0,
            1920,
            full_w,
        );
        assert!((eng.fit_scale - 1.0).abs() < 1e-6);
        let (_, _, pill_w, _) = eng.pill_rect();
        assert!(pill_w <= full_w, "pill_w={pill_w} exceeded full corridor {full_w}");
    }

    #[test]
    fn dock_corridor_shrinks_smoothly_between_bottom_corner_cards_without_overlap() {
        let bottom_cards = [
            RectF::new(18.0, 820.0, 302.0, 206.0),
            RectF::new(330.0, 820.0, 302.0, 206.0),
            RectF::new(1288.0, 820.0, 302.0, 206.0),
            RectF::new(1600.0, 820.0, 302.0, 206.0),
        ];
        let corridor_w =
            compute_dock_corridor_max_width(0, 1920, 960.0, 1026.0, 1.0, 10.0, &bottom_cards);
        assert_eq!(corridor_w, 636);

        let cfg = make_dock_cfg_with_items(14);
        let unconstrained = DockWaveEngine::from_config_with_dpi(cfg.clone(), 1.0, 1920);
        let (_, _, raw_pill_w, _) = unconstrained.pill_rect();
        assert!(raw_pill_w > corridor_w, "expected raw pill {raw_pill_w} > corridor {corridor_w}");

        let shrunk = DockWaveEngine::from_config_with_corridor(cfg, 1.0, 1920, corridor_w);
        assert!(
            shrunk.fit_scale < 1.0 && shrunk.fit_scale >= 0.50,
            "expected smooth fit_scale in 0.50..1.0, got {}",
            shrunk.fit_scale
        );
        let metrics = DesktopGridMetrics {
            work_left: 0,
            work_top: 0,
            work_w: 1920,
            work_h: 1040,
            screen_w: 1920,
            screen_h: 1080,
            dpi_scale_x: 1.0,
            dpi_scale_y: 1.0,
            ..DesktopGridMetrics::default()
        };
        let (wx, _, _, _) = compute_dock_window_rect(&shrunk, &metrics);
        let (px, _, pw, _) = shrunk.pill_rect();
        let pill_left = wx + px;
        let pill_right = pill_left + pw;
        assert!(pw <= corridor_w, "pill_w={pw} must fit inside corridor_w={corridor_w}");
        assert!(
            pill_left >= 632 + 10,
            "pill_left={pill_left} overlapped left bottom card right=632 + 10px gap"
        );
        assert!(
            pill_right <= 1288 - 10,
            "pill_right={pill_right} overlapped right bottom card left=1288 - 10px gap"
        );
    }
}
